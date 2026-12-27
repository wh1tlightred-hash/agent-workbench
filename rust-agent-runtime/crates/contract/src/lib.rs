//! Pure-Rust synthetic collaboration contract. No processes, shell, keys,
//! files, network or actual Agent. Wire data and fingerprints are not grants.
//! The durable coordinator must commit authorization, lease and launch intent
//! before handing a one-shot launch to the supervised synthetic worker.
//! The catalog tracks in-memory grants and immutable text/artifact records.
#![forbid(unsafe_code)]
mod artifacts;
mod fanout;
mod graph;
mod wire;
use artifacts::artifact_lineage;
pub use fanout::{
    FanoutGraphDraft, FanoutReviewGraph, MAX_FANOUT_REVIEWERS, MAX_FANOUT_WORKERS, ReviewPlan,
    ReviewerNode, TeamMember, TeamRole, WorkerNode,
};
pub use graph::{FixedReviewGraph, REVIEWER_JOB, WORKER_JOB};
use ring::digest::{Context, SHA256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::Arc,
};
pub use wire::*;

const MAX_CATALOG: usize = 4096;
pub struct WorkOrderDraft {
    pub scope: AttemptScope,
    pub role: Role,
    pub title: String,
    pub instruction: String,
    pub acceptance: String,
    pub depends: Vec<u32>,
    pub source_keys: Vec<SourceKey>,
    pub handoff_keys: Vec<ArtifactKey>,
}
/// Immutable reviewed work; only a trusted catalog builds this.
pub struct WorkOrder {
    catalog: Arc<()>,
    revision: u64,
    wire: WireWorkOrder,
    sha256: String,
}
impl fmt::Debug for WorkOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WorkOrder([REDACTED])")
    }
}
impl WorkOrder {
    pub fn wire(&self) -> &WireWorkOrder {
        &self.wire
    }
    pub fn work_sha256(&self) -> &str {
        &self.sha256
    }
}
/// No Clone or Deserialize or publicly mutable launch fields. No arbitrary
/// executable, shell or argv exists in the contract.
pub struct LaunchSpec {
    catalog: Arc<()>,
    revision: u64,
    envelope: WireEnvelope,
}
impl fmt::Debug for LaunchSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LaunchSpec([REDACTED])")
    }
}
impl LaunchSpec {
    pub fn envelope(&self) -> &WireEnvelope {
        &self.envelope
    }
    /// Catalog-issued whole graph digest, immutably sealed in this launch.
    /// A coordinator must compare it against its own exact admitted plan
    /// before reservation; no public setter or wire-to-permit constructor.
    pub fn graph_sha256(&self) -> Option<&str> {
        self.envelope.graph_sha256.as_deref()
    }
}
struct SourceEntry {
    selection: SelectedSource,
    readers: BTreeSet<String>,
    revoked: bool,
}
struct ArtifactEntry {
    selection: SelectedArtifact,
    readers: BTreeSet<String>,
    revoked: bool,
}
type ConnectorKey = (String, String, String);
/// Trusted host-only authority. No automatically granted tools or model-written
/// approvals; immutable source/hand-off bodies originate from explicit registration.
pub struct ReviewCatalog {
    identity: Arc<()>,
    workspace_epoch: String,
    project_id: String,
    goal_id: String,
    revision: u64,
    fanout_graph: Option<FanoutReviewGraph>,
    sources: BTreeMap<SourceKey, SourceEntry>,
    artifacts: BTreeMap<ArtifactKey, ArtifactEntry>,
    connectors: BTreeMap<ConnectorKey, ConnectorDescriptor>,
    attempt_watermarks: BTreeMap<(String, u32), u32>,
    dispatches: BTreeSet<String>,
}
fn readers_ok(r: &BTreeSet<String>) -> bool {
    !r.is_empty() && r.len() <= 64 && r.iter().all(|id| wire::id(id))
}
impl ReviewCatalog {
    pub fn new(workspace_epoch: &str, project_id: &str, goal_id: &str) -> Result<Self> {
        if !wire::hex(workspace_epoch, 32) || !wire::id(project_id) || !wire::id(goal_id) {
            return Err(Error::Scope);
        }
        Ok(Self {
            identity: Arc::new(()),
            workspace_epoch: workspace_epoch.into(),
            project_id: project_id.into(),
            goal_id: goal_id.into(),
            revision: 0,
            fanout_graph: None,
            sources: BTreeMap::new(),
            artifacts: BTreeMap::new(),
            connectors: BTreeMap::new(),
            attempt_watermarks: BTreeMap::new(),
            dispatches: BTreeSet::new(),
        })
    }
    fn check_scope(&self, s: &AttemptScope) -> Result<()> {
        s.validate()?;
        if s.workspace_epoch != self.workspace_epoch
            || s.project_id != self.project_id
            || s.goal_id != self.goal_id
        {
            Err(Error::Scope)
        } else {
            Ok(())
        }
    }
    fn bump(&mut self) -> Result<()> {
        self.revision = self.revision.checked_add(1).ok_or(Error::Limit)?;
        Ok(())
    }
    /// Trust-boundary setup for a fresh same-session fanout catalog. Must
    /// occur before consuming any attempts; no post-hoc graph reinterpretation
    /// or reader grant reconstruction from persisted plan data.
    pub fn register_fanout_graph(&mut self, graph: &FanoutReviewGraph) -> Result<()> {
        graph.validate()?;
        if graph.workspace_epoch() != self.workspace_epoch
            || graph.project_id() != self.project_id
            || graph.goal_id() != self.goal_id
        {
            return Err(Error::Scope);
        }
        if self.fanout_graph.is_some()
            || !self.sources.is_empty()
            || !self.artifacts.is_empty()
            || !self.dispatches.is_empty()
            || !self.attempt_watermarks.is_empty()
        {
            return Err(Error::Transition);
        }
        if self.connectors.len() != 2
            || [graph.worker_descriptor(), graph.reviewer_descriptor()]
                .iter()
                .any(|d| {
                    self.connectors
                        .get(&(d.id.clone(), d.version.clone(), d.profile.clone()))
                        != Some(*d)
                })
        {
            return Err(Error::Connector);
        }
        self.bump()?; // invalidate any unconsumed previews from before pinning
        self.fanout_graph = Some(graph.clone());
        Ok(())
    }
    pub fn register_connector(&mut self, d: ConnectorDescriptor) -> Result<()> {
        d.validate()?;
        if let Some(graph) = &self.fanout_graph {
            if &d != graph.worker_descriptor() && &d != graph.reviewer_descriptor() {
                return Err(Error::Connector);
            }
        }
        let key = (d.id.clone(), d.version.clone(), d.profile.clone());
        if self.connectors.contains_key(&key) {
            return Err(Error::Duplicate);
        }
        if self.connectors.len() >= 64 {
            return Err(Error::Limit);
        }
        self.connectors.insert(key, d);
        Ok(())
    }
    pub fn revoke_connector(&mut self, id: &str, version: &str, profile: &str) -> Result<()> {
        let key: ConnectorKey = (id.into(), version.into(), profile.into());
        if !self.connectors.contains_key(&key) {
            return Err(Error::Connector);
        }
        self.bump()?;
        self.connectors.remove(&key);
        Ok(())
    }
    pub fn register_source(
        &mut self,
        key: SourceKey,
        text: String,
        sensitivity: Sensitivity,
        readers: BTreeSet<String>,
    ) -> Result<SourceRef> {
        if self.fanout_graph.is_some() {
            return Err(Error::Denied);
        }
        if !key.valid()
            || !wire::text(&text, MAX_TEXT, false)
            || !readers_ok(&readers)
            || sensitivity == Sensitivity::Secret
        {
            return Err(Error::Input);
        }
        if self.sources.contains_key(&key) {
            return Err(Error::Duplicate);
        }
        if self.sources.len() >= MAX_CATALOG {
            return Err(Error::Limit);
        }
        let reference = SourceRef {
            project_id: self.project_id.clone(),
            goal_id: self.goal_id.clone(),
            key: key.clone(),
            sha256: sha256(text.as_bytes()),
            bytes: text.len() as u64,
            sensitivity,
        };
        self.sources.insert(
            key,
            SourceEntry {
                selection: SelectedSource {
                    reference: reference.clone(),
                    text,
                },
                readers,
                revoked: false,
            },
        );
        Ok(reference)
    }
    pub fn revoke_source(&mut self, key: &SourceKey) -> Result<()> {
        if self.sources.get(key).is_none_or(|s| s.revoked) {
            return Err(Error::Missing);
        }
        self.bump()?;
        self.sources.get_mut(key).expect("checked").revoked = true;
        Ok(())
    }
    pub fn revoke_artifact(&mut self, key: &ArtifactKey) -> Result<()> {
        if self.artifacts.get(key).is_none_or(|a| a.revoked) {
            return Err(Error::Missing);
        }
        self.bump()?;
        self.artifacts.get_mut(key).expect("checked").revoked = true;
        Ok(())
    }
    fn source(&self, k: &SourceKey, member: &str) -> Result<&SourceEntry> {
        let s = self.sources.get(k).ok_or(Error::Missing)?;
        if s.revoked || !s.readers.contains(member) {
            return Err(Error::Denied);
        }
        Ok(s)
    }
    fn artifact(&self, k: &ArtifactKey, member: &str) -> Result<&ArtifactEntry> {
        let a = self.artifacts.get(k).ok_or(Error::Missing)?;
        if a.revoked || !a.readers.contains(member) {
            return Err(Error::Denied);
        }
        let r = &a.selection.reference;
        for origin in &r.inherited_sources {
            if self.source(&origin.key, member)?.selection.reference != *origin {
                return Err(Error::Denied);
            }
        }
        // Registration flattened all ancestor artifact keys; check every
        // ancestor's current grant without recursive graph expansion.
        for ancestor in &r.upstream_artifacts {
            let entry = self.artifacts.get(ancestor).ok_or(Error::Missing)?;
            if entry.revoked || !entry.readers.contains(member) {
                return Err(Error::Denied);
            }
        }
        Ok(a)
    }
    fn check_fresh_attempt(&self, scope: &AttemptScope) -> Result<()> {
        if self
            .attempt_watermarks
            .get(&(scope.run_id.clone(), scope.job_id))
            .is_some_and(|n| scope.attempt <= *n)
        {
            return Err(Error::StaleAttempt);
        }
        Ok(())
    }

