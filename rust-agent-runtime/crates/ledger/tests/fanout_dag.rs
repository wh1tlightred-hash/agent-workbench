//! Configurable bounded synthetic fanout, pure in-memory event streams only.
use awb_agent_contract::*;
use awb_durable_agent_ledger::{
    Error as LedgerError, Ledger, Limits, Phase, ReceiptStatus, RequestKey, RouteGrant,
    SyntheticWorker, Terminal,
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};
const WORKSPACE: &str = "0123456789abcdef0123456789abcdef";
const CLIENT: &str = "cccccccccccccccccccccccccccccccc";
const OTHER: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const PIN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MARKER: &str = "WORKBENCH_SYNTHETIC_OK";
fn req(seq: u64) -> RequestKey {
    RequestKey::new(CLIENT, seq).unwrap()
}
fn other(seq: u64) -> RequestKey {
    RequestKey::new(OTHER, seq).unwrap()
}
fn descriptor(worker: bool) -> ConnectorDescriptor {
    ConnectorDescriptor {
        id: if worker {
            "awb-synthetic-artifact-worker"
        } else {
            "awb-synthetic-reviewer"
        }
        .into(),
        version: "v2".into(),
        profile: "isolated-fixture".into(),
        capabilities: CapabilityManifest {
            mode: ConnectorMode::SyntheticProcess,
            structured_events: true,
            supports_cancel: true,
            allowed_channels: BTreeSet::from([OutputChannel::Agent]),
            max_sensitivity: Sensitivity::Public,
            max_events: 64,
            max_output_bytes: 8192,
            max_artifacts: u16::from(worker),
            timeout_ms: 3000,
        },
    }
}
fn draft() -> FanoutGraphDraft {
    // Non-contiguous job IDs: a reviewer may precede another worker numerically.
    FanoutGraphDraft {
        workers: vec![
            WorkerNode {
                job_id: 42,
                member_id: "worker-b".into(),
            },
            WorkerNode {
                job_id: 10,
                member_id: "worker-a".into(),
            },
            WorkerNode {
                job_id: 90,
                member_id: "worker-c".into(),
            },
            WorkerNode {
                job_id: 99,
                member_id: "worker-only".into(),
            },
        ],
        reviewers: vec![
            ReviewerNode {
                job_id: 11,
                member_id: "review-a1".into(),
                worker_job_id: 10,
            },
            ReviewerNode {
                job_id: 12,
                member_id: "review-a2".into(),
                worker_job_id: 10,
            },
            ReviewerNode {
                job_id: 5,
                member_id: "review-b".into(),
                worker_job_id: 42,
            },
            ReviewerNode {
                job_id: 77,
                member_id: "review-c".into(),
                worker_job_id: 90,
            },
        ],
    }
}
fn graph(draft: FanoutGraphDraft) -> FanoutReviewGraph {
    FanoutReviewGraph::new(
        WORKSPACE,
        "p",
        "g",
        "fanout",
        draft,
        descriptor(true),
        descriptor(false),
        PIN,
    )
    .unwrap()
}
fn grants() -> Vec<RouteGrant> {
    [true, false]
        .into_iter()
        .map(|w| RouteGrant::synthetic(&descriptor(w), 1).unwrap())
        .collect()
}
fn limits() -> Limits {
    Limits {
        per_project: 2,
        global: 2,
    }
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let mut r = [0u8; 16];
        getrandom::fill(&mut r).unwrap();
        let p = std::env::temp_dir().join(format!("awb-fanout-ledger-{}", sha256(&r)));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn file(&self) -> PathBuf {
        self.0.join("fanout.sqlite")
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn create(path: &Path, g: &FanoutReviewGraph) -> Ledger {
    Ledger::create_with_review_plan(
        path,
        WORKSPACE,
        limits(),
        grants(),
        ReviewPlan::Fanout(g.clone()),
    )
    .unwrap()
}
fn catalog(g: &FanoutReviewGraph) -> ReviewCatalog {
    let mut c = ReviewCatalog::new(WORKSPACE, "p", "g").unwrap();
    c.register_connector(descriptor(true)).unwrap();
    c.register_connector(descriptor(false)).unwrap();
    c.register_fanout_graph(g).unwrap();
    c
}
fn work_draft(
    g: &FanoutReviewGraph,
    job: u32,
    attempt: u32,
    instruction: &str,
    handoff: Option<ArtifactKey>,
) -> WorkOrderDraft {
    WorkOrderDraft {
        scope: g.task_scope(job, attempt).unwrap(),
        role: g.role_for(job).unwrap(),
        title: format!("Synthetic job {job}"),
        instruction: instruction.into(),
        acceptance: "Exact scoped synthetic evidence".into(),
        depends: g.predecessor(job).unwrap().into_iter().collect(),
        source_keys: vec![],
        handoff_keys: handoff.into_iter().collect(),
    }
}
fn approve(
    c: &mut ReviewCatalog,
    g: &FanoutReviewGraph,
    job: u32,
    attempt: u32,
    dispatch: u64,
    instruction: &str,
    handoff: Option<ArtifactKey>,
) -> LaunchSpec {
    let o = c
        .review_work_order(work_draft(g, job, attempt, instruction, handoff))
        .unwrap();
    let route = g.descriptor_for(job).unwrap();
    c.approve_launch(
        o,
        &g.task_scope(job, attempt).unwrap(),
        (&route.id, &route.version, &route.profile),
        &format!("{dispatch:032x}"),
    )
    .unwrap()
}
fn begin(
    ledger: &mut Ledger,
    c: &ReviewCatalog,
    spec: LaunchSpec,
    reserve: RequestKey,
    activate: RequestKey,
) -> SyntheticWorker {
    let mut r = ledger.reserve(reserve, spec, 1).unwrap();
    let permit = ledger
        .activate(activate, r.prepared.as_mut().unwrap(), c)
        .unwrap()
        .permit
        .unwrap();
    ledger.begin_synthetic(permit, c).unwrap()
}
fn events(d: &DispatchIdentity, text: &str, artifact: bool, outcome: Outcome) -> Vec<Vec<u8>> {
    let mut ev = vec![
        EventKind::Session {
            session_id: "synthetic".into(),
        },
        EventKind::Output {
            channel: OutputChannel::Agent,
            text: text.into(),
        },
    ];
    if artifact {
        ev.push(EventKind::Artifact {
            name: "result.txt".into(),
            bytes: text.len() as u64,
            sha256: sha256(text.as_bytes()),
        });
    }
    ev.push(EventKind::Final { outcome });
    ev.into_iter()
        .enumerate()
        .map(|(i, kind)| {
            serde_json::to_vec(&AgentEvent {
                identity: d.clone(),
                seq: i as u64 + 1,
                kind,
            })
            .unwrap()
        })
        .collect()
}
fn emit(w: &mut SyntheticWorker, text: &str, artifact: bool, outcome: Outcome) {
    for line in events(w.identity(), text, artifact, outcome) {
        w.push_line(&line).unwrap();
    }
}
fn finish_producer(
    ledger: &mut Ledger,
    c: &mut ReviewCatalog,
    g: &FanoutReviewGraph,
    job: u32,
    attempt: u32,
    dispatch: u64,
    seq: u64,
) -> RunReport {
    let spec = approve(
        c,
        g,
        job,
        attempt,
        dispatch,
        "fixture:artifact-success",
        None,
    );
    let mut worker = begin(ledger, c, spec, req(seq), req(seq + 1));
    assert_eq!(worker.graph_sha256(), Some(g.digest().unwrap().as_str()));
    assert_eq!(worker.graph_fixture_sha256(), Some(g.fixture_sha256()));
    assert_eq!(
        worker.envelope().graph_sha256.as_deref(),
        Some(g.digest().unwrap().as_str())
    );
    emit(&mut worker, MARKER, true, Outcome::Completed);
    let s = ledger
        .finish(worker, ProcessObservation::ExitSuccess)
        .unwrap();
    assert_eq!(
        s.phase,
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
    s.report.unwrap()
}
fn share(
    c: &mut ReviewCatalog,
    g: &FanoutReviewGraph,
    report: &RunReport,
    reviewer: u32,
) -> ArtifactRef {
    c.approve_fanout_handoff(
        g,
        report.completion().unwrap(),
        "result.txt",
        MARKER.into(),
        reviewer,
    )
    .unwrap()
}
fn finish_review(
    ledger: &mut Ledger,
    c: &mut ReviewCatalog,
    g: &FanoutReviewGraph,
    job: u32,
    dispatch: u64,
    seq: u64,
    h: &ArtifactRef,
) {
    let spec = approve(
        c,
        g,
        job,
        1,
        dispatch,
        "fixture:review",
        Some(h.key.clone()),
    );
    let mut w = begin(ledger, c, spec, req(seq), req(seq + 1));
    emit(
        &mut w,
        "Synthetic reviewer verdict",
        false,
        Outcome::Completed,
    );
    let s = ledger.finish(w, ProcessObservation::ExitSuccess).unwrap();
    assert_eq!(
        s.phase,
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
}
fn snapshot(path: &Path) -> Vec<u8> {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row("SELECT payload FROM awb_run_snapshot WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap()
}
fn revision(path: &Path) -> i64 {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT revision FROM awb_run_snapshot WHERE id=1",
            [],
            |r| r.get(0),
        )
        .unwrap()
}
fn rewrite(path: &Path, value: &serde_json::Value) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "UPDATE awb_run_snapshot SET payload=?1 WHERE id=1",
            [serde_json::to_vec(value).unwrap()],
        )
        .unwrap();
}

#[test]
fn two_branches_with_equal_content_and_two_independent_reviewers_preserve_exact_edges() {
    let dir = Temp::new();
    let path = dir.file();
    let g = graph(draft());
    let plan = ReviewPlan::Fanout(g.clone());
    let mut ledger = create(&path, &g);
    let mut c = catalog(&g);
    for id in [11, 12, 5, 77] {
        assert_eq!(
            ledger.check_reservation_available(&g.task_scope(id, 1).unwrap()),
            Err(LedgerError::Dependency)
        );
    }
    let a = finish_producer(&mut ledger, &mut c, &g, 10, 1, 100, 1);
    let a1 = share(&mut c, &g, &a, 11);
    // Per-edge live grant: reviewer 12 is not authorized by reviewer 11's share.
    assert!(
        c.review_work_order(work_draft(
            &g,
            12,
            1,
            "fixture:review",
            Some(a1.key.clone())
        ))
        .is_err()
    );
    let a2 = share(&mut c, &g, &a, 12);
    assert!(a1.key == a2.key);
    assert_eq!(a1.producer_dispatch_id, a2.producer_dispatch_id);
    assert_eq!(
        ledger.check_reservation_available(&g.task_scope(11, 1).unwrap()),
        Ok(())
    );
    assert_eq!(
        ledger.check_reservation_available(&g.task_scope(5, 1).unwrap()),
        Err(LedgerError::Dependency)
    );
    // Run one reviewer before the unrelated worker is activated. Only its own
    // predecessor's receipt order is causal; unrelated branches may interleave.
    finish_review(&mut ledger, &mut c, &g, 11, 101, 3, &a1);
    let b = finish_producer(&mut ledger, &mut c, &g, 42, 1, 200, 5);
    let b1 = share(&mut c, &g, &b, 5);
    assert_eq!(a2.sha256, b1.sha256);
    assert_ne!(a2.producer_dispatch_id, b1.producer_dispatch_id);
    assert!(
        c.review_work_order(work_draft(&g, 5, 1, "fixture:review", Some(a2.key.clone())))
            .is_err()
    );
    assert!(
        c.approve_fanout_handoff(&g, a.completion().unwrap(), "result.txt", MARKER.into(), 5)
            .is_err()
    );
    finish_review(&mut ledger, &mut c, &g, 12, 102, 7, &a2);
    finish_review(&mut ledger, &mut c, &g, 5, 201, 9, &b1);
    // A root with no reviewers is still valid, and its own declaration is
    // required exactly as for all other producer tasks.
    assert!(g.successors(99).unwrap().is_empty());
    let lone = finish_producer(&mut ledger, &mut c, &g, 99, 1, 400, 11);
    assert_eq!(lone.completion().unwrap().identity().job_id, 99);
    let view = ledger.status().unwrap();
    assert_eq!(view.plan, None);
    assert_eq!(view.review_plan, Some(&plan));
    let value = serde_json::to_value(view).unwrap();
    assert_eq!(value["plan"], serde_json::to_value(&plan).unwrap());
    assert!(value.get("review_plan").is_none());
    for (job, expected) in [(11, &a1), (12, &a2), (5, &b1)] {
        let row = ledger
            .runs()
            .iter()
            .find(|r| r.identity().job_id == job)
            .unwrap();
        assert!(row.predecessor().is_some_and(|p| p == expected));
        assert_eq!(row.graph_sha256(), Some(g.digest().unwrap().as_str()));
    }
    assert_eq!(ledger.dispatch_commits(), 6);
    assert_eq!(ledger.active_slots(None), 0);
    assert!(!String::from_utf8(snapshot(&path)).unwrap().contains(MARKER));
    let rev = ledger.revision();
    drop(ledger);
    let mut wrong = draft();
    wrong.reviewers[2].worker_job_id = 10;
    let wrong = ReviewPlan::Fanout(graph(wrong));
    assert_eq!(
        Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&wrong)).err(),
        Some(LedgerError::Dependency)
    );
    assert_eq!(
        Ledger::recover(&path, WORKSPACE).err(),
        Some(LedgerError::Dependency)
    );
    assert_eq!(revision(&path), rev);
    let mut ledger = Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).unwrap();
    assert_eq!(ledger.dispatch_commits(), 6);
    // Recreate the exact *synthetic test* proof only to exercise durable
    // receipt replay. No new worker is launched, and the new owner cannot
    // turn a fresh key into an old-epoch reviewer reservation.
    let mut replay = catalog(&g);
    let producer_spec = approve(
        &mut replay,
        &g,
        10,
        1,
        100,
        "fixture:artifact-success",
        None,
    );
    let (envelope, mut gate) = replay
        .start_synthetic(producer_spec, &g.task_scope(10, 1).unwrap())
        .unwrap();
    for line in events(&envelope.identity, MARKER, true, Outcome::Completed) {
        gate.push_line(&line).unwrap();
    }
    let report = gate.finish(ProcessObservation::ExitSuccess);
    let handoff = share(&mut replay, &g, &report, 11);
    let review_spec = approve(
        &mut replay,
        &g,
        11,
        1,
        101,
        "fixture:review",
        Some(handoff.key),
    );
    let revision = ledger.revision();
    let receipt = ledger.reserve(req(3), review_spec, 1).unwrap();
    assert!(receipt.receipt.replayed && receipt.prepared.is_none());
    assert_eq!(ledger.dispatch_commits(), 6);
    assert_eq!(ledger.revision(), revision);
}

