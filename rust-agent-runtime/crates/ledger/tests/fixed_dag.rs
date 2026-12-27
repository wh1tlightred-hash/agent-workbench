//! Fixed synthetic graph; all event streams are in-memory, no Agent subprocess.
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
const CLIENT: &str = "f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0";
const PIN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const MARKER: &str = "WORKBENCH_SYNTHETIC_OK";
fn req(seq: u64) -> RequestKey {
    RequestKey::new(CLIENT, seq).unwrap()
}
fn descriptor(worker: bool) -> ConnectorDescriptor {
    ConnectorDescriptor {
        id: if worker {
            "synthetic-artifact-worker"
        } else {
            "synthetic-reviewer"
        }
        .into(),
        version: "v1".into(),
        profile: "isolated-fixture".into(),
        capabilities: CapabilityManifest {
            mode: ConnectorMode::SyntheticProcess,
            structured_events: true,
            supports_cancel: true,
            allowed_channels: BTreeSet::from([OutputChannel::Agent]),
            max_sensitivity: Sensitivity::Public,
            max_events: 16,
            max_output_bytes: 8192,
            max_artifacts: u16::from(worker),
            timeout_ms: 1000,
        },
    }
}
fn plan(pin: &str) -> FixedReviewGraph {
    FixedReviewGraph::new(
        WORKSPACE,
        "p",
        "g",
        "run",
        "worker",
        "reviewer",
        descriptor(true),
        descriptor(false),
        pin,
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
        per_project: 1,
        global: 1,
    }
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).unwrap();
        let dir = std::env::temp_dir().join(format!("awb-fixed-dag-{}", sha256(&random)));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn file(&self) -> PathBuf {
        self.0.join("plan.sqlite")
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn create(path: &Path, graph: &FixedReviewGraph) -> Ledger {
    Ledger::create_with_plan(path, WORKSPACE, limits(), grants(), graph.clone()).unwrap()
}
fn catalog() -> ReviewCatalog {
    let mut c = ReviewCatalog::new(WORKSPACE, "p", "g").unwrap();
    c.register_connector(descriptor(true)).unwrap();
    c.register_connector(descriptor(false)).unwrap();
    c
}
fn order(
    c: &ReviewCatalog,
    g: &FixedReviewGraph,
    job: u32,
    attempt: u32,
    instruction: &str,
    handoff: Option<ArtifactKey>,
) -> WorkOrder {
    c.review_work_order(WorkOrderDraft {
        scope: g.task_scope(job, attempt).unwrap(),
        role: if job == 1 {
            Role::Worker
        } else {
            Role::Reviewer
        },
        title: format!("Synthetic task {job}"),
        instruction: instruction.into(),
        acceptance: "Accept only the exact scoped synthetic evidence".into(),
        depends: if job == 1 { vec![] } else { vec![1] },
        source_keys: vec![],
        handoff_keys: handoff.into_iter().collect(),
    })
    .unwrap()
}
fn approve(
    c: &mut ReviewCatalog,
    g: &FixedReviewGraph,
    job: u32,
    attempt: u32,
    dispatch: u64,
    instruction: &str,
    handoff: Option<ArtifactKey>,
) -> LaunchSpec {
    let o = order(c, g, job, attempt, instruction, handoff);
    let route = descriptor(job == 1);
    c.approve_launch(
        o,
        &g.task_scope(job, attempt).unwrap(),
        (&route.id, &route.version, &route.profile),
        &format!("{dispatch:032x}"),
    )
    .unwrap()
}
fn events(d: &DispatchIdentity, text: &str, artifact: bool) -> Vec<Vec<u8>> {
    let mut events = vec![
        EventKind::Session {
            session_id: "synthetic".into(),
        },
        EventKind::Output {
            channel: OutputChannel::Agent,
            text: text.into(),
        },
    ];
    if artifact {
        events.push(EventKind::Artifact {
            name: "result.txt".into(),
            bytes: text.len() as u64,
            sha256: sha256(text.as_bytes()),
        });
    }
    events.push(EventKind::Final {
        outcome: Outcome::Completed,
    });
    events
        .into_iter()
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
fn emit(worker: &mut SyntheticWorker, text: &str, artifact: bool) {
    for line in events(worker.identity(), text, artifact) {
        worker.push_line(&line).unwrap();
    }
}
fn producer(ledger: &mut Ledger, c: &mut ReviewCatalog, g: &FixedReviewGraph) -> ArtifactRef {
    let spec = approve(c, g, 1, 1, 1, "fixture:artifact-success", None);
    let mut reservation = ledger.reserve(req(1), spec, 1).unwrap();
    let permit = ledger
        .activate(req(2), reservation.prepared.as_mut().unwrap(), c)
        .unwrap()
        .permit
        .unwrap();
    let mut worker = ledger.begin_synthetic(permit, c).unwrap();
    emit(&mut worker, MARKER, true);
    let completed = ledger
        .finish(worker, ProcessObservation::ExitSuccess)
        .unwrap();
    assert_eq!(
        completed.phase,
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
    let report = completed.report.unwrap();
    let proof = report.completion().unwrap();
    assert_eq!(ledger.runs()[0].event_sha256(), Some(proof.event_sha256()));
    assert_eq!(
        ledger.runs()[0].artifact_declaration(),
        Some((
            "result.txt",
            MARKER.len() as u64,
            sha256(MARKER.as_bytes()).as_str()
        ))
    );
    c.approve_handoff(
        proof,
        "result.txt",
        MARKER.into(),
        BTreeSet::from(["reviewer".into()]),
    )
    .unwrap()
}
fn foreign_handoff(
    c: &mut ReviewCatalog,
    g: &FixedReviewGraph,
    dispatch: u64,
    text: &str,
    instruction: &str,
) -> ArtifactRef {
    // An independent synthetic catalog can manufacture internally consistent
    // proof data for a different attempt/event stream. It has NOT committed
    // that result in the durable ledger, so reviewer reservation must reject it.
    let spec = approve(c, g, 1, 1, dispatch, instruction, None);
    let (envelope, mut gate) = c
        .start_synthetic(spec, &g.task_scope(1, 1).unwrap())
        .unwrap();
    for line in events(&envelope.identity, text, true) {
        gate.push_line(&line).unwrap();
    }
    let report = gate.finish(ProcessObservation::ExitSuccess);
    c.approve_handoff(
        report.completion().unwrap(),
        "result.txt",
        text.into(),
        BTreeSet::from(["reviewer".into()]),
    )
    .unwrap()
}
fn raw_revision(path: &Path) -> i64 {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row(
            "SELECT revision FROM awb_run_snapshot WHERE id=1",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn exact_completed_predecessor_is_required_and_valid_chain_replays_only_once() {
    let temp = Temp::new();
    let path = temp.file();
    let graph = plan(PIN);
    let mut ledger = create(&path, &graph);
    let reviewer = graph.task_scope(2, 1).unwrap();
    let rev = ledger.revision();
    assert_eq!(
        ledger.check_reservation_available(&reviewer),
        Err(LedgerError::Dependency)
    );
    let mut unattached = catalog();
    let ref0 = foreign_handoff(
        &mut unattached,
        &graph,
        1,
        MARKER,
        "fixture:artifact-success",
    );
    let spec = approve(
        &mut unattached,
        &graph,
        2,
        1,
        2,
        "fixture:review",
        Some(ref0.key),
    );
    assert_eq!(
        ledger.reserve(req(3), spec, 1).err(),
        Some(LedgerError::Dependency)
    );
    assert_eq!(ledger.revision(), rev);
    assert_eq!(ledger.receipt(&req(3)).unwrap(), ReceiptStatus::Unknown);
    let mut c = catalog();
    let actual = producer(&mut ledger, &mut c, &graph);
    assert_eq!(ledger.check_reservation_available(&reviewer), Ok(()));
    let revision = ledger.revision();
    for (dispatch, text, instruction) in [
        (8, MARKER, "fixture:artifact-success"),
        (
            1,
            "WORKBENCH_SYNTHETIC_NEEDS_REVIEW",
            "fixture:artifact-success",
        ),
        (1, MARKER, "fixture:artifact-review-fail"),
    ] {
        let mut foreign = catalog();
        let h = foreign_handoff(&mut foreign, &graph, dispatch, text, instruction);
        let attempted = approve(&mut foreign, &graph, 2, 1, 2, "fixture:review", Some(h.key));
        assert_eq!(
            ledger.reserve(req(3), attempted, 1).err(),
            Some(LedgerError::Dependency)
        );
        assert_eq!(ledger.revision(), revision);
        assert_eq!(ledger.receipt(&req(3)).unwrap(), ReceiptStatus::Unknown);
    }
    let spec = approve(
        &mut c,
        &graph,
        2,
        1,
        2,
        "fixture:review",
        Some(actual.key.clone()),
    );
    let mut r = ledger.reserve(req(3), spec, 1).unwrap();
    assert!(ledger.runs()[1].predecessor().is_some_and(|p| p == &actual));
    let active = ledger
        .activate(req(4), r.prepared.as_mut().unwrap(), &c)
        .unwrap();
    let before = ledger.revision();
    let duplicate = ledger
        .activate(req(4), r.prepared.as_mut().unwrap(), &c)
        .unwrap();
    assert!(duplicate.receipt.replayed && duplicate.permit.is_none());
    assert_eq!(ledger.revision(), before);
    let mut worker = ledger.begin_synthetic(active.permit.unwrap(), &c).unwrap();
    emit(&mut worker, "Synthetic reviewer verdict", false);
    assert_eq!(
        ledger
            .finish(worker, ProcessObservation::ExitSuccess)
            .unwrap()
            .phase,
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
    assert_eq!(ledger.dispatch_commits(), 2);
    assert_eq!(ledger.active_slots(None), 0);
    // Rebuild the exact *synthetic* proof via an independent contract test
    // catalog only to exercise durable replay; no worker is actually launched.
    let mut replay = catalog();
    let h = foreign_handoff(&mut replay, &graph, 1, MARKER, "fixture:artifact-success");
    let r = ledger
        .reserve(
            req(3),
            approve(&mut replay, &graph, 2, 1, 2, "fixture:review", Some(h.key)),
            1,
        )
        .unwrap();
    assert!(r.receipt.replayed && r.prepared.is_none());
    assert_eq!(ledger.dispatch_commits(), 2);
    let status = ledger.status().unwrap();
    assert_eq!(status.plan, Some(&graph));
    assert_eq!(status.plan_sha256, Some(graph.digest().unwrap().as_str()));
    let bytes: Vec<u8> = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT payload FROM awb_run_snapshot WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(!String::from_utf8(bytes).unwrap().contains(MARKER));
    drop(ledger);
    let mut reopened = Ledger::recover_with_plan(&path, WORKSPACE, Some(&graph)).unwrap();
    assert!(
        reopened.runs()[1]
            .predecessor()
            .is_some_and(|p| p == &actual)
    );
    assert_eq!(
        reopened.check_reservation_available(&graph.task_scope(2, 2).unwrap()),
        Err(LedgerError::DuplicateAttempt)
    );
    let mut historical = catalog();
    let exact = foreign_handoff(
        &mut historical,
        &graph,
        1,
        MARKER,
        "fixture:artifact-success",
    );
    let spec = approve(
        &mut historical,
        &graph,
        2,
        1,
        2,
        "fixture:review",
        Some(exact.key),
    );
    let revision = reopened.revision();
    let receipt = reopened.reserve(req(3), spec, 1).unwrap();
    assert!(receipt.receipt.replayed && receipt.prepared.is_none());
    assert_eq!(reopened.revision(), revision);
    assert_eq!(reopened.dispatch_commits(), 2);
}

#[test]
fn wrong_plan_recovery_and_wrong_routes_are_rejected_before_mutation() {
    let temp = Temp::new();
    let path = temp.file();
    let graph = plan(PIN);
    assert!(
        Ledger::create_with_plan(
            &path,
            WORKSPACE,
            limits(),
            vec![RouteGrant::synthetic(&descriptor(true), 1).unwrap()],
            graph.clone()
        )
        .is_err()
    );
    assert!(!path.exists());
    let ledger = create(&path, &graph);
    let revision = ledger.revision();
    let mut wrong_scope = graph.task_scope(1, 1).unwrap();
    wrong_scope.member_id = "reviewer".into();
    assert_eq!(
        ledger.check_reservation_available(&wrong_scope),
        Err(LedgerError::Dependency)
    );
    drop(ledger);
    assert_eq!(
        Ledger::recover(&path, WORKSPACE).err(),
        Some(LedgerError::Dependency)
    );
    let other = plan(&"b".repeat(64));
    assert_eq!(
        Ledger::recover_with_plan(&path, WORKSPACE, Some(&other)).err(),
        Some(LedgerError::Dependency)
    );
    assert_eq!(raw_revision(&path), revision);
    let mut ledger = Ledger::recover_with_plan(&path, WORKSPACE, Some(&graph)).unwrap();
    let mut c = catalog();
    let o = order(&c, &graph, 1, 1, "fixture:artifact-success", None);
    let wrong = descriptor(false);
    let forged = c
        .approve_launch(
            o,
            &graph.task_scope(1, 1).unwrap(),
            (&wrong.id, &wrong.version, &wrong.profile),
            &format!("{:032x}", 1),
        )
        .unwrap();
    let before = ledger.revision();
    assert_eq!(
        ledger.reserve(req(1), forged, 1).err(),
        Some(LedgerError::Dependency)
    );
    assert_eq!(ledger.revision(), before);
}

#[test]
fn restart_exposes_graph_but_never_rehydrates_handoff_authority_or_dispatches() {
    let temp = Temp::new();
    let path = temp.file();
    let graph = plan(PIN);
    let mut ledger = create(&path, &graph);
    let mut c = catalog();
    let h = producer(&mut ledger, &mut c, &graph);
    drop(c);
    drop(ledger);
    let mut ledger = Ledger::recover_with_plan(&path, WORKSPACE, Some(&graph)).unwrap();
    assert_eq!(ledger.dispatch_commits(), 1);
    assert_eq!(ledger.runs().len(), 1);
    let fresh_catalog = catalog();
    // The old producer metadata remains visible, but a new owner epoch
    // cannot admit a reviewer. A fresh catalog also has no approved artifact.
    let s = graph.task_scope(2, 1).unwrap();
    assert_eq!(
        ledger.check_reservation_available(&s),
        Err(LedgerError::Dependency)
    );
    assert!(
        fresh_catalog
            .review_work_order(WorkOrderDraft {
                scope: s,
                role: Role::Reviewer,
                title: "review".into(),
                instruction: "fixture:review".into(),
                acceptance: "exact reference".into(),
                depends: vec![1],
                source_keys: vec![],
                handoff_keys: vec![h.key]
            })
            .is_err()
    );
    let rev = ledger.revision();
    assert_eq!(ledger.receipt(&req(3)).unwrap(), ReceiptStatus::Unknown);
    assert_eq!(ledger.dispatch_commits(), 1);
    assert_eq!(ledger.revision(), rev);
    // A new attempt of the successful producer cannot fabricate recovery.
    let mut fresh = catalog();
    let spec = approve(
        &mut fresh,
        &graph,
        1,
        2,
        4,
        "fixture:artifact-success",
        None,
    );
    assert_eq!(
        ledger.reserve(req(3), spec, 1).err(),
        Some(LedgerError::DuplicateAttempt)
    );
    assert_eq!(ledger.revision(), rev);
}

#[test]
fn corrupt_predecessor_terminal_event_or_causal_order_fails_closed() {
    for case in [
        "event",
        "phase",
        "order",
        "artifact_hash",
        "artifact_size",
        "missing_artifact",
        "owner_epoch",
    ] {
        let temp = Temp::new();
        let path = temp.file();
        let graph = plan(PIN);
        let mut ledger = create(&path, &graph);
        let mut c = catalog();
        let h = producer(&mut ledger, &mut c, &graph);
        ledger
            .reserve(
                req(3),
                approve(&mut c, &graph, 2, 1, 2, "fixture:review", Some(h.key)),
                1,
            )
            .unwrap();
        drop(ledger);
        let conn = rusqlite::Connection::open(&path).unwrap();
        let bytes: Vec<u8> = conn
            .query_row("SELECT payload FROM awb_run_snapshot WHERE id=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        match case {
            "event" => value["runs"][0]["event_sha256"] = serde_json::json!("0".repeat(64)),
            "phase" => {
                value["runs"][0]["phase"] =
                    serde_json::json!({"phase":"terminal","outcome":{"kind":"stopped"}})
            }
            "order" => value["runs"].as_array_mut().unwrap().swap(0, 1),
            "artifact_hash" => {
                value["runs"][0]["artifact_declaration"]["sha256"] =
                    serde_json::json!("0".repeat(64))
            }
            "artifact_size" => {
                value["runs"][0]["artifact_declaration"]["bytes"] = serde_json::json!(1)
            }
            "owner_epoch" => {
                value["owner_epoch"] = serde_json::json!(2);
                value["runs"][1]["owner_epoch"] = serde_json::json!(2);
            }
            "missing_artifact" => {
                value["runs"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("artifact_declaration");
            }
            _ => unreachable!(),
        }
        conn.execute(
            "UPDATE awb_run_snapshot SET payload=?1 WHERE id=1",
            [serde_json::to_vec(&value).unwrap()],
        )
        .unwrap();
        drop(conn);
        let revision = raw_revision(&path);
        assert_eq!(
            Ledger::recover_with_plan(&path, WORKSPACE, Some(&graph)).err(),
            Some(LedgerError::CorruptStore),
            "{case}"
        );
        assert_eq!(raw_revision(&path), revision);
    }
}

#[test]
fn completed_claim_without_producer_declaration_is_unknown_and_holds_slot() {
    let temp = Temp::new();
    let path = temp.file();
    let graph = plan(PIN);
    let mut ledger = create(&path, &graph);
    let mut c = catalog();
    let spec = approve(&mut c, &graph, 1, 1, 1, "fixture:artifact-success", None);
    let mut r = ledger.reserve(req(1), spec, 1).unwrap();
    let active = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap();
    let mut worker = ledger.begin_synthetic(active.permit.unwrap(), &c).unwrap();
    // Generic EventGate accepts Completed with meaningful Agent output;
    // a graph producer has the stricter required artifact contract.
    emit(&mut worker, MARKER, false);
    let settled = ledger
        .finish(worker, ProcessObservation::ExitSuccess)
        .unwrap();
    assert_eq!(
        settled.phase,
        Phase::Unknown {
            reason: UnknownReason::ProtocolViolation
        }
    );
    assert!(settled.report.is_none());
    assert!(ledger.runs()[0].artifact_declaration().is_none());
    assert_eq!(ledger.active_slots(None), 1);
    assert_eq!(
        ledger.check_reservation_available(&graph.task_scope(2, 1).unwrap()),
        Err(LedgerError::Dependency)
    );
    drop(ledger);
    let ledger = Ledger::recover_with_plan(&path, WORKSPACE, Some(&graph)).unwrap();
    assert_eq!(ledger.active_slots(None), 1);
    assert_eq!(ledger.dispatch_commits(), 1);
    assert_eq!(ledger.runs()[0].phase(), settled.phase);
}

#[test]
fn old_catalog_and_sealed_reviewer_spec_cannot_authorize_after_owner_recovery() {
    let temp = Temp::new();
    let path = temp.file();
    let graph = plan(PIN);
    let mut ledger = create(&path, &graph);
    let mut c = catalog();
    let handoff = producer(&mut ledger, &mut c, &graph);
    // This trusted Rust caller deliberately keeps the old catalog and sealed,
    // not-yet-reserved reviewer spec alive across the owner epoch change.
    let old_spec = approve(&mut c, &graph, 2, 1, 2, "fixture:review", Some(handoff.key));
    drop(ledger);
    let mut ledger = Ledger::recover_with_plan(&path, WORKSPACE, Some(&graph)).unwrap();
    let revision = ledger.revision();
    assert_eq!(
        ledger.reserve(req(3), old_spec, 1).err(),
        Some(LedgerError::Dependency)
    );
    assert_eq!(
        ledger.check_reservation_available(&graph.task_scope(2, 1).unwrap()),
        Err(LedgerError::Dependency)
    );
    assert_eq!(ledger.revision(), revision);
    assert_eq!(ledger.receipt(&req(3)).unwrap(), ReceiptStatus::Unknown);
    assert_eq!(ledger.runs().len(), 1);
    assert_eq!(ledger.dispatch_commits(), 1);
}

fn snapshot_bytes(path: &Path) -> Vec<u8> {
    rusqlite::Connection::open(path)
        .unwrap()
        .query_row("SELECT payload FROM awb_run_snapshot WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap()
}
fn write_snapshot(path: &Path, value: &serde_json::Value) {
    rusqlite::Connection::open(path)
        .unwrap()
        .execute(
            "UPDATE awb_run_snapshot SET payload=?1 WHERE id=1",
            [serde_json::to_vec(value).unwrap()],
        )
        .unwrap();
}
const OTHER_CLIENT: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
fn other_req(seq: u64) -> RequestKey {
    RequestKey::new(OTHER_CLIENT, seq).unwrap()
}

#[test]
fn cross_client_retained_reviewer_reserve_cannot_precede_producer_activate() {
    let temp = Temp::new();
    let path = temp.file();
    let graph = plan(PIN);
    let mut ledger = create(&path, &graph);
    let mut c = catalog();
    let h = producer(&mut ledger, &mut c, &graph);
    ledger
        .reserve(
            other_req(1),
            approve(&mut c, &graph, 2, 1, 2, "fixture:review", Some(h.key)),
            1,
        )
        .unwrap();
    drop(ledger);
    let mut value: serde_json::Value = serde_json::from_slice(&snapshot_bytes(&path)).unwrap();
    let receipts = value["receipts"].as_array_mut().unwrap();
    assert_eq!(receipts.len(), 3);
    // A1 producer Reserve, A2 producer Activate, B1 reviewer Reserve.
    // Keep all digests, phases, run rows and per-client sequence order; swap
    // only A2/B1. Per-dispatch checks alone used to accept this impossibility.
    receipts.swap(1, 2);
    write_snapshot(&path, &value);
    let revision = raw_revision(&path);
    assert_eq!(
        Ledger::recover_with_plan(&path, WORKSPACE, Some(&graph)).err(),
        Some(LedgerError::CorruptStore)
    );
    assert_eq!(raw_revision(&path), revision);
}

#[test]
fn full_receipt_tail_requires_later_reviewer_reserve_but_allows_old_producer_eviction() {
    let temp = Temp::new();
    let path = temp.file();
    let graph = plan(PIN);
    let mut ledger = create(&path, &graph);
    let mut c = catalog();
    let h = producer(&mut ledger, &mut c, &graph);
    // 2 producer receipts plus 127 reviewer reserve/stop pairs = full ring.
    // No reviewer child is run. Same-owner attempts may retry cancelled work.
    for attempt in 1..=127u32 {
        let seq = u64::from(attempt) * 2 + 1;
        let spec = approve(
            &mut c,
            &graph,
            2,
            attempt,
            u64::from(attempt) + 1,
            "fixture:review",
            Some(h.key.clone()),
        );
        let d = spec.envelope().identity.clone();
        ledger.reserve(req(seq), spec, 1).unwrap();
        ledger.stop(req(seq + 1), &d).unwrap();
    }
    let prior: serde_json::Value = serde_json::from_slice(&snapshot_bytes(&path)).unwrap();
    assert_eq!(prior["receipts"].as_array().unwrap().len(), 256);
    let spec = approve(
        &mut c,
        &graph,
        2,
        128,
        129,
        "fixture:review",
        Some(h.key.clone()),
    );
    let last = spec.envelope().identity.clone();
    ledger.reserve(other_req(1), spec, 1).unwrap();
    let mut forged: serde_json::Value = serde_json::from_slice(&snapshot_bytes(&path)).unwrap();
    assert_eq!(forged["receipts"][0]["action"], "activate");
    assert_eq!(forged["receipts"].as_array().unwrap().len(), 256);
    // Replace the valid rolling tail by its previous full list, leaving the
    // newest reviewer row and B1 high-water mark but omitting its later receipt.
    // W.Activate is retained in the forged full list; the later R.Reserve must
    // not be absent even when other clients' oldest prefixes have rotated.
    forged["receipts"] = prior["receipts"].clone();
    // Positive control: actually stop the last reservation, rotating both
    // producer receipts out. All old reviewer rows/edges remain coherent.
    ledger.stop(other_req(2), &last).unwrap();
    let previous_tail: serde_json::Value = serde_json::from_slice(&snapshot_bytes(&path)).unwrap();
    assert_eq!(previous_tail["receipts"][0]["key"]["seq"], 3);
    let third = RequestKey::new("dddddddddddddddddddddddddddddddd", 1).unwrap();
    let spec = approve(&mut c, &graph, 2, 129, 130, "fixture:review", Some(h.key));
    ledger.reserve(third.clone(), spec, 1).unwrap();
    let mut missing_adjacent: serde_json::Value =
        serde_json::from_slice(&snapshot_bytes(&path)).unwrap();
    missing_adjacent["receipts"] = previous_tail["receipts"].clone();
    drop(ledger);
    let ledger = Ledger::recover_with_plan(&path, WORKSPACE, Some(&graph)).unwrap();
    assert_eq!(ledger.receipt(&req(2)).unwrap(), ReceiptStatus::Expired);
    assert_eq!(ledger.receipt(&req(3)).unwrap(), ReceiptStatus::Expired);
    assert!(matches!(
        ledger.receipt(&req(4)).unwrap(),
        ReceiptStatus::Applied(_)
    ));
    assert!(matches!(
        ledger.receipt(&third).unwrap(),
        ReceiptStatus::Applied(_)
    ));
    assert!(matches!(
        ledger.receipt(&other_req(1)).unwrap(),
        ReceiptStatus::Applied(_)
    ));
    assert_eq!(ledger.dispatch_commits(), 1);
    drop(ledger);
    write_snapshot(&path, &forged);
    let revision = raw_revision(&path);
    assert_eq!(
        Ledger::recover_with_plan(&path, WORKSPACE, Some(&graph)).err(),
        Some(LedgerError::CorruptStore)
    );
    assert_eq!(raw_revision(&path), revision);
    // The producer Activate is genuinely evicted here, but the immediately
    // preceding reviewer attempt's Stop remains; its newer Reserve is missing.
    write_snapshot(&path, &missing_adjacent);
    assert_eq!(
        Ledger::recover_with_plan(&path, WORKSPACE, Some(&graph)).err(),
        Some(LedgerError::CorruptStore)
    );
    assert_eq!(raw_revision(&path), revision);
}

#[test]
fn actual_stage3_fixed_snapshot_and_receipts_keep_exact_serialization_and_replay() {
    // This payload was generated from the exact pre-union Stage3 ledger source
    // at d101e108, by its successful synthetic Worker -> Reviewer lifecycle.
    // It contains only fixture metadata/digests/receipts, never artifact bytes.
    let old = include_bytes!("legacy_fixed_stage3_snapshot.json");
    assert_eq!(
        sha256(old),
        "f92d36ec0be5c77e7808ba339c84563ad9028586c306ee2fb5648a589f751844"
    );
    let before: serde_json::Value = serde_json::from_slice(old).unwrap();
    let graph = plan(PIN);
    let union = ReviewPlan::Fixed(graph.clone());
    assert_eq!(
        serde_json::to_vec(&union).unwrap(),
        serde_json::to_vec(&graph).unwrap()
    );
    assert_eq!(union.digest().unwrap(), graph.digest().unwrap());
    assert_eq!(before["plan"]["plan_sha256"], graph.digest().unwrap());
    let temp = Temp::new();
    let path = temp.file();
    let initial = create(&path, &graph);
    drop(initial);
    // Install exact historical payload bytes in a disposable ledger file;
    // Store's actual SQL schema/application marker are still checked.
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE awb_run_snapshot SET payload=?1 WHERE id=1",
        [old.as_slice()],
    )
    .unwrap();
    drop(conn);
    let prior_revision = raw_revision(&path);
    assert_eq!(
        Ledger::recover(&path, WORKSPACE).err(),
        Some(LedgerError::Dependency)
    );
    assert_eq!(raw_revision(&path), prior_revision);
    let mut ledger = Ledger::recover_with_plan(&path, WORKSPACE, Some(&graph)).unwrap();
    let view = ledger.status().unwrap();
    assert_eq!(view.plan, Some(&graph));
    assert_eq!(view.review_plan, Some(&union));
    let serialized = serde_json::to_value(view).unwrap();
    assert_eq!(serialized["plan"], before["plan"]["graph"]);
    assert!(serialized.get("review_plan").is_none());
    let recovered: serde_json::Value = serde_json::from_slice(&snapshot_bytes(&path)).unwrap();
    assert_eq!(recovered["plan"], before["plan"]);
    assert_eq!(recovered["receipts"], before["receipts"]);
    let revision = ledger.revision();
    for seq in 1..=4 {
        assert!(matches!(
            ledger.receipt(&req(seq)).unwrap(),
            ReceiptStatus::Applied(_)
        ));
    }
    let mut historical = catalog();
    let h = foreign_handoff(
        &mut historical,
        &graph,
        1,
        MARKER,
        "fixture:artifact-success",
    );
    let replay = ledger
        .reserve(
            req(3),
            approve(
                &mut historical,
                &graph,
                2,
                1,
                2,
                "fixture:review",
                Some(h.key),
            ),
            1,
        )
        .unwrap();
    assert!(replay.receipt.replayed && replay.prepared.is_none());
    assert_eq!(ledger.dispatch_commits(), 2);
    assert_eq!(ledger.revision(), revision);
    drop(ledger);
    let again = Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&union)).unwrap();
    assert_eq!(again.dispatch_commits(), 2);
}
