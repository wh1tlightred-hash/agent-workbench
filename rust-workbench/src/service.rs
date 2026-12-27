//! Transport-neutral mutation boundary for the offline preview. The caller
//! must authenticate the user, enforce origin/IPC restrictions, stream input
//! with a size cap before allocation, and hold the project's writer lock.
//! These functions do not listen on ports, open files, use credentials, or
//! accept commands. A successful mutation has been persisted by transact.
use crate::{
    milestones::{Edit, Milestone},
    store::{Store, StoreError},
    team::Team,
    workspace::{PublicWorkspace, TransactionError, Workspace, confirm_current, transact_checked},
};
use ring::digest::{SHA256, digest};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, DeserializeOwned, MapAccess, SeqAccess, Visitor},
};
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    fmt,
};

pub const MAX_BODY: usize = 32 * 1024;
pub const MAX_TEAM_BODY: usize = 1536 * 1024;

/// Per-host startup identity, not an authentication credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceInstance(String);
impl WorkspaceInstance {
    pub fn new() -> Result<Self, getrandom::Error> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes)?;
        Ok(Self(lower_hex(&bytes)))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn matches(&self, provided: &str) -> bool {
        self.0 == provided
    }
    pub fn require(&self, provided: Option<&str>) -> Result<(), ServiceError> {
        if provided.is_some_and(|v| self.matches(v)) {
            Ok(())
        } else {
            Err(ServiceError::Conflict(
                "工作台实例已更换或标识缺失，请刷新页面后再确认操作。".into(),
            ))
        }
    }
}
#[derive(Serialize)]
pub struct WorkspaceResponse<'a> {
    pub workspace_instance: &'a str,
    #[serde(flatten)]
    workspace: PublicWorkspace<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mutation_receipt: Option<MutationReceipt>,
}
impl WorkspaceResponse<'_> {
    pub fn with_receipt(mut self, receipt: MutationReceipt) -> Self {
        self.mutation_receipt = Some(receipt);
        self
    }
}
pub fn state_response<'a>(
    workspace: &'a Workspace,
    instance: &'a WorkspaceInstance,
) -> WorkspaceResponse<'a> {
    WorkspaceResponse {
        workspace_instance: instance.as_str(),
        workspace: workspace.public_view(),
        mutation_receipt: None,
    }
}
pub fn state_json(
    workspace: &Workspace,
    instance: &WorkspaceInstance,
) -> Result<serde_json::Value, serde_json::Error> {
    serde_json::to_value(state_response(workspace, instance))
}

/// Host read boundary: reject stale memory rather than displaying it as
/// current after a noncooperative writer changes the database.
pub fn state_response_current<'a>(
    store: &Store,
    state: &'a Workspace,
    instance: &'a WorkspaceInstance,
) -> Result<WorkspaceResponse<'a>, ServiceError> {
    confirm_current(store, state).map_err(ServiceError::from_store)?;
    Ok(state_response(state, instance))
}
pub fn state_json_current(
    store: &Store,
    state: &Workspace,
    instance: &WorkspaceInstance,
) -> Result<serde_json::Value, ServiceError> {
    serde_json::to_value(state_response_current(store, state, instance)?)
        .map_err(|_| ServiceError::StorageUncertain("无法序列化本地状态，请刷新核对。".into()))
}

/// The only supported mutations; no plugin, generic command or code execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationRoute {
    GoalCreate,
    DemoRun,
    Approval,
    TeamConfigure,
    MilestoneEdit,
    ExecutionCommand,
}
impl MutationRoute {
    /// Existing HTTP path adapter. Native hosts can select the enum directly.
    /// Matching is exact: there is no prefix, normalization, or decoding.
    pub fn from_path(path: &str) -> Option<Self> {
        Some(match path {
            "/api/goals" => Self::GoalCreate,
            "/api/demo/run" => Self::DemoRun,
            "/api/approvals" => Self::Approval,
            "/api/team" => Self::TeamConfigure,
            "/api/milestones" => Self::MilestoneEdit,
            "/api/execution" => Self::ExecutionCommand,
            _ => return None,
        })
    }
    pub const fn max_body(self) -> usize {
        match self {
            Self::TeamConfigure => MAX_TEAM_BODY,
            _ => MAX_BODY,
        }
    }
}