#[test]
fn failed_and_unknown_branches_block_only_their_own_reviewers_and_recover_fenced() {
    let dir = Temp::new();
    let path = dir.file();
    let g = graph(draft());
    let plan = ReviewPlan::Fanout(g.clone());
    let mut ledger = create(&path, &g);
    let mut c = catalog(&g);
    let spec = approve(&mut c, &g, 10, 1, 100, "fixture:failed", None);
    let mut w = begin(&mut ledger, &c, spec, req(1), req(2));
    emit(
        &mut w,
        "synthetic failed",
        false,
        Outcome::Failed {
            reason: FailureReason::ProcessError,
        },
    );
    let failed = ledger.finish(w, ProcessObservation::ExitFailure).unwrap();
    assert_eq!(
        failed.phase,
        Phase::Terminal {
            outcome: Terminal::Failed {
                reason: FailureReason::ProcessError
            }
        }
    );
    assert!(failed.report.is_none());
    let spec = approve(&mut c, &g, 42, 1, 200, "fixture:artifact-success", None);
    let mut w = begin(&mut ledger, &c, spec, req(3), req(4));
    emit(&mut w, MARKER, false, Outcome::Completed);
    let unknown = ledger.finish(w, ProcessObservation::ExitSuccess).unwrap();
    assert_eq!(
        unknown.phase,
        Phase::Unknown {
            reason: UnknownReason::ProtocolViolation
        }
    );
    assert!(unknown.report.is_none());
    assert_eq!(ledger.active_slots(None), 1);
    for id in [11, 12, 5] {
        assert_eq!(
            ledger.check_reservation_available(&g.task_scope(id, 1).unwrap()),
            Err(LedgerError::Dependency)
        );
    }
    assert_eq!(
        ledger.check_reservation_available(&g.task_scope(10, 2).unwrap()),
        Ok(())
    );
    assert_eq!(
        ledger.check_reservation_available(&g.task_scope(42, 2).unwrap()),
        Err(LedgerError::DuplicateAttempt)
    );
    let healthy = finish_producer(&mut ledger, &mut c, &g, 90, 1, 300, 5);
    let h = share(&mut c, &g, &healthy, 77);
    finish_review(&mut ledger, &mut c, &g, 77, 301, 7, &h);
    assert_eq!(ledger.active_slots(None), 1);
    assert_eq!(ledger.dispatch_commits(), 4);
    drop(ledger);
    let mut ledger = Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).unwrap();
    assert_eq!(ledger.active_slots(None), 1);
    assert_eq!(ledger.dispatch_commits(), 4);
    let mut fresh = catalog(&g);
    let a = finish_producer(&mut ledger, &mut fresh, &g, 10, 2, 103, 9);
    let h11 = share(&mut fresh, &g, &a, 11);
    finish_review(&mut ledger, &mut fresh, &g, 11, 104, 11, &h11);
    assert_eq!(
        ledger.check_reservation_available(&g.task_scope(12, 1).unwrap()),
        Ok(())
    );
    assert_eq!(
        ledger.check_reservation_available(&g.task_scope(5, 1).unwrap()),
        Err(LedgerError::Dependency)
    );
    assert_eq!(ledger.active_slots(None), 1);
    assert_eq!(ledger.dispatch_commits(), 6);
}

