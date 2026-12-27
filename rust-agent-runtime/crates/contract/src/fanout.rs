//! Immutable bounded public-synthetic two-layer collaboration graph.
//! Data validation/digest or decoding is not an approval or a launch grant.
use crate::{
    AgentStep, ArtifactRef, AttemptScope, CapabilityManifest, ConnectorDescriptor, ConnectorMode,
    Error, FixedReviewGraph, MAX_ARTIFACT, OutputChannel, REVIEWER_JOB, Result, Role, Sensitivity,
    WORKER_JOB, WireEnvelope, WireWorkOrder, wire,
};
use serde::{Deserialize, Deserializer, Serialize};
use std::{collections::BTreeSet, fmt, marker::PhantomData};

pub const MAX_FANOUT_WORKERS: usize = 4;
pub const MAX_FANOUT_REVIEWERS: usize = 8;
const FORMAT: &str = "awb-fanout-review-graph-v1";
const RESULT_NAME: &str = "result.txt";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamRole {
    Worker,
    Reviewer,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TeamMember {
    pub member_id: String,
    pub role: TeamRole,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct WorkerNode {
    pub job_id: u32,
    pub member_id: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ReviewerNode {
    pub job_id: u32,
    pub member_id: String,
    pub worker_job_id: u32,
}
/// Only topology and member tokens from the caller. The host supplies the
/// workspace, run, descriptors and executable pin, never a user-provided
/// route/path/tool/instruction. Input must be bounded by the host before decode.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct FanoutGraphDraft {
    pub workers: Vec<WorkerNode>,
    pub reviewers: Vec<ReviewerNode>,
}

/// Standard derived Rust structs also accept positional sequences. Require
/// actual maps for the new graph schema without using a lossy JSON Value
/// conversion (which could erase duplicate keys). The derived inner map
/// decoder retains strict named/duplicate-field validation.
fn object_only<'de, D, T>(d: D) -> std::result::Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct ObjectVisitor<T>(PhantomData<fn() -> T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for ObjectVisitor<T> {
        type Value = T;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a named graph object")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            map: A,
        ) -> std::result::Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }
    d.deserialize_map(ObjectVisitor(PhantomData))
}

macro_rules! object_decode {
    ($name:ident, $fields:ident { $($field:ident: $ty:ty),+ $(,)? }) => {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct $fields { $($field: $ty),+ }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
                let value: $fields = object_only(d)?;
                Ok(Self { $($field: value.$field),+ })
            }
        }
    };
}
object_decode!(
    TeamMember,
    TeamMemberFields {
        member_id: String,
        role: TeamRole
    }
);
object_decode!(
    WorkerNode,
    WorkerNodeFields {
        job_id: u32,
        member_id: String
    }
);
object_decode!(
    ReviewerNode,
    ReviewerNodeFields {
        job_id: u32,
        member_id: String,
        worker_job_id: u32
    }
);
object_decode!(FanoutGraphDraft, FanoutGraphDraftFields {
    workers: Vec<WorkerNode>, reviewers: Vec<ReviewerNode>
});

// Apply the object-only shape to nested fanout descriptor/capabilities as
// well, without changing the older general ConnectorDescriptor wire decoder.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FanoutDescriptorFields {
    id: String,
    version: String,
    profile: String,
    #[serde(deserialize_with = "object_only")]
    capabilities: CapabilityManifest,
}
fn fanout_descriptor_object<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<ConnectorDescriptor, D::Error> {
    let value: FanoutDescriptorFields = object_only(d)?;
    Ok(ConnectorDescriptor {
        id: value.id,
        version: value.version,
        profile: value.profile,
        capabilities: value.capabilities,
    })
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FanoutFields {
    format: String,
    workspace_epoch: String,
    project_id: String,
    goal_id: String,
    run_id: String,
    members: Vec<TeamMember>,
    workers: Vec<WorkerNode>,
    reviewers: Vec<ReviewerNode>,
    #[serde(deserialize_with = "fanout_descriptor_object")]
    worker_descriptor: ConnectorDescriptor,
    #[serde(deserialize_with = "fanout_descriptor_object")]
    reviewer_descriptor: ConnectorDescriptor,
    fixture_sha256: String,
}

/// One graph per run; no arbitrary edges, fan-in or cycles can be expressed.
/// Canonical sorted nodes and *derived* fixed-role roster. A member has exactly
/// one node (including ASCII case aliases), so an allowed reader cannot
/// represent multiple reviewer edges in this slice.
#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct FanoutReviewGraph(FanoutFields);

impl fmt::Debug for FanoutReviewGraph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FanoutReviewGraph([REDACTED])")
    }
}
impl<'de> Deserialize<'de> for FanoutReviewGraph {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let g = Self(object_only::<_, FanoutFields>(d)?);
        g.validate().map_err(serde::de::Error::custom)?;
        Ok(g)
    }
}

