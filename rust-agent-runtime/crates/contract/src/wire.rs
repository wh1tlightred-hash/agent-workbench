use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};
pub const MAX_REFS: usize = 32;
pub const MAX_TEXT: usize = 24_000;
pub const MAX_ARTIFACT: usize = 64 * 1024;
pub const MAX_PAYLOAD: usize = 256 * 1024;
pub const MAX_EVENT: usize = 64 * 1024;
pub const MAX_EVENT_TOTAL: usize = 512 * 1024;
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Scope,
    Identifier,
    Input,
    Limit,
    Missing,
    Duplicate,
    Denied,
    Role,
    Dependency,
    Connector,
    StaleReview,
    StaleAttempt,
    Body,
    Protocol,
    Transition,
    Artifact,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
pub(crate) fn id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b':'))
        && s.bytes().any(|b| b.is_ascii_alphanumeric())
}
pub(crate) fn hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
pub fn sha256(bytes: &[u8]) -> String {
    digest_hex(digest(&SHA256, bytes).as_ref())
}
pub(crate) fn digest_hex(bytes: &[u8]) -> String {
    use fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(out, "{b:02x}").expect("string write");
    }
    out
}
pub(crate) fn json_hash<T: Serialize>(v: &T) -> Result<String> {
    let b = serde_json::to_vec(v).map_err(|_| Error::Input)?;
    if b.len() > MAX_PAYLOAD {
        return Err(Error::Limit);
    }
    Ok(sha256(&b))
}
pub(crate) fn text(s: &str, max: usize, empty: bool) -> bool {
    s.len() <= max
        && (empty || !s.trim().is_empty())
        && !s
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}
pub(crate) fn basename(s: &str) -> bool {
    if s.is_empty()
        || s.len() > 96
        || s.starts_with('.')
        || s.ends_with('.')
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
    {
        return false;
    }
    let a = s.split('.').next().unwrap_or_default().to_ascii_uppercase();
    !matches!(a.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !(a.len() == 4
            && (a.starts_with("COM") || a.starts_with("LPT"))
            && a.as_bytes()[3].is_ascii_digit())
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStep {
    Plan,
    Work,
    Review,
    Summary,
    Revision,
    Chat,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Supervisor,
    Worker,
    Reviewer,
    Integrator,
}
impl Role {
    pub(crate) fn permits(self, s: AgentStep) -> bool {
        matches!(
            (self, s),
            (Self::Supervisor, AgentStep::Plan | AgentStep::Summary)
                | (
                    Self::Worker,
                    AgentStep::Work | AgentStep::Revision | AgentStep::Chat
                )
                | (Self::Reviewer, AgentStep::Review)
                | (Self::Integrator, AgentStep::Summary)
        )
    }
}
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptScope {
    pub workspace_epoch: String,
    pub project_id: String,
    pub goal_id: String,
    pub run_id: String,
    pub job_id: u32,
    pub member_id: String,
    pub step: AgentStep,
    pub attempt: u32,
}
impl fmt::Debug for AttemptScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AttemptScope([REDACTED])")
    }
}
impl AttemptScope {
    pub fn validate(&self) -> Result<()> {
        if !hex(&self.workspace_epoch, 32)
            || self.job_id == 0
            || self.attempt == 0
            || ![
                &self.project_id,
                &self.goal_id,
                &self.run_id,
                &self.member_id,
            ]
            .iter()
            .all(|s| id(s))
        {
            Err(Error::Scope)
        } else {
            Ok(())
        }
    }
    pub(crate) fn same_run(&self, o: &Self) -> bool {
        self.workspace_epoch == o.workspace_epoch
            && self.project_id == o.project_id
            && self.goal_id == o.goal_id
            && self.run_id == o.run_id
    }
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchIdentity {
    pub workspace_epoch: String,
    pub project_id: String,
    pub goal_id: String,
    pub run_id: String,
    pub job_id: u32,
    pub member_id: String,
    pub step: AgentStep,
    pub attempt: u32,
    pub dispatch_id: String,
    pub work_sha256: String,
}
impl fmt::Debug for DispatchIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DispatchIdentity([REDACTED])")
    }
}
impl DispatchIdentity {
    pub fn new(s: &AttemptScope, dispatch_id: &str, work_sha256: &str) -> Result<Self> {
        let d = Self {
            workspace_epoch: s.workspace_epoch.clone(),
            project_id: s.project_id.clone(),
            goal_id: s.goal_id.clone(),
            run_id: s.run_id.clone(),
            job_id: s.job_id,
            member_id: s.member_id.clone(),
            step: s.step,
            attempt: s.attempt,
            dispatch_id: dispatch_id.into(),
            work_sha256: work_sha256.into(),
        };
        d.validate()?;
        Ok(d)
    }
    pub fn scope(&self) -> AttemptScope {
        AttemptScope {
            workspace_epoch: self.workspace_epoch.clone(),
            project_id: self.project_id.clone(),
            goal_id: self.goal_id.clone(),
            run_id: self.run_id.clone(),
            job_id: self.job_id,
            member_id: self.member_id.clone(),
            step: self.step,
            attempt: self.attempt,
        }
    }
    pub fn validate(&self) -> Result<()> {
        self.scope().validate()?;
        if hex(&self.dispatch_id, 32) && hex(&self.work_sha256, 64) {
            Ok(())
        } else {
            Err(Error::Identifier)
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sensitivity {
    Public,
    ProjectPrivate,
    Restricted,
    Secret,
}
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceKey {
    pub id: String,
    pub version: String,
}
impl SourceKey {
    pub(crate) fn valid(&self) -> bool {
        id(&self.id) && id(&self.version)
    }
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub project_id: String,
    pub goal_id: String,
    pub key: SourceKey,
    pub sha256: String,
    pub bytes: u64,
    pub sensitivity: Sensitivity,
}
impl SourceRef {
    pub(crate) fn validate(&self, s: &AttemptScope) -> Result<()> {
        if self.project_id != s.project_id || self.goal_id != s.goal_id {
            return Err(Error::Scope);
        }
        if !self.key.valid()
            || !hex(&self.sha256, 64)
            || self.bytes == 0
            || self.bytes > MAX_TEXT as u64
            || self.sensitivity == Sensitivity::Secret
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactKey {
    pub run_id: String,
    pub job_id: u32,
    pub attempt: u32,
    pub name: String,
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactRef {
    pub producer: AttemptScope,
    // Exact completed dispatch and accepted event stream, not just a task
    // scope that another catalog or attempt could reproduce.
    pub producer_dispatch_id: String,
    pub producer_work_sha256: String,
    pub producer_launch_sha256: String,
    pub producer_event_sha256: String,
    pub key: ArtifactKey,
    pub sha256: String,
    pub bytes: u64,
    pub sensitivity: Sensitivity,
    pub inherited_sources: Vec<SourceRef>,
    pub upstream_artifacts: Vec<ArtifactKey>,
}
impl ArtifactRef {
    /// Wire metadata only; durable host must match these exact digests
    /// against the actual committed predecessor's terminal evidence.
    pub fn producer_identity(&self) -> Result<DispatchIdentity> {
        if !hex(&self.producer_launch_sha256, 64) || !hex(&self.producer_event_sha256, 64) {
            return Err(Error::Artifact);
        }
        DispatchIdentity::new(
            &self.producer,
            &self.producer_dispatch_id,
            &self.producer_work_sha256,
        )
    }
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedSource {
    pub reference: SourceRef,
    pub text: String,
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedArtifact {
    pub reference: ArtifactRef,
    pub text: String,
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkOrder {
    pub scope: AttemptScope,
    pub role: Role,
    pub title: String,
    pub instruction: String,
    pub acceptance: String,
    pub depends: Vec<u32>,
    pub sources: Vec<SelectedSource>,
    pub handoffs: Vec<SelectedArtifact>,
}
impl fmt::Debug for WireWorkOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WireWorkOrder([REDACTED])")
    }
}
fn origin<'a>(map: &mut BTreeMap<&'a str, &'a SourceRef>, r: &'a SourceRef) -> Result<()> {
    if let Some(p) = map.insert(&r.key.id, r) {
        if p != r {
            return Err(Error::Denied);
        }
    }
    Ok(())
}
impl WireWorkOrder {
    pub fn validate(&self) -> Result<()> {
        self.scope.validate()?;
        if !self.role.permits(self.scope.step) {
            return Err(Error::Role);
        }
        if !text(&self.title, 512, false)
            || !text(&self.instruction, MAX_TEXT, false)
            || !text(&self.acceptance, 4096, false)
        {
            return Err(Error::Input);
        }
        if self.depends.len() > MAX_REFS || self.sources.len() + self.handoffs.len() > MAX_REFS {
            return Err(Error::Limit);
        }
        let deps: BTreeSet<_> = self.depends.iter().copied().collect();
        if deps.len() != self.depends.len()
            || deps.contains(&0)
            || deps.contains(&self.scope.job_id)
        {
            return Err(Error::Dependency);
        }
        if self.scope.step == AgentStep::Plan
            && (!self.sources.is_empty() || !self.handoffs.is_empty())
        {
            return Err(Error::Denied);
        }
        if self.role == Role::Reviewer && self.handoffs.is_empty() {
            return Err(Error::Dependency);
        }
        let mut origins = BTreeMap::new();
        let mut direct = BTreeSet::new();
        for selected in &self.sources {
            let r = &selected.reference;
            r.validate(&self.scope)?;
            if !direct.insert(&r.key) {
                return Err(Error::Duplicate);
            }
            if !text(&selected.text, MAX_TEXT, false)
                || r.bytes != selected.text.len() as u64
                || r.sha256 != sha256(selected.text.as_bytes())
            {
                return Err(Error::Body);
            }
            origin(&mut origins, r)?;
        }
        let mut artifacts = BTreeSet::new();
        for h in &self.handoffs {
            let r = &h.reference;
            r.producer_identity()?;
            if !artifacts.insert(&r.key) {
                return Err(Error::Duplicate);
            }
            if !self.scope.same_run(&r.producer)
                || !deps.contains(&r.producer.job_id)
                || r.key.run_id != r.producer.run_id
                || r.key.job_id != r.producer.job_id
                || r.key.attempt != r.producer.attempt
                || !basename(&r.key.name)
            {
                return Err(Error::Dependency);
            }
            // Chat history remains addressed: common work cannot consume Chat
            // artifacts, and Chat may only receive the same member's history.
            if (r.producer.step == AgentStep::Chat
                && (self.scope.step != AgentStep::Chat
                    || self.scope.member_id != r.producer.member_id))
                || (self.scope.step == AgentStep::Chat
                    && self.scope.member_id != r.producer.member_id)
            {
                return Err(Error::Denied);
            }
            if self.role == Role::Reviewer && self.scope.member_id == r.producer.member_id {
                return Err(Error::Role);
            }
            if r.sensitivity == Sensitivity::Secret
                || !hex(&r.sha256, 64)
                || !text(&h.text, MAX_ARTIFACT, false)
                || r.bytes != h.text.len() as u64
                || r.sha256 != sha256(h.text.as_bytes())
            {
                return Err(Error::Artifact);
            }
            if r.inherited_sources.len() > MAX_REFS || r.upstream_artifacts.len() > MAX_REFS {
                return Err(Error::Limit);
            }
            let mut ancestor_keys = BTreeSet::new();
            for ancestor in &r.upstream_artifacts {
                if ancestor.run_id != self.scope.run_id
                    || ancestor.job_id == 0
                    || ancestor.attempt == 0
                    || !basename(&ancestor.name)
                    || ancestor == &r.key
                    || !ancestor_keys.insert(ancestor)
                {
                    return Err(Error::Dependency);
                }
            }
            let mut seen = BTreeSet::new();
            for src in &r.inherited_sources {
                src.validate(&self.scope)?;
                if !seen.insert(&src.key) || src.sensitivity > r.sensitivity {
                    return Err(Error::Denied);
                }
                origin(&mut origins, src)?;
            }
        }
        if origins.len() > MAX_REFS {
            return Err(Error::Limit);
        }
        json_hash(self)?;
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorMode {
    Fake,
    SyntheticProcess,
    ExternalDisabled,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputChannel {
    Stdout,
    Stderr,
    Agent,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityManifest {
    pub mode: ConnectorMode,
    pub structured_events: bool,
    pub supports_cancel: bool,
    pub allowed_channels: BTreeSet<OutputChannel>,
    pub max_sensitivity: Sensitivity,
    pub max_events: u32,
    pub max_output_bytes: u32,
    pub max_artifacts: u16,
    pub timeout_ms: u32,
}
impl CapabilityManifest {
    pub fn validate(&self) -> Result<()> {
        if !self.structured_events
            || !self.supports_cancel
            || !self.allowed_channels.contains(&OutputChannel::Agent)
            || self.max_sensitivity == Sensitivity::Secret
            || !(2..=1024).contains(&self.max_events)
            || !(1..=256 * 1024).contains(&self.max_output_bytes)
            || self.max_artifacts as usize > MAX_REFS
            || !(1..=300_000).contains(&self.timeout_ms)
        {
            Err(Error::Connector)
        } else {
            Ok(())
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectorDescriptor {
    pub id: String,
    pub version: String,
    pub profile: String,
    pub capabilities: CapabilityManifest,
}
impl ConnectorDescriptor {
    /// Reserved production fanout route family. Enrollment alone is never
    /// authority: its launch must carry the catalog-pinned complete graph.
    pub(crate) fn requires_fanout_graph(&self) -> bool {
        self.version.eq_ignore_ascii_case("v2")
            && (self
                .id
                .eq_ignore_ascii_case("awb-synthetic-artifact-worker")
                || self.id.eq_ignore_ascii_case("awb-synthetic-reviewer"))
    }
    pub fn validate(&self) -> Result<()> {
        if !id(&self.id) || !id(&self.version) || !id(&self.profile) {
            return Err(Error::Connector);
        }
        self.capabilities.validate()
    }
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireEnvelope {
    pub identity: DispatchIdentity,
    pub connector: ConnectorDescriptor,
    pub work: WireWorkOrder,
    pub launch_sha256: String,
    /// Present only on the reserved v2 fanout routes. The hash is data on
    /// the wire; authorization comes only from the private catalog seal.
    /// Omission preserves exact prior v1 serialization and digest.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_graph_hash"
    )]
    pub graph_sha256: Option<String>,
}
fn present_graph_hash<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<String>, D::Error> {
    // When present it must be an actual string, not explicit null.
    String::deserialize(d).map(Some)
}
impl fmt::Debug for WireEnvelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WireEnvelope([REDACTED])")
    }
}
impl WireEnvelope {
    /// Bounded untrusted decoding. Validation only verifies data integrity; it
    /// cannot recreate the catalog-issued authorization or a launch permit.
    pub fn decode_bounded(input: &[u8]) -> Result<Self> {
        if input.len() > MAX_PAYLOAD {
            return Err(Error::Limit);
        }
        let decoded: Self = serde_json::from_slice(input).map_err(|_| Error::Protocol)?;
        decoded.validate()?;
        Ok(decoded)
    }
    /// Public integrity calculation only. A recomputed hash or decoded
    /// envelope never creates a LaunchSpec, a catalog graph pin, or a grant.
    pub fn computed_launch_sha256(&self) -> Result<String> {
        match self.graph_sha256.as_deref() {
            Some(graph) => json_hash(&(
                "awb-fanout-launch-v2",
                &self.identity,
                &self.connector,
                &self.work,
                graph,
            )),
            None => json_hash(&(&self.identity, &self.connector, &self.work)),
        }
    }
    pub fn validate(&self) -> Result<()> {
        self.identity.validate()?;
        self.connector.validate()?;
        self.work.validate()?;
        if self.connector.requires_fanout_graph() != self.graph_sha256.is_some()
            || self.graph_sha256.as_ref().is_some_and(|h| !hex(h, 64))
            || self.identity.scope() != self.work.scope
            || self.identity.work_sha256 != json_hash(&self.work)?
            || self.launch_sha256 != self.computed_launch_sha256()?
        {
            return Err(Error::Body);
        }
        if serde_json::to_vec(self).map_err(|_| Error::Input)?.len() > MAX_PAYLOAD {
            return Err(Error::Limit);
        }
        if self.connector.capabilities.mode == ConnectorMode::ExternalDisabled {
            return Err(Error::Connector);
        }
        let ceiling = self.connector.capabilities.max_sensitivity;
        if self
            .work
            .sources
            .iter()
            .any(|s| s.reference.sensitivity > ceiling)
            || self
                .work
                .handoffs
                .iter()
                .any(|h| h.reference.sensitivity > ceiling)
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    AgentError,
    ProcessError,
    Refused,
    InvalidResult,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownReason {
    NoFinal,
    ProtocolViolation,
    ExitMismatch,
    CancelledUnconfirmed,
    TimedOut,
    Interrupted,
    TransportError,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Completed,
    Failed { reason: FailureReason },
    Stopped,
    Unknown { reason: UnknownReason },
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum EventKind {
    Session {
        session_id: String,
    },
    Output {
        channel: OutputChannel,
        text: String,
    },
    Artifact {
        name: String,
        bytes: u64,
        sha256: String,
    },
    Final {
        outcome: Outcome,
    },
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentEvent {
    pub identity: DispatchIdentity,
    pub seq: u64,
    pub kind: EventKind,
}
impl fmt::Debug for AgentEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AgentEvent([REDACTED])")
    }
}
