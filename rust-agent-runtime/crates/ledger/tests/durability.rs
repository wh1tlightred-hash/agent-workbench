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
fn req(seq: u64) -> RequestKey {
    RequestKey::new(CLIENT, seq).unwrap()
}
fn connector() -> ConnectorDescriptor {
    ConnectorDescriptor {
        id: "fake-cli".into(),
        version: "v1".into(),
        profile: "synthetic".into(),
        capabilities: CapabilityManifest {
            mode: ConnectorMode::Fake,
            structured_events: true,
            supports_cancel: true,
            allowed_channels: BTreeSet::from([OutputChannel::Agent]),
            max_sensitivity: Sensitivity::Restricted,
            max_events: 16,
            max_output_bytes: 4096,
            max_artifacts: 4,
            timeout_ms: 1000,
        },
    }
}
fn catalog(project: &str, goal: &str) -> ReviewCatalog {
    let mut c = ReviewCatalog::new(WORKSPACE, project, goal).unwrap();
    c.register_connector(connector()).unwrap();
    c
}
fn scope(project: &str, goal: &str, job: u32, attempt: u32) -> AttemptScope {
    AttemptScope {
        workspace_epoch: WORKSPACE.into(),
        project_id: project.into(),
        goal_id: goal.into(),
        run_id: "run".into(),
        job_id: job,
        member_id: "alice".into(),
        step: AgentStep::Work,
        attempt,
    }
}
fn prepare(c: &mut ReviewCatalog, s: &AttemptScope, dispatch: u64) -> LaunchSpec {
    let order = c
        .review_work_order(WorkOrderDraft {
            scope: s.clone(),
            role: Role::Worker,
            title: "synthetic confidential title".into(),
            instruction: "synthetic private input marker".into(),
            acceptance: "synthetic evidence".into(),
            depends: vec![],
            source_keys: vec![],
            handoff_keys: vec![],
        })
        .unwrap();
    c.approve_launch(
        order,
        s,
        ("fake-cli", "v1", "synthetic"),
        &format!("{dispatch:032x}"),
    )
    .unwrap()
}
fn create(path: &Path, per_project: u16, global: u16) -> Ledger {
    Ledger::create(
        path,
        WORKSPACE,
        Limits {
            per_project,
            global,
        },
        vec![RouteGrant::fake(&connector(), 1).unwrap()],
    )
    .unwrap()
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "alpha6-ledger-{}-{}",
            std::process::id(),
            sha256(&nonce)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn file(&self) -> PathBuf {
        self.0.join("synthetic.sqlite")
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn emit(worker: &mut SyntheticWorker, seq: u64, kind: EventKind) {
    let e = AgentEvent {
        identity: worker.identity().clone(),
        seq,
        kind,
    };
    worker.push_line(&serde_json::to_vec(&e).unwrap()).unwrap();
}
fn good(worker: &mut SyntheticWorker) {
    emit(
        worker,
        1,
        EventKind::Session {
            session_id: "synthetic".into(),
        },
    );
    emit(
        worker,
        2,
        EventKind::Output {
            channel: OutputChannel::Agent,
            text: "synthetic output marker".into(),
        },
    );
    emit(
        worker,
        3,
        EventKind::Final {
            outcome: Outcome::Completed,
        },
    );
}
#[test]
fn durable_reservation_activation_replay_and_terminal_proof() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 2);
    let mut c = catalog("p", "g");
    let s = scope("p", "g", 1, 1);
    let reserved = ledger.reserve(req(1), prepare(&mut c, &s, 1), 1).unwrap();
    let mut prepared = reserved.prepared.unwrap();
    let rev = ledger.revision();
    let mut other = catalog("p", "g");
    let duplicate = ledger
        .reserve(req(1), prepare(&mut other, &s, 1), 1)
        .unwrap();
    assert_eq!(duplicate.receipt.client_id, CLIENT);
    assert_eq!(duplicate.receipt.request_seq, 1);
    let checked = serde_json::to_value(ledger.status().unwrap()).unwrap();
    assert_eq!(checked["active_slots"], 1);
    assert_eq!(checked["revision"], ledger.revision());

    assert!(duplicate.receipt.replayed);
    assert!(duplicate.prepared.is_none());
    assert_eq!(ledger.revision(), rev);
    let mut different = catalog("p", "g");
    assert_eq!(
        ledger
            .reserve(req(1), prepare(&mut different, &s, 2), 1)
            .err(),
        Some(LedgerError::ConflictingRequest)
    );
    let active = ledger.activate(req(2), &mut prepared, &c).unwrap();
    let rev = ledger.revision();
    let replay = ledger.activate(req(2), &mut prepared, &c).unwrap();
    assert!(replay.receipt.replayed);
    assert!(replay.permit.is_none());
    assert_eq!(ledger.revision(), rev);
    let permit = active.permit.unwrap();
    let mut worker = ledger.begin_synthetic(permit, &c).unwrap();
    let d = worker.identity().clone();
    good(&mut worker);
    let settlement = ledger
        .finish(worker, ProcessObservation::ExitSuccess)
        .unwrap();
    assert_eq!(
        settlement.phase,
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
    assert!(settlement.report.unwrap().completion().is_some());
    assert_eq!(ledger.dispatch_commits(), 1);
    assert_eq!(ledger.active_slots(None), 0);
    let before = ledger.runs()[0].event_sha256().unwrap().to_owned();
    let raw: Vec<u8> = rusqlite::Connection::open(&path)
        .unwrap()
        .query_row("SELECT payload FROM awb_run_snapshot WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let raw = String::from_utf8(raw).unwrap();
    assert!(!raw.contains("synthetic private input marker"));
    assert!(!raw.contains("synthetic output marker"));
    drop(ledger);
    let reopened = Ledger::recover(&path, WORKSPACE).unwrap();
    assert_eq!(reopened.runs()[0].identity(), &d);
    assert_eq!(reopened.runs()[0].phase(), settlement.phase);
    assert_eq!(reopened.runs()[0].event_sha256(), Some(before.as_str()));
    assert!(
        matches!(reopened.receipt(&req(1)).unwrap(),ReceiptStatus::Applied(r) if r.phase==Some(Phase::Reserved)&&r.replayed)
    );
}

#[test]
fn abrupt_checkpoint_child() {
    // This case is selected in a separate instance of THIS test binary only.
    // No external Agent, shell, credential, or user files are involved.
    let Some(point) = std::env::var_os("AWB_LEDGER_TEST_CRASH_POINT") else {
        return;
    };
    let path = PathBuf::from(std::env::var_os("AWB_LEDGER_TEST_DB").expect("fixture path"));
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let s = scope("p", "g", 1, 1);
    if point == "before_reserve" {
        std::process::exit(71);
    }
    let mut r = ledger.reserve(req(1), prepare(&mut c, &s, 1), 1).unwrap();
    if point == "reserved" {
        std::process::exit(71);
    }
    let activation = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap();
    if point == "launch_committed" {
        std::process::exit(71);
    }
    let mut worker = ledger
        .begin_synthetic(activation.permit.unwrap(), &c)
        .unwrap();
    if point == "running" {
        std::process::exit(71);
    }
    good(&mut worker);
    assert_eq!(point, "terminal");
    ledger
        .finish(worker, ProcessObservation::ExitSuccess)
        .unwrap();
    std::process::exit(71);
}
#[test]
fn abrupt_subprocess_exit_at_every_durable_boundary() {
    for point in [
        "before_reserve",
        "reserved",
        "launch_committed",
        "running",
        "terminal",
    ] {
        let dir = Temp::new();
        let path = dir.file();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "abrupt_checkpoint_child", "--nocapture"])
            .env("AWB_LEDGER_TEST_CRASH_POINT", point)
            .env("AWB_LEDGER_TEST_DB", &path)
            .output()
            .unwrap();
        assert_eq!(
            child.status.code(),
            Some(71),
            "fixture {point}: {}",
            String::from_utf8_lossy(&child.stderr)
        );
        let recovered = Ledger::recover(&path, WORKSPACE).unwrap();
        match point {
            "before_reserve" => {
                assert!(recovered.runs().is_empty());
                assert_eq!(recovered.receipt(&req(1)).unwrap(), ReceiptStatus::Unknown);
            }
            "reserved" => {
                assert_eq!(
                    recovered.runs()[0].phase(),
                    Phase::Terminal {
                        outcome: Terminal::CancelledBeforeLaunch
                    }
                );
                assert_eq!(recovered.dispatch_commits(), 0);
                assert_eq!(recovered.active_slots(None), 0);
            }
            "launch_committed" | "running" => {
                // The self-test child never spawns an Agent. A committed
                // Running state is deliberately not a spawn observation.
                assert_eq!(
                    recovered.runs()[0].running_state_committed(),
                    point == "running"
                );
                assert!(matches!(recovered.runs()[0].phase(), Phase::Unknown { .. }));
                assert_eq!(recovered.dispatch_commits(), 1);
                assert_eq!(recovered.active_slots(None), 1);
            }
            "terminal" => {
                assert_eq!(
                    recovered.runs()[0].phase(),
                    Phase::Terminal {
                        outcome: Terminal::Completed
                    }
                );
                assert_eq!(recovered.active_slots(None), 0);
            }
            _ => unreachable!(),
        }
        if point != "before_reserve" {
            assert!(matches!(
                recovered.receipt(&req(1)).unwrap(),
                ReceiptStatus::Applied(_)
            ));
        }
        if matches!(point, "launch_committed" | "running" | "terminal") {
            assert!(matches!(
                recovered.receipt(&req(2)).unwrap(),
                ReceiptStatus::Applied(_)
            ));
        }
        drop(recovered);
        let again = Ledger::recover(&path, WORKSPACE).unwrap();
        assert_eq!(
            again.dispatch_commits(),
            usize::from(matches!(point, "launch_committed" | "running" | "terminal"))
        );
    }
}
#[test]
fn unknown_requires_explicit_reconciliation_and_fences_late_callback() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let s = scope("p", "g", 1, 1);
    let mut r = ledger.reserve(req(1), prepare(&mut c, &s, 1), 1).unwrap();
    let permit = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    let mut worker = ledger.begin_synthetic(permit, &c).unwrap();
    good(&mut worker);
    let old = worker.identity().clone();
    drop(ledger);
    let mut ledger = Ledger::recover(&path, WORKSPACE).unwrap();
    assert_eq!(ledger.active_slots(None), 1);
    assert_eq!(
        ledger.abandon_unknown(req(3), &old, false).unwrap_err(),
        LedgerError::Authorization
    );
    let mut c2 = catalog("p", "g");
    let s2 = scope("p", "g", 1, 2);
    assert_eq!(
        ledger.reserve(req(3), prepare(&mut c2, &s2, 2), 1).err(),
        Some(LedgerError::DuplicateAttempt)
    );
    let resolved = ledger.abandon_unknown(req(3), &old, true).unwrap();
    assert!(matches!(
        resolved.phase,
        Some(Phase::Terminal {
            outcome: Terminal::AbandonedUnknown { .. }
        })
    ));
    assert_eq!(ledger.active_slots(None), 0);
    let mut c3 = catalog("p", "g");
    let mut retry = ledger.reserve(req(4), prepare(&mut c3, &s2, 3), 1).unwrap();
    let revision = ledger.revision();
    assert_eq!(
        ledger.finish(worker, ProcessObservation::ExitSuccess).err(),
        Some(LedgerError::StaleWorker)
    );
    assert_eq!(ledger.revision(), revision);
    let permit = ledger
        .activate(req(5), retry.prepared.as_mut().unwrap(), &c3)
        .unwrap()
        .permit
        .unwrap();
    let mut worker = ledger.begin_synthetic(permit, &c3).unwrap();
    good(&mut worker);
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
}
#[test]
fn persistent_cas_fences_old_host_before_activation_or_launch() {
    let dir = Temp::new();
    let path = dir.file();
    let mut a = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let s = scope("p", "g", 1, 1);
    let mut r = a.reserve(req(1), prepare(&mut c, &s, 1), 1).unwrap();
    let b = Ledger::recover(&path, WORKSPACE).unwrap();
    assert_eq!(a.status().err(), Some(LedgerError::StaleRevision));
    assert_eq!(
        a.activate(req(2), r.prepared.as_mut().unwrap(), &c).err(),
        Some(LedgerError::StaleRevision)
    );
    assert_eq!(b.receipt(&req(2)).unwrap(), ReceiptStatus::Unknown);
    assert_eq!(b.dispatch_commits(), 0);
    drop(a);
    drop(b);
    let mut a = Ledger::recover(&path, WORKSPACE).unwrap();
    let mut r = a
        .reserve(req(3), prepare(&mut c, &scope("p", "g", 1, 2), 2), 1)
        .unwrap();
    let permit = a
        .activate(req(4), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    let b = Ledger::recover(&path, WORKSPACE).unwrap();
    assert_eq!(
        a.begin_synthetic(permit, &c).err(),
        Some(LedgerError::StaleRevision)
    );
    assert_eq!(b.dispatch_commits(), 1);
    assert!(matches!(
        b.runs().last().unwrap().phase(),
        Phase::Unknown { .. }
    ));
}
#[test]
fn sqlite_contention_cannot_publish_reservation_or_receipt() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut blocker = rusqlite::Connection::open(&path).unwrap();
    let tx = blocker
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let mut c = catalog("p", "g");
    assert_eq!(
        ledger
            .reserve(req(1), prepare(&mut c, &scope("p", "g", 1, 1), 1), 1)
            .err(),
        Some(LedgerError::Storage)
    );
    assert!(ledger.runs().is_empty());
    assert_eq!(
        ledger.receipt(&req(1)).err(),
        Some(LedgerError::StaleRevision)
    );
    drop(tx);
    drop(blocker);
    drop(ledger);
    let ledger = Ledger::recover(&path, WORKSPACE).unwrap();
    assert!(ledger.runs().is_empty());
    assert_eq!(ledger.receipt(&req(1)).unwrap(), ReceiptStatus::Unknown);
}
#[test]
fn stopping_and_revocation_do_not_release_slot_or_publish_late_success() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let mut r = ledger
        .reserve(req(1), prepare(&mut c, &scope("p", "g", 1, 1), 1), 1)
        .unwrap();
    let permit = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    let mut worker = ledger.begin_synthetic(permit, &c).unwrap();
    good(&mut worker);
    let d = worker.identity().clone();
    ledger.stop(req(3), &d).unwrap();
    assert_eq!(ledger.active_slots(None), 1);
    let s = ledger
        .finish(worker, ProcessObservation::ExitSuccess)
        .unwrap();
    assert!(matches!(s.phase, Phase::Unknown { .. }));
    assert!(s.report.is_none());
    assert_eq!(ledger.active_slots(None), 1);
    ledger.abandon_unknown(req(4), &d, true).unwrap();
    assert_eq!(ledger.active_slots(None), 0);
    let mut r = ledger
        .reserve(req(5), prepare(&mut c, &scope("p", "g", 1, 2), 2), 1)
        .unwrap();
    let grant = RouteGrant::fake(&connector(), 1).unwrap();
    ledger.revoke(req(6), grant.route(), 1).unwrap();
    assert_eq!(
        ledger.runs()[1].phase(),
        Phase::Terminal {
            outcome: Terminal::CancelledBeforeLaunch
        }
    );
    assert_eq!(
        ledger
            .activate(req(7), r.prepared.as_mut().unwrap(), &c)
            .err(),
        Some(LedgerError::StaleWorker)
    );
    assert_eq!(ledger.dispatch_commits(), 1);
}
#[test]
fn project_capacity_and_scope_isolation() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 2);
    let mut a = catalog("p", "a");
    let sa = scope("p", "a", 1, 1);
    let r = ledger.reserve(req(1), prepare(&mut a, &sa, 1), 1).unwrap();
    assert!(r.prepared.is_some());
    let mut b = catalog("p", "b");
    assert_eq!(
        ledger
            .reserve(req(2), prepare(&mut b, &scope("p", "b", 1, 1), 2), 1)
            .err(),
        Some(LedgerError::Capacity)
    );
    let mut c = catalog("q", "a");
    let r = ledger
        .reserve(req(2), prepare(&mut c, &scope("q", "a", 1, 1), 3), 1)
        .unwrap();
    assert!(r.prepared.is_some());
    assert_eq!(ledger.active_slots(Some("p")), 1);
    assert_eq!(ledger.active_slots(Some("q")), 1);
    let mut other = catalog("r", "a");
    assert_eq!(
        ledger
            .reserve(req(3), prepare(&mut other, &scope("r", "a", 1, 1), 4), 1)
            .err(),
        Some(LedgerError::Capacity)
    );
}
#[test]
fn receipt_rollover_never_reexecutes_old_identity() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    for i in 1..=129u32 {
        let s = scope("p", "g", i, 1);
        let seq = u64::from(i) * 2 - 1;
        let spec = prepare(&mut c, &s, u64::from(i));
        let d = spec.envelope().identity.clone();
        ledger.reserve(req(seq), spec, 1).unwrap();
        ledger.stop(req(seq + 1), &d).unwrap();
    }
    assert_eq!(ledger.receipt(&req(1)).unwrap(), ReceiptStatus::Expired);
    let before = ledger.revision();
    let mut replay = catalog("p", "g");
    assert_eq!(
        ledger
            .reserve(req(1), prepare(&mut replay, &scope("p", "g", 1, 1), 1), 1)
            .err(),
        Some(LedgerError::ExpiredRequest)
    );
    assert_eq!(ledger.revision(), before);
    assert_eq!(ledger.runs().len(), 129);
    drop(ledger);
    let mut recovered = Ledger::recover(&path, WORKSPACE).unwrap();
    assert_eq!(recovered.runs().len(), 129);
    assert_eq!(recovered.receipt(&req(1)).unwrap(), ReceiptStatus::Expired);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let bytes: Vec<u8> = conn
        .query_row("SELECT payload FROM awb_run_snapshot WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    drop(conn);
    let prior: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let separate = RequestKey::new("dddddddddddddddddddddddddddddddd", 1).unwrap();
    recovered
        .reserve(
            separate.clone(),
            prepare(&mut c, &scope("p", "g", 130, 1), 130),
            1,
        )
        .unwrap();
    drop(recovered);
    let recovered = Ledger::recover(&path, WORKSPACE).unwrap();
    assert_eq!(recovered.runs().len(), 130);
    assert!(matches!(
        recovered.receipt(&separate).unwrap(),
        ReceiptStatus::Applied(_)
    ));
    drop(recovered);
    // A full forged ring omits the newest independent reservation but retains
    // earlier Reserve rows, making it an impossible append-order suffix.
    rewrite_snapshot(&path, |v| v["receipts"] = prior["receipts"].clone());
    assert_eq!(
        Ledger::recover(&path, WORKSPACE).err(),
        Some(LedgerError::CorruptStore)
    );
}