#[test]
fn v2_routes_require_fanout_and_old_sealed_unreserved_edge_never_crosses_epoch() {
    let dir = Temp::new();
    let path = dir.file();
    let g = graph(draft());
    let plan = ReviewPlan::Fanout(g.clone());
    assert_eq!(
        Ledger::create(&path, WORKSPACE, limits(), grants()).err(),
        Some(LedgerError::Authorization)
    );
    assert!(!path.exists());
    let fixed = FixedReviewGraph::new(
        WORKSPACE,
        "p",
        "g",
        "fanout",
        "fixed-worker",
        "fixed-reviewer",
        descriptor(true),
        descriptor(false),
        PIN,
    )
    .unwrap();
    assert_eq!(
        Ledger::create_with_plan(&path, WORKSPACE, limits(), grants(), fixed).err(),
        Some(LedgerError::Authorization)
    );
    assert!(!path.exists());
    let mut ledger = create(&path, &g);
    let mut c = catalog(&g);
    let a = finish_producer(&mut ledger, &mut c, &g, 10, 1, 100, 1);
    let h = share(&mut c, &g, &a, 11);
    let old = approve(&mut c, &g, 11, 1, 101, "fixture:review", Some(h.key));
    drop(ledger);
    let mut ledger = Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).unwrap();
    let before = ledger.revision();
    assert_eq!(
        ledger.reserve(req(3), old, 1).err(),
        Some(LedgerError::Dependency)
    );
    assert_eq!(ledger.receipt(&req(3)).unwrap(), ReceiptStatus::Unknown);
    assert_eq!(ledger.revision(), before);
    assert_eq!(
        ledger.check_reservation_available(&g.task_scope(11, 1).unwrap()),
        Err(LedgerError::Dependency)
    );
    assert_eq!(
        ledger.check_reservation_available(&g.task_scope(42, 1).unwrap()),
        Ok(())
    );
}