    pub fn review_work_order(&self, d: WorkOrderDraft) -> Result<WorkOrder> {
        self.check_scope(&d.scope)?;
        // Approval consumes the watermark even if the durable reservation is
        // later rejected or uncertain. Do not present another unusable review
        // for the same/older attempt, and never rewind a consumed identity.
        self.check_fresh_attempt(&d.scope)?;
        if d.source_keys.len().saturating_add(d.handoff_keys.len()) > MAX_REFS {
            return Err(Error::Limit);
        }
        let sources = d
            .source_keys
            .iter()
            .map(|k| {
                self.source(k, &d.scope.member_id)
                    .map(|s| s.selection.clone())
            })
            .collect::<Result<Vec<_>>>()?;
        let handoffs = d
            .handoff_keys
            .iter()
            .map(|k| {
                self.artifact(k, &d.scope.member_id)
                    .map(|a| a.selection.clone())
            })
            .collect::<Result<Vec<_>>>()?;
        let wire = WireWorkOrder {
            scope: d.scope,
            role: d.role,
            title: d.title,
            instruction: d.instruction,
            acceptance: d.acceptance,
            depends: d.depends,
            sources,
            handoffs,
        };
        wire.validate()?;
        if let Some(graph) = &self.fanout_graph {
            graph.validate_order(&wire)?;
        }
        self.check_review_independence(&wire)?;
        // Bound transitive manifest expansion before any launch.
        if artifact_lineage(&wire).len() > MAX_REFS {
            return Err(Error::Limit);
        }
        let sha256 = wire::json_hash(&wire)?;
        Ok(WorkOrder {
            catalog: self.identity.clone(),
            revision: self.revision,
            wire,
            sha256,
        })
    }
    pub fn approve_launch(
        &mut self,
        order: WorkOrder,
        expected: &AttemptScope,
        route: (&str, &str, &str),
        dispatch_id: &str,
    ) -> Result<LaunchSpec> {
        self.check_scope(expected)?;
        if !Arc::ptr_eq(&order.catalog, &self.identity)
            || order.revision != self.revision
            || &order.wire.scope != expected
        {
            return Err(Error::StaleReview);
        }
        if wire::json_hash(&order.wire)? != order.sha256 {
            return Err(Error::Body);
        }
        let connector = self
            .connectors
            .get(&(route.0.into(), route.1.into(), route.2.into()))
            .ok_or(Error::Connector)?
            .clone();
        if connector.requires_fanout_graph() && self.fanout_graph.is_none() {
            return Err(Error::Denied);
        }
        let graph_sha256 = self
            .fanout_graph
            .as_ref()
            .map(FanoutReviewGraph::digest)
            .transpose()?;
        let key = (expected.run_id.clone(), expected.job_id);
        self.check_fresh_attempt(expected)?;
        if self.dispatches.contains(dispatch_id) {
            return Err(Error::StaleAttempt);
        }
        if self.dispatches.len() >= MAX_CATALOG {
            return Err(Error::Limit);
        }
        let identity = DispatchIdentity::new(expected, dispatch_id, &order.sha256)?;
        let mut envelope = WireEnvelope {
            identity,
            connector,
            work: order.wire,
            launch_sha256: String::new(),
            graph_sha256,
        };
        envelope.launch_sha256 = envelope.computed_launch_sha256()?;
        self.check_live(&envelope)?;
        self.attempt_watermarks.insert(key, expected.attempt);
        self.dispatches.insert(dispatch_id.into());
        Ok(LaunchSpec {
            catalog: self.identity.clone(),
            revision: self.revision,
            envelope,
        })
    }
    fn check_live(&self, e: &WireEnvelope) -> Result<()> {
        e.validate()?;
        self.check_scope(&e.work.scope)?;
        let graph_sha256 = self
            .fanout_graph
            .as_ref()
            .map(FanoutReviewGraph::digest)
            .transpose()?;
        if e.graph_sha256 != graph_sha256 {
            return Err(Error::StaleReview);
        }
        if let Some(graph) = &self.fanout_graph {
            graph.validate_envelope(e)?;
        }
        let c = &e.connector;
        if self
            .connectors
            .get(&(c.id.clone(), c.version.clone(), c.profile.clone()))
            != Some(c)
        {
            return Err(Error::Connector);
        }
        let m = &e.work.scope.member_id;
        for s in &e.work.sources {
            if self.source(&s.reference.key, m)?.selection != *s {
                return Err(Error::Denied);
            }
        }
        for h in &e.work.handoffs {
            if self.artifact(&h.reference.key, m)?.selection != *h {
                return Err(Error::Denied);
            }
        }
        self.check_review_independence(&e.work)
    }
    /// Trusted one-shot activation of a synthetic launch. This is a separate
    /// step from building/reviewing, and rechecks revocation and expected lease.
    /// A process requires an additional durable coordinator activation.
    pub fn start_synthetic(
        &self,
        spec: LaunchSpec,
        expected: &AttemptScope,
    ) -> Result<(WireEnvelope, EventGate)> {
        if !Arc::ptr_eq(&self.identity, &spec.catalog)
            || spec.revision != self.revision
            || &spec.envelope.work.scope != expected
        {
            return Err(Error::StaleReview);
        }
        let key = (expected.run_id.clone(), expected.job_id);
        if self.attempt_watermarks.get(&key) != Some(&expected.attempt) {
            return Err(Error::StaleAttempt);
        }
        self.check_live(&spec.envelope)?;
        let gate = EventGate::new(&spec.envelope, spec.catalog, spec.revision);
        Ok((spec.envelope, gate))
    }
    /// Revalidate the exact unused activation against current catalog authority
    /// immediately before the durable coordinator's Running commitment. This
    /// point-in-time check does not issue a new permit or grant authority to
    /// an arbitrary decoded envelope. The coordinator must serialize its
    /// own grant/lease checks, commitment, and worker activation.
    pub fn revalidate_started(&self, gate: &EventGate, envelope: &WireEnvelope) -> Result<()> {
        if !Arc::ptr_eq(&self.identity, &gate.catalog) || gate.revision != self.revision {
            return Err(Error::StaleReview);
        }
        if gate.identity != envelope.identity
            || gate.launch_sha256 != envelope.launch_sha256
            || gate.graph_sha256 != envelope.graph_sha256
        {
            return Err(Error::Body);
        }
        if gate.started || gate.poisoned || gate.next_seq != 1 || gate.final_outcome.is_some() {
            return Err(Error::Transition);
        }
        let s = &envelope.work.scope;
        if self.attempt_watermarks.get(&(s.run_id.clone(), s.job_id)) != Some(&s.attempt)
            || !self.dispatches.contains(&envelope.identity.dispatch_id)
        {
            return Err(Error::StaleAttempt);
        }
        self.check_live(envelope)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessObservation {
    ExitSuccess,
    ExitFailure,
    StoppedConfirmed,
    Interrupted,
    TimedOut,
    Uncertain,
}
struct Declaration {
    bytes: u64,
    sha256: String,
}
pub struct CompletionReceipt {
    catalog: Arc<()>,
    revision: u64,
    identity: DispatchIdentity,
    launch_sha256: String,
    graph_sha256: Option<String>,
    event_sha256: String,
    artifacts: BTreeMap<String, Declaration>,
    inherited_sources: Vec<SourceRef>,
    upstream_artifacts: Vec<ArtifactKey>,
    sensitivity: Sensitivity,
}
impl CompletionReceipt {
    pub fn identity(&self) -> &DispatchIdentity {
        &self.identity
    }
    pub fn launch_sha256(&self) -> &str {
        &self.launch_sha256
    }
    pub fn graph_sha256(&self) -> Option<&str> {
        self.graph_sha256.as_deref()
    }
    pub fn event_sha256(&self) -> &str {
        &self.event_sha256
    }
    /// Metadata only from the actual accepted completion declaration. This
    /// does not expose bytes, reopen a receipt, or grant a reader access.
    pub fn artifact_declaration(&self, name: &str) -> Option<(u64, &str)> {
        self.artifacts
            .get(name)
            .map(|a| (a.bytes, a.sha256.as_str()))
    }
}
pub struct RunReport {
    outcome: Outcome,
    completion: Option<CompletionReceipt>,
}
impl RunReport {
    pub fn outcome(&self) -> Outcome {
        self.outcome
    }
    pub fn completion(&self) -> Option<&CompletionReceipt> {
        self.completion.as_ref()
    }
}
/// Enforce scope, ordered finite event stream and declared capabilities.
pub struct EventGate {
    identity: DispatchIdentity,
    launch_sha256: String,
    graph_sha256: Option<String>,
    event_hash: Context,
    catalog: Arc<()>,
    revision: u64,
    manifest: CapabilityManifest,
    next_seq: u64,
    started: bool,
    final_outcome: Option<Outcome>,
    poisoned: bool,
    total: usize,
    output: usize,
    meaningful_agent_output: bool,
    artifacts: BTreeMap<String, Declaration>,
    inherited_sources: Vec<SourceRef>,
    upstream_artifacts: Vec<ArtifactKey>,
    sensitivity: Sensitivity,
}
impl EventGate {
    fn new(e: &WireEnvelope, catalog: Arc<()>, revision: u64) -> Self {
        let mut origins = BTreeMap::new();
        let mut sensitivity = Sensitivity::Public;
        for s in &e.work.sources {
            origins.insert(s.reference.key.clone(), s.reference.clone());
            sensitivity = sensitivity.max(s.reference.sensitivity);
        }
        for h in &e.work.handoffs {
            sensitivity = sensitivity.max(h.reference.sensitivity);
            for origin in &h.reference.inherited_sources {
                origins.insert(origin.key.clone(), origin.clone());
            }
        }
        Self {
            identity: e.identity.clone(),
            launch_sha256: e.launch_sha256.clone(),
            graph_sha256: e.graph_sha256.clone(),
            event_hash: Context::new(&SHA256),
            catalog,
            revision,
            manifest: e.connector.capabilities.clone(),
            next_seq: 1,
            started: false,
            final_outcome: None,
            poisoned: false,
            total: 0,
            output: 0,
            meaningful_agent_output: false,
            artifacts: BTreeMap::new(),
            inherited_sources: origins.into_values().collect(),
            upstream_artifacts: artifact_lineage(&e.work).into_iter().collect(),
            sensitivity,
        }
    }
    pub fn graph_sha256(&self) -> Option<&str> {
        self.graph_sha256.as_deref()
    }
    pub fn push_line(&mut self, line: &[u8]) -> Result<()> {
        let r = self.admit(line);
        if r.is_err() {
            self.poisoned = true;
        } else {
            // Same unambiguous framing as the durable ledger. A terminal
            // receipt cannot claim another dispatch's accepted event stream.
            self.event_hash.update(&(line.len() as u64).to_be_bytes());
            self.event_hash.update(line);
        }
        r
    }
    fn admit(&mut self, line: &[u8]) -> Result<()> {
        if self.poisoned || self.final_outcome.is_some() {
            return Err(Error::Transition);
        }
        if line.len() > MAX_EVENT
            || self.total.saturating_add(line.len()) > MAX_EVENT_TOTAL
            || self.next_seq > self.manifest.max_events as u64
        {
            return Err(Error::Limit);
        }
        let e: AgentEvent = serde_json::from_slice(line).map_err(|_| Error::Protocol)?;
        e.identity.validate()?;
        if e.identity != self.identity || e.seq != self.next_seq {
            return Err(Error::Scope);
        }
        match e.kind {
            EventKind::Session { session_id } if !self.started && wire::id(&session_id) => {
                self.started = true
            }
            EventKind::Output { channel, text } if self.started => {
                if !self.manifest.allowed_channels.contains(&channel)
                    || !wire::text(&text, MAX_EVENT, true)
                    || self.output.saturating_add(text.len())
                        > self.manifest.max_output_bytes as usize
                {
                    return Err(Error::Limit);
                }
                self.output += text.len();
                if channel == OutputChannel::Agent && !text.trim().is_empty() {
                    self.meaningful_agent_output = true;
                }
            }
            EventKind::Artifact {
                name,
                bytes,
                sha256,
            } if self.started => {
                if !wire::basename(&name)
                    || !wire::hex(&sha256, 64)
                    || bytes == 0
                    || bytes > MAX_ARTIFACT as u64
                    || self.artifacts.len() >= self.manifest.max_artifacts as usize
                    || self.artifacts.keys().any(|n| n.eq_ignore_ascii_case(&name))
                {
                    return Err(Error::Artifact);
                }
                self.artifacts.insert(name, Declaration { bytes, sha256 });
            }
            EventKind::Final { outcome } if self.started => self.final_outcome = Some(outcome),
            _ => return Err(Error::Transition),
        }
        self.total += line.len();
        self.next_seq += 1;
        Ok(())
    }
    pub fn finish(self, observed: ProcessObservation) -> RunReport {
        use Outcome::Unknown;
        use ProcessObservation as P;
        use UnknownReason as U;
        let outcome = if self.poisoned {
            Unknown {
                reason: U::ProtocolViolation,
            }
        } else {
            match (self.final_outcome, observed) {
                (_, P::TimedOut) => Unknown {
                    reason: U::TimedOut,
                },
                (_, P::Interrupted) => Unknown {
                    reason: U::CancelledUnconfirmed,
                },
                (_, P::Uncertain) => Unknown {
                    reason: U::Interrupted,
                },
                (Some(Outcome::Completed), P::ExitSuccess) if self.meaningful_agent_output => {
                    Outcome::Completed
                }
                (Some(Outcome::Completed), P::ExitSuccess) => Unknown {
                    reason: U::ProtocolViolation,
                },
                (Some(Outcome::Failed { reason }), P::ExitFailure) => Outcome::Failed { reason },
                (Some(Outcome::Stopped), P::StoppedConfirmed) => Outcome::Stopped,
                (Some(Unknown { reason }), _) => Unknown { reason },
                (None, _) => Unknown { reason: U::NoFinal },
                _ => Unknown {
                    reason: U::ExitMismatch,
                },
            }
        };
        let completion = if outcome == Outcome::Completed {
            Some(CompletionReceipt {
                catalog: self.catalog,
                revision: self.revision,
                identity: self.identity,
                launch_sha256: self.launch_sha256,
                graph_sha256: self.graph_sha256,
                event_sha256: wire::digest_hex(self.event_hash.finish().as_ref()),
                artifacts: self.artifacts,
                inherited_sources: self.inherited_sources,
                upstream_artifacts: self.upstream_artifacts,
                sensitivity: self.sensitivity,
            })
        } else {
            None
        };
        RunReport {
            outcome,
            completion,
        }
    }
}
/// The only runnable connector in this crate. Synthetic output, no process.
pub fn run_fake(
    catalog: &ReviewCatalog,
    spec: LaunchSpec,
    expected: &AttemptScope,
    output: &str,
    artifact: Option<(&str, &str)>,
) -> Result<RunReport> {
    if spec.envelope.connector.capabilities.mode != ConnectorMode::Fake {
        return Err(Error::Connector);
    }
    let (wire, mut gate) = catalog.start_synthetic(spec, expected)?;
    let mut seq = 1;
    let mut emit = |kind| {
        let event = AgentEvent {
            identity: wire.identity.clone(),
            seq,
            kind,
        };
        seq += 1;
        gate.push_line(&serde_json::to_vec(&event).map_err(|_| Error::Input)?)
    };
    emit(EventKind::Session {
        session_id: "synthetic-session".into(),
    })?;
    emit(EventKind::Output {
        channel: OutputChannel::Agent,
        text: output.into(),
    })?;
    if let Some((name, body)) = artifact {
        emit(EventKind::Artifact {
            name: name.into(),
            bytes: body.len() as u64,
            sha256: sha256(body.as_bytes()),
        })?;
    }
    emit(EventKind::Final {
        outcome: Outcome::Completed,
    })?;
    Ok(gate.finish(ProcessObservation::ExitSuccess))
}
