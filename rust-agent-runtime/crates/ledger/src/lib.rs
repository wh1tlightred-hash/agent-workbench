//! Synthetic-only durable external-Agent attempt ledger. No process, shell,
//! network, credentials or actual Agent. Production MUST add OS ownership
//! and supervised process/revocation gates; SQLite CAS protects saved state,
//! not precisely-once external effects.
#![forbid(unsafe_code)]
use awb_agent_contract::{
    AttemptScope, ConnectorDescriptor, ConnectorMode, DispatchIdentity, EventGate, FailureReason,
    LaunchSpec, Outcome, ProcessObservation, ReviewCatalog, RunReport, UnknownReason, WireEnvelope,
    sha256,
};
use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::Path,
};
mod store;
use store::Store;
const MAX_RUNS: usize = 512;
const MAX_GRANTS: usize = 64;
const MAX_CLIENTS: usize = 256;
const MAX_RECEIPTS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Invalid,
    ForeignStore,
    CorruptStore,
    Storage,
    StaleRevision,
    AlreadyExists,
    Missing,
    Scope,
    Authorization,
    DuplicateAttempt,
    Capacity,
    InvalidTransition,
    ConflictingRequest,
    ExpiredRequest,
    Limit,
    StaleWorker,
    Protocol,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "durable ledger: {self:?}")
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;
fn hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        && s.bytes().any(|b| b.is_ascii_alphanumeric())
}
fn hash<T: Serialize>(v: &T) -> Result<String> {
    serde_json::to_vec(v)
        .map(|b| sha256(&b))
        .map_err(|_| Error::Invalid)
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub per_project: u16,
    pub global: u16,
}
impl Limits {
    fn validate(self) -> Result<()> {
        if self.per_project == 0
            || self.global == 0
            || self.per_project > self.global
            || self.global > 64
        {
            Err(Error::Invalid)
        } else {
            Ok(())
        }
    }
}
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteKey {
    pub connector_id: String,
    pub version: String,
    pub profile: String,
}
impl RouteKey {
    fn from_connector(c: &ConnectorDescriptor) -> Self {
        Self {
            connector_id: c.id.clone(),
            version: c.version.clone(),
            profile: c.profile.clone(),
        }
    }
    fn valid(&self) -> bool {
        id(&self.connector_id) && id(&self.version) && id(&self.profile)
    }
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteGrant {
    route: RouteKey,
    descriptor_sha256: String,
    generation: u64,
    enabled: bool,
}
impl RouteGrant {
    pub fn fake(connector: &ConnectorDescriptor, generation: u64) -> Result<Self> {
        if connector.capabilities.mode != ConnectorMode::Fake {
            return Err(Error::Authorization);
        }
        Self::synthetic(connector, generation)
    }
    /// Trusted local fixture routes only. ExternalDisabled is never activated.
    /// SyntheticProcess means the supervisor's bundled synthetic child, not DSH.
    pub fn synthetic(connector: &ConnectorDescriptor, generation: u64) -> Result<Self> {
        connector.validate().map_err(|_| Error::Authorization)?;
        if !matches!(
            connector.capabilities.mode,
            ConnectorMode::Fake | ConnectorMode::SyntheticProcess
        ) || generation == 0
        {
            return Err(Error::Authorization);
        }
        Ok(Self {
            route: RouteKey::from_connector(connector),
            descriptor_sha256: hash(connector)?,
            generation,
            enabled: true,
        })
    }
    pub fn route(&self) -> &RouteKey {
        &self.route
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    fn valid(&self) -> bool {
        self.route.valid() && hex(&self.descriptor_sha256, 64) && self.generation > 0
    }
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    identity: DispatchIdentity,
    launch_sha256: String,
    route: RouteKey,
    descriptor_sha256: String,
    grant_generation: u64,
}
impl Binding {
    fn from_spec(spec: &LaunchSpec, generation: u64) -> Result<Self> {
        let envelope = spec.envelope();
        envelope.validate().map_err(|_| Error::Authorization)?;
        if !matches!(
            envelope.connector.capabilities.mode,
            ConnectorMode::Fake | ConnectorMode::SyntheticProcess
        ) || generation == 0
        {
            return Err(Error::Authorization);
        }
        Ok(Self {
            identity: envelope.identity.clone(),
            launch_sha256: envelope.launch_sha256.clone(),
            route: RouteKey::from_connector(&envelope.connector),
            descriptor_sha256: hash(&envelope.connector)?,
            grant_generation: generation,
        })
    }
    fn valid(&self, workspace: &str) -> bool {
        self.identity.validate().is_ok()
            && self.identity.workspace_epoch == workspace
            && hex(&self.launch_sha256, 64)
            && self.route.valid()
            && hex(&self.descriptor_sha256, 64)
            && self.grant_generation > 0
    }
}
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskKey {
    project: String,
    goal: String,
    run: String,
    job: u32,
}
impl TaskKey {
    fn from_identity(d: &DispatchIdentity) -> Self {
        Self::from_scope(&d.scope())
    }
    fn from_scope(s: &AttemptScope) -> Self {
        Self {
            project: s.project_id.clone(),
            goal: s.goal_id.clone(),
            run: s.run_id.clone(),
            job: s.job_id,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Terminal {
    CancelledBeforeLaunch,
    Completed,
    Failed { reason: FailureReason },
    Stopped,
    AbandonedUnknown { reason: UnknownReason },
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
pub enum Phase {
    Reserved,
    LaunchCommitted,
    Running,
    Stopping,
    Terminal { outcome: Terminal },
    Unknown { reason: UnknownReason },
}
impl Phase {
    fn holds_slot(self) -> bool {
        !matches!(self, Self::Terminal { .. })
    }
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunRecord {
    binding: Binding,
    owner_epoch: u64,
    phase: Phase,
    launch_committed: bool,
    // Legacy alpha.6 name implied a spawn observation, but only a pre-spawn
    // ledger state transition was committed. Accept old serialized rows.
    #[serde(alias = "running_observed")]
    running_state_committed: bool,
    event_sha256: Option<String>,
}
impl fmt::Debug for RunRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunRecord")
            .field("phase", &self.phase)
            .finish_non_exhaustive()
    }
}
impl RunRecord {
    pub fn identity(&self) -> &DispatchIdentity {
        &self.binding.identity
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn event_sha256(&self) -> Option<&str> {
        self.event_sha256.as_deref()
    }
    pub fn launch_committed(&self) -> bool {
        self.launch_committed
    }
    /// The pre-spawn Running state was durably committed; NOT evidence of
    /// child creation, natural exit, or any external effect.
    pub fn running_state_committed(&self) -> bool {
        self.running_state_committed
    }
    fn valid(&self, workspace: &str, owner: u64) -> bool {
        if !self.binding.valid(workspace)
            || self.owner_epoch == 0
            || self.owner_epoch > owner
            || self.running_state_committed && !self.launch_committed
            || self.event_sha256.as_ref().is_some_and(|s| !hex(s, 64))
        {
            return false;
        }
        match self.phase {
            Phase::Reserved => {
                !self.launch_committed
                    && !self.running_state_committed
                    && self.event_sha256.is_none()
                    && self.owner_epoch == owner
            }
            Phase::LaunchCommitted => {
                self.launch_committed
                    && !self.running_state_committed
                    && self.event_sha256.is_none()
                    && self.owner_epoch == owner
            }
            Phase::Running => {
                self.launch_committed
                    && self.running_state_committed
                    && self.event_sha256.is_none()
                    && self.owner_epoch == owner
            }
            Phase::Stopping => {
                self.launch_committed && self.event_sha256.is_none() && self.owner_epoch == owner
            }
            Phase::Unknown { .. } => self.launch_committed && self.event_sha256.is_none(),
            Phase::Terminal {
                outcome: Terminal::CancelledBeforeLaunch,
            } => {
                !self.launch_committed
                    && !self.running_state_committed
                    && self.event_sha256.is_none()
            }
            Phase::Terminal {
                outcome: Terminal::AbandonedUnknown { .. },
            } => self.launch_committed && self.event_sha256.is_none(),
            Phase::Terminal {
                outcome: Terminal::Completed | Terminal::Failed { .. } | Terminal::Stopped,
            } => {
                self.launch_committed && self.running_state_committed && self.event_sha256.is_some()
            }
        }
    }
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestKey {
    client: String,
    seq: u64,
}
impl RequestKey {
    pub fn new(client: &str, seq: u64) -> Result<Self> {
        if !hex(client, 32) || seq == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            client: client.into(),
            seq,
        })
    }
    fn valid(&self) -> bool {
        hex(&self.client, 32) && self.seq != 0
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Reserve,
    Activate,
    Stop,
    Reconcile,
    Revoke,
    MarkUnknown,
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredReceipt {
    key: RequestKey,
    action: Action,
    digest: String,
    dispatch_id: Option<String>,
    phase: Option<Phase>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Receipt {
    pub client_id: String,
    pub request_seq: u64,
    pub replayed: bool,
    pub dispatch_id: Option<String>,
    pub phase: Option<Phase>,
}
impl StoredReceipt {
    fn view(&self, replayed: bool) -> Receipt {
        Receipt {
            client_id: self.key.client.clone(),
            request_seq: self.key.seq,
            replayed,
            dispatch_id: self.dispatch_id.clone(),
            phase: self.phase,
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "status", content = "receipt", rename_all = "snake_case")]
pub enum ReceiptStatus {
    Unknown,
    Expired,
    Applied(Receipt),
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientHighWater {
    client: String,
    highest: u64,
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    workspace: String,
    limits: Limits,
    owner_epoch: u64,
    grants: Vec<RouteGrant>,
    runs: Vec<RunRecord>,
    // No run or high-water eviction; capacity exhaustion is explicit.
    clients: Vec<ClientHighWater>,
    receipts: Vec<StoredReceipt>,
}
enum Lookup<'a> {
    Unknown,
    Expired,
    Found(&'a StoredReceipt),
}
impl Snapshot {
    fn client_index(&self, client: &str) -> std::result::Result<usize, usize> {
        self.clients
            .binary_search_by(|c| c.client.as_str().cmp(client))
    }
    fn highwater(&self, client: &str) -> Option<u64> {
        self.client_index(client)
            .ok()
            .map(|i| self.clients[i].highest)
    }
    fn lookup(&self, key: &RequestKey) -> Lookup<'_> {
        match self.highwater(&key.client) {
            None => Lookup::Unknown,
            Some(high) if key.seq > high => Lookup::Unknown,
            Some(_) => self
                .receipts
                .iter()
                .find(|r| r.key == *key)
                .map_or(Lookup::Expired, Lookup::Found),
        }
    }
    fn run(&self, dispatch: &str) -> Result<&RunRecord> {
        self.runs
            .iter()
            .find(|r| r.identity().dispatch_id == dispatch)
            .ok_or(Error::Missing)
    }
    fn run_mut(&mut self, dispatch: &str) -> Result<&mut RunRecord> {
        self.runs
            .iter_mut()
            .find(|r| r.identity().dispatch_id == dispatch)
            .ok_or(Error::Missing)
    }
    fn grant_live(&self, b: &Binding) -> bool {
        self.grants.iter().any(|g| {
            g.enabled
                && g.route == b.route
                && g.descriptor_sha256 == b.descriptor_sha256
                && g.generation == b.grant_generation
        })
    }
    fn active(&self, project: Option<&str>) -> usize {
        self.runs
            .iter()
            .filter(|r| {
                r.phase.holds_slot() && project.is_none_or(|p| r.identity().project_id == p)
            })
            .count()
    }
    fn remember(&mut self, r: StoredReceipt) -> Result<Receipt> {
        if self.client_index(&r.key.client).is_err() && self.clients.len() >= MAX_CLIENTS {
            return Err(Error::Limit);
        }
        if !matches!(self.lookup(&r.key), Lookup::Unknown) {
            return Err(Error::ConflictingRequest);
        }
        match self.client_index(&r.key.client) {
            Ok(i) => self.clients[i].highest = r.key.seq,
            Err(i) => self.clients.insert(
                i,
                ClientHighWater {
                    client: r.key.client.clone(),
                    highest: r.key.seq,
                },
            ),
        }
        if self.receipts.len() == MAX_RECEIPTS {
            self.receipts.remove(0);
        }
        let receipt = r.view(false);
        self.receipts.push(r);
        Ok(receipt)
    }
    fn validate(&self) -> Result<()> {
        self.limits.validate().map_err(|_| Error::CorruptStore)?;
        if !hex(&self.workspace, 32)
            || self.owner_epoch == 0
            || self.grants.is_empty()
            || self.grants.len() > MAX_GRANTS
            || self.runs.len() > MAX_RUNS
            || self.clients.len() > MAX_CLIENTS
            || self.receipts.len() > MAX_RECEIPTS
            || self.clients.is_empty() != self.receipts.is_empty()
            || self
                .clients
                .iter()
                .any(|c| !hex(&c.client, 32) || c.highest == 0)
            || self.clients.windows(2).any(|c| c[0].client >= c[1].client)
        {
            return Err(Error::CorruptStore);
        }
        let mut grants = BTreeSet::new();
        for g in &self.grants {
            if !g.valid() || !grants.insert(g.route.clone()) {
                return Err(Error::CorruptStore);
            }
        }
        let mut ids = BTreeSet::new();
        let mut tasks: BTreeMap<TaskKey, (u32, bool)> = BTreeMap::new();
        let mut projects = BTreeMap::<String, usize>::new();
        for r in &self.runs {
            let d = r.identity();
            if !r.valid(&self.workspace, self.owner_epoch)
                || !ids.insert(d.dispatch_id.clone())
                || !self.grants.iter().any(|g| {
                    g.route == r.binding.route
                        && g.descriptor_sha256 == r.binding.descriptor_sha256
                        && g.generation >= r.binding.grant_generation
                })
            {
                return Err(Error::CorruptStore);
            }
            let k = TaskKey::from_identity(d);
            if let Some((prev, active)) = tasks.insert(k, (d.attempt, r.phase.holds_slot())) {
                if prev >= d.attempt || active {
                    return Err(Error::CorruptStore);
                }
            }
            if matches!(
                r.phase,
                Phase::Reserved | Phase::LaunchCommitted | Phase::Running
            ) && !self.grant_live(&r.binding)
            {
                return Err(Error::CorruptStore);
            }
            if r.phase.holds_slot() {
                *projects.entry(d.project_id.clone()).or_default() += 1;
            }
        }
        if self.active(None) > self.limits.global as usize
            || projects
                .values()
                .any(|n| *n > self.limits.per_project as usize)
        {
            return Err(Error::CorruptStore);
        }
        let mut seen = BTreeMap::<String, u64>::new();
        // Receipts retain a globally ordered tail, never an arbitrary subset.
        // Each lifecycle action can occur once per dispatch; before rollover
        // the complete reserve/activation prefix must also be present.
        let mut dispatch_history = BTreeMap::<&str, u8>::new();
        for r in &self.receipts {
            if !r.key.valid()
                || !hex(&r.digest, 64)
                || self.highwater(&r.key.client).is_none_or(|n| n < r.key.seq)
                || seen
                    .insert(r.key.client.clone(), r.key.seq)
                    .is_some_and(|n| n >= r.key.seq)
            {
                return Err(Error::CorruptStore);
            }
            if r.action == Action::Revoke {
                if r.dispatch_id.is_some()
                    || r.phase.is_some()
                    || !self.grants.iter().any(|g| {
                        !g.enabled
                            && g.generation > 1
                            && hash(&(&g.route, g.generation - 1)).is_ok_and(|d| d == r.digest)
                    })
                {
                    return Err(Error::CorruptStore);
                }
                continue;
            }
            let dispatch = r.dispatch_id.as_deref().ok_or(Error::CorruptStore)?;
            let run = self.run(dispatch).map_err(|_| Error::CorruptStore)?;
            let action_bit = match r.action {
                Action::Reserve => 1,
                Action::Activate => 2,
                Action::Stop => 4,
                Action::MarkUnknown => 8,
                Action::Reconcile => 16,
                Action::Revoke => unreachable!("revoke handled above"),
            };
            let history = dispatch_history.entry(dispatch).or_default();
            if *history >= action_bit {
                return Err(Error::CorruptStore);
            }
            *history |= action_bit;
            // A receipt states the phase when committed, but must also be
            // a possible predecessor of the retained current run. Merely
            // matching the action/hash is insufficient (e.g. a forged
            // Activate receipt on a still-Reserved lease).
            let phase_matches = match (r.action, r.phase) {
                (Action::Reserve, Some(Phase::Reserved)) => true,
                (Action::Activate, Some(Phase::LaunchCommitted)) => run.launch_committed,
                (
                    Action::Stop,
                    Some(Phase::Terminal {
                        outcome: Terminal::CancelledBeforeLaunch,
                    }),
                ) => {
                    run.phase
                        == Phase::Terminal {
                            outcome: Terminal::CancelledBeforeLaunch,
                        }
                }
                (Action::Stop, Some(Phase::Stopping)) => matches!(
                    run.phase,
                    Phase::Stopping
                        | Phase::Unknown { .. }
                        | Phase::Terminal {
                            outcome: Terminal::Stopped | Terminal::AbandonedUnknown { .. }
                        }
                ),
                (
                    Action::Reconcile,
                    Some(
                        phase @ Phase::Terminal {
                            outcome: Terminal::AbandonedUnknown { .. },
                        },
                    ),
                ) => run.phase == phase,
                (
                    Action::MarkUnknown,
                    Some(Phase::Unknown {
                        reason: UnknownReason::Interrupted,
                    }),
                ) => {
                    run.launch_committed
                        && !run.running_state_committed
                        && matches!(
                            run.phase,
                            Phase::Unknown {
                                reason: UnknownReason::Interrupted
                            } | Phase::Terminal {
                                outcome: Terminal::AbandonedUnknown {
                                    reason: UnknownReason::Interrupted
                                }
                            }
                        )
                }
                _ => false,
            };
            let expected = match r.action {
                Action::Reserve | Action::Activate => hash(&run.binding),
                Action::Stop | Action::MarkUnknown => hash(run.identity()),
                Action::Reconcile => hash(&(run.identity(), true)),
                Action::Revoke => unreachable!("revoke handled above"),
            }
            .map_err(|_| Error::CorruptStore)?;
            if !phase_matches || r.digest != expected {
                return Err(Error::CorruptStore);
            }
        }
        if self.receipts.len() < MAX_RECEIPTS
            && self.runs.iter().any(|run| {
                let actions = dispatch_history
                    .get(run.identity().dispatch_id.as_str())
                    .copied()
                    .unwrap_or(0);
                actions & 1 == 0 || (actions & 2 != 0) != run.launch_committed
            })
        {
            return Err(Error::CorruptStore);
        }
        if (self.receipts.len() < MAX_RECEIPTS && seen.len() != self.clients.len())
            || seen.iter().any(|(k, v)| self.highwater(k) != Some(*v))
        {
            return Err(Error::CorruptStore);
        }
        Ok(())
    }
}

/// Reserved lease returned only after its snapshot and request receipt commit.
/// Never serializable or cloneable; the contract's reviewed LaunchSpec is
/// retained in memory and is not recovered/reconstructed from the database.
pub struct PreparedLaunch {
    binding: Binding,
    epoch: u64,
    spec: Option<LaunchSpec>,
}
pub struct Reservation {
    pub receipt: Receipt,
    pub prepared: Option<PreparedLaunch>,
}
/// New activation yields exactly one non-clone permit; a replay yields none.
pub struct LaunchPermit {
    binding: Binding,
    epoch: u64,
    envelope: WireEnvelope,
    gate: EventGate,
}
pub struct Activation {
    pub receipt: Receipt,
    pub permit: Option<LaunchPermit>,
}
/// Only synthetic events; real supervised processes are not part of this crate.
pub struct SyntheticWorker {
    binding: Binding,
    epoch: u64,
    envelope: WireEnvelope,
    gate: EventGate,
    event_hash: Context,
}
impl SyntheticWorker {
    pub fn identity(&self) -> &DispatchIdentity {
        &self.binding.identity
    }
    /// Exact admitted envelope for the trusted bundled synthetic child.
    /// It exists only in RAM and never changes after review.
    pub fn envelope(&self) -> &WireEnvelope {
        &self.envelope
    }
    pub fn push_line(&mut self, line: &[u8]) -> Result<()> {
        self.gate.push_line(line).map_err(|_| Error::Protocol)?;
        self.event_hash.update(&(line.len() as u64).to_be_bytes());
        self.event_hash.update(line);
        Ok(())
    }
}
pub struct Settlement {
    pub phase: Phase,
    pub report: Option<RunReport>,
}

/// Checked read-only status projection. The host must hold its owner lock;
/// a noncooperative writer still fences this read rather than presenting stale state.
#[derive(Serialize)]
pub struct LedgerView<'a> {
    pub workspace: &'a str,
    pub revision: i64,
    pub owner_epoch: u64,
    pub limits: Limits,
    pub active_slots: usize,
    pub dispatch_commits: usize,
    pub runs: &'a [RunRecord],
}

pub struct Ledger {
    store: Store,
    s: Snapshot,
    revision: i64,
    fenced: bool,
}
impl Ledger {
    pub fn create(
        path: &Path,
        workspace: &str,
        limits: Limits,
        grants: Vec<RouteGrant>,
    ) -> Result<Self> {
        limits.validate()?;
        if !hex(workspace, 32)
            || grants.is_empty()
            || grants.iter().any(|g| !g.valid() || !g.enabled)
        {
            return Err(Error::Invalid);
        }
        let s = Snapshot {
            workspace: workspace.into(),
            limits,
            owner_epoch: 1,
            grants,
            runs: vec![],
            clients: Vec::new(),
            receipts: vec![],
        };
        s.validate()?;
        let mut store = Store::create(path)?;
        let revision = store.save(None, &s)?;
        Ok(Self {
            store,
            s,
            revision,
            fenced: false,
        })
    }
    /// Explicit startup recovery for a dedicated synthetic fixture. A real
    /// host must hold an OS owner lock before invoking such a recovery.
    pub fn recover(path: &Path, workspace: &str) -> Result<Self> {
        let mut store = Store::open(path)?;
        let (revision, s) = store.load()?;
        if s.workspace != workspace {
            return Err(Error::Scope);
        }
        let s = s.recovered()?;
        let revision = store.save(Some(revision), &s)?;
        Ok(Self {
            store,
            s,
            revision,
            fenced: false,
        })
    }
    pub fn status(&self) -> Result<LedgerView<'_>> {
        self.current()?;
        Ok(LedgerView {
            workspace: &self.s.workspace,
            revision: self.revision,
            owner_epoch: self.s.owner_epoch,
            limits: self.s.limits,
            active_slots: self.active_slots(None),
            dispatch_commits: self.dispatch_commits(),
            runs: &self.s.runs,
        })
    }
    pub fn revision(&self) -> i64 {
        self.revision
    }
    pub fn runs(&self) -> &[RunRecord] {
        &self.s.runs
    }
    pub fn active_slots(&self, project: Option<&str>) -> usize {
        self.s.active(project)
    }
    pub fn dispatch_commits(&self) -> usize {
        self.s.runs.iter().filter(|r| r.launch_committed).count()
    }
    fn current(&self) -> Result<()> {
        if self.fenced {
            return Err(Error::StaleRevision);
        }
        self.store.check(self.revision)
    }
    fn commit(&mut self, next: Snapshot) -> Result<()> {
        match self.store.save(Some(self.revision), &next) {
            Ok(rev) => {
                self.revision = rev;
                self.s = next;
                Ok(())
            }
            Err(e) => {
                if matches!(e, Error::StaleRevision | Error::Storage) {
                    self.fenced = true;
                }
                Err(e)
            }
        }
    }
    pub fn receipt(&self, key: &RequestKey) -> Result<ReceiptStatus> {
        if !key.valid() {
            return Err(Error::Invalid);
        }
        self.current()?;
        Ok(match self.s.lookup(key) {
            Lookup::Unknown => ReceiptStatus::Unknown,
            Lookup::Expired => ReceiptStatus::Expired,
            Lookup::Found(r) => ReceiptStatus::Applied(r.view(true)),
        })
    }
    fn replay(&self, key: &RequestKey, action: Action, digest: &str) -> Result<Option<Receipt>> {
        if !key.valid() {
            return Err(Error::Invalid);
        }
        self.current()?;
        match self.s.lookup(key) {
            Lookup::Unknown => {
                if self.s.client_index(&key.client).is_err() && self.s.clients.len() >= MAX_CLIENTS
                {
                    return Err(Error::Limit);
                }
                Ok(None)
            }
            Lookup::Expired => Err(Error::ExpiredRequest),
            Lookup::Found(r) if r.action == action && r.digest == digest => Ok(Some(r.view(true))),
            Lookup::Found(_) => Err(Error::ConflictingRequest),
        }
    }
    fn record(
        next: &mut Snapshot,
        key: RequestKey,
        action: Action,
        digest: String,
        dispatch: Option<String>,
        phase: Option<Phase>,
    ) -> Result<Receipt> {
        next.remember(StoredReceipt {
            key,
            action,
            digest,
            dispatch_id: dispatch,
            phase,
        })
    }
    /// Non-mutating admission preflight for the owning serial coordinator.
    /// Check scope, per-task attempt policy and capacity before consuming a
    /// reviewed one-shot approval. Not a reservation or authorization: the
    /// actual reserve independently rechecks these predicates, exact grant,
    /// request identity, bound launch, and the durable snapshot CAS.
    pub fn check_reservation_available(&self, scope: &AttemptScope) -> Result<()> {
        self.current()?;
        self.reservation_scope_available(scope)
    }
    fn reservation_scope_available(&self, scope: &AttemptScope) -> Result<()> {
        if scope.validate().is_err() || scope.workspace_epoch != self.s.workspace {
            return Err(Error::Scope);
        }
        if self.s.runs.len() >= MAX_RUNS {
            return Err(Error::Limit);
        }
        let task = TaskKey::from_scope(scope);
        if self.s.runs.iter().any(|r| {
            TaskKey::from_identity(r.identity()) == task
                && (r.identity().attempt >= scope.attempt
                    || r.phase.holds_slot()
                    || r.phase
                        == (Phase::Terminal {
                            outcome: Terminal::Completed,
                        }))
        }) {
            return Err(Error::DuplicateAttempt);
        }
        if self.s.active(None) >= self.s.limits.global as usize
            || self.s.active(Some(&scope.project_id)) >= self.s.limits.per_project as usize
        {
            return Err(Error::Capacity);
        }
        Ok(())
    }
    pub fn reserve(
        &mut self,
        key: RequestKey,
        spec: LaunchSpec,
        generation: u64,
    ) -> Result<Reservation> {
        let binding = Binding::from_spec(&spec, generation)?;
        let digest = hash(&binding)?;
        if let Some(receipt) = self.replay(&key, Action::Reserve, &digest)? {
            return Ok(Reservation {
                receipt,
                prepared: None,
            });
        }
        let d = &binding.identity;
        if !binding.valid(&self.s.workspace) {
            return Err(Error::Scope);
        }
        if !self.s.grant_live(&binding) {
            return Err(Error::Authorization);
        }
        self.reservation_scope_available(&d.scope())?;
        if self
            .s
            .runs
            .iter()
            .any(|r| r.identity().dispatch_id == d.dispatch_id)
        {
            return Err(Error::DuplicateAttempt);
        }
        let epoch = self.s.owner_epoch;
        let mut next = self.s.clone();
        next.runs.push(RunRecord {
            binding: binding.clone(),
            owner_epoch: epoch,
            phase: Phase::Reserved,
            launch_committed: false,
            running_state_committed: false,
            event_sha256: None,
        });
        let receipt = Self::record(
            &mut next,
            key,
            Action::Reserve,
            digest,
            Some(d.dispatch_id.clone()),
            Some(Phase::Reserved),
        )?;
        self.commit(next)?;
        Ok(Reservation {
            receipt,
            prepared: Some(PreparedLaunch {
                binding,
                epoch,
                spec: Some(spec),
            }),
        })
    }
    pub fn activate(
        &mut self,
        key: RequestKey,
        prepared: &mut PreparedLaunch,
        catalog: &ReviewCatalog,
    ) -> Result<Activation> {
        let b = &prepared.binding;
        let digest = hash(b)?;
        if let Some(receipt) = self.replay(&key, Action::Activate, &digest)? {
            return Ok(Activation {
                receipt,
                permit: None,
            });
        }
        let r = self.s.run(&b.identity.dispatch_id)?;
        if prepared.epoch != self.s.owner_epoch
            || r.binding != *b
            || r.owner_epoch != prepared.epoch
            || r.phase != Phase::Reserved
        {
            return Err(Error::StaleWorker);
        }
        if !self.s.grant_live(b) {
            return Err(Error::Authorization);
        }
        let spec = prepared.spec.take().ok_or(Error::InvalidTransition)?;
        // Contract-only synthetic activation validates live catalog; no program runs.
        let (envelope, gate) = catalog
            .start_synthetic(spec, &b.identity.scope())
            .map_err(|_| Error::Authorization)?;
        if envelope.identity != b.identity || envelope.launch_sha256 != b.launch_sha256 {
            return Err(Error::Authorization);
        }
        let mut next = self.s.clone();
        let r = next.run_mut(&b.identity.dispatch_id)?;
        r.phase = Phase::LaunchCommitted;
        r.launch_committed = true;
        let receipt = Self::record(
            &mut next,
            key,
            Action::Activate,
            digest,
            Some(b.identity.dispatch_id.clone()),
            Some(Phase::LaunchCommitted),
        )?;
        self.commit(next)?;
        Ok(Activation {
            receipt,
            permit: Some(LaunchPermit {
                binding: b.clone(),
                epoch: prepared.epoch,
                envelope,
                gate,
            }),
        })
    }
    pub fn begin_synthetic(
        &mut self,
        permit: LaunchPermit,
        catalog: &ReviewCatalog,
    ) -> Result<SyntheticWorker> {
        self.current()?;
        let b = &permit.binding;
        let r = self.s.run(&b.identity.dispatch_id)?;
        if permit.epoch != self.s.owner_epoch
            || r.owner_epoch != permit.epoch
            || r.binding != *b
            || r.phase != Phase::LaunchCommitted
        {
            return Err(Error::StaleWorker);
        }
        if !self.s.grant_live(b)
            || catalog
                .revalidate_started(&permit.gate, &permit.envelope)
                .is_err()
        {
            return Err(Error::Authorization);
        }
        let mut next = self.s.clone();
        let r = next.run_mut(&b.identity.dispatch_id)?;
        r.phase = Phase::Running;
        r.running_state_committed = true;
        self.commit(next)?;
        Ok(SyntheticWorker {
            binding: permit.binding,
            epoch: permit.epoch,
            envelope: permit.envelope,
            gate: permit.gate,
            event_hash: Context::new(&SHA256),
        })
    }
    pub fn stop(&mut self, key: RequestKey, identity: &DispatchIdentity) -> Result<Receipt> {
        let digest = hash(identity)?;
        if let Some(r) = self.replay(&key, Action::Stop, &digest)? {
            return Ok(r);
        }
        let mut next = self.s.clone();
        let r = next.run_mut(&identity.dispatch_id)?;
        if r.identity() != identity {
            return Err(Error::Scope);
        }
        r.phase = match r.phase {
            Phase::Reserved => Phase::Terminal {
                outcome: Terminal::CancelledBeforeLaunch,
            },
            Phase::LaunchCommitted | Phase::Running => Phase::Stopping,
            _ => return Err(Error::InvalidTransition),
        };
        let phase = r.phase;
        let receipt = Self::record(
            &mut next,
            key,
            Action::Stop,
            digest,
            Some(identity.dispatch_id.clone()),
            Some(phase),
        )?;
        self.commit(next)?;
        Ok(receipt)
    }
    pub fn revoke(
        &mut self,
        key: RequestKey,
        route: &RouteKey,
        generation: u64,
    ) -> Result<Receipt> {
        let digest = hash(&(route, generation))?;
        if let Some(r) = self.replay(&key, Action::Revoke, &digest)? {
            return Ok(r);
        }
        let mut next = self.s.clone();
        let g = next
            .grants
            .iter_mut()
            .find(|g| &g.route == route)
            .ok_or(Error::Authorization)?;
        if !g.enabled || g.generation != generation {
            return Err(Error::Authorization);
        }
        g.enabled = false;
        g.generation = g.generation.checked_add(1).ok_or(Error::Limit)?;
        for r in &mut next.runs {
            if &r.binding.route == route {
                match r.phase {
                    Phase::Reserved => {
                        r.phase = Phase::Terminal {
                            outcome: Terminal::CancelledBeforeLaunch,
                        }
                    }
                    Phase::LaunchCommitted | Phase::Running => r.phase = Phase::Stopping,
                    _ => {}
                }
            }
        }
        let receipt = Self::record(&mut next, key, Action::Revoke, digest, None, None)?;
        self.commit(next)?;
        Ok(receipt)
    }
    /// Coordinator records a launch gap where no trusted worker token exists.
    /// This cannot release capacity or bless an unknown external effect.
    pub fn mark_launch_uncertain(
        &mut self,
        key: RequestKey,
        identity: &DispatchIdentity,
    ) -> Result<Receipt> {
        let digest = hash(identity)?;
        if let Some(r) = self.replay(&key, Action::MarkUnknown, &digest)? {
            return Ok(r);
        }
        let mut next = self.s.clone();
        let r = next.run_mut(&identity.dispatch_id)?;
        if r.identity() != identity {
            return Err(Error::Scope);
        }
        if !matches!(r.phase, Phase::LaunchCommitted | Phase::Stopping) || r.running_state_committed
        {
            return Err(Error::InvalidTransition);
        }
        r.phase = Phase::Unknown {
            reason: UnknownReason::Interrupted,
        };
        let phase = r.phase;
        let receipt = Self::record(
            &mut next,
            key,
            Action::MarkUnknown,
            digest,
            Some(identity.dispatch_id.clone()),
            Some(phase),
        )?;
        self.commit(next)?;
        Ok(receipt)
    }
    /// Trusted synthetic supervisor consumes the exact worker. Stale tokens
    /// cannot publish output or complete a later attempt. Gate-issued evidence
    /// is returned only after terminal CAS; unknown or stopped results never
    /// publish an artifact token.
    pub fn finish(
        &mut self,
        worker: SyntheticWorker,
        observation: ProcessObservation,
    ) -> Result<Settlement> {
        self.current()?;
        let b = &worker.binding;
        let r = self.s.run(&b.identity.dispatch_id)?;
        if worker.epoch != self.s.owner_epoch
            || r.owner_epoch != worker.epoch
            || r.binding != *b
            || !matches!(r.phase, Phase::Running | Phase::Stopping)
        {
            return Err(Error::StaleWorker);
        }
        let stopping = r.phase == Phase::Stopping;
        let report = worker.gate.finish(observation);
        let outcome = report.outcome();
        let mut next = self.s.clone();
        let r = next.run_mut(&b.identity.dispatch_id)?;
        r.phase = match outcome {
            Outcome::Completed if !stopping => Phase::Terminal {
                outcome: Terminal::Completed,
            },
            Outcome::Failed { reason } if !stopping => Phase::Terminal {
                outcome: Terminal::Failed { reason },
            },
            Outcome::Stopped => Phase::Terminal {
                outcome: Terminal::Stopped,
            },
            Outcome::Unknown { reason } => Phase::Unknown { reason },
            _ => Phase::Unknown {
                reason: UnknownReason::CancelledUnconfirmed,
            },
        };
        let phase = r.phase;
        let publish = matches!(
            phase,
            Phase::Terminal {
                outcome: Terminal::Completed
            }
        );
        if matches!(phase, Phase::Terminal { .. }) {
            use fmt::Write;
            let mut digest = String::with_capacity(64);
            for x in worker.event_hash.finish().as_ref() {
                write!(digest, "{x:02x}").expect("string");
            }
            r.event_sha256 = Some(digest);
        }
        self.commit(next)?;
        Ok(Settlement {
            phase,
            report: if publish { Some(report) } else { None },
        })
    }
    /// Trusted host explicitly confirms old process absence and abandons
    /// unknown result. Real host must verify the whole process tree.
    /// The unknown history remains visible; no fresh attempt is dispatched.
    pub fn abandon_unknown(
        &mut self,
        key: RequestKey,
        identity: &DispatchIdentity,
        confirmed_absent: bool,
    ) -> Result<Receipt> {
        let digest = hash(&(identity, confirmed_absent))?;
        if let Some(r) = self.replay(&key, Action::Reconcile, &digest)? {
            return Ok(r);
        }
        if !confirmed_absent {
            return Err(Error::Authorization);
        }
        let mut next = self.s.clone();
        let r = next.run_mut(&identity.dispatch_id)?;
        if r.identity() != identity {
            return Err(Error::Scope);
        }
        let Phase::Unknown { reason } = r.phase else {
            return Err(Error::InvalidTransition);
        };
        r.phase = Phase::Terminal {
            outcome: Terminal::AbandonedUnknown { reason },
        };
        let phase = r.phase;
        let receipt = Self::record(
            &mut next,
            key,
            Action::Reconcile,
            digest,
            Some(identity.dispatch_id.clone()),
            Some(phase),
        )?;
        self.commit(next)?;
        Ok(receipt)
    }
}

impl Snapshot {
    fn recovered(&self) -> Result<Self> {
        let mut s = self.clone();
        s.owner_epoch = s.owner_epoch.checked_add(1).ok_or(Error::Limit)?;
        for r in &mut s.runs {
            match r.phase {
                Phase::Reserved => {
                    r.phase = Phase::Terminal {
                        outcome: Terminal::CancelledBeforeLaunch,
                    }
                }
                Phase::LaunchCommitted | Phase::Running | Phase::Stopping => {
                    r.phase = Phase::Unknown {
                        reason: UnknownReason::Interrupted,
                    }
                }
                Phase::Unknown { .. } | Phase::Terminal { .. } => {}
            }
        }
        s.validate()?;
        Ok(s)
    }
}