#[test]
fn activation_gap_can_be_marked_unknown_without_relaunch() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let s = scope("p", "g", 1, 1);
    let mut r = ledger.reserve(req(1), prepare(&mut c, &s, 1), 1).unwrap();
    let permit = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    let d = ledger.runs()[0].identity().clone();
    // The permit has never been used. Explicit stop retains slot rather than
    // silently declaring success or redispatching when no worker token exists.
    ledger.stop(req(3), &d).unwrap();
    assert_eq!(ledger.active_slots(None), 1);
    assert_eq!(
        ledger.begin_synthetic(permit, &c).err(),
        Some(LedgerError::StaleWorker)
    );
    let unknown = ledger.mark_launch_uncertain(req(4), &d).unwrap();
    assert!(matches!(unknown.phase, Some(Phase::Unknown { .. })));
    assert!(ledger.mark_launch_uncertain(req(4), &d).unwrap().replayed);
    ledger.abandon_unknown(req(5), &d, true).unwrap();
    assert_eq!(ledger.active_slots(None), 0);
}
#[test]
fn catalog_revocation_rechecked_before_activation_commit() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let s = scope("p", "g", 1, 1);
    let spec = prepare(&mut c, &s, 1);
    let d = spec.envelope().identity.clone();
    let mut r = ledger.reserve(req(1), spec, 1).unwrap();
    c.revoke_connector("fake-cli", "v1", "synthetic").unwrap();
    let revision = ledger.revision();
    assert_eq!(
        ledger
            .activate(req(2), r.prepared.as_mut().unwrap(), &c)
            .err(),
        Some(LedgerError::Authorization)
    );
    assert_eq!(ledger.revision(), revision);
    assert_eq!(ledger.dispatch_commits(), 0);
    assert_eq!(ledger.receipt(&req(2)).unwrap(), ReceiptStatus::Unknown);
    ledger.stop(req(2), &d).unwrap();
    assert_eq!(ledger.active_slots(None), 0);
}
#[test]
fn corrupt_duplicate_client_highwater_fails_closed() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    ledger
        .reserve(req(1), prepare(&mut c, &scope("p", "g", 1, 1), 1), 1)
        .unwrap();
    drop(ledger);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let bytes: Vec<u8> = conn
        .query_row("SELECT payload FROM awb_run_snapshot WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let dup = value["clients"][0].clone();
    value["clients"].as_array_mut().unwrap().push(dup);
    conn.execute(
        "UPDATE awb_run_snapshot SET payload=?1 WHERE id=1",
        [serde_json::to_vec(&value).unwrap()],
    )
    .unwrap();
    drop(conn);
    assert_eq!(
        Ledger::recover(&path, WORKSPACE).err(),
        Some(LedgerError::CorruptStore)
    );
}

