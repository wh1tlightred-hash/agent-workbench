//! Actual synthetic v2 processes. Exercise arbitrary graph-assigned IDs,
//! equal-content distinct producers and separately approved fanout edges.
#![cfg(target_os = "linux")]
use awb_agent_contract::{
    AgentStep, ArtifactKey, ArtifactRef, AttemptScope, FanoutGraphDraft, FanoutReviewGraph,
    ReviewCatalog, ReviewPlan, ReviewerNode, Role, UnknownReason, WireEnvelope, WorkOrderDraft,
    WorkerNode, sha256,
};
use awb_durable_agent_ledger::{
    Error as LedgerError, Ledger, Limits, Phase, ReceiptStatus, RequestKey, RouteGrant,
    SyntheticWorker, Terminal,
};
use awb_synthetic_agent_cli::{
    ConnectorError, ConnectorSettlement, FIXTURE_MARKER, FixtureRoute, RESULT_ARTIFACT_NAME,
    REVIEW_FAIL_MARKER, ReviewReason, SyntheticConnector, Verdict, artifact_worker_descriptor,
    fixture_digest, multi_reviewer_descriptor, multi_worker_descriptor, reviewer_descriptor,
    validate_fixture_envelope,
};
use std::{fs, path::PathBuf, sync::atomic::AtomicBool};
const WORKSPACE: &str = "0123456789abcdef0123456789abcdef";
const CLIENT: &str = "f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0";
const A: u32 = 17;
const B: u32 = 81;
const R1: u32 = 101;
const R2: u32 = 103;
const R3: u32 = 509;
fn key(seq: u64) -> RequestKey {
    RequestKey::new(CLIENT, seq).unwrap()
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "awb-fanout-connector-{}-{}",
            std::process::id(),
            sha256(&nonce)
        ));
        fs::create_dir(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        fs::create_dir(dir.join("empty")).unwrap();
        Self(dir)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn setup(temp: &Temp) -> (SyntheticConnector, FanoutReviewGraph, ReviewCatalog, Ledger) {
    let exe = PathBuf::from(env!("CARGO_BIN_EXE_awb-mock-agent"))
        .canonicalize()
        .unwrap();
    let digest = fixture_digest(&exe).unwrap();
    let digest_hex: String = digest.iter().map(|x| format!("{x:02x}")).collect();
    let connector = SyntheticConnector::new(&exe, digest, &temp.0.join("empty")).unwrap();
    let worker = multi_worker_descriptor();
    let reviewer = multi_reviewer_descriptor();
    let graph = FanoutReviewGraph::new(
        WORKSPACE,
        "project",
        "goal",
        "fanout-run",
        FanoutGraphDraft {
            workers: vec![
                WorkerNode {
                    job_id: A,
                    member_id: "producer-a".into(),
                },
                WorkerNode {
                    job_id: B,
                    member_id: "producer-b".into(),
                },
            ],
            reviewers: vec![
                ReviewerNode {
                    job_id: R1,
                    member_id: "reviewer-1".into(),
                    worker_job_id: A,
                },
                ReviewerNode {
                    job_id: R2,
                    member_id: "reviewer-2".into(),
                    worker_job_id: A,
                },
                ReviewerNode {
                    job_id: R3,
                    member_id: "reviewer-3".into(),
                    worker_job_id: B,
                },
            ],
        },
        worker.clone(),
        reviewer.clone(),
        &digest_hex,
    )
    .unwrap();
    let mut catalog = ReviewCatalog::new(WORKSPACE, "project", "goal").unwrap();
    catalog.register_connector(worker.clone()).unwrap();
    catalog.register_connector(reviewer.clone()).unwrap();
    catalog.register_fanout_graph(&graph).unwrap();
    let ledger = Ledger::create_with_review_plan(
        &temp.0.join("ledger.sqlite"),
        WORKSPACE,
        Limits {
            per_project: 2,
            global: 2,
        },
        vec![
            RouteGrant::synthetic(&worker, 1).unwrap(),
            RouteGrant::synthetic(&reviewer, 1).unwrap(),
        ],
        ReviewPlan::Fanout(graph.clone()),
    )
    .unwrap();
    (connector, graph, catalog, ledger)
}
fn draft(s: AttemptScope, scenario: &str, handoff: Option<ArtifactKey>) -> WorkOrderDraft {
    WorkOrderDraft {
        role: if s.step == AgentStep::Review {
            Role::Reviewer
        } else {
            Role::Worker
        },
        scope: s,
        title: "fixed public fanout fixture".into(),
        instruction: scenario.into(),
        acceptance: "validate exact admitted public result".into(),
        depends: handoff.as_ref().map(|h| vec![h.job_id]).unwrap_or_default(),
        source_keys: vec![],
        handoff_keys: handoff.into_iter().collect(),
    }
}
fn admit(
    ledger: &mut Ledger,
    catalog: &mut ReviewCatalog,
    s: AttemptScope,
    scenario: &str,
    handoff: Option<ArtifactKey>,
    seq: u64,
) -> SyntheticWorker {
    let route = if s.step == AgentStep::Review {
        multi_reviewer_descriptor()
    } else {
        multi_worker_descriptor()
    };
    let order = catalog
        .review_work_order(draft(s.clone(), scenario, handoff))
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
    connector: &SyntheticConnector,
    graph: &FanoutReviewGraph,
    catalog: &mut ReviewCatalog,
    ledger: &mut Ledger,
    job: u32,
    scenario: &str,
    seq: u64,
) -> ConnectorSettlement {
    let worker = admit(
        ledger,
        catalog,
        graph.task_scope(job, 1).unwrap(),
        scenario,
        None,
        seq,
    );
    let run = connector.run(worker, &AtomicBool::new(false));
    assert!(run.process_spawned());
    run.settle(ledger).unwrap()
}
fn approve(
    graph: &FanoutReviewGraph,
    catalog: &mut ReviewCatalog,
    result: &ConnectorSettlement,
    reviewer: u32,
) -> ArtifactRef {
    assert_eq!(
        result.settlement.phase,
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
    let artifact = result.declared_artifact().unwrap();
    let text = result.text().unwrap();
    assert_eq!(artifact.name, RESULT_ARTIFACT_NAME);
    assert_eq!(artifact.sha256, sha256(text.as_bytes()));
    assert_eq!(artifact.bytes, text.len() as u64);
    let proof = result
        .settlement
        .report
        .as_ref()
        .unwrap()
        .completion()
        .unwrap();
    catalog
        .approve_fanout_handoff(graph, proof, RESULT_ARTIFACT_NAME, text.into(), reviewer)
        .unwrap()
}
fn assert_review(
    connector: &SyntheticConnector,
    worker: SyntheticWorker,
    ledger: &mut Ledger,
    expected: &ArtifactRef,
    expected_verdict: Verdict,
) {
    assert_eq!(
        validate_fixture_envelope(worker.envelope()).unwrap(),
        FixtureRoute::MultiReviewer
    );
    let reviewer_identity = worker.identity().clone();
    assert_ne!(reviewer_identity.dispatch_id, expected.producer_dispatch_id);
    let run = connector.run(worker, &AtomicBool::new(false));
    assert!(run.process_spawned());
    assert!(run.root_exit_observed());
    assert_eq!(run.error(), None);
    let result = run.settle(ledger).unwrap();
    assert_eq!(
        result.settlement.phase,
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
    assert!(result.text().is_none());
    assert!(result.declared_artifact().is_none());
    let v = result.review_verdict().unwrap();
    assert_eq!(v.verdict, expected_verdict);
    assert_eq!(
        v.reason,
        if expected_verdict == Verdict::Pass {
            ReviewReason::ExpectedMarker
        } else {
            ReviewReason::MarkerMismatch
        }
    );
    assert!(v.reviewed_artifact == expected.key);
    assert_eq!(v.reviewed_sha256, expected.sha256);
    assert_eq!(v.producer, expected.producer_identity().unwrap());
    assert_eq!(v.producer_launch_sha256, expected.producer_launch_sha256);
    assert_eq!(v.producer_event_sha256, expected.producer_event_sha256);
    let row = ledger
        .runs()
        .iter()
        .find(|r| r.identity() == &reviewer_identity)
        .unwrap();
    assert!(row.predecessor() == Some(expected));
}
/// Only to model untrusted alternate wire bytes for the shape-vs-graph test;
/// this does not create a reviewed WorkOrder, a permit, or authorize launch.
fn rehash(mut envelope: WireEnvelope) -> WireEnvelope {
    envelope.identity.work_sha256 = sha256(&serde_json::to_vec(&envelope.work).unwrap());
    envelope.launch_sha256 = envelope.computed_launch_sha256().unwrap();
    envelope
}

#[test]
fn equal_content_fanout_separate_approvals_and_actual_review_dispatches() {
    assert_eq!(artifact_worker_descriptor().version, "v1");
    assert_eq!(reviewer_descriptor().version, "v1");
    assert_eq!(multi_worker_descriptor().version, "v2");
    assert_eq!(multi_reviewer_descriptor().version, "v2");
    let tmp = Temp::new();
    let (connector, graph, mut catalog, mut ledger) = setup(&tmp);
    let aa = produce(
        &connector,
        &graph,
        &mut catalog,
        &mut ledger,
        A,
        "fixture:artifact-success",
        1,
    );
    let bb = produce(
        &connector,
        &graph,
        &mut catalog,
        &mut ledger,
        B,
        "fixture:artifact-success",
        3,
    );
    assert_eq!(aa.text(), Some(FIXTURE_MARKER));
    assert_eq!(bb.text(), Some(FIXTURE_MARKER));
    let a1 = approve(&graph, &mut catalog, &aa, R1);
    // Edge existence is not explicit approval of the sibling reader.
    assert!(
        catalog
            .review_work_order(draft(
                graph.task_scope(R2, 1).unwrap(),
                "fixture:review",
                Some(a1.key.clone())
            ))
            .is_err()
    );
    let proof_a = aa.settlement.report.as_ref().unwrap().completion().unwrap();
    // Identical result bytes do not grant this wrong producer's edge.
    assert!(
        catalog
            .approve_fanout_handoff(
                &graph,
                proof_a,
                RESULT_ARTIFACT_NAME,
                FIXTURE_MARKER.into(),
                R3
            )
            .is_err()
    );
    let a2 = approve(&graph, &mut catalog, &aa, R2);
    let b3 = approve(&graph, &mut catalog, &bb, R3);
    assert!(a1 == a2);
    assert_eq!(a1.sha256, b3.sha256);
    assert!(a1.key != b3.key);
    assert_ne!(a1.producer_dispatch_id, b3.producer_dispatch_id);
    assert!(
        catalog
            .review_work_order(draft(
                graph.task_scope(R1, 1).unwrap(),
                "fixture:review",
                Some(b3.key.clone())
            ))
            .is_err()
    );

    // Pin one actually authorized reviewer. Compare an internally consistent
    // alternate producer's raw wire shape with actual sealed topology.
    let first = admit(
        &mut ledger,
        &mut catalog,
        graph.task_scope(R1, 1).unwrap(),
        "fixture:review",
        Some(a1.key.clone()),
        5,
    );
    let mut substituted = first.envelope().clone();
    substituted.work.handoffs[0].reference = b3.clone();
    substituted.work.depends = vec![B];
    let substituted = rehash(substituted);
    assert!(substituted.validate().is_ok());
    assert_eq!(
        validate_fixture_envelope(&substituted).unwrap(),
        FixtureRoute::MultiReviewer
    );
    assert!(graph.validate_envelope(&substituted).is_err());

    let mut v1 = first.envelope().clone();
    v1.connector = reviewer_descriptor();
    v1.graph_sha256 = None;
    let v1 = rehash(v1);
    assert_eq!(
        validate_fixture_envelope(&v1),
        Err(ConnectorError::InvalidEnvelope)
    );
    assert_review(&connector, first, &mut ledger, &a1, Verdict::Pass);

    let second = admit(
        &mut ledger,
        &mut catalog,
        graph.task_scope(R2, 1).unwrap(),
        "fixture:review",
        Some(a2.key.clone()),
        7,
    );
    assert_review(&connector, second, &mut ledger, &a2, Verdict::Pass);
    let third = admit(
        &mut ledger,
        &mut catalog,
        graph.task_scope(R3, 1).unwrap(),
        "fixture:review",
        Some(b3.key.clone()),
        9,
    );
    assert_review(&connector, third, &mut ledger, &b3, Verdict::Pass);
    assert_eq!(ledger.dispatch_commits(), 5);
    assert_eq!(ledger.active_slots(None), 0);
    assert!(ledger.runs().iter().all(|r| r.phase()
        == Phase::Terminal {
            outcome: Terminal::Completed
        }));
}

#[test]
fn timeout_branch_does_not_unlock_its_reviewers_or_poison_independent_worker() {
    let tmp = Temp::new();
    let (connector, graph, mut catalog, mut ledger) = setup(&tmp);
    let failed = produce(
        &connector,
        &graph,
        &mut catalog,
        &mut ledger,
        A,
        "fixture:timeout",
        1,
    );
    assert_eq!(
        failed.settlement.phase,
        Phase::Unknown {
            reason: UnknownReason::TimedOut
        }
    );
    assert!(failed.settlement.report.is_none());
    assert!(failed.text().is_none());
    assert!(failed.declared_artifact().is_none());
    assert_eq!(ledger.active_slots(None), 1);
    assert!(
        catalog
            .review_work_order(draft(
                graph.task_scope(R1, 1).unwrap(),
                "fixture:review",
                None
            ))
            .is_err()
    );

    let other = produce(
        &connector,
        &graph,
        &mut catalog,
        &mut ledger,
        B,
        "fixture:artifact-review-fail",
        3,
    );
    assert_eq!(other.text(), Some(REVIEW_FAIL_MARKER));
    let b3 = approve(&graph, &mut catalog, &other, R3);
    let proof = other
        .settlement
        .report
        .as_ref()
        .unwrap()
        .completion()
        .unwrap();
    assert!(
        catalog
            .approve_fanout_handoff(
                &graph,
                proof,
                RESULT_ARTIFACT_NAME,
                REVIEW_FAIL_MARKER.into(),
                R1
            )
            .is_err()
    );
    let reviewer = admit(
        &mut ledger,
        &mut catalog,
        graph.task_scope(R3, 1).unwrap(),
        "fixture:review",
        Some(b3.key.clone()),
        5,
    );
    assert_review(&connector, reviewer, &mut ledger, &b3, Verdict::Fail);
    assert_eq!(ledger.dispatch_commits(), 3);
    assert_eq!(ledger.active_slots(None), 1);
    assert_eq!(
        ledger.runs()[0].phase(),
        Phase::Unknown {
            reason: UnknownReason::TimedOut
        }
    );
    assert!(
        ledger
            .runs()
            .iter()
            .all(|r| !matches!(r.identity().job_id, R1 | R2))
    );
}

// Exact same local worker scope and route, but different immutable whole
// graph. Catalog A authority must not be laundered through ledger B.
fn alternate_graph(
    graph: &FanoutReviewGraph,
    fixture_sha: &str,
    different_roster: bool,
) -> FanoutReviewGraph {
    let mut reviewers = graph.reviewers().to_vec();
    if different_roster {
        reviewers
            .iter_mut()
            .find(|r| r.job_id == R2)
            .unwrap()
            .member_id = "other-reviewer-2".into();
    }
    FanoutReviewGraph::new(
        WORKSPACE,
        "project",
        "goal",
        "fanout-run",
        FanoutGraphDraft {
            workers: graph.workers().to_vec(),
            reviewers,
        },
        multi_worker_descriptor(),
        multi_reviewer_descriptor(),
        fixture_sha,
    )
    .unwrap()
}
fn new_catalog(graph: &FanoutReviewGraph) -> ReviewCatalog {
    let mut catalog = ReviewCatalog::new(WORKSPACE, "project", "goal").unwrap();
    catalog
        .register_connector(multi_worker_descriptor())
        .unwrap();
    catalog
        .register_connector(multi_reviewer_descriptor())
        .unwrap();
    catalog.register_fanout_graph(graph).unwrap();
    catalog
}
fn new_ledger(temp: &Temp, graph: &FanoutReviewGraph, name: &str) -> Ledger {
    Ledger::create_with_review_plan(
        &temp.0.join(name),
        WORKSPACE,
        Limits {
            per_project: 2,
            global: 2,
        },
        vec![
            RouteGrant::synthetic(&multi_worker_descriptor(), 1).unwrap(),
            RouteGrant::synthetic(&multi_reviewer_descriptor(), 1).unwrap(),
        ],
        ReviewPlan::Fanout(graph.clone()),
    )
    .unwrap()
}
fn worker_spec(
    catalog: &mut ReviewCatalog,
    graph: &FanoutReviewGraph,
) -> awb_agent_contract::LaunchSpec {
    let s = graph.task_scope(A, 1).unwrap();
    let order = catalog
        .review_work_order(draft(s.clone(), "fixture:artifact-success", None))
        .unwrap();
    let d = multi_worker_descriptor();
    catalog
        .approve_launch(
            order,
            &s,
            (&d.id, &d.version, &d.profile),
            "aabbccddeeff00112233445566778899",
        )
        .unwrap()
}
#[test]
fn same_local_worker_slice_cannot_cross_distinct_whole_graphs() {
    let tmp = Temp::new();
    let (_connector, graph_a, mut catalog, _ledger) = setup(&tmp);
    let graph_b = alternate_graph(&graph_a, graph_a.fixture_sha256(), true);
    assert_ne!(graph_a.digest().unwrap(), graph_b.digest().unwrap());
    assert!(graph_a.task_scope(A, 1).unwrap() == graph_b.task_scope(A, 1).unwrap());
    let mut ledger_b = new_ledger(&tmp, &graph_b, "other.sqlite");
    let spec = worker_spec(&mut catalog, &graph_a);
    let graph_a_hash = graph_a.digest().unwrap();
    assert_eq!(spec.graph_sha256(), Some(graph_a_hash.as_str()));
    assert_eq!(
        spec.envelope().graph_sha256.as_deref(),
        Some(graph_a_hash.as_str())
    );
    assert_eq!(
        validate_fixture_envelope(spec.envelope()).unwrap(),
        FixtureRoute::MultiWorker
    );
    let rev = ledger_b.revision();
    let result = ledger_b.reserve(key(1), spec, 1);
    assert_eq!(result.err(), Some(LedgerError::Authorization));
    assert_eq!(ledger_b.revision(), rev);
    assert_eq!(ledger_b.dispatch_commits(), 0);
    assert!(ledger_b.runs().is_empty());
    assert!(matches!(
        ledger_b.receipt(&key(1)).unwrap(),
        ReceiptStatus::Unknown
    ));
}
#[test]
fn v2_exact_graph_fixture_pin_is_checked_before_any_child() {
    let tmp = Temp::new();
    let (connector, graph, _catalog, _ledger) = setup(&tmp);
    let mut wrong_pin = graph.fixture_sha256().to_owned();
    let replacement = if wrong_pin.starts_with('0') { "1" } else { "0" };
    wrong_pin.replace_range(..1, replacement);
    let wrong_graph = alternate_graph(&graph, &wrong_pin, false);
    let mut catalog = new_catalog(&wrong_graph);
    let mut ledger = new_ledger(&tmp, &wrong_graph, "wrong-pin.sqlite");
    let worker = admit(
        &mut ledger,
        &mut catalog,
        wrong_graph.task_scope(A, 1).unwrap(),
        "fixture:artifact-success",
        None,
        1,
    );
    assert_eq!(worker.graph_fixture_sha256(), Some(wrong_pin.as_str()));
    let run = connector.run(worker, &AtomicBool::new(false));
    assert!(!run.process_spawned());
    assert!(!run.cleanup_root_reaped());
    assert_eq!(run.error(), Some(ConnectorError::InvalidFixture));
    let result = run.settle(&mut ledger).unwrap();
    assert!(matches!(result.settlement.phase, Phase::Unknown { .. }));
    assert!(result.text().is_none());
    assert!(result.declared_artifact().is_none());
    assert!(result.review_verdict().is_none());
    assert_eq!(ledger.dispatch_commits(), 1); // durable intent, not actual spawn
}
#[test]
fn v2_grants_without_fanout_plan_never_create_ledger() {
    let tmp = Temp::new();
    let result = Ledger::create(
        &tmp.0.join("without-plan.sqlite"),
        WORKSPACE,
        Limits {
            per_project: 1,
            global: 1,
        },
        vec![RouteGrant::synthetic(&multi_worker_descriptor(), 1).unwrap()],
    );
    assert!(result.is_err());
    assert!(!tmp.0.join("without-plan.sqlite").exists());
}

#[test]
fn approved_same_local_reviewer_edge_cannot_cross_whole_graphs() {
    let tmp = Temp::new();
    let (connector, graph_a, mut catalog_a, mut ledger_a) = setup(&tmp);
    let graph_b = alternate_graph(&graph_a, graph_a.fixture_sha256(), true);
    let mut catalog_b = new_catalog(&graph_b);
    let mut ledger_b = new_ledger(&tmp, &graph_b, "other-review.sqlite");
    assert_ne!(graph_a.digest().unwrap(), graph_b.digest().unwrap());
    assert!(graph_a.task_scope(R1, 1).unwrap() == graph_b.task_scope(R1, 1).unwrap());
    assert_eq!(
        graph_a.predecessor(R1).unwrap(),
        graph_b.predecessor(R1).unwrap()
    );
    let a = produce(
        &connector,
        &graph_a,
        &mut catalog_a,
        &mut ledger_a,
        A,
        "fixture:artifact-success",
        1,
    );
    let b = produce(
        &connector,
        &graph_b,
        &mut catalog_b,
        &mut ledger_b,
        A,
        "fixture:artifact-success",
        1,
    );
    assert_eq!(a.text(), b.text());
    let aa = approve(&graph_a, &mut catalog_a, &a, R1);
    let _bb = approve(&graph_b, &mut catalog_b, &b, R1);
    let s = graph_a.task_scope(R1, 1).unwrap();
    let d = multi_reviewer_descriptor();
    let order = catalog_a
        .review_work_order(draft(s.clone(), "fixture:review", Some(aa.key)))
        .unwrap();
    let spec = catalog_a
        .approve_launch(
            order,
            &s,
            (&d.id, &d.version, &d.profile),
            "bbaaccddeeff00112233445566778899",
        )
        .unwrap();
    let rev = ledger_b.revision();
    assert_eq!(
        ledger_b.reserve(key(3), spec, 1).err(),
        Some(LedgerError::Authorization)
    );
    assert_eq!(ledger_b.revision(), rev);
    assert_eq!(ledger_b.dispatch_commits(), 1);
    assert_eq!(ledger_b.runs().len(), 1);
    assert!(matches!(
        ledger_b.receipt(&key(3)).unwrap(),
        ReceiptStatus::Unknown
    ));
}