#[test]
fn cross_node_receipt_tamper_and_wrong_same_hash_predecessor_reopen_fail_closed() {
    let dir = Temp::new();
    let path = dir.file();
    let g = graph(draft());
    let plan = ReviewPlan::Fanout(g.clone());
    let mut ledger = create(&path, &g);
    let mut c = catalog(&g);
    let a = finish_producer(&mut ledger, &mut c, &g, 10, 1, 100, 1);
    let a1 = share(&mut c, &g, &a, 11);
    let b = finish_producer(&mut ledger, &mut c, &g, 42, 1, 200, 3);
    let b1 = share(&mut c, &g, &b, 5);
    assert_eq!(a1.sha256, b1.sha256);
    // reviewer 11's reserve has a different client sequence from its worker.
    ledger
        .reserve(
            other(1),
            approve(&mut c, &g, 11, 1, 101, "fixture:review", Some(a1.key)),
            1,
        )
        .unwrap();
    drop(ledger);
    let before: serde_json::Value = serde_json::from_slice(&snapshot(&path)).unwrap();
    let rev = revision(&path);
    let mut reordered = before.clone();
    let receipt = reordered["receipts"].as_array_mut().unwrap().remove(4);
    reordered["receipts"]
        .as_array_mut()
        .unwrap()
        .insert(1, receipt);
    rewrite(&path, &reordered);
    assert_eq!(
        Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).err(),
        Some(LedgerError::CorruptStore)
    );
    assert_eq!(revision(&path), rev);
    let mut cross = before.clone();
    cross["runs"][2]["binding"]["graph"]["predecessor"] = serde_json::to_value(b1).unwrap();
    rewrite(&path, &cross);
    assert_eq!(
        Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).err(),
        Some(LedgerError::CorruptStore)
    );
    assert_eq!(revision(&path), rev);
    rewrite(&path, &before);
    let reopened = Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).unwrap();
    assert_eq!(reopened.dispatch_commits(), 2);
}