#[test]
fn catalog_revocation_between_durable_activation_and_begin_prevents_synthetic_launch() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let s = scope("p", "g", 1, 1);
    let spec = prepare(&mut c, &s, 1);
    let d = spec.envelope().identity.clone();
    let mut r = ledger.reserve(req(1), spec, 1).unwrap();
    let permit = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    c.revoke_connector("fake-cli", "v1", "synthetic").unwrap();
    let revision = ledger.revision();
    assert_eq!(
        ledger.begin_synthetic(permit, &c).err(),
        Some(LedgerError::Authorization)
    );
    assert_eq!(ledger.revision(), revision);
    assert_eq!(ledger.runs()[0].phase(), Phase::LaunchCommitted);
    assert!(!ledger.runs()[0].running_state_committed());
    ledger.mark_launch_uncertain(req(3), &d).unwrap();
    assert!(matches!(ledger.runs()[0].phase(), Phase::Unknown { .. }));
    assert_eq!(ledger.active_slots(None), 1);
}
#[test]
fn bundled_synthetic_process_route_carries_exact_reviewed_envelope() {
    let dir = Temp::new();
    let path = dir.file();
    let mut connector = connector();
    connector.capabilities.mode = ConnectorMode::SyntheticProcess;
    assert!(RouteGrant::fake(&connector, 1).is_err());
    let mut ledger = Ledger::create(
        &path,
        WORKSPACE,
        Limits {
            per_project: 1,
            global: 1,
        },
        vec![RouteGrant::synthetic(&connector, 1).unwrap()],
    )
    .unwrap();
    let mut c = ReviewCatalog::new(WORKSPACE, "p", "g").unwrap();
    c.register_connector(connector.clone()).unwrap();
    let s = scope("p", "g", 1, 1);
    let spec = prepare(&mut c, &s, 1);
    let exact = serde_json::to_vec(spec.envelope()).unwrap();
    let mut r = ledger.reserve(req(1), spec, 1).unwrap();
    let permit = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    let mut worker = ledger.begin_synthetic(permit, &c).unwrap();
    assert_eq!(serde_json::to_vec(worker.envelope()).unwrap(), exact);
    assert_eq!(
        worker.envelope().connector.capabilities.mode,
        ConnectorMode::SyntheticProcess
    );
    good(&mut worker);
    assert_eq!(
        ledger
            .finish(worker, ProcessObservation::ExitSuccess)
            .unwrap()
            .phase,
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
    connector.capabilities.mode = ConnectorMode::ExternalDisabled;
    assert!(RouteGrant::synthetic(&connector, 2).is_err());
}

#[test]
fn corrupt_activation_receipt_on_reserved_row_is_rejected() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let s = scope("p", "g", 1, 1);
    let mut r = ledger.reserve(req(1), prepare(&mut c, &s, 1), 1).unwrap();
    let permit = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    drop(permit);
    drop(ledger);
    // Keep exact committed activation receipt/digest, corrupt only the
    // retained phase to a coherent-looking Reserved row. A false applied
    // activation response must never survive reopening.
    let conn = rusqlite::Connection::open(&path).unwrap();
    let bytes: Vec<u8> = conn
        .query_row("SELECT payload FROM awb_run_snapshot WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    value["runs"][0]["phase"] = serde_json::json!({"phase":"reserved"});
    value["runs"][0]["launch_committed"] = serde_json::json!(false);
    conn.execute(
        "UPDATE awb_run_snapshot SET payload=?1 WHERE id=1",
        [serde_json::to_vec(&value).unwrap()],
    )
    .unwrap();
    drop(conn);
    assert_eq!(
        Ledger::recover(&path, WORKSPACE).err(),
        Some(LedgerError::CorruptStore)
    );
}

#[test]
fn admission_preflight_does_not_consume_review_or_request() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let first = prepare(&mut c, &scope("p", "g", 1, 1), 1);
    let first_id = first.envelope().identity.clone();
    ledger.reserve(req(1), first, 1).unwrap();
    let second = scope("p", "g", 2, 1);
    let revision = ledger.revision();
    assert_eq!(
        ledger.check_reservation_available(&second),
        Err(LedgerError::Capacity)
    );
    assert_eq!(
        ledger.check_reservation_available(&second),
        Err(LedgerError::Capacity)
    );
    assert_eq!(ledger.revision(), revision);
    assert_eq!(ledger.receipt(&req(2)).unwrap(), ReceiptStatus::Unknown);
    ledger.stop(req(2), &first_id).unwrap();
    assert_eq!(ledger.check_reservation_available(&second), Ok(()));
    let fresh = prepare(&mut c, &second, 2);
    assert!(ledger.reserve(req(3), fresh, 1).unwrap().prepared.is_some());
}

