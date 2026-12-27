//! A deliberately fixed, immutable two-node DAG for synthetic collaboration.
//! Decoding or hashing a graph does not authorize a launch or handoff.
use crate::{
    AgentStep, ArtifactRef, AttemptScope, ConnectorDescriptor, ConnectorMode, Error, MAX_ARTIFACT,
    OutputChannel, Result, Role, Sensitivity, WireEnvelope, WireWorkOrder, wire,
};
use serde::{Deserialize, Deserializer, Serialize};
use std::{collections::BTreeSet, fmt};

const FORMAT: &str = "awb-fixed-review-graph-v1";
const RESULT_NAME: &str = "result.txt";
pub const WORKER_JOB: u32 = 1;
pub const REVIEWER_JOB: u32 = 2;

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GraphFields {
    format: String,
    workspace_epoch: String,
    project_id: String,
    goal_id: String,
    run_id: String,
    worker_member: String,
    reviewer_member: String,
    worker_descriptor: ConnectorDescriptor,
    reviewer_descriptor: ConnectorDescriptor,
    fixture_sha256: String,
}

/// The approved-plan data shape: worker job 1 has no dependencies;
/// reviewer job 2 depends on exactly job 1. No cycle or alternate edge can
/// be expressed. Host persists the exact graph digest and checks terminal
/// source evidence under the durable ledger's owner/CAS. Local executable
/// pin verification remains the trusted supervisor's job.
#[derive(Clone, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct FixedReviewGraph(GraphFields);