#[test]
fn same_task_next_attempt_receipt_must_follow_all_retained_previous_attempt_receipts() {
    let dir = Temp::new();
    let path = dir.file();
    let g = graph(draft());
    let plan = ReviewPlan::Fanout(g.clone());
    let mut ledger = create(&path, &g);
    let mut c = catalog(&g);
    let a = finish_producer(&mut ledger, &mut c, &g, 10, 1, 100, 1);
    let h = share(&mut c, &g, &a, 11);
    let first = approve(
        &mut c,
        &g,
        11,
        1,
        101,
        "fixture:review",
        Some(h.key.clone()),
    );
    let d = first.envelope().identity.clone();
    ledger.reserve(req(3), first, 1).unwrap();
    ledger.stop(req(4), &d).unwrap();
    let second = approve(&mut c, &g, 11, 2, 102, "fixture:review", Some(h.key));
    ledger.reserve(other(1), second, 1).unwrap();
    drop(ledger);
    let mut value: serde_json::Value = serde_json::from_slice(&snapshot(&path)).unwrap();
    let rev = revision(&path);
    // A1/A2 producer reserve/activate, A3/A4 first reviewer reserve/stop,
    // B1 second reviewer reserve. Swap the final two receipts; all client and
    // per-dispatch orders/digests stay valid but attempt 2 precedes stop of 1.
    let receipts = value["receipts"].as_array_mut().unwrap();
    assert_eq!(receipts.len(), 5);
    receipts.swap(3, 4);
    rewrite(&path, &value);
    assert_eq!(
        Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).err(),
        Some(LedgerError::CorruptStore)
    );
    assert_eq!(revision(&path), rev);
}