#[test]
fn completed_task_not_retryable_even_after_reopen_exact_replay_still_ok() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let s = scope("p", "g", 1, 1);
    let mut r = ledger.reserve(req(1), prepare(&mut c, &s, 1), 1).unwrap();
    let permit = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    let mut worker = ledger.begin_synthetic(permit, &c).unwrap();
    good(&mut worker);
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
    let mut ledger = Ledger::recover(&path, WORKSPACE).unwrap();
    let revision = ledger.revision();
    let second = scope("p", "g", 1, 2);
    let mut c = catalog("p", "g");
    assert_eq!(
        ledger.check_reservation_available(&second),
        Err(LedgerError::DuplicateAttempt)
    );
    assert_eq!(
        ledger.reserve(req(3), prepare(&mut c, &second, 2), 1).err(),
        Some(LedgerError::DuplicateAttempt)
    );
    let mut old = catalog("p", "g");
    let replay = ledger.reserve(req(1), prepare(&mut old, &s, 1), 1).unwrap();
    assert!(replay.receipt.replayed && replay.prepared.is_none());
    assert_eq!(ledger.revision(), revision);
    assert_eq!(ledger.receipt(&req(3)).unwrap(), ReceiptStatus::Unknown);
    // Intentional new work requires a distinct task/job identity.
    let fresh = scope("p", "g", 2, 1);
    assert_eq!(ledger.check_reservation_available(&fresh), Ok(()));
    assert!(
        ledger
            .reserve(req(3), prepare(&mut c, &fresh, 3), 1)
            .unwrap()
            .prepared
            .is_some()
    );
}