fn counts(workers: &[WorkerNode], reviewers: &[ReviewerNode]) -> Result<()> {
    if workers.is_empty()
        || workers.len() > MAX_FANOUT_WORKERS
        || reviewers.is_empty()
        || reviewers.len() > MAX_FANOUT_REVIEWERS
    {
        return Err(Error::Limit);
    }
    Ok(())
}

/// Reject duplicate node/member, invalid role, dangling predecessor and
/// noncanonical persisted order. No reviewer-to-reviewer/self edge is valid.
fn canonical_roster(workers: &[WorkerNode], reviewers: &[ReviewerNode]) -> Result<Vec<TeamMember>> {
    counts(workers, reviewers)?;
    if workers.windows(2).any(|w| w[0].job_id >= w[1].job_id)
        || reviewers.windows(2).any(|w| w[0].job_id >= w[1].job_id)
    {
        return Err(Error::Dependency);
    }
    let mut jobs = BTreeSet::new();
    let mut member_ids = BTreeSet::new();
    let mut members = Vec::with_capacity(workers.len() + reviewers.len());
    let mut add = |job_id: u32, member_id: &str, role: TeamRole| {
        if job_id == 0 || !wire::id(member_id) {
            return Err(Error::Identifier);
        }
        if !jobs.insert(job_id) || !member_ids.insert(member_id.to_ascii_lowercase()) {
            return Err(Error::Duplicate);
        }
        members.push(TeamMember {
            member_id: member_id.into(),
            role,
        });
        Ok(())
    };
    for w in workers {
        add(w.job_id, &w.member_id, TeamRole::Worker)?;
    }
    for r in reviewers {
        if workers
            .binary_search_by_key(&r.worker_job_id, |w| w.job_id)
            .is_err()
            || r.job_id == r.worker_job_id
        {
            return Err(Error::Dependency);
        }
        add(r.job_id, &r.member_id, TeamRole::Reviewer)?;
    }
    members.sort_by(|a, b| a.member_id.cmp(&b.member_id));
    Ok(members)
}

fn route_ok(d: &ConnectorDescriptor, role: TeamRole) -> bool {
    let (id, max_artifacts) = match role {
        TeamRole::Worker => ("awb-synthetic-artifact-worker", 1),
        TeamRole::Reviewer => ("awb-synthetic-reviewer", 0),
    };
    let c = &d.capabilities;
    d.validate().is_ok()
        && d.id == id
        && d.version == "v2"
        && d.profile == "isolated-fixture"
        && c.mode == ConnectorMode::SyntheticProcess
        && c.max_sensitivity == Sensitivity::Public
        && c.structured_events
        && c.supports_cancel
        && c.allowed_channels == BTreeSet::from([OutputChannel::Agent])
        && c.max_events == 64
        && c.max_output_bytes == 8192
        && c.max_artifacts == max_artifacts
        && c.timeout_ms == 3000
}