impl fmt::Debug for FixedReviewGraph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FixedReviewGraph([REDACTED])")
    }
}
impl<'de> Deserialize<'de> for FixedReviewGraph {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let graph = Self(GraphFields::deserialize(deserializer)?);
        graph.validate().map_err(serde::de::Error::custom)?;
        Ok(graph)
    }
}
impl FixedReviewGraph {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workspace_epoch: &str,
        project_id: &str,
        goal_id: &str,
        run_id: &str,
        worker_member: &str,
        reviewer_member: &str,
        worker: ConnectorDescriptor,
        reviewer: ConnectorDescriptor,
        fixture_sha256: &str,
    ) -> Result<Self> {
        let graph = Self(GraphFields {
            format: FORMAT.into(),
            workspace_epoch: workspace_epoch.into(),
            project_id: project_id.into(),
            goal_id: goal_id.into(),
            run_id: run_id.into(),
            worker_member: worker_member.into(),
            reviewer_member: reviewer_member.into(),
            worker_descriptor: worker,
            reviewer_descriptor: reviewer,
            fixture_sha256: fixture_sha256.into(),
        });
        graph.validate()?;
        Ok(graph)
    }
    pub fn validate(&self) -> Result<()> {
        if self.0.format != FORMAT || !wire::hex(&self.0.fixture_sha256, 64) {
            return Err(Error::Identifier);
        }
        self.scope(WORKER_JOB, 1)?;
        self.scope(REVIEWER_JOB, 1)?;
        // Distinct member IDs, conservatively reject case-only aliases.
        // These synthetic identities are not proof of independent real models.
        if self
            .0
            .worker_member
            .eq_ignore_ascii_case(&self.0.reviewer_member)
        {
            return Err(Error::Role);
        }
        let w = &self.0.worker_descriptor;
        let r = &self.0.reviewer_descriptor;
        for d in [w, r] {
            d.validate()?;
            if d.capabilities.mode != ConnectorMode::SyntheticProcess
                || d.capabilities.max_sensitivity != Sensitivity::Public
                || d.capabilities.allowed_channels != BTreeSet::from([OutputChannel::Agent])
                || d.capabilities.max_output_bytes > 8192
            {
                return Err(Error::Connector);
            }
        }
        if w.id.eq_ignore_ascii_case(&r.id)
            || w.capabilities.max_artifacts != 1
            || r.capabilities.max_artifacts != 0
            || w.capabilities.max_events < 4
            || r.capabilities.max_events < 3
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
    pub fn worker_descriptor(&self) -> &ConnectorDescriptor {
        &self.0.worker_descriptor
    }
    pub fn reviewer_descriptor(&self) -> &ConnectorDescriptor {
        &self.0.reviewer_descriptor
    }
    pub fn fixture_sha256(&self) -> &str {
        &self.0.fixture_sha256
    }
    fn scope(&self, job_id: u32, attempt: u32) -> Result<AttemptScope> {
        let (member, step) = match job_id {
            WORKER_JOB => (&self.0.worker_member, AgentStep::Work),
            REVIEWER_JOB => (&self.0.reviewer_member, AgentStep::Review),
            _ => return Err(Error::Dependency),
        };
        let s = AttemptScope {
            workspace_epoch: self.0.workspace_epoch.clone(),
            project_id: self.0.project_id.clone(),
            goal_id: self.0.goal_id.clone(),
            run_id: self.0.run_id.clone(),
            job_id,
            member_id: member.clone(),
            step,
            attempt,
        };
        s.validate()?;
        Ok(s)
    }
    pub fn task_scope(&self, job_id: u32, attempt: u32) -> Result<AttemptScope> {
        self.validate()?;
        self.scope(job_id, attempt)
    }
    pub fn validate_order(&self, order: &WireWorkOrder) -> Result<()> {
        self.validate()?;
        order.validate()?;
        let scope = &order.scope;
        if *scope != self.scope(scope.job_id, scope.attempt)? {
            return Err(Error::Scope);
        }
        if !order.sources.is_empty() {
            return Err(Error::Denied);
        }
        match scope.job_id {
            WORKER_JOB => {
                if order.role != Role::Worker {
                    return Err(Error::Role);
                }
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
            REVIEWER_JOB => {
                if order.role != Role::Reviewer {
                    return Err(Error::Role);
                }
                if order.depends != [WORKER_JOB] || order.handoffs.len() != 1 {
                    return Err(Error::Dependency);
                }
                if order.instruction != "fixture:review" {
                    return Err(Error::Input);
                }
                self.validate_handoff_reference(&order.handoffs[0].reference)?;
            }
            _ => return Err(Error::Dependency),
        }
        Ok(())
    }
    /// Validate the metadata-only persisted predecessor link without claiming
    /// the body or a completed dispatch has been recovered. The ledger still
    /// checks actual terminal evidence, and a new catalog cannot synthesize a
    /// live artifact from this reference.
    pub fn validate_handoff_reference(&self, artifact: &ArtifactRef) -> Result<()> {
        self.validate()?;
        artifact.producer_identity()?;
        if artifact.producer != self.scope(WORKER_JOB, artifact.producer.attempt)?
            || artifact.key.run_id != self.0.run_id
            || artifact.key.job_id != WORKER_JOB
            || artifact.key.attempt != artifact.producer.attempt
            || artifact.key.name != RESULT_NAME
            || !wire::hex(&artifact.sha256, 64)
            || artifact.bytes == 0
            || artifact.bytes > MAX_ARTIFACT as u64
            || artifact.bytes > u64::from(self.0.worker_descriptor.capabilities.max_output_bytes)
            || artifact.sensitivity != Sensitivity::Public
            || !artifact.inherited_sources.is_empty()
            || !artifact.upstream_artifacts.is_empty()
        {
            return Err(Error::Artifact);
        }
        Ok(())
    }
    /// Checks exact immutable assignments, dependency edge, selected artifact
    /// integrity/declared producer and enrolled descriptor. This is validity,
    /// not authorization: the ledger separately proves the predecessor's
    /// actual terminal event/launch digests against the committed run.
    pub fn validate_envelope(&self, envelope: &WireEnvelope) -> Result<()> {
        envelope.validate()?;
        self.validate_order(&envelope.work)?;
        let expected = match envelope.work.scope.job_id {
            WORKER_JOB => self.worker_descriptor(),
            REVIEWER_JOB => self.reviewer_descriptor(),
            _ => return Err(Error::Dependency),
        };
        if &envelope.connector != expected {
            return Err(Error::Connector);
        }
        Ok(())
    }
}