#[test]
fn historical_run_owner_epochs_cannot_descend_in_append_order() {
    let dir = Temp::new();
    let path = dir.file();
    let g = graph(draft());
    let plan = ReviewPlan::Fanout(g.clone());
    let mut ledger = create(&path, &g);
    let mut c = catalog(&g);
    let _ = finish_producer(&mut ledger, &mut c, &g, 10, 1, 100, 1);
    drop(ledger);
    let mut ledger = Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).unwrap();
    let mut fresh = catalog(&g);
    let _ = finish_producer(&mut ledger, &mut fresh, &g, 42, 1, 200, 3);
    drop(ledger);
    // A valid older epoch and later fresh branch reopen without rehydrating
    // handoff authority. Both rows are terminal with independent root roles.
    let ledger = Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).unwrap();
    assert_eq!(ledger.dispatch_commits(), 2);
    drop(ledger);
    let mut value: serde_json::Value = serde_json::from_slice(&snapshot(&path)).unwrap();
    let rev = revision(&path);
    assert_eq!(value["runs"][0]["owner_epoch"], 1);
    assert_eq!(value["runs"][1]["owner_epoch"], 2);
    // Both epochs are individually valid, but this impossible chronological
    // sequence would require appending a run from a previous owner.
    value["runs"][0]["owner_epoch"] = serde_json::json!(2);
    value["runs"][1]["owner_epoch"] = serde_json::json!(1);
    rewrite(&path, &value);
    assert_eq!(
        Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).err(),
        Some(LedgerError::CorruptStore)
    );
    assert_eq!(revision(&path), rev);
}

#[test]
fn v2_unpinned_catalog_cannot_issue_usable_spec_for_admitted_graph() {
    let dir = Temp::new();
    let path = dir.file();
    let g = graph(draft());
    let mut ledger = create(&path, &g);
    let mut unpinned = ReviewCatalog::new(WORKSPACE, "p", "g").unwrap();
    unpinned.register_connector(descriptor(true)).unwrap();
    unpinned.register_connector(descriptor(false)).unwrap();
    let revision = ledger.revision();
    // A defense-in-depth boundary: the catalog should refuse an unpinned
    // v2 approval. If a sealed spec were returned, the ledger may not make
    // graph authority up from its own admitted topology.
    if let Ok(order) =
        unpinned.review_work_order(work_draft(&g, 10, 1, "fixture:artifact-success", None))
    {
        let route = descriptor(true);
        if let Ok(spec) = unpinned.approve_launch(
            order,
            &g.task_scope(10, 1).unwrap(),
            (&route.id, &route.version, &route.profile),
            &format!("{:032x}", 100),
        ) {
            assert_eq!(
                ledger.reserve(req(1), spec, 1).err(),
                Some(LedgerError::Authorization)
            );
        }
    }
    assert_eq!(ledger.revision(), revision);
    assert_eq!(ledger.receipt(&req(1)).unwrap(), ReceiptStatus::Unknown);
    assert_eq!(ledger.dispatch_commits(), 0);
    assert!(ledger.runs().is_empty());
}

#[test]
fn pinned_different_whole_graph_cannot_authorize_same_local_worker_or_reviewer_edge() {
    let dir = Temp::new();
    let path = dir.file();
    let g = graph(draft());
    let mut other_draft = draft();
    other_draft.reviewers[2].worker_job_id = 10;
    let other_graph = graph(other_draft);
    assert_ne!(g.digest().unwrap(), other_graph.digest().unwrap());
    assert_eq!(
        g.task_scope(10, 1).unwrap(),
        other_graph.task_scope(10, 1).unwrap()
    );
    assert_eq!(
        g.predecessor(11).unwrap(),
        other_graph.predecessor(11).unwrap()
    );
    let mut ledger = create(&path, &g);
    let mut wrong = catalog(&other_graph);
    let wrong_spec = approve(
        &mut wrong,
        &other_graph,
        10,
        1,
        100,
        "fixture:artifact-success",
        None,
    );
    let revision = ledger.revision();
    assert_eq!(
        ledger.reserve(req(1), wrong_spec, 1).err(),
        Some(LedgerError::Authorization)
    );
    assert_eq!(ledger.revision(), revision);
    assert_eq!(ledger.receipt(&req(1)).unwrap(), ReceiptStatus::Unknown);
    let mut correct = catalog(&g);
    let _ = finish_producer(&mut ledger, &mut correct, &g, 10, 1, 100, 1);
    let mut wrong_replay = catalog(&other_graph);
    let wrong = approve(
        &mut wrong_replay,
        &other_graph,
        10,
        1,
        100,
        "fixture:artifact-success",
        None,
    );
    let before = ledger.revision();
    assert_eq!(
        ledger.reserve(req(1), wrong, 1).err(),
        Some(LedgerError::Authorization)
    );
    assert_eq!(ledger.revision(), before);
    assert!(matches!(
        ledger.receipt(&req(1)).unwrap(),
        ReceiptStatus::Applied(_)
    ));
    // Produce an internally valid synthetic completion in graph A, with the
    // same local Worker/Reviewer assignment as B. The worker's local events
    // are identical; this does not grant whole-graph B launch authority.
    let mut wrong = catalog(&other_graph);
    let worker_spec = approve(
        &mut wrong,
        &other_graph,
        10,
        1,
        100,
        "fixture:artifact-success",
        None,
    );
    let (envelope, mut gate) = wrong
        .start_synthetic(worker_spec, &other_graph.task_scope(10, 1).unwrap())
        .unwrap();
    for line in events(&envelope.identity, MARKER, true, Outcome::Completed) {
        gate.push_line(&line).unwrap();
    }
    let report = gate.finish(ProcessObservation::ExitSuccess);
    let h = share(&mut wrong, &other_graph, &report, 11);
    let spec = approve(
        &mut wrong,
        &other_graph,
        11,
        1,
        101,
        "fixture:review",
        Some(h.key),
    );
    let revision = ledger.revision();
    assert_eq!(
        ledger.reserve(req(3), spec, 1).err(),
        Some(LedgerError::Authorization)
    );
    assert_eq!(ledger.revision(), revision);
    assert_eq!(ledger.receipt(&req(3)).unwrap(), ReceiptStatus::Unknown);
    assert_eq!(ledger.dispatch_commits(), 1);
}