impl FanoutReviewGraph {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workspace_epoch: &str,
        project_id: &str,
        goal_id: &str,
        run_id: &str,
        mut draft: FanoutGraphDraft,
        worker: ConnectorDescriptor,
        reviewer: ConnectorDescriptor,
        fixture_sha256: &str,
    ) -> Result<Self> {
        counts(&draft.workers, &draft.reviewers)?;
        draft.workers.sort_by_key(|n| n.job_id);
        draft.reviewers.sort_by_key(|n| n.job_id);
        let members = canonical_roster(&draft.workers, &draft.reviewers)?;
        let graph = Self(FanoutFields {
            format: FORMAT.into(),
            workspace_epoch: workspace_epoch.into(),
            project_id: project_id.into(),
            goal_id: goal_id.into(),
            run_id: run_id.into(),
            members,
            workers: draft.workers,
            reviewers: draft.reviewers,
            worker_descriptor: worker,
            reviewer_descriptor: reviewer,
            fixture_sha256: fixture_sha256.into(),
        });
        graph.validate()?;
        Ok(graph)
    }
    pub fn validate(&self) -> Result<()> {
        let g = &self.0;
        if g.format != FORMAT || !wire::hex(&g.fixture_sha256, 64) {
            return Err(Error::Identifier);
        }
        if !wire::hex(&g.workspace_epoch, 32)
            || !wire::id(&g.project_id)
            || !wire::id(&g.goal_id)
            || !wire::id(&g.run_id)
        {
            return Err(Error::Scope);
        }
        let expected = canonical_roster(&g.workers, &g.reviewers)?;
        if g.members != expected {
            return Err(Error::Role);
        }
        if !route_ok(&g.worker_descriptor, TeamRole::Worker)
            || !route_ok(&g.reviewer_descriptor, TeamRole::Reviewer)
        {
            return Err(Error::Connector);
        }
        Ok(())
    }
    pub fn digest(&self) -> Result<String> {
        self.validate()?;
        wire::json_hash(self)
    }
    pub fn workspace_epoch(&self) -> &str {
        &self.0.workspace_epoch
    }
    pub fn project_id(&self) -> &str {
        &self.0.project_id
    }
    pub fn goal_id(&self) -> &str {
        &self.0.goal_id
    }
    pub fn run_id(&self) -> &str {
        &self.0.run_id
    }
    pub fn fixture_sha256(&self) -> &str {
        &self.0.fixture_sha256
    }
    pub fn worker_descriptor(&self) -> &ConnectorDescriptor {
        &self.0.worker_descriptor
    }
    pub fn reviewer_descriptor(&self) -> &ConnectorDescriptor {
        &self.0.reviewer_descriptor
    }
    pub fn members(&self) -> &[TeamMember] {
        &self.0.members
    }
    pub fn workers(&self) -> &[WorkerNode] {
        &self.0.workers
    }
    pub fn reviewers(&self) -> &[ReviewerNode] {
        &self.0.reviewers
    }
    pub fn job_ids(&self) -> Vec<u32> {
        let mut jobs: Vec<_> = self
            .workers()
            .iter()
            .map(|n| n.job_id)
            .chain(self.reviewers().iter().map(|n| n.job_id))
            .collect();
        jobs.sort_unstable();
        jobs
    }
    fn worker(&self, job: u32) -> Option<&WorkerNode> {
        self.workers()
            .binary_search_by_key(&job, |n| n.job_id)
            .ok()
            .map(|i| &self.workers()[i])
    }
    fn reviewer(&self, job: u32) -> Option<&ReviewerNode> {
        self.reviewers()
            .binary_search_by_key(&job, |n| n.job_id)
            .ok()
            .map(|i| &self.reviewers()[i])
    }
    pub fn role_for(&self, job_id: u32) -> Result<Role> {
        if self.worker(job_id).is_some() {
            Ok(Role::Worker)
        } else if self.reviewer(job_id).is_some() {
            Ok(Role::Reviewer)
        } else {
            Err(Error::Dependency)
        }
    }
    pub fn descriptor_for(&self, job_id: u32) -> Result<&ConnectorDescriptor> {
        Ok(match self.role_for(job_id)? {
            Role::Worker => self.worker_descriptor(),
            Role::Reviewer => self.reviewer_descriptor(),
            _ => return Err(Error::Role),
        })
    }
    pub fn predecessor(&self, job_id: u32) -> Result<Option<u32>> {
        if self.worker(job_id).is_some() {
            Ok(None)
        } else {
            Ok(Some(
                self.reviewer(job_id)
                    .ok_or(Error::Dependency)?
                    .worker_job_id,
            ))
        }
    }
    pub fn successors(&self, worker_job_id: u32) -> Result<Vec<u32>> {
        self.worker(worker_job_id).ok_or(Error::Dependency)?;
        Ok(self
            .reviewers()
            .iter()
            .filter(|n| n.worker_job_id == worker_job_id)
            .map(|n| n.job_id)
            .collect())
    }
    pub fn task_scope(&self, job_id: u32, attempt: u32) -> Result<AttemptScope> {
        let (member_id, step) = if let Some(n) = self.worker(job_id) {
            (&n.member_id, AgentStep::Work)
        } else {
            (
                &self.reviewer(job_id).ok_or(Error::Dependency)?.member_id,
                AgentStep::Review,
            )
        };
        let scope = AttemptScope {
            workspace_epoch: self.workspace_epoch().into(),
            project_id: self.project_id().into(),
            goal_id: self.goal_id().into(),
            run_id: self.run_id().into(),
            job_id,
            member_id: member_id.clone(),
            step,
            attempt,
        };
        scope.validate()?;
        Ok(scope)
    }
    /// Validate metadata-only reference for this specific reviewer. Not
    /// permission to read or proof of a real predecessor terminal record.
    pub fn validate_handoff_reference_for(
        &self,
        reviewer_job_id: u32,
        reference: &ArtifactRef,
    ) -> Result<()> {
        let worker_job_id = self
            .predecessor(reviewer_job_id)?
            .ok_or(Error::Dependency)?;
        reference.producer_identity()?;
        if reference.producer != self.task_scope(worker_job_id, reference.producer.attempt)?
            || reference.key.run_id != self.run_id()
            || reference.key.job_id != worker_job_id
            || reference.key.attempt != reference.producer.attempt
            || reference.key.name != RESULT_NAME
            || !wire::hex(&reference.sha256, 64)
            || reference.bytes == 0
            || reference.bytes > MAX_ARTIFACT as u64
            || reference.bytes > u64::from(self.worker_descriptor().capabilities.max_output_bytes)
            || reference.sensitivity != Sensitivity::Public
            || !reference.inherited_sources.is_empty()
            || !reference.upstream_artifacts.is_empty()
        {
            return Err(Error::Artifact);
        }
        Ok(())
    }
    pub fn validate_order(&self, order: &WireWorkOrder) -> Result<()> {
        self.validate()?;
        order.validate()?;
        let s = &order.scope;
        if *s != self.task_scope(s.job_id, s.attempt)? {
            return Err(Error::Scope);
        }
        if order.role != self.role_for(s.job_id)? {
            return Err(Error::Role);
        }
        if !order.sources.is_empty() {
            return Err(Error::Denied);
        }
        match self.predecessor(s.job_id)? {
            None => {
                if !order.depends.is_empty() || !order.handoffs.is_empty() {
                    return Err(Error::Dependency);
                }
                if !matches!(
                    order.instruction.as_str(),
                    "fixture:artifact-success"
                        | "fixture:artifact-review-fail"
                        | "fixture:timeout"
                        | "fixture:failed"
                        | "fixture:malformed"
                ) {
                    return Err(Error::Input);
                }
            }
            Some(worker_job_id) => {
                if order.depends != [worker_job_id] || order.handoffs.len() != 1 {
                    return Err(Error::Dependency);
                }
                if order.instruction != "fixture:review" {
                    return Err(Error::Input);
                }
                self.validate_handoff_reference_for(s.job_id, &order.handoffs[0].reference)?;
            }
        }
        Ok(())
    }
    pub fn validate_envelope(&self, envelope: &WireEnvelope) -> Result<()> {
        envelope.validate()?;
        self.validate_order(&envelope.work)?;
        if envelope.graph_sha256.as_deref() != Some(self.digest()?.as_str()) {
            return Err(Error::StaleReview);
        }
        if &envelope.connector != self.descriptor_for(envelope.identity.job_id)? {
            return Err(Error::Connector);
        }
        Ok(())
    }
}