fn rewrite_snapshot(path: &Path, edit: impl FnOnce(&mut serde_json::Value)) {
    let conn = rusqlite::Connection::open(path).unwrap();
    let bytes: Vec<u8> = conn
        .query_row("SELECT payload FROM awb_run_snapshot WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    edit(&mut value);
    conn.execute(
        "UPDATE awb_run_snapshot SET payload=?1 WHERE id=1",
        [serde_json::to_vec(&value).unwrap()],
    )
    .unwrap();
}

#[test]
fn corrupt_lifecycle_receipt_duplicates_and_order_rejected() {
    for case in [
        "duplicate_reserve",
        "duplicate_activate",
        "activation_before_reserve",
        "missing_reserve",
        "missing_activation",
    ] {
        let dir = Temp::new();
        let path = dir.file();
        let mut ledger = create(&path, 1, 1);
        let mut c = catalog("p", "g");
        let mut r = ledger
            .reserve(req(1), prepare(&mut c, &scope("p", "g", 1, 1), 1), 1)
            .unwrap();
        let activation = ledger
            .activate(req(2), r.prepared.as_mut().unwrap(), &c)
            .unwrap();
        drop(activation);
        drop(ledger);
        rewrite_snapshot(&path, |v| {
            let receipts = v["receipts"].as_array_mut().unwrap();
            match case {
                "duplicate_reserve" | "duplicate_activate" => {
                    let mut dup = receipts[usize::from(case == "duplicate_activate")].clone();
                    dup["key"]["seq"] = serde_json::json!(3);
                    receipts.push(dup);
                    v["clients"][0]["highest"] = serde_json::json!(3);
                }
                "activation_before_reserve" => {
                    receipts.swap(0, 1);
                    receipts[0]["key"]["seq"] = serde_json::json!(1);
                    receipts[1]["key"]["seq"] = serde_json::json!(2);
                }
                "missing_reserve" => {
                    receipts.remove(0);
                }
                "missing_activation" => {
                    receipts.remove(1);
                    v["clients"][0]["highest"] = serde_json::json!(1);
                }
                _ => unreachable!(),
            }
        });
        assert_eq!(
            Ledger::recover(&path, WORKSPACE).err(),
            Some(LedgerError::CorruptStore),
            "{case}"
        );
    }
}

#[test]
fn legacy_running_observed_row_migrates_without_claiming_child_spawn() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let mut r = ledger
        .reserve(req(1), prepare(&mut c, &scope("p", "g", 1, 1), 1), 1)
        .unwrap();
    let permit = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    let worker = ledger.begin_synthetic(permit, &c).unwrap();
    drop(worker); // no Agent process has ever been launched
    drop(ledger);
    rewrite_snapshot(&path, |v| {
        let run = v["runs"][0].as_object_mut().unwrap();
        let committed = run.remove("running_state_committed").unwrap();
        run.insert("running_observed".into(), committed);
    });
    let reopened = Ledger::recover(&path, WORKSPACE).unwrap();
    assert!(matches!(reopened.runs()[0].phase(), Phase::Unknown { .. }));
    assert!(reopened.runs()[0].running_state_committed());
    assert_eq!(reopened.active_slots(None), 1);
    let view = serde_json::to_value(reopened.status().unwrap()).unwrap();
    assert_eq!(view["runs"][0]["running_state_committed"], true);
    assert!(view["runs"][0].get("running_observed").is_none());
}