// High-water marks never evict; retained detailed receipts have a global tail.
const MAX_CLIENTS: usize = 4096;
const MAX_RECEIPTS: usize = 256;
const CONFLICTING_REQUEST: &str = "同一个请求编号的操作或参数不一致；请核对工作区，不要重复提交。";
const EXPIRED_REQUEST: &str = "请求编号已过期或已被后续请求越过；请核对工作区，不要重复提交。";
const CLIENT_LIMIT: &str = "工作区已达到持久客户端数上限；不能通过遗忘旧客户端来接受新请求。";
fn lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 15) as usize] as char);
    }
    out
}
fn valid_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn verify_request_id(client_id: &str, request_seq: u64) -> Result<(), ServiceError> {
    if !valid_hex(client_id, 32) || request_seq == 0 {
        return Err(ServiceError::invalid(
            "需要 32 位小写十六进制客户端标识和非零请求序号。",
        ));
    }
    Ok(())
}
/// Reject duplicate object keys at EVERY nesting level before hashing a
/// request. Value's ordinary map decoder silently overwrites duplicate keys,
/// which otherwise differs from strict typed parsing on a replay.
struct UniqueJson(serde_json::Value);
impl<'de> Deserialize<'de> for UniqueJson {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct UniqueVisitor;
        impl<'de> Visitor<'de> for UniqueVisitor {
            type Value = UniqueJson;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("JSON without duplicate object keys")
            }
            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(UniqueJson(v.into()))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(UniqueJson(v.into()))
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(UniqueJson(v.into()))
            }
            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                serde_json::Number::from_f64(v)
                    .map(|n| UniqueJson(n.into()))
                    .ok_or_else(|| E::custom("nonfinite JSON number"))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(UniqueJson(v.into()))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(UniqueJson(v.into()))
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(serde_json::Value::Null))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(UniqueJson(serde_json::Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(UniqueJson(v)) = a.next_element()? {
                    out.push(v);
                }
                Ok(UniqueJson(out.into()))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Self::Value, A::Error> {
                let mut out = serde_json::Map::new();
                while let Some((key, UniqueJson(v))) = a.next_entry::<String, UniqueJson>()? {
                    if out.insert(key, v).is_some() {
                        return Err(de::Error::custom("duplicate JSON object key"));
                    }
                }
                Ok(UniqueJson(out.into()))
            }
        }
        d.deserialize_any(UniqueVisitor)
    }
}
fn body_digest(body: &[u8]) -> Result<String, ServiceError> {
    let UniqueJson(mut v) = decode(body, "Invalid JSON request")?;
    v.sort_all_objects();
    let canonical =
        serde_json::to_vec(&v).map_err(|_| ServiceError::invalid("Invalid JSON request"))?;
    Ok(lower_hex(digest(&SHA256, &canonical).as_ref()))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MutationReceipt {
    pub client_id: String,
    pub request_seq: u64,
    pub replayed: bool,
    pub created_goal_id: Option<u32>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReceiptStatus {
    Applied {
        receipt: MutationReceipt,
        route: MutationRoute,
        request_sha256: String,
    },
    Unknown,
    Expired,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientHighWater {
    client_id: String,
    highest_seq: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedReceipt {
    client_id: String,
    request_seq: u64,
    route: MutationRoute,
    request_sha256: String,
    created_goal_id: Option<u32>,
}
impl PersistedReceipt {
    fn replay(&self) -> MutationReceipt {
        MutationReceipt {
            client_id: self.client_id.clone(),
            request_seq: self.request_seq,
            replayed: true,
            created_goal_id: self.created_goal_id,
        }
    }
}
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RequestLedger {
    clients: Vec<ClientHighWater>,
    receipts: VecDeque<PersistedReceipt>,
}
enum Lookup<'a> {
    Unknown,
    Expired,
    Applied(&'a PersistedReceipt),
}
impl RequestLedger {
    pub(crate) fn is_empty(&self) -> bool {
        self.clients.is_empty() && self.receipts.is_empty()
    }
    fn index(&self, client: &str) -> Result<usize, usize> {
        self.clients
            .binary_search_by(|c| c.client_id.as_str().cmp(client))
    }
    fn lookup(&self, client: &str, seq: u64) -> Lookup<'_> {
        let Ok(i) = self.index(client) else {
            return Lookup::Unknown;
        };
        if seq > self.clients[i].highest_seq {
            return Lookup::Unknown;
        }
        match self
            .receipts
            .iter()
            .rev()
            .find(|r| r.client_id == client && r.request_seq == seq)
        {
            Some(r) => Lookup::Applied(r),
            None => Lookup::Expired,
        }
    }
    fn append(&mut self, record: PersistedReceipt) {
        match self.index(&record.client_id) {
            Ok(i) => self.clients[i].highest_seq = record.request_seq,
            Err(i) => self.clients.insert(
                i,
                ClientHighWater {
                    client_id: record.client_id.clone(),
                    highest_seq: record.request_seq,
                },
            ),
        }
        if self.receipts.len() == MAX_RECEIPTS {
            self.receipts.pop_front();
        }
        self.receipts.push_back(record);
    }
    pub(crate) fn valid(&self, goal_ids: &HashSet<u32>) -> bool {
        if self.clients.len() > MAX_CLIENTS
            || self.receipts.len() > MAX_RECEIPTS
            || self.clients.is_empty() != self.receipts.is_empty()
            || self
                .clients
                .iter()
                .any(|c| !valid_hex(&c.client_id, 32) || c.highest_seq == 0)
            || self
                .clients
                .windows(2)
                .any(|p| p[0].client_id >= p[1].client_id)
        {
            return false;
        }
        let mut last = BTreeMap::new();
        let mut created = HashSet::new();
        for r in &self.receipts {
            let Ok(i) = self.index(&r.client_id) else {
                return false;
            };
            if r.request_seq == 0
                || r.request_seq > self.clients[i].highest_seq
                || !valid_hex(&r.request_sha256, 64)
                || last
                    .insert(i, r.request_seq)
                    .is_some_and(|p| p >= r.request_seq)
                || match (r.route, r.created_goal_id) {
                    (MutationRoute::GoalCreate, Some(id)) => {
                        !goal_ids.contains(&id) || !created.insert(id)
                    }
                    (MutationRoute::GoalCreate, None) | (_, Some(_)) => true,
                    (_, None) => false,
                }
            {
                return false;
            }
        }
        (self.receipts.len() == MAX_RECEIPTS || last.len() == self.clients.len())
            && last
                .into_iter()
                .all(|(i, seq)| self.clients[i].highest_seq == seq)
    }
}
pub fn lookup_receipt(
    state: &Workspace,
    client_id: &str,
    request_seq: u64,
) -> Result<ReceiptStatus, ServiceError> {
    verify_request_id(client_id, request_seq)?;
    Ok(match state.request_ledger.lookup(client_id, request_seq) {
        Lookup::Unknown => ReceiptStatus::Unknown,
        Lookup::Expired => ReceiptStatus::Expired,
        Lookup::Applied(r) => ReceiptStatus::Applied {
            receipt: r.replay(),
            route: r.route,
            request_sha256: r.request_sha256.clone(),
        },
    })
}
pub fn lookup_receipt_current(
    store: &Store,
    state: &Workspace,
    client_id: &str,
    request_seq: u64,
) -> Result<ReceiptStatus, ServiceError> {
    verify_request_id(client_id, request_seq)?;
    confirm_current(store, state).map_err(ServiceError::from_store)?;
    lookup_receipt(state, client_id, request_seq)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    Invalid(String),
    /// Request collision, expired identity, stale snapshot or wrong instance:
    /// the client cannot infer that its prior operation did not commit.
    Conflict(String),
    /// Business precondition failed and this operation definitively did not commit.
    RejectedConflict(String),
    /// Storage/reply uncertainty: never tell a caller to discard a pending ID.
    StorageUncertain(String),
    BodyTooLarge,
    /// Transport rejected an oversized body before it could establish whether
    /// the request identity already has a committed/expired receipt.
    BodyTooLargeUnknown,
}
impl ServiceError {
    pub const fn status_code(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Conflict(_) | Self::RejectedConflict(_) => 409,
            Self::StorageUncertain(_) => 503,
            Self::BodyTooLarge | Self::BodyTooLargeUnknown => 413,
        }
    }
    pub const fn is_definitive_rejection(&self) -> bool {
        matches!(
            self,
            Self::Invalid(_) | Self::RejectedConflict(_) | Self::BodyTooLarge
        )
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(e)
            | Self::Conflict(e)
            | Self::RejectedConflict(e)
            | Self::StorageUncertain(e) => e,
            Self::BodyTooLarge | Self::BodyTooLargeUnknown => "Request body too large",
        }
    }
    fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
    fn from_store(error: StoreError) -> Self {
        match error {
            StoreError::StaleSnapshot => {
                Self::Conflict("另一实例已更新工作区，请重启预览以重新核对回执。".into())
            }
            StoreError::SnapshotTooLarge => Self::RejectedConflict(
                "当前工作区或其启动恢复记录将超过本地快照上限，操作未保存。".into(),
            ),
            _ => Self::StorageUncertain("本地存储结果未确认。请保留原请求编号并刷新核对。".into()),
        }
    }
    fn from_transaction(error: TransactionError) -> Self {
        match error {
            TransactionError::Store(error) => Self::from_store(error),
            TransactionError::Domain(message) => {
                if message.starts_with("Team: StaleVersion")
                    || message == "Schedule: StaleVersion"
                    || message.starts_with("Execution: Conflict")
                {
                    Self::RejectedConflict(message)
                } else {
                    Self::Invalid(message)
                }
            }
        }
    }
}
impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for ServiceError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewGoal {
    expected_team_version: Option<u32>,
    title: String,
    mode: Option<String>,
    group: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunDemo {
    goal_id: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    id: u32,
    decision: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamRequest {
    team: Team,
    expected_version: Option<u32>,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum MilestoneRequest {
    Upsert {
        expected_version: u32,
        item: Milestone,
    },
    Remove {
        expected_version: u32,
        id: u32,
    },
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum ExecutionRequest {
    Start {
        goal_id: u32,
        command_id: u64,
    },
    Claim {
        goal_id: u32,
        command_id: u64,
    },
    Finish {
        goal_id: u32,
        command_id: u64,
        job_id: u32,
        attempt: u32,
    },
    Pause {
        goal_id: u32,
        command_id: u64,
    },
    Resume {
        goal_id: u32,
        command_id: u64,
    },
    Stop {
        goal_id: u32,
        command_id: u64,
        job_id: u32,
    },
    Retry {
        goal_id: u32,
        command_id: u64,
        job_id: u32,
    },
}
impl ExecutionRequest {
    fn into_parts(self) -> (u32, u64, &'static str, Option<u32>, Option<u32>) {
        match self {
            Self::Start {
                goal_id,
                command_id,
            } => (goal_id, command_id, "start", None, None),
            Self::Claim {
                goal_id,
                command_id,
            } => (goal_id, command_id, "claim", None, None),
            Self::Finish {
                goal_id,
                command_id,
                job_id,
                attempt,
            } => (goal_id, command_id, "finish", Some(job_id), Some(attempt)),
            Self::Pause {
                goal_id,
                command_id,
            } => (goal_id, command_id, "pause", None, None),
            Self::Resume {
                goal_id,
                command_id,
            } => (goal_id, command_id, "resume", None, None),
            Self::Stop {
                goal_id,
                command_id,
                job_id,
            } => (goal_id, command_id, "stop", Some(job_id), None),
            Self::Retry {
                goal_id,
                command_id,
                job_id,
            } => (goal_id, command_id, "retry", Some(job_id), None),
        }
    }
}
fn decode<T: DeserializeOwned>(body: &[u8], message: &str) -> Result<T, ServiceError> {
    // Deliberately don't echo raw JSON or parser errors with excerpts.
    serde_json::from_slice(body).map_err(|_| ServiceError::invalid(message))
}

enum Mutation {
    Goal(NewGoal),
    Demo(RunDemo),
    Approval(Decision),
    Team(TeamRequest),
    Milestone(MilestoneRequest),
    Execution(ExecutionRequest),
}
impl Mutation {
    fn parse(
        route: MutationRoute,
        body: &[u8],
        strict: bool,
        now_ms: i64,
    ) -> Result<Self, ServiceError> {
        if body.len() > route.max_body() {
            return Err(ServiceError::BodyTooLarge);
        }
        Ok(match route {
            MutationRoute::GoalCreate => {
                let v: NewGoal = decode(body, "Invalid goal request")?;
                if strict && v.expected_team_version.is_none() {
                    return Err(ServiceError::invalid(
                        "创建目标必须提供 expected_team_version。",
                    ));
                }
                Self::Goal(v)
            }
            MutationRoute::DemoRun => Self::Demo(decode(body, "Invalid demo request")?),
            MutationRoute::Approval => Self::Approval(decode(body, "Invalid approval request")?),
            MutationRoute::TeamConfigure => {
                let v: TeamRequest = decode(body, "Invalid team request")?;
                if strict && v.expected_version.is_none() {
                    return Err(ServiceError::invalid("配置团队必须提供 expected_version。"));
                }
                Self::Team(v)
            }
            MutationRoute::MilestoneEdit => {
                if now_ms < 0 {
                    return Err(ServiceError::invalid("系统时间无效"));
                }
                Self::Milestone(decode(body, "Invalid milestone request")?)
            }
            MutationRoute::ExecutionCommand => {
                Self::Execution(decode(body, "Invalid execution request")?)
            }
        })
    }
    fn apply(self, s: &mut Workspace, now_ms: i64) -> Result<Option<u32>, String> {
        match self {
            Self::Goal(v) => {
                if v.expected_team_version.is_some_and(|v| v != s.team_version) {
                    return Err("Team: StaleVersion，请重新读取并核对团队配置".into());
                }
                return match (v.mode.as_deref(), v.group.as_deref()) {
                    (None, None) => s.add_goal(&v.title),
                    (Some(mode), group) => s.add_goal_with_mode(&v.title, mode, group),
                    _ => Err("group requires dispatch mode".into()),
                }
                .map(Some);
            }
            Self::Demo(v) => s.run_demo(v.goal_id)?,
            Self::Approval(v) => s.decide(v.id, &v.decision)?,
            Self::Team(v) => {
                s.configure_team_at(v.team, v.expected_version.unwrap_or(s.team_version))?
            }
            Self::Milestone(v) => match v {
                MilestoneRequest::Upsert {
                    expected_version,
                    item,
                } => {
                    if item.source_job != 0 || item.source_row != 0 || item.recheck {
                        return Err("不能伪造里程碑来源或复核标记".into());
                    }
                    s.edit_milestone(expected_version, Edit::Upsert(&item), now_ms)?
                }
                MilestoneRequest::Remove {
                    expected_version,
                    id,
                } => s.edit_milestone(expected_version, Edit::Remove(id), now_ms)?,
            },
            Self::Execution(v) => {
                let (goal_id, command_id, action, job_id, attempt) = v.into_parts();
                if goal_id == 0 || command_id == 0 || job_id == Some(0) || attempt == Some(0) {
                    return Err("Invalid execution request".into());
                }
                s.execution_command(goal_id, command_id, action, job_id, attempt)?;
            }
        }
        Ok(None)
    }
}
#[cfg(test)]
pub fn apply_json(
    store: &mut Store,
    state: &mut Workspace,
    route: MutationRoute,
    body: &[u8],
    now_ms: i64,
) -> Result<(), ServiceError> {
    let command = Mutation::parse(route, body, false, now_ms)?;
    transact_checked(store, state, |s| command.apply(s, now_ms).map(|_| ()))
        .map_err(ServiceError::from_transaction)
}
/// Durable request identity and mutation are committed by a single Store CAS.
/// A retained replay verifies the exact current revision without rewriting.
pub fn apply_json_idempotent(
    store: &mut Store,
    state: &mut Workspace,
    route: MutationRoute,
    body: &[u8],
    now_ms: i64,
    client_id: &str,
    request_seq: u64,
) -> Result<MutationReceipt, ServiceError> {
    verify_request_id(client_id, request_seq)?;
    confirm_current(store, state).map_err(ServiceError::from_store)?;
    let ledger = &state.request_ledger;
    let previous = ledger.lookup(client_id, request_seq);
    if body.len() > route.max_body() {
        return Err(if matches!(previous, Lookup::Unknown) {
            ServiceError::BodyTooLarge
        } else {
            ServiceError::BodyTooLargeUnknown
        });
    }
    match previous {
        Lookup::Applied(prev) => {
            if prev.route != route
                || !body_digest(body).is_ok_and(|hash| prev.request_sha256 == hash)
            {
                return Err(ServiceError::Conflict(CONFLICTING_REQUEST.into()));
            }
            confirm_current(store, state).map_err(ServiceError::from_store)?;
            return Ok(prev.replay());
        }
        Lookup::Expired => return Err(ServiceError::Conflict(EXPIRED_REQUEST.into())),
        Lookup::Unknown => {}
    }
    if ledger.clients.len() >= MAX_CLIENTS && ledger.index(client_id).is_err() {
        return Err(ServiceError::RejectedConflict(CLIENT_LIMIT.into()));
    }
    let command = Mutation::parse(route, body, true, now_ms)?;
    let request_sha256 = body_digest(body)?;
    transact_checked(store, state, |next| {
        let created_goal_id = command.apply(next, now_ms)?;
        next.request_ledger.append(PersistedReceipt {
            client_id: client_id.to_owned(),
            request_seq,
            route,
            request_sha256,
            created_goal_id,
        });
        Ok(MutationReceipt {
            client_id: client_id.to_owned(),
            request_seq,
            replayed: false,
            created_goal_id,
        })
    })
    .map_err(ServiceError::from_transaction)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{scheduler::Phase, workspace::load_workspace};
    use serde_json::{Value, json};

    fn apply(
        store: &mut Store,
        state: &mut Workspace,
        route: MutationRoute,
        value: Value,
    ) -> Result<(), ServiceError> {
        apply_json(
            store,
            state,
            route,
            &serde_json::to_vec(&value).unwrap(),
            42,
        )
    }
    fn snap(state: &Workspace) -> Value {
        serde_json::to_value(state).unwrap()
    }

    const CLIENT_A: &str = "00112233445566778899aabbccddeeff";
    const CLIENT_B: &str = "ffeeddccbbaa99887766554433221100";
    fn request(
        st: &mut Store,
        w: &mut Workspace,
        route: MutationRoute,
        v: &Value,
        client: &str,
        seq: u64,
    ) -> Result<MutationReceipt, ServiceError> {
        apply_json_idempotent(
            st,
            w,
            route,
            &serde_json::to_vec(v).unwrap(),
            42,
            client,
            seq,
        )
    }
    #[test]
    fn instance_is_random_and_response_only() {
        let w = Workspace::default();
        let a = WorkspaceInstance::new().unwrap();
        let b = WorkspaceInstance::new().unwrap();
        assert_ne!(a, b);
        assert!(valid_hex(a.as_str(), 32));
        assert_eq!(a.require(Some(b.as_str())).unwrap_err().status_code(), 409);
        let mut response = state_json(&w, &a).unwrap();
        response
            .as_object_mut()
            .unwrap()
            .remove("workspace_instance");
        assert_eq!(response, snap(&w));
    }
    #[test]
    fn durable_create_lost_reply_reopen_returns_original_id() {
        struct Temp(std::path::PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Temp(std::env::temp_dir().join(format!(
            "awb-ledger-{}",
            WorkspaceInstance::new().unwrap().as_str()
        )));
        std::fs::create_dir(&dir.0).unwrap();
        let path = dir.0.join("test.sqlite");
        let body = json!({"title":"private title","expected_team_version":0});
        {
            let mut st = Store::open(&path).unwrap();
            let mut w = load_workspace(&st).unwrap();
            assert_eq!(
                request(
                    &mut st,
                    &mut w,
                    MutationRoute::GoalCreate,
                    &body,
                    CLIENT_A,
                    7
                )
                .unwrap()
                .created_goal_id,
                Some(1)
            );
            let v = json!({"team":w.team_config,"expected_version":0});
            request(
                &mut st,
                &mut w,
                MutationRoute::TeamConfigure,
                &v,
                CLIENT_B,
                1,
            )
            .unwrap();
            request(
                &mut st,
                &mut w,
                MutationRoute::GoalCreate,
                &json!({"title":"later","expected_team_version":1}),
                CLIENT_B,
                2,
            )
            .unwrap();
        }
        let mut st = Store::open(&path).unwrap();
        let mut w = load_workspace(&st).unwrap();
        let revision = st.load_versioned::<Workspace>().unwrap().revision;
        let receipt =
            serde_json::to_value(lookup_receipt_current(&st, &w, CLIENT_A, 7).unwrap()).unwrap();
        assert_eq!(receipt["receipt"]["created_goal_id"], 1);
        assert_eq!(receipt["route"], "goal_create");
        assert!(!receipt.to_string().contains("private title"));
        let r = apply_json_idempotent(
            &mut st,
            &mut w,
            MutationRoute::GoalCreate,
            br#"{ "title":"private title", "expected_team_version":0 }"#,
            99,
            CLIENT_A,
            7,
        )
        .unwrap();
        assert!(r.replayed);
        assert_eq!(r.created_goal_id, Some(1));
        assert_eq!(w.goals.len(), 2);
        assert_eq!(st.load_versioned::<Workspace>().unwrap().revision, revision);
        let response = serde_json::to_value(
            state_response(&w, &WorkspaceInstance::new().unwrap()).with_receipt(r),
        )
        .unwrap();
        assert!(response.get("request_ledger").is_none());
        for (route, value) in [
            (
                MutationRoute::GoalCreate,
                json!({"title":"different","expected_team_version":1}),
            ),
            (MutationRoute::DemoRun, body.clone()),
        ] {
            assert_eq!(
                request(&mut st, &mut w, route, &value, CLIENT_A, 7)
                    .unwrap_err()
                    .status_code(),
                409
            );
        }
        assert!(
            !serde_json::to_string(&w.request_ledger)
                .unwrap()
                .contains("private title")
        );
    }
    #[test]
    fn all_mutation_routes_replay_after_recovery_without_writes() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        let cfg = json!({"team":w.team_config,"expected_version":0});
        let cmds = [
            (
                MutationRoute::GoalCreate,
                json!({"title":"one","expected_team_version":0}),
            ),
            (MutationRoute::TeamConfigure, cfg),
            (MutationRoute::DemoRun, json!({"goal_id":1})),
            (
                MutationRoute::Approval,
                json!({"id":1,"decision":"approve"}),
            ),
            (
                MutationRoute::MilestoneEdit,
                json!({"action":"upsert","expected_version":0,"item":{"name":"test"}}),
            ),
            (
                MutationRoute::GoalCreate,
                json!({"title":"two","expected_team_version":1}),
            ),
            (
                MutationRoute::ExecutionCommand,
                json!({"action":"start","goal_id":2,"command_id":1}),
            ),
            (
                MutationRoute::ExecutionCommand,
                json!({"action":"claim","goal_id":2,"command_id":2}),
            ),
        ];
        for (i, (route, body)) in cmds.iter().enumerate() {
            assert!(
                !request(&mut st, &mut w, *route, body, CLIENT_A, i as u64 + 1)
                    .unwrap()
                    .replayed
            );
        }
        let mut w = crate::workspace::load_workspace_recover(&mut st).unwrap();
        let before = snap(&w);
        let revision = st.load_versioned::<Workspace>().unwrap().revision;
        for (i, (route, body)) in cmds.iter().enumerate().rev() {
            assert!(
                apply_json_idempotent(
                    &mut st,
                    &mut w,
                    *route,
                    &serde_json::to_vec(body).unwrap(),
                    -1,
                    CLIENT_A,
                    i as u64 + 1
                )
                .unwrap()
                .replayed
            );
        }
        assert_eq!(before, snap(&w));
        assert_eq!(revision, st.load_versioned::<Workspace>().unwrap().revision);
        assert!(w.goals[1].jobs.iter().all(|j| j.state != Phase::Running));
    }
    #[test]
    fn strict_request_id_versions_and_stale_snapshot() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        let body = json!({"title":"one","expected_team_version":0});
        for (client, seq) in [
            ("", 1),
            (CLIENT_A, 0),
            ("00112233445566778899AABBCCDDEEFF", 1),
        ] {
            assert_eq!(
                request(
                    &mut st,
                    &mut w,
                    MutationRoute::GoalCreate,
                    &body,
                    client,
                    seq
                )
                .unwrap_err()
                .status_code(),
                400
            );
        }
        let team = w.team_config.clone();
        for (route, v, status) in [
            (MutationRoute::GoalCreate, json!({"title":"one"}), 400),
            (
                MutationRoute::GoalCreate,
                json!({"title":"one","expected_team_version":1}),
                409,
            ),
            (MutationRoute::TeamConfigure, json!({"team":team}), 400),
            (
                MutationRoute::TeamConfigure,
                json!({"team":team,"expected_version":1}),
                409,
            ),
        ] {
            assert_eq!(
                request(&mut st, &mut w, route, &v, CLIENT_A, 1)
                    .unwrap_err()
                    .status_code(),
                status
            );
            assert_eq!(
                lookup_receipt_current(&st, &w, CLIENT_A, 1).unwrap(),
                ReceiptStatus::Unknown
            );
        }
        request(
            &mut st,
            &mut w,
            MutationRoute::GoalCreate,
            &body,
            CLIENT_A,
            1,
        )
        .unwrap();
        let mut old = w.clone();
        request(
            &mut st,
            &mut w,
            MutationRoute::GoalCreate,
            &body,
            CLIENT_B,
            9,
        )
        .unwrap();
        for seq in [1, 2] {
            assert_eq!(
                request(
                    &mut st,
                    &mut old,
                    MutationRoute::GoalCreate,
                    &body,
                    CLIENT_A,
                    seq
                )
                .unwrap_err()
                .status_code(),
                409
            );
        }
        assert_eq!(
            lookup_receipt_current(&st, &old, CLIENT_B, 9)
                .unwrap_err()
                .status_code(),
            409
        );
        assert_eq!(
            lookup_receipt(&w, CLIENT_B, 1).unwrap(),
            ReceiptStatus::Expired
        );
    }
    #[test]
    fn ledger_rollover_and_client_bounds_never_forget_highwater() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        let body = json!({"title":"one","expected_team_version":0});
        request(
            &mut st,
            &mut w,
            MutationRoute::GoalCreate,
            &body,
            CLIENT_A,
            1,
        )
        .unwrap();
        let team = w.team_config.clone();
        for i in 0..MAX_RECEIPTS {
            request(
                &mut st,
                &mut w,
                MutationRoute::TeamConfigure,
                &json!({"team":team,"expected_version":i}),
                CLIENT_B,
                i as u64 + 1,
            )
            .unwrap();
        }
        let mut w = load_workspace(&st).unwrap();
        assert_eq!(
            lookup_receipt(&w, CLIENT_A, 1).unwrap(),
            ReceiptStatus::Expired
        );
        assert_eq!(
            request(
                &mut st,
                &mut w,
                MutationRoute::GoalCreate,
                &body,
                CLIENT_A,
                1
            )
            .unwrap_err()
            .status_code(),
            409
        );
        for i in 0..(MAX_CLIENTS - 2) {
            w.request_ledger.append(PersistedReceipt {
                client_id: format!("{i:032x}"),
                request_seq: 1,
                route: MutationRoute::TeamConfigure,
                request_sha256: "0".repeat(64),
                created_goal_id: None,
            });
        }
        let body = json!({"title":"next","expected_team_version":MAX_RECEIPTS});
        assert_eq!(
            request(
                &mut st,
                &mut w,
                MutationRoute::GoalCreate,
                &body,
                "1234567890abcdef1234567890abcdef",
                1
            )
            .unwrap_err()
            .status_code(),
            409
        );
        assert_eq!(
            request(
                &mut st,
                &mut w,
                MutationRoute::GoalCreate,
                &body,
                CLIENT_A,
                2
            )
            .unwrap()
            .created_goal_id,
            Some(2)
        );
        let w = load_workspace(&st).unwrap();
        assert_eq!(w.request_ledger.clients.len(), MAX_CLIENTS);
        assert_eq!(w.request_ledger.receipts.len(), MAX_RECEIPTS);
    }
    #[test]
    fn corrupt_ledger_rejected() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        request(
            &mut st,
            &mut w,
            MutationRoute::GoalCreate,
            &json!({"title":"one","expected_team_version":0}),
            CLIENT_A,
            1,
        )
        .unwrap();
        for case in 0..7 {
            let mut v = snap(&w);
            let l = &mut v["request_ledger"];
            match case {
                0 => l["clients"][0]["highest_seq"] = json!(2),
                1 => l["receipts"][0]["created_goal_id"] = json!(99),
                2 => l["receipts"][0]["request_sha256"] = json!("partial"),
                3 => l["receipts"][0]["route"] = json!("approval"),
                4 => l["receipts"][0]["client_id"] = json!(CLIENT_B),
                5 => l["receipts"] = json!([]),
                _ => {
                    let dup = l["clients"][0].clone();
                    l["clients"].as_array_mut().unwrap().push(dup);
                }
            }
            st.save(&v).unwrap();
            assert!(load_workspace(&st).is_err());
        }
    }
    #[test]
    fn execution_schema_does_not_accept_client_outputs_or_extra_fields() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        for payload in [
            json!({"action":"finish","goal_id":1,"command_id":1,"job_id":1,"attempt":1,"output":"forged"}),
            json!({"action":"start","goal_id":1,"command_id":1,"job_id":null}),
            json!({"action":"recover","goal_id":1,"command_id":1}),
        ] {
            assert_eq!(
                request(
                    &mut st,
                    &mut w,
                    MutationRoute::ExecutionCommand,
                    &payload,
                    CLIENT_A,
                    1
                )
                .unwrap_err()
                .status_code(),
                400
            );
        }
    }
    #[test]
    fn business_conflict_is_definite_but_identity_and_storage_uncertainty_are_not() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        for (seq, title) in [(1, "A"), (2, "B")] {
            request(
                &mut st,
                &mut w,
                MutationRoute::GoalCreate,
                &json!({"title":title,"mode":"all","expected_team_version":0}),
                CLIENT_A,
                seq,
            )
            .unwrap();
        }
        for (seq, action, cmd) in [(3, "start", 1), (4, "claim", 2)] {
            request(
                &mut st,
                &mut w,
                MutationRoute::ExecutionCommand,
                &json!({"goal_id":1,"action":action,"command_id":cmd}),
                CLIENT_A,
                seq,
            )
            .unwrap();
        }
        let before = snap(&w);
        let revision = st.load_versioned::<Workspace>().unwrap().revision;
        let err = request(
            &mut st,
            &mut w,
            MutationRoute::DemoRun,
            &json!({"goal_id":2}),
            CLIENT_A,
            5,
        )
        .unwrap_err();
        assert_eq!(err.status_code(), 409);
        assert!(err.is_definitive_rejection());
        assert_eq!(
            lookup_receipt_current(&st, &w, CLIENT_A, 5).unwrap(),
            ReceiptStatus::Unknown
        );
        assert_eq!(snap(&w), before);
        assert_eq!(st.load_versioned::<Workspace>().unwrap().revision, revision);
        let running = w.goals[0]
            .jobs
            .iter()
            .find(|j| j.state == Phase::Running)
            .unwrap()
            .id;
        request(
            &mut st,
            &mut w,
            MutationRoute::ExecutionCommand,
            &json!({"goal_id":1,"action":"stop","command_id":3,"job_id":running}),
            CLIENT_A,
            6,
        )
        .unwrap();
        request(
            &mut st,
            &mut w,
            MutationRoute::DemoRun,
            &json!({"goal_id":2}),
            CLIENT_A,
            7,
        )
        .unwrap();
        assert_eq!(w.goals[1].status, "done");
        let conflict = request(
            &mut st,
            &mut w,
            MutationRoute::DemoRun,
            &json!({"goal_id":1}),
            CLIENT_A,
            7,
        )
        .unwrap_err();
        assert_eq!(conflict.status_code(), 409);
        assert!(!conflict.is_definitive_rejection());
        let stale = ServiceError::from_store(StoreError::StaleSnapshot);
        assert_eq!(stale.status_code(), 409);
        assert!(!stale.is_definitive_rejection());
        let unknown =
            ServiceError::from_store(StoreError::Io(std::io::Error::other("private I/O failure")));
        assert_eq!(unknown.status_code(), 503);
        assert!(!unknown.is_definitive_rejection());
        assert!(!unknown.message().contains("private"));
    }
    #[test]
    fn duplicate_json_keys_rejected_before_replaying_or_writing() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        request(
            &mut st,
            &mut w,
            MutationRoute::GoalCreate,
            &json!({"title":"one","expected_team_version":0}),
            CLIENT_A,
            1,
        )
        .unwrap();
        let body = br#"{"title":"wrong","title":"one","expected_team_version":0}"#;
        assert_eq!(
            apply_json_idempotent(
                &mut st,
                &mut w,
                MutationRoute::GoalCreate,
                body,
                42,
                CLIENT_A,
                1
            )
            .unwrap_err()
            .status_code(),
            409
        );
        assert_eq!(
            apply_json_idempotent(
                &mut st,
                &mut w,
                MutationRoute::GoalCreate,
                body,
                42,
                CLIENT_A,
                2
            )
            .unwrap_err()
            .status_code(),
            400
        );
        request(
            &mut st,
            &mut w,
            MutationRoute::MilestoneEdit,
            &json!({"action":"upsert","expected_version":0,"item":{"name":"one"}}),
            CLIENT_A,
            2,
        )
        .unwrap();
        let body =
            br#"{"action":"upsert","expected_version":0,"item":{"name":"wrong","name":"one"}}"#;
        let before = st.load_versioned::<Workspace>().unwrap().revision;
        assert_eq!(
            apply_json_idempotent(
                &mut st,
                &mut w,
                MutationRoute::MilestoneEdit,
                body,
                42,
                CLIENT_A,
                2
            )
            .unwrap_err()
            .status_code(),
            409
        );
        assert_eq!(
            apply_json_idempotent(
                &mut st,
                &mut w,
                MutationRoute::MilestoneEdit,
                body,
                42,
                CLIENT_A,
                3
            )
            .unwrap_err()
            .status_code(),
            400
        );
        assert_eq!(st.load_versioned::<Workspace>().unwrap().revision, before);
        assert_eq!(w.goals.len(), 1);
    }
    #[test]
    fn oversized_replay_cannot_disprove_a_prior_commit() {
        let mut store = Store::memory().unwrap();
        let mut w = Workspace::default();
        let exact = br#"{"title":"one","expected_team_version":0}"#;
        let created = apply_json_idempotent(
            &mut store,
            &mut w,
            MutationRoute::GoalCreate,
            exact,
            42,
            CLIENT_A,
            1,
        )
        .unwrap();
        let revision = store.load_versioned::<Workspace>().unwrap().revision;
        let mut oversized = exact.to_vec();
        oversized.resize(MAX_BODY + 1, b' ');
        let error = apply_json_idempotent(
            &mut store,
            &mut w,
            MutationRoute::GoalCreate,
            &oversized,
            42,
            CLIENT_A,
            1,
        )
        .unwrap_err();
        assert_eq!(error, ServiceError::BodyTooLargeUnknown);
        assert_eq!(error.status_code(), 413);
        assert!(!error.is_definitive_rejection());
        assert!(
            matches!(lookup_receipt_current(&store,&w,CLIENT_A,1).unwrap(),ReceiptStatus::Applied{receipt,..} if receipt.created_goal_id==created.created_goal_id)
        );
        let new_id = apply_json_idempotent(
            &mut store,
            &mut w,
            MutationRoute::GoalCreate,
            &oversized,
            42,
            CLIENT_A,
            2,
        )
        .unwrap_err();
        assert_eq!(new_id, ServiceError::BodyTooLarge);
        assert!(new_id.is_definitive_rejection());
        assert_eq!(
            store.load_versioned::<Workspace>().unwrap().revision,
            revision
        );
        assert_eq!(w.goals.len(), 1);
    }

    #[test]
    fn fixed_route_allowlist_and_per_route_limit() {
        for (path, expected) in [
            ("/api/goals", MutationRoute::GoalCreate),
            ("/api/demo/run", MutationRoute::DemoRun),
            ("/api/approvals", MutationRoute::Approval),
            ("/api/team", MutationRoute::TeamConfigure),
            ("/api/milestones", MutationRoute::MilestoneEdit),
            ("/api/execution", MutationRoute::ExecutionCommand),
        ] {
            assert_eq!(MutationRoute::from_path(path), Some(expected));
        }
        for path in [
            "/api/state",
            "/api/team/",
            "/api/team?x=1",
            "/api/exec",
            "/api/%74eam",
            "/api/../api/goals",
        ] {
            assert_eq!(MutationRoute::from_path(path), None);
        }
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        for route in [
            MutationRoute::GoalCreate,
            MutationRoute::DemoRun,
            MutationRoute::Approval,
            MutationRoute::TeamConfigure,
            MutationRoute::MilestoneEdit,
            MutationRoute::ExecutionCommand,
        ] {
            let cap = route.max_body();
            assert_eq!(
                cap,
                if route == MutationRoute::TeamConfigure {
                    1536 * 1024
                } else {
                    32 * 1024
                }
            );
            let payload = vec![b' '; cap + 1];
            let before = snap(&w);
            assert_eq!(
                apply_json(&mut st, &mut w, route, &payload, 0),
                Err(ServiceError::BodyTooLarge)
            );
            assert_eq!(snap(&w), before);
        }
        // At the cap, malformed JSON is still a 400, not a size violation.
        let payload = vec![b' '; MAX_BODY];
        assert_eq!(
            apply_json(&mut st, &mut w, MutationRoute::GoalCreate, &payload, 0)
                .unwrap_err()
                .status_code(),
            400
        );
    }

    #[test]
    fn goal_approval_and_persistence_parity() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        apply(
            &mut st,
            &mut w,
            MutationRoute::GoalCreate,
            json!({"title":"旧目标"}),
        )
        .unwrap();
        assert_eq!(w.goals[0].jobs.len(), 5);
        assert!(w.goals[0].dispatch_mode.is_none());
        apply(
            &mut st,
            &mut w,
            MutationRoute::GoalCreate,
            json!({"title":"负责人任务","mode":"leader"}),
        )
        .unwrap();
        assert_eq!(w.goals[1].jobs.len(), 1);
        apply(
            &mut st,
            &mut w,
            MutationRoute::DemoRun,
            json!({"goal_id":2}),
        )
        .unwrap();
        assert!(w.goals[1].jobs.iter().all(|j| j.state == Phase::Done));
        assert_eq!(w.approvals[0].goal_id, 2);
        apply(
            &mut st,
            &mut w,
            MutationRoute::Approval,
            json!({"id":2,"decision":"approve"}),
        )
        .unwrap();
        assert_eq!(w.approvals[0].status, "approved");
        assert_eq!(snap(&load_workspace(&st).unwrap()), snap(&w));
        let before = snap(&w);
        assert_eq!(
            apply(
                &mut st,
                &mut w,
                MutationRoute::Approval,
                json!({"id":2,"decision":"deny"})
            )
            .unwrap_err()
            .status_code(),
            400
        );
        assert_eq!(snap(&w), before);
    }

    #[test]
    fn typed_invalid_requests_rollback_and_do_not_echo_input() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        for (route, v) in [
            (
                MutationRoute::GoalCreate,
                json!({"title":"example","group":"x"}),
            ),
            (
                MutationRoute::GoalCreate,
                json!({"title":"example","unknown":"SECRET EXCERPT"}),
            ),
            (
                MutationRoute::GoalCreate,
                json!({"title":"example","mode":"bad"}),
            ),
            (MutationRoute::DemoRun, json!({"goal_id":-1})),
            (
                MutationRoute::Approval,
                json!({"id":1,"decision":"arbitrary command"}),
            ),
            (MutationRoute::TeamConfigure, json!({"team":null})),
            (
                MutationRoute::MilestoneEdit,
                json!({"action":"import","expected_version":0}),
            ),
        ] {
            let before = snap(&w);
            let err = apply(&mut st, &mut w, route, v).unwrap_err();
            assert_eq!(err.status_code(), 400);
            assert!(!err.message().contains("SECRET EXCERPT"));
            assert_eq!(snap(&w), before);
        }
    }

    #[test]
    fn optional_team_version_and_milestone_conflicts() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        let new_team = w.team_config.clone().unwrap();
        apply(
            &mut st,
            &mut w,
            MutationRoute::TeamConfigure,
            json!({"team":new_team,"expected_version":0}),
        )
        .unwrap();
        assert_eq!(w.team_version, 1);
        let before = snap(&w);
        let conflict = apply(
            &mut st,
            &mut w,
            MutationRoute::TeamConfigure,
            json!({"team":new_team,"expected_version":0}),
        )
        .unwrap_err();
        assert_eq!(conflict.status_code(), 409);
        assert_eq!(snap(&w), before);
        apply(
            &mut st,
            &mut w,
            MutationRoute::TeamConfigure,
            json!({"team":new_team}),
        )
        .unwrap();
        assert_eq!(w.team_version, 2);
        apply(
            &mut st,
            &mut w,
            MutationRoute::MilestoneEdit,
            json!({"action":"upsert","expected_version":0,"item":{"name":"检查"}}),
        )
        .unwrap();
        assert_eq!(w.schedule.history.last().unwrap().at_ms, 42);
        let old = snap(&w);
        let err = apply(
            &mut st,
            &mut w,
            MutationRoute::MilestoneEdit,
            json!({"action":"remove","expected_version":0,"id":1}),
        )
        .unwrap_err();
        assert_eq!(err.status_code(), 409);
        for item in [
            json!({"name":"伪造","sourceJob":1}),
            json!({"name":"伪造","sourceRow":1}),
            json!({"name":"伪造","recheck":true}),
        ] {
            let err = apply(
                &mut st,
                &mut w,
                MutationRoute::MilestoneEdit,
                json!({"action":"upsert","expected_version":1,"item":item}),
            )
            .unwrap_err();
            assert_eq!(err.status_code(), 400);
        }
        assert_eq!(snap(&w), old);
        assert_eq!(snap(&load_workspace(&st).unwrap()), old);
    }
    #[test]
    fn invalid_clock_is_rejected_before_mutation() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        let before = snap(&w);
        let body = serde_json::to_vec(
            &json!({"action":"upsert","expected_version":0,"item":{"name":"检查"}}),
        )
        .unwrap();
        assert_eq!(
            apply_json(&mut st, &mut w, MutationRoute::MilestoneEdit, &body, -1)
                .unwrap_err()
                .status_code(),
            400
        );
        assert_eq!(snap(&w), before);
    }
}