/// Compatibility union serializes the *exact* inner graph shape (no new tag
/// or wrapper). Each inner custom decoder is strict and checks its distinct
/// format marker. The old fixed graph digest/receipt bindings remain intact.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ReviewPlan {
    Fixed(FixedReviewGraph),
    Fanout(FanoutReviewGraph),
}

impl ReviewPlan {
    pub fn as_fixed(&self) -> Option<&FixedReviewGraph> {
        match self {
            Self::Fixed(g) => Some(g),
            Self::Fanout(_) => None,
        }
    }
    pub fn as_fanout(&self) -> Option<&FanoutReviewGraph> {
        match self {
            Self::Fixed(_) => None,
            Self::Fanout(g) => Some(g),
        }
    }
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Fixed(g) => g.validate(),
            Self::Fanout(g) => g.validate(),
        }
    }
    pub fn digest(&self) -> Result<String> {
        match self {
            Self::Fixed(g) => g.digest(),
            Self::Fanout(g) => g.digest(),
        }
    }
    pub fn workspace_epoch(&self) -> &str {
        match self {
            Self::Fixed(g) => g.workspace_epoch(),
            Self::Fanout(g) => g.workspace_epoch(),
        }
    }
    pub fn project_id(&self) -> &str {
        match self {
            Self::Fixed(g) => g.project_id(),
            Self::Fanout(g) => g.project_id(),
        }
    }
    pub fn goal_id(&self) -> &str {
        match self {
            Self::Fixed(g) => g.goal_id(),
            Self::Fanout(g) => g.goal_id(),
        }
    }
    pub fn run_id(&self) -> &str {
        match self {
            Self::Fixed(g) => g.run_id(),
            Self::Fanout(g) => g.run_id(),
        }
    }
    pub fn fixture_sha256(&self) -> &str {
        match self {
            Self::Fixed(g) => g.fixture_sha256(),
            Self::Fanout(g) => g.fixture_sha256(),
        }
    }
    pub fn worker_descriptor(&self) -> &ConnectorDescriptor {
        match self {
            Self::Fixed(g) => g.worker_descriptor(),
            Self::Fanout(g) => g.worker_descriptor(),
        }
    }
    pub fn reviewer_descriptor(&self) -> &ConnectorDescriptor {
        match self {
            Self::Fixed(g) => g.reviewer_descriptor(),
            Self::Fanout(g) => g.reviewer_descriptor(),
        }
    }
    pub fn job_ids(&self) -> Vec<u32> {
        match self {
            Self::Fixed(_) => vec![WORKER_JOB, REVIEWER_JOB],
            Self::Fanout(g) => g.job_ids(),
        }
    }
    pub fn role_for(&self, job_id: u32) -> Result<Role> {
        match self {
            Self::Fixed(_) => match job_id {
                WORKER_JOB => Ok(Role::Worker),
                REVIEWER_JOB => Ok(Role::Reviewer),
                _ => Err(Error::Dependency),
            },
            Self::Fanout(g) => g.role_for(job_id),
        }
    }
    pub fn descriptor_for(&self, job_id: u32) -> Result<&ConnectorDescriptor> {
        Ok(match self.role_for(job_id)? {
            Role::Worker => self.worker_descriptor(),
            Role::Reviewer => self.reviewer_descriptor(),
            _ => return Err(Error::Role),
        })
    }
    pub fn predecessor(&self, job_id: u32) -> Result<Option<u32>> {
        match self {
            Self::Fixed(_) => match job_id {
                WORKER_JOB => Ok(None),
                REVIEWER_JOB => Ok(Some(WORKER_JOB)),
                _ => Err(Error::Dependency),
            },
            Self::Fanout(g) => g.predecessor(job_id),
        }
    }
    pub fn successors(&self, worker_job_id: u32) -> Result<Vec<u32>> {
        match self {
            Self::Fixed(_) if worker_job_id == WORKER_JOB => Ok(vec![REVIEWER_JOB]),
            Self::Fixed(_) => Err(Error::Dependency),
            Self::Fanout(g) => g.successors(worker_job_id),
        }
    }
    pub fn task_scope(&self, job_id: u32, attempt: u32) -> Result<AttemptScope> {
        match self {
            Self::Fixed(g) => g.task_scope(job_id, attempt),
            Self::Fanout(g) => g.task_scope(job_id, attempt),
        }
    }
    pub fn validate_handoff_reference_for(
        &self,
        reviewer_job_id: u32,
        reference: &ArtifactRef,
    ) -> Result<()> {
        match self {
            Self::Fixed(g) if reviewer_job_id == REVIEWER_JOB => {
                g.validate_handoff_reference(reference)
            }
            Self::Fixed(_) => Err(Error::Dependency),
            Self::Fanout(g) => g.validate_handoff_reference_for(reviewer_job_id, reference),
        }
    }
    pub fn validate_order(&self, order: &WireWorkOrder) -> Result<()> {
        match self {
            Self::Fixed(g) => g.validate_order(order),
            Self::Fanout(g) => g.validate_order(order),
        }
    }
    pub fn validate_envelope(&self, envelope: &WireEnvelope) -> Result<()> {
        match self {
            Self::Fixed(g) => g.validate_envelope(envelope),
            Self::Fanout(g) => g.validate_envelope(envelope),
        }
    }
}