#[test]
fn permanent_client_cardinality_preflight_preserves_the_same_review_for_existing_client() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    // Admit 256 distinct clients with 128 synthetic reserve/stop pairs;
    // no process, activation, model or real external effect is involved.
    for job in 1..=128u32 {
        let spec = prepare(&mut c, &scope("p", "g", job, 1), u64::from(job));
        let d = spec.envelope().identity.clone();
        let a = RequestKey::new(&format!("{:032x}", job * 2 - 1), 1).unwrap();
        let b = RequestKey::new(&format!("{:032x}", job * 2), 1).unwrap();
        ledger.reserve(a, spec, 1).unwrap();
        ledger.stop(b, &d).unwrap();
    }
    let s = scope("p", "g", 129, 1);
    let order = c
        .review_work_order(WorkOrderDraft {
            scope: s.clone(),
            role: Role::Worker,
            title: "still reviewed".into(),
            instruction: "synthetic".into(),
            acceptance: "bounded test".into(),
            depends: vec![],
            source_keys: vec![],
            handoff_keys: vec![],
        })
        .unwrap();
    let new = format!("{:032x}", 257);
    let a = RequestKey::new(&new, 1).unwrap();
    let b = RequestKey::new(&new, 2).unwrap();
    assert_eq!(ledger.check_reservation_available(&s), Ok(()));
    assert_eq!(ledger.receipt(&a).unwrap(), ReceiptStatus::Unknown);
    assert_eq!(ledger.receipt(&b).unwrap(), ReceiptStatus::Unknown);
    let revision = ledger.revision();
    assert_eq!(
        ledger.check_request_keys_available(&a, &b),
        Err(LedgerError::Limit)
    );
    assert_eq!(ledger.revision(), revision);
    let existing = format!("{:032x}", 1);
    let a = RequestKey::new(&existing, 2).unwrap();
    let b = RequestKey::new(&existing, 3).unwrap();
    assert_eq!(ledger.check_request_keys_available(&a, &b), Ok(()));
    assert_eq!(
        ledger.check_request_keys_available(&a, &a),
        Err(LedgerError::Invalid)
    );
    assert_eq!(ledger.revision(), revision);
    let spec = c
        .approve_launch(
            order,
            &s,
            ("fake-cli", "v1", "synthetic"),
            &format!("{:032x}", 129),
        )
        .unwrap();
    let mut r = ledger.reserve(a, spec, 1).unwrap();
    assert!(
        ledger
            .activate(b, r.prepared.as_mut().unwrap(), &c)
            .unwrap()
            .permit
            .is_some()
    );
    assert_eq!(ledger.dispatch_commits(), 1);
}