#[test]
fn revoked_plan_route_is_not_available_in_nonmutating_preflight_after_recovery() {
    for worker in [true, false] {
        let dir = Temp::new();
        let path = dir.file();
        let g = graph(draft());
        let plan = ReviewPlan::Fanout(g.clone());
        let mut ledger = create(&path, &g);
        let mut c = catalog(&g);
        let (job, seq) = if worker {
            (10, 1)
        } else {
            let _ = finish_producer(&mut ledger, &mut c, &g, 10, 1, 100, 1);
            (11, 3)
        };
        assert_eq!(
            ledger.check_reservation_available(&g.task_scope(job, 1).unwrap()),
            Ok(())
        );
        let grant = RouteGrant::synthetic(&descriptor(worker), 1).unwrap();
        ledger.revoke(req(seq), grant.route(), 1).unwrap();
        let before = ledger.revision();
        assert_eq!(
            ledger.check_reservation_available(&g.task_scope(job, 1).unwrap()),
            Err(LedgerError::Authorization)
        );
        assert_eq!(ledger.revision(), before);
        drop(ledger);
        let ledger = Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).unwrap();
        let revision = ledger.revision();
        // For a reviewer the old producer was also fenced by recovery. Route
        // denial is still visible as the deterministic authorization preflight.
        assert_eq!(
            ledger.check_reservation_available(&g.task_scope(job, 1).unwrap()),
            Err(LedgerError::Authorization)
        );
        assert_eq!(ledger.revision(), revision);
    }
}

#[test]
fn independent_reserve_receipts_must_follow_global_append_order() {
    let dir = Temp::new();
    let path = dir.file();
    let g = graph(draft());
    let plan = ReviewPlan::Fanout(g.clone());
    let mut ledger = create(&path, &g);
    let mut c = catalog(&g);
    ledger
        .reserve(
            req(1),
            approve(&mut c, &g, 10, 1, 100, "fixture:artifact-success", None),
            1,
        )
        .unwrap();
    ledger
        .reserve(
            other(1),
            approve(&mut c, &g, 42, 1, 200, "fixture:artifact-success", None),
            1,
        )
        .unwrap();
    drop(ledger);
    let mut value: serde_json::Value = serde_json::from_slice(&snapshot(&path)).unwrap();
    let rev = revision(&path);
    let receipts = value["receipts"].as_array_mut().unwrap();
    assert_eq!(receipts.len(), 2);
    receipts.swap(0, 1);
    rewrite(&path, &value);
    assert_eq!(
        Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).err(),
        Some(LedgerError::CorruptStore)
    );
    assert_eq!(revision(&path), rev);
}

#[test]
fn exact_planned_generation_preflight_rejects_without_consuming_approval_or_receipt() {
    let dir = Temp::new();
    let path = dir.file();
    let g = graph(draft());
    let plan = ReviewPlan::Fanout(g.clone());
    let grants = vec![
        RouteGrant::synthetic(&descriptor(true), 2).unwrap(),
        RouteGrant::synthetic(&descriptor(false), 1).unwrap(),
    ];
    let mut ledger =
        Ledger::create_with_review_plan(&path, WORKSPACE, limits(), grants, plan.clone()).unwrap();
    let mut c = catalog(&g);
    let scope = g.task_scope(10, 1).unwrap();
    let order = c
        .review_work_order(work_draft(&g, 10, 1, "fixture:artifact-success", None))
        .unwrap();
    let revision = ledger.revision();
    assert_eq!(ledger.check_reservation_available(&scope), Ok(()));
    assert_eq!(
        ledger.check_reservation_available_at(&scope, 1),
        Err(LedgerError::Authorization)
    );
    assert_eq!(
        ledger.check_reservation_available_at(&scope, 0),
        Err(LedgerError::Authorization)
    );
    assert_eq!(ledger.check_reservation_available_at(&scope, 2), Ok(()));
    assert_eq!(ledger.revision(), revision);
    assert_eq!(ledger.receipt(&req(1)).unwrap(), ReceiptStatus::Unknown);
    let route = descriptor(true);
    let spec = c
        .approve_launch(
            order,
            &scope,
            (&route.id, &route.version, &route.profile),
            &format!("{:032x}", 100),
        )
        .unwrap();
    let mut r = ledger.reserve(req(1), spec, 2).unwrap();
    let permit = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    let mut worker = ledger.begin_synthetic(permit, &c).unwrap();
    assert_eq!(worker.graph_fixture_sha256(), Some(g.fixture_sha256()));
    emit(&mut worker, MARKER, true, Outcome::Completed);
    assert_eq!(
        ledger
            .finish(worker, ProcessObservation::ExitSuccess)
            .unwrap()
            .phase,
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
    drop(ledger);
    let ledger = Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).unwrap();
    let next = g.task_scope(42, 1).unwrap();
    assert_eq!(
        ledger.check_reservation_available_at(&next, 1),
        Err(LedgerError::Authorization)
    );
    assert_eq!(ledger.check_reservation_available_at(&next, 2), Ok(()));
}

