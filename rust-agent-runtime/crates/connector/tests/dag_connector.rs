//! Actual isolated bundled worker/reviewer child tests; no real provider,
//! filesystem inputs to the child, tool execution or arbitrary process.
#![cfg(target_os = "linux")]
use awb_agent_contract::{
    AgentStep, ArtifactKey, AttemptScope, ConnectorDescriptor, FixedReviewGraph, ReviewCatalog,
    Role, UnknownReason, WorkOrderDraft, sha256,
};
use awb_durable_agent_ledger::{
    Ledger, Limits, Phase, RequestKey, RouteGrant, SyntheticWorker, Terminal,
};
use awb_synthetic_agent_cli::{
    ConnectorError, FIXTURE_MARKER, RESULT_ARTIFACT_NAME, REVIEW_FAIL_MARKER, ReviewReason,
    SyntheticConnector, Verdict, artifact_worker_descriptor, descriptor, fixture_digest,
    reviewer_descriptor,
};
use std::{collections::BTreeSet, fs, path::PathBuf, sync::atomic::AtomicBool};

const WORKSPACE: &str = "0123456789abcdef0123456789abcdef";
const CLIENT: &str = "f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0";
fn key(seq: u64) -> RequestKey {
    RequestKey::new(CLIENT, seq).unwrap()
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "awb-dag-connector-{}-{}",
            std::process::id(),
            sha256(&nonce)
        ));
        fs::create_dir(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        fs::create_dir(dir.join("empty")).unwrap();
        Self(dir)
    }
    fn connector(&self) -> (SyntheticConnector, String) {
        let exe = PathBuf::from(env!("CARGO_BIN_EXE_awb-mock-agent"))
            .canonicalize()
            .unwrap();
        let digest = fixture_digest(&exe).unwrap();
        (
            SyntheticConnector::new(&exe, digest, &self.0.join("empty")).unwrap(),
            digest.iter().map(|x| format!("{x:02x}")).collect(),
        )
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scope(job_id: u32, member: &str, step: AgentStep) -> AttemptScope {
    AttemptScope {
        workspace_epoch: WORKSPACE.into(),
        project_id: "project".into(),
        goal_id: "goal".into(),
        run_id: "run".into(),
        job_id,
        member_id: member.into(),
        step,
        attempt: 1,
    }
}
fn setup(temp: &Temp, pinned_graph: bool, fixture_sha: &str) -> (Ledger, ReviewCatalog) {
    let w = artifact_worker_descriptor();
    let r = reviewer_descriptor();
    let mut catalog = ReviewCatalog::new(WORKSPACE, "project", "goal").unwrap();
    catalog.register_connector(w.clone()).unwrap();
    catalog.register_connector(r.clone()).unwrap();
    let grants = vec![
        RouteGrant::synthetic(&w, 1).unwrap(),
        RouteGrant::synthetic(&r, 1).unwrap(),
    ];
    let limits = Limits {
        per_project: 1,
        global: 1,
    };
    let ledger = if pinned_graph {
        let graph = FixedReviewGraph::new(
            WORKSPACE,
            "project",
            "goal",
            "run",
            "producer",
            "reviewer",
            w,
            r,
            fixture_sha,
        )
        .unwrap();
        Ledger::create_with_plan(
            &temp.0.join("ledger.sqlite"),
            WORKSPACE,
            limits,
            grants,
            graph,
        )
        .unwrap()
    } else {
        Ledger::create(&temp.0.join("ledger.sqlite"), WORKSPACE, limits, grants).unwrap()
    };
    (ledger, catalog)
}
fn admit(
    ledger: &mut Ledger,
    catalog: &mut ReviewCatalog,
    s: AttemptScope,
    route: ConnectorDescriptor,
    instruction: &str,
    handoff: Option<ArtifactKey>,
    seq: u64,
) -> SyntheticWorker {
    let deps = handoff.as_ref().map(|h| vec![h.job_id]).unwrap_or_default();
    let order = catalog
        .review_work_order(WorkOrderDraft {
            scope: s.clone(),
            role: if s.step == AgentStep::Review {
                Role::Reviewer
            } else {
                Role::Worker
            },
            title: "fixed public synthetic test".into(),
            instruction: instruction.into(),
            acceptance: "validate exact reviewed result".into(),
            depends: deps,
            source_keys: vec![],
            handoff_keys: handoff.into_iter().collect(),
        })
        .unwrap();
    let spec = catalog
        .approve_launch(
            order,
            &s,
            (&route.id, &route.version, &route.profile),
            &format!("{seq:032x}"),
        )
        .unwrap();
    let mut prepared = ledger.reserve(key(seq), spec, 1).unwrap().prepared.unwrap();
    let permit = ledger
        .activate(key(seq + 1), &mut prepared, catalog)
        .unwrap()
        .permit
        .unwrap();
    ledger.begin_synthetic(permit, catalog).unwrap()
}
fn produce(
    ledger: &mut Ledger,
    catalog: &mut ReviewCatalog,
    connector: &SyntheticConnector,
    scenario: &str,
) -> awb_agent_contract::ArtifactRef {
    let worker = admit(
        ledger,
        catalog,
        scope(1, "producer", AgentStep::Work),
        artifact_worker_descriptor(),
        scenario,
        None,
        1,
    );
    let identity = worker.identity().clone();
    let launch = worker.envelope().launch_sha256.clone();
    let run = connector.run(worker, &AtomicBool::new(false));
    assert!(run.process_spawned());
    assert_eq!(run.error(), None);
    assert_eq!(ledger.runs()[0].phase(), Phase::Running);
    let done = run.settle(ledger).unwrap();
    assert_eq!(
        done.settlement.phase,
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
    let artifact = done.declared_artifact().unwrap();
    let text = done.text().unwrap();
    assert_eq!(artifact.name, RESULT_ARTIFACT_NAME);
    assert_eq!(artifact.bytes, text.len() as u64);
    assert_eq!(artifact.sha256, sha256(text.as_bytes()));
    assert!(done.review_verdict().is_none());
    let receipt = done
        .settlement
        .report
        .as_ref()
        .unwrap()
        .completion()
        .unwrap();
    assert_eq!(receipt.identity(), &identity);
    assert_eq!(receipt.launch_sha256(), launch);
    assert_eq!(
        receipt.event_sha256(),
        ledger.runs()[0].event_sha256().unwrap()
    );
    let readers = BTreeSet::from(["reviewer".into()]);
    // Candidate text/prose is not authority; exact declaration body only.
    assert!(
        catalog
            .approve_handoff(
                receipt,
                RESULT_ARTIFACT_NAME,
                "tampered public bytes".into(),
                readers.clone()
            )
            .is_err()
    );
    let reference = catalog
        .approve_handoff(receipt, RESULT_ARTIFACT_NAME, text.into(), readers)
        .unwrap();
    assert_eq!(reference.producer_identity().unwrap(), identity);
    assert_eq!(reference.producer_launch_sha256, launch);
    assert_eq!(reference.producer_event_sha256, receipt.event_sha256());
    assert_eq!(reference.sha256, artifact.sha256);
    reference
}
#[test]
fn fixed_graph_runs_distinct_real_fake_children_and_exact_typed_verdict() {
    assert_eq!(descriptor().capabilities.max_artifacts, 0);
    assert_eq!(artifact_worker_descriptor().capabilities.max_artifacts, 1);
    assert_eq!(reviewer_descriptor().capabilities.max_artifacts, 0);
    for (scenario, status, reason, expected_text) in [
        (
            "fixture:artifact-success",
            Verdict::Pass,
            ReviewReason::ExpectedMarker,
            FIXTURE_MARKER,
        ),
        (
            "fixture:artifact-review-fail",
            Verdict::Fail,
            ReviewReason::MarkerMismatch,
            REVIEW_FAIL_MARKER,
        ),
    ] {
        let temp = Temp::new();
        let (connector, fixture_sha) = temp.connector();
        let (mut ledger, mut catalog) = setup(&temp, true, &fixture_sha);
        let reference = produce(&mut ledger, &mut catalog, &connector, scenario);
        assert_eq!(reference.sha256, sha256(expected_text.as_bytes()));
        let reviewer = admit(
            &mut ledger,
            &mut catalog,
            scope(2, "reviewer", AgentStep::Review),
            reviewer_descriptor(),
            "fixture:review",
            Some(reference.key.clone()),
            3,
        );
        assert_ne!(
            reviewer.identity().dispatch_id,
            reference.producer_dispatch_id
        );
        let run = connector.run(reviewer, &AtomicBool::new(false));
        assert!(run.process_spawned());
        assert!(run.root_exit_observed());
        assert_eq!(run.error(), None);
        assert_eq!(ledger.runs()[1].phase(), Phase::Running);
        let result = run.settle(&mut ledger).unwrap();
        // A failed review verdict is a successful completed review process,
        // not agent process failure or automatic approval to revise.
        assert_eq!(
            result.settlement.phase,
            Phase::Terminal {
                outcome: Terminal::Completed
            }
        );
        assert!(result.text().is_none());
        assert!(result.declared_artifact().is_none());
        let v = result.review_verdict().unwrap();
        assert_eq!(v.verdict, status);
        assert_eq!(v.reason, reason);
        assert!(v.reviewed_artifact == reference.key);
        assert_eq!(v.reviewed_sha256, reference.sha256);
        assert_eq!(v.producer, reference.producer_identity().unwrap());
        assert_eq!(v.producer_launch_sha256, reference.producer_launch_sha256);
        assert_eq!(v.producer_event_sha256, reference.producer_event_sha256);
        assert_eq!(ledger.dispatch_commits(), 2);
        assert_eq!(ledger.active_slots(None), 0);
    }
}
#[test]
fn invalid_worker_declaration_never_becomes_handoff_or_completed() {
    for scenario in [
        "fixture:artifact-missing",
        "fixture:artifact-wrong-name",
        "fixture:artifact-wrong-size",
        "fixture:artifact-wrong-hash",
        "fixture:artifact-duplicate",
        "fixture:artifact-wrong-body",
    ] {
        let temp = Temp::new();
        let (connector, fixture_sha) = temp.connector();
        // Adversarial fixture-only instruction; not part of production graph.
        let (mut ledger, mut catalog) = setup(&temp, false, &fixture_sha);
        let worker = admit(
            &mut ledger,
            &mut catalog,
            scope(1, "producer", AgentStep::Work),
            artifact_worker_descriptor(),
            scenario,
            None,
            1,
        );
        let run = connector.run(worker, &AtomicBool::new(false));
        assert!(run.process_spawned(), "{scenario}");
        assert_eq!(run.error(), Some(ConnectorError::Protocol), "{scenario}");
        let result = run.settle(&mut ledger).unwrap();
        assert_eq!(
            result.settlement.phase,
            Phase::Unknown {
                reason: UnknownReason::ProtocolViolation
            },
            "{scenario}"
        );
        assert!(result.settlement.report.is_none());
        assert!(result.text().is_none());
        assert!(result.declared_artifact().is_none());
        assert!(result.review_verdict().is_none());
        assert_eq!(ledger.dispatch_commits(), 1);
    }
}
#[test]
fn review_wrong_producer_digest_or_verdict_cannot_publish() {
    for scenario in [
        "fixture:review-wrong-hash",
        "fixture:review-wrong-producer",
        "fixture:review-wrong-event",
        "fixture:review-wrong-launch",
        "fixture:review-wrong-artifact",
        "fixture:review-wrong-verdict",
        "fixture:review-duplicate-field",
        "fixture:review-extra-field",
        "fixture:review-artifact",
    ] {
        let temp = Temp::new();
        let (connector, fixture_sha) = temp.connector();
        let (mut ledger, mut catalog) = setup(&temp, false, &fixture_sha);
        let reference = produce(
            &mut ledger,
            &mut catalog,
            &connector,
            "fixture:artifact-success",
        );
        let reviewer = admit(
            &mut ledger,
            &mut catalog,
            scope(2, "reviewer", AgentStep::Review),
            reviewer_descriptor(),
            scenario,
            Some(reference.key),
            3,
        );
        let run = connector.run(reviewer, &AtomicBool::new(false));
        assert!(run.process_spawned(), "{scenario}");
        assert_eq!(run.error(), Some(ConnectorError::Protocol), "{scenario}");
        let result = run.settle(&mut ledger).unwrap();
        assert_eq!(
            result.settlement.phase,
            Phase::Unknown {
                reason: UnknownReason::ProtocolViolation
            },
            "{scenario}"
        );
        assert!(result.settlement.report.is_none());
        assert!(result.text().is_none());
        assert!(result.declared_artifact().is_none());
        assert!(result.review_verdict().is_none());
        assert_eq!(ledger.dispatch_commits(), 2);
    }
}
#[test]
fn wrong_worker_role_scope_or_unrecognized_instruction_never_spawn() {
    for (job, route, instruction) in [
        (3, artifact_worker_descriptor(), "fixture:artifact-success"),
        (
            1,
            artifact_worker_descriptor(),
            "unapproved arbitrary instruction",
        ),
        (1, reviewer_descriptor(), "fixture:review"),
    ] {
        let temp = Temp::new();
        let (connector, fixture_sha) = temp.connector();
        let (mut ledger, mut catalog) = setup(&temp, false, &fixture_sha);
        let worker = admit(
            &mut ledger,
            &mut catalog,
            scope(job, "producer", AgentStep::Work),
            route,
            instruction,
            None,
            1,
        );
        let run = connector.run(worker, &AtomicBool::new(false));
        assert!(!run.process_spawned());
        assert!(!run.cleanup_root_reaped());
        assert_eq!(run.error(), Some(ConnectorError::InvalidEnvelope));
        let result = run.settle(&mut ledger).unwrap();
        assert!(matches!(result.settlement.phase, Phase::Unknown { .. }));
        assert!(result.text().is_none());
        assert!(result.review_verdict().is_none());
    }
}
#[test]
fn durable_stop_fences_late_worker_artifact_and_reviewer_result() {
    let temp = Temp::new();
    let (connector, fixture_sha) = temp.connector();
    let (mut ledger, mut catalog) = setup(&temp, true, &fixture_sha);
    let reference = produce(
        &mut ledger,
        &mut catalog,
        &connector,
        "fixture:artifact-success",
    );
    let reviewer = admit(
        &mut ledger,
        &mut catalog,
        scope(2, "reviewer", AgentStep::Review),
        reviewer_descriptor(),
        "fixture:review",
        Some(reference.key),
        3,
    );
    let identity = reviewer.identity().clone();
    let run = connector.run(reviewer, &AtomicBool::new(false));
    assert_eq!(run.error(), None);
    ledger.stop(key(5), &identity).unwrap();
    let result = run.settle(&mut ledger).unwrap();
    assert_eq!(
        result.settlement.phase,
        Phase::Unknown {
            reason: UnknownReason::CancelledUnconfirmed
        }
    );
    assert!(result.review_verdict().is_none());
    assert!(result.declared_artifact().is_none());
    assert!(result.settlement.report.is_none());

    let temp = Temp::new();
    let (connector, fixture_sha) = temp.connector();
    let (mut ledger, mut catalog) = setup(&temp, true, &fixture_sha);
    let worker = admit(
        &mut ledger,
        &mut catalog,
        scope(1, "producer", AgentStep::Work),
        artifact_worker_descriptor(),
        "fixture:artifact-success",
        None,
        1,
    );
    let identity = worker.identity().clone();
    let run = connector.run(worker, &AtomicBool::new(false));
    assert_eq!(run.error(), None);
    ledger.stop(key(3), &identity).unwrap();
    let result = run.settle(&mut ledger).unwrap();
    assert_eq!(
        result.settlement.phase,
        Phase::Unknown {
            reason: UnknownReason::CancelledUnconfirmed
        }
    );
    assert!(result.declared_artifact().is_none());
    assert!(result.text().is_none());
    assert!(result.settlement.report.is_none());
}

#[test]
fn production_worker_failure_does_not_issue_handoff_evidence() {
    for (scenario, phase) in [
        (
            "fixture:failed",
            Phase::Terminal {
                outcome: Terminal::Failed {
                    reason: awb_agent_contract::FailureReason::AgentError,
                },
            },
        ),
        (
            "fixture:malformed",
            Phase::Unknown {
                reason: UnknownReason::ProtocolViolation,
            },
        ),
        (
            "fixture:timeout",
            Phase::Unknown {
                reason: UnknownReason::TimedOut,
            },
        ),
    ] {
        let temp = Temp::new();
        let (connector, fixture_sha) = temp.connector();
        let (mut ledger, mut catalog) = setup(&temp, true, &fixture_sha);
        let worker = admit(
            &mut ledger,
            &mut catalog,
            scope(1, "producer", AgentStep::Work),
            artifact_worker_descriptor(),
            scenario,
            None,
            1,
        );
        let run = connector.run(worker, &AtomicBool::new(false));
        assert!(run.process_spawned(), "{scenario}");
        let result = run.settle(&mut ledger).unwrap();
        assert_eq!(result.settlement.phase, phase, "{scenario}");
        assert!(result.settlement.report.is_none());
        assert!(result.declared_artifact().is_none());
        assert!(result.review_verdict().is_none());
        assert!(result.text().is_none());
        assert_eq!(ledger.dispatch_commits(), 1);
    }
}