#[test]
fn full_rolling_tail_cannot_omit_later_activation_or_reconcile() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 2, 2);
    let mut c = catalog("p", "g");
    for job in 1..=127u32 {
        let spec = prepare(&mut c, &scope("p", "g", job, 1), u64::from(job));
        let d = spec.envelope().identity.clone();
        let seq = u64::from(job) * 2 - 1;
        ledger.reserve(req(seq), spec, 1).unwrap();
        ledger.stop(req(seq + 1), &d).unwrap();
    }
    for job in 128..=129u32 {
        ledger
            .reserve(
                req(u64::from(job) + 127),
                prepare(&mut c, &scope("p", "g", job, 1), u64::from(job)),
                1,
            )
            .unwrap();
    }
    // 256 retained receipts exactly. Both last leases really are Reserved.
    // Forge only the phase/flag, retaining its Reserve but no Activate.
    drop(ledger);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let original: Vec<u8> = conn
        .query_row("SELECT payload FROM awb_run_snapshot WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    drop(conn);
    rewrite_snapshot(&path, |v| {
        assert_eq!(v["receipts"].as_array().unwrap().len(), 256);
        v["runs"][128]["phase"] = serde_json::json!({"phase":"launch_committed"});
        v["runs"][128]["launch_committed"] = serde_json::json!(true);
    });
    assert_eq!(
        Ledger::recover(&path, WORKSPACE).err(),
        Some(LedgerError::CorruptStore)
    );
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE awb_run_snapshot SET payload=?1 WHERE id=1",
        [original],
    )
    .unwrap();
    drop(conn);
    let mut ledger = Ledger::recover(&path, WORKSPACE).unwrap();
    let mut r = ledger
        .reserve(req(257), prepare(&mut c, &scope("p", "g", 130, 1), 130), 1)
        .unwrap();
    let permit = ledger
        .activate(req(258), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    drop(permit);
    let d = ledger.runs()[129].identity().clone();
    ledger.mark_launch_uncertain(req(259), &d).unwrap();
    drop(ledger);
    // Unknown's applicable transitions and receipts remain in the tail.
    // A terminal abandonment without its later Reconcile receipt is corrupt.
    rewrite_snapshot(&path, |v| {
        assert_eq!(v["receipts"].as_array().unwrap().len(), 256);
        v["runs"][129]["phase"] = serde_json::json!({"phase":"terminal","outcome":{"kind":"abandoned_unknown","reason":"interrupted"}});
    });
    assert_eq!(
        Ledger::recover(&path, WORKSPACE).err(),
        Some(LedgerError::CorruptStore)
    );
}