#[test]
fn fanout_snapshot_cannot_invent_or_drop_source_graph_seal() {
    let dir = Temp::new();
    let path = dir.file();
    let g = graph(draft());
    let plan = ReviewPlan::Fanout(g.clone());
    let mut ledger = create(&path, &g);
    let mut c = catalog(&g);
    let _ = finish_producer(&mut ledger, &mut c, &g, 10, 1, 100, 1);
    drop(ledger);
    let original: serde_json::Value = serde_json::from_slice(&snapshot(&path)).unwrap();
    let revision = revision(&path);
    assert_eq!(
        original["runs"][0]["binding"]["graph"]["source_graph_sha256"],
        g.digest().unwrap()
    );
    // Only v1 historical fixed plans are allowed to lack a source graph seal.
    // A missing/foreign fanout seal must fail snapshot validation even if local
    // graph metadata is intact; never adopt an unbound pre-fix candidate DB.
    for remove in [true, false] {
        let mut value = original.clone();
        let edge = value["runs"][0]["binding"]["graph"]
            .as_object_mut()
            .unwrap();
        if remove {
            edge.remove("source_graph_sha256");
        } else {
            edge.insert(
                "source_graph_sha256".into(),
                serde_json::json!("0".repeat(64)),
            );
        }
        rewrite(&path, &value);
        assert_eq!(
            Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).err(),
            Some(LedgerError::CorruptStore)
        );
        assert_eq!(self::revision(&path), revision);
    }
}

#[test]
fn actual_live_catalog_must_match_seal_at_activate_and_begin() {
    for swap_before_activate in [true, false] {
        let dir = Temp::new();
        let path = dir.file();
        let g = graph(draft());
        let plan = ReviewPlan::Fanout(g.clone());
        let mut other_draft = draft();
        other_draft.reviewers[2].worker_job_id = 10;
        let other_graph = graph(other_draft);
        let mut ledger = create(&path, &g);
        let mut correct = catalog(&g);
        let wrong = catalog(&other_graph);
        let spec = approve(
            &mut correct,
            &g,
            10,
            1,
            100,
            "fixture:artifact-success",
            None,
        );
        let mut r = ledger.reserve(req(1), spec, 1).unwrap();
        if swap_before_activate {
            let revision = ledger.revision();
            assert_eq!(
                ledger
                    .activate(req(2), r.prepared.as_mut().unwrap(), &wrong)
                    .err(),
                Some(LedgerError::Authorization)
            );
            assert_eq!(ledger.revision(), revision);
            assert_eq!(ledger.receipt(&req(2)).unwrap(), ReceiptStatus::Unknown);
            assert_eq!(ledger.runs()[0].phase(), Phase::Reserved);
            assert_eq!(ledger.dispatch_commits(), 0);
        } else {
            let permit = ledger
                .activate(req(2), r.prepared.as_mut().unwrap(), &correct)
                .unwrap()
                .permit
                .unwrap();
            let revision = ledger.revision();
            assert_eq!(
                ledger.begin_synthetic(permit, &wrong).err(),
                Some(LedgerError::Authorization)
            );
            assert_eq!(ledger.revision(), revision);
            assert_eq!(ledger.runs()[0].phase(), Phase::LaunchCommitted);
            assert!(!ledger.runs()[0].running_state_committed());
            assert_eq!(ledger.dispatch_commits(), 1);
            assert_eq!(ledger.active_slots(None), 1);
            drop(ledger);
            let ledger = Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).unwrap();
            assert!(matches!(ledger.runs()[0].phase(), Phase::Unknown { .. }));
            assert_eq!(ledger.dispatch_commits(), 1);
            assert_eq!(ledger.active_slots(None), 1);
        }
    }
}
