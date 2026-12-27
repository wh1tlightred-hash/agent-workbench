//! Fixed public synthetic two-role route. Wire hashes and this validation
//! do not authorize dispatch: the trusted graph/catalog/ledger must first
//! approve the exact one-shot worker and immutable predecessor evidence.
use crate::{ConnectorError, FIXTURE_MARKER, Result, descriptor};
use awb_agent_contract::{
    AgentStep, ArtifactKey, ConnectorDescriptor, DispatchIdentity, Role, Sensitivity, WireEnvelope,
};
use serde::{Deserialize, Serialize};
use std::fmt;

pub const RESULT_ARTIFACT_NAME: &str = "result.txt";
pub const REVIEW_FAIL_MARKER: &str = "WORKBENCH_SYNTHETIC_NEEDS_REVIEW";

/// Separate route rather than widening the existing text-only descriptor.
pub fn artifact_worker_descriptor() -> ConnectorDescriptor {
    let mut d = descriptor();
    d.id = "awb-synthetic-artifact-worker".into();
    d.capabilities.max_artifacts = 1;
    d
}
/// No output artifacts, tools or private context are enabled on the reviewer.
pub fn reviewer_descriptor() -> ConnectorDescriptor {
    let mut d = descriptor();
    d.id = "awb-synthetic-reviewer".into();
    d
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixtureRoute {
    Legacy,
    ArtifactWorker,
    Reviewer,
}

/// Integrity/role checks shared by the trusted supervisor and the bundled
/// deterministic fake executable. This is not a new permission or launch API.
#[doc(hidden)]
pub fn validate_fixture_envelope(envelope: &WireEnvelope) -> Result<FixtureRoute> {
    envelope
        .validate()
        .map_err(|_| ConnectorError::InvalidEnvelope)?;
    if envelope.connector == descriptor() {
        return Ok(FixtureRoute::Legacy);
    }
    let work = &envelope.work;
    let scope = &work.scope;
    if envelope.connector == artifact_worker_descriptor() {
        // The production graph only permits its fixed scenario menu. Additional
        // fixed failure markers below are for adversarial synthetic tests.
        if scope.job_id != 1
            || scope.step != AgentStep::Work
            || work.role != Role::Worker
            || !work.depends.is_empty()
            || !work.sources.is_empty()
            || !work.handoffs.is_empty()
            || !matches!(
                work.instruction.as_str(),
                "fixture:artifact-success"
                    | "fixture:artifact-review-fail"
                    | "fixture:timeout"
                    | "fixture:failed"
                    | "fixture:malformed"
                    | "fixture:artifact-missing"
                    | "fixture:artifact-wrong-name"
                    | "fixture:artifact-wrong-hash"
                    | "fixture:artifact-wrong-size"
                    | "fixture:artifact-duplicate"
                    | "fixture:artifact-wrong-body"
            )
        {
            return Err(ConnectorError::InvalidEnvelope);
        }
        return Ok(FixtureRoute::ArtifactWorker);
    }
    if envelope.connector == reviewer_descriptor() {
        if scope.job_id != 2
            || scope.step != AgentStep::Review
            || work.role != Role::Reviewer
            || work.depends != [1]
            || !work.sources.is_empty()
            || work.handoffs.len() != 1
            || !matches!(
                work.instruction.as_str(),
                "fixture:review"
                    | "fixture:review-wrong-hash"
                    | "fixture:review-wrong-producer"
                    | "fixture:review-wrong-event"
                    | "fixture:review-wrong-launch"
                    | "fixture:review-wrong-artifact"
                    | "fixture:review-wrong-verdict"
                    | "fixture:review-duplicate-field"
                    | "fixture:review-extra-field"
                    | "fixture:review-artifact"
            )
        {
            return Err(ConnectorError::InvalidEnvelope);
        }
        let h = &work.handoffs[0];
        let r = &h.reference;
        if r.producer.job_id != 1
            || r.producer.step != AgentStep::Work
            || r.producer.member_id == scope.member_id
            || r.key.name != RESULT_ARTIFACT_NAME
            || r.sensitivity != Sensitivity::Public
            || !r.inherited_sources.is_empty()
            || !r.upstream_artifacts.is_empty()
            || !matches!(h.text.as_str(), FIXTURE_MARKER | REVIEW_FAIL_MARKER)
            || r.producer_identity().is_err()
        {
            return Err(ConnectorError::InvalidEnvelope);
        }
        return Ok(FixtureRoute::Reviewer);
    }
    Err(ConnectorError::WrongDescriptor)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedArtifactOutput {
    pub name: String,
    pub sha256: String,
    pub bytes: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewReason {
    ExpectedMarker,
    MarkerMismatch,
}

/// A deterministic review of exactly one admitted immutable artifact. This
/// typed result is not a new launch grant, and a negative verdict is distinct
/// from an unsuccessful process run.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewVerdict {
    pub reviewed_artifact: ArtifactKey,
    pub producer: DispatchIdentity,
    pub producer_launch_sha256: String,
    pub producer_event_sha256: String,
    pub reviewed_sha256: String,
    pub verdict: Verdict,
    pub reason: ReviewReason,
}
impl fmt::Debug for ReviewVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReviewVerdict")
            .field("verdict", &self.verdict)
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}
/// Recompute the expected verdict from exact reviewed bytes and provenance,
/// independently of a process response. Only the fixed fake child uses this
/// function to produce its answer; the supervisor checks that exact answer.
#[doc(hidden)]
pub fn expected_review_verdict(envelope: &WireEnvelope) -> Result<ReviewVerdict> {
    if validate_fixture_envelope(envelope)? != FixtureRoute::Reviewer {
        return Err(ConnectorError::InvalidEnvelope);
    }
    let h = &envelope.work.handoffs[0];
    let r = &h.reference;
    let expected = h.text == FIXTURE_MARKER;
    Ok(ReviewVerdict {
        reviewed_artifact: r.key.clone(),
        producer: r
            .producer_identity()
            .map_err(|_| ConnectorError::InvalidEnvelope)?,
        producer_launch_sha256: r.producer_launch_sha256.clone(),
        producer_event_sha256: r.producer_event_sha256.clone(),
        reviewed_sha256: r.sha256.clone(),
        verdict: if expected {
            Verdict::Pass
        } else {
            Verdict::Fail
        },
        reason: if expected {
            ReviewReason::ExpectedMarker
        } else {
            ReviewReason::MarkerMismatch
        },
    })
}
pub(crate) fn expected_artifact_text(instruction: &str) -> &'static str {
    if instruction == "fixture:artifact-review-fail" {
        REVIEW_FAIL_MARKER
    } else {
        FIXTURE_MARKER
    }
}