#[test]
fn legitimate_rotated_activation_suffix_and_fully_evicted_abandonment_recover() {
    let dir = Temp::new();
    let path = dir.file();
    let mut ledger = create(&path, 1, 1);
    let mut c = catalog("p", "g");
    let mut r = ledger
        .reserve(req(1), prepare(&mut c, &scope("p", "g", 1, 1), 1), 1)
        .unwrap();
    let permit = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap()
        .permit
        .unwrap();
    drop(permit);
    let d = ledger.runs()[0].identity().clone();
    ledger.mark_launch_uncertain(req(3), &d).unwrap();
    ledger.abandon_unknown(req(4), &d, true).unwrap();
    for job in 2..=127u32 {
        let spec = prepare(&mut c, &scope("p", "g", job, 1), u64::from(job));
        let d = spec.envelope().identity.clone();
        let seq = u64::from(job) * 2 + 1;
        ledger.reserve(req(seq), spec, 1).unwrap();
        ledger.stop(req(seq + 1), &d).unwrap();
    }
    // After 257 commits only the earliest Reserve falls off the tail.
    ledger
        .reserve(req(257), prepare(&mut c, &scope("p", "g", 128, 1), 128), 1)
        .unwrap();
    drop(ledger);
    let mut ledger = Ledger::recover(&path, WORKSPACE).unwrap();
    assert_eq!(ledger.receipt(&req(1)).unwrap(), ReceiptStatus::Expired);
    assert!(matches!(
        ledger.receipt(&req(2)).unwrap(),
        ReceiptStatus::Applied(_)
    ));
    assert!(matches!(
        ledger.receipt(&req(4)).unwrap(),
        ReceiptStatus::Applied(_)
    ));
    // Four further commits evict the remainder of that old lifecycle.
    for (job, seq) in [(129u32, 258u64), (130, 260)] {
        let spec = prepare(&mut c, &scope("p", "g", job, 1), u64::from(job));
        let d = spec.envelope().identity.clone();
        ledger.reserve(req(seq), spec, 1).unwrap();
        ledger.stop(req(seq + 1), &d).unwrap();
    }
    drop(ledger);
    let ledger = Ledger::recover(&path, WORKSPACE).unwrap();
    assert_eq!(ledger.receipt(&req(4)).unwrap(), ReceiptStatus::Expired);
    assert_eq!(
        ledger.runs()[0].phase(),
        Phase::Terminal {
            outcome: Terminal::AbandonedUnknown {
                reason: UnknownReason::Interrupted
            }
        }
    );
    assert_eq!(ledger.dispatch_commits(), 1);
}
