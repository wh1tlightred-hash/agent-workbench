#[cfg(target_os = "linux")]
use awb_agent_contract::FailureReason;
use awb_agent_contract::{
    AgentStep, AttemptScope, ConnectorDescriptor, LaunchSpec, ReviewCatalog, Role, UnknownReason,
    WorkOrderDraft, sha256,
};
#[cfg(target_os = "linux")]
use awb_durable_agent_ledger::Terminal;
use awb_durable_agent_ledger::{Ledger, Limits, Phase, RequestKey, RouteGrant, SyntheticWorker};
#[cfg(target_os = "linux")]
use awb_synthetic_agent_cli::FIXTURE_MARKER;
use awb_synthetic_agent_cli::{ConnectorError, SyntheticConnector, descriptor, fixture_digest};
use std::{fs, path::PathBuf, sync::atomic::AtomicBool};
#[cfg(target_os = "linux")]
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const WORKSPACE: &str = "0123456789abcdef0123456789abcdef";
const CLIENT: &str = "f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0";
fn req(seq: u64) -> RequestKey {
    RequestKey::new(CLIENT, seq).unwrap()
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "awb-connector-test-{}-{}",
            std::process::id(),
            sha256(&nonce)
        ));
        fs::create_dir(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        fs::create_dir(dir.join("empty-cwd")).unwrap();
        Self(dir)
    }
    fn file(&self) -> PathBuf {
        self.0.join("ledger.sqlite")
    }
    fn cwd(&self) -> PathBuf {
        self.0.join("empty-cwd")
    }
    fn connector(&self) -> SyntheticConnector {
        let fixture = PathBuf::from(env!("CARGO_BIN_EXE_awb-mock-agent"))
            .canonicalize()
            .unwrap();
        SyntheticConnector::new(&fixture, fixture_digest(&fixture).unwrap(), &self.cwd()).unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn admission(
    temp: &Temp,
    scenario: &str,
    route: ConnectorDescriptor,
) -> (Ledger, SyntheticWorker, ReviewCatalog) {
    let mut catalog = ReviewCatalog::new(WORKSPACE, "project", "goal").unwrap();
    catalog.register_connector(route.clone()).unwrap();
    let scope = AttemptScope {
        workspace_epoch: WORKSPACE.into(),
        project_id: "project".into(),
        goal_id: "goal".into(),
        run_id: "run".into(),
        job_id: 1,
        member_id: "worker".into(),
        step: AgentStep::Work,
        attempt: 1,
    };
    let order = catalog
        .review_work_order(WorkOrderDraft {
            scope: scope.clone(),
            role: Role::Worker,
            title: "public synthetic title".into(),
            instruction: scenario.into(),
            acceptance: "public synthetic acceptance".into(),
            depends: vec![],
            source_keys: vec![],
            handoff_keys: vec![],
        })
        .unwrap();
    let spec: LaunchSpec = catalog
        .approve_launch(
            order,
            &scope,
            (&route.id, &route.version, &route.profile),
            "1234567890abcdef1234567890abcdef",
        )
        .unwrap();
    let mut ledger = Ledger::create(
        &temp.file(),
        WORKSPACE,
        Limits {
            per_project: 1,
            global: 1,
        },
        vec![RouteGrant::synthetic(&route, 1).unwrap()],
    )
    .unwrap();
    let mut prepared = ledger.reserve(req(1), spec, 1).unwrap().prepared.unwrap();
    let permit = ledger
        .activate(req(2), &mut prepared, &catalog)
        .unwrap()
        .permit
        .unwrap();
    let worker = ledger.begin_synthetic(permit, &catalog).unwrap();
    assert_eq!(ledger.runs()[0].phase(), Phase::Running);
    assert_eq!(ledger.dispatch_commits(), 1);
    (ledger, worker, catalog)
}

#[test]
fn fixture_setup_requires_exact_name_fingerprint_and_empty_cwd() {
    let tmp = Temp::new();
    let fixture = PathBuf::from(env!("CARGO_BIN_EXE_awb-mock-agent"))
        .canonicalize()
        .unwrap();
    let hash = fixture_digest(&fixture).unwrap();
    let mut wrong = hash;
    wrong[0] ^= 1;
    assert_eq!(
        SyntheticConnector::new(&fixture, wrong, &tmp.cwd()).err(),
        Some(ConnectorError::InvalidFixture)
    );
    let other = tmp.0.join("other-fixture");
    fs::write(&other, b"not a fixture").unwrap();
    assert_eq!(
        SyntheticConnector::new(&other, fixture_digest(&other).unwrap(), &tmp.cwd()).err(),
        Some(ConnectorError::InvalidFixture)
    );
    fs::write(tmp.cwd().join("already-has-file"), b"synthetic").unwrap();
    assert_eq!(
        SyntheticConnector::new(&fixture, hash, &tmp.cwd()).err(),
        Some(ConnectorError::InvalidFixture)
    );
}

#[test]
fn descriptor_or_pre_cancel_does_not_start_process() {
    for wrong_route in [false, true] {
        let tmp = Temp::new();
        let connector = tmp.connector();
        let mut d = descriptor();
        if wrong_route {
            d.capabilities.max_events -= 1;
        }
        let (mut ledger, worker, _catalog) = admission(&tmp, "fixture:ok", d);
        let run = connector.run(worker, &AtomicBool::new(!wrong_route));
        assert!(!run.process_spawned());
        assert!(!run.root_exit_observed());
        assert!(!run.cleanup_root_reaped());
        assert_eq!(run.cleanup_group_signal(), None);
        assert_eq!(
            run.error(),
            Some(if wrong_route {
                ConnectorError::WrongDescriptor
            } else {
                ConnectorError::Cancelled
            })
        );
        let settled = run.settle(&mut ledger).unwrap();
        assert!(matches!(settled.settlement.phase, Phase::Unknown { .. }));
        assert!(settled.text().is_none());
        assert!(settled.settlement.report.is_none());
        assert_eq!(ledger.dispatch_commits(), 1);
        assert_eq!(ledger.active_slots(None), 1);
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn unsupported_platform_is_fail_closed() {
    let temp = Temp::new();
    let connector = temp.connector();
    let (mut ledger, worker, _catalog) = admission(&temp, "fixture:ok", descriptor());
    let run = connector.run(worker, &AtomicBool::new(false));
    assert_eq!(run.error(), Some(ConnectorError::Unsupported));
    assert!(!run.process_spawned());
    assert!(!run.cleanup_root_reaped());
    assert_eq!(run.cleanup_group_signal(), None);
    let settled = run.settle(&mut ledger).unwrap();
    assert_eq!(
        settled.settlement.phase,
        Phase::Unknown {
            reason: UnknownReason::Interrupted
        }
    );
    assert!(settled.text().is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn actual_child_completes_exact_ledger_attempt_only_after_settlement() {
    let tmp = Temp::new();
    let connector = tmp.connector();
    let (mut ledger, worker, _catalog) = admission(&tmp, "fixture:ok", descriptor());
    let identity = worker.identity().clone();
    let run = connector.run(worker, &AtomicBool::new(false));
    assert_eq!(run.error(), None);
    assert!(run.process_spawned());
    assert!(run.root_exit_observed());
    assert!(run.cleanup_root_reaped());
    assert!(run.cleanup_group_signal().is_some());
    assert_eq!(ledger.runs()[0].phase(), Phase::Running);
    let settled = run.settle(&mut ledger).unwrap();
    assert!(settled.process_spawned());
    assert!(settled.root_exit_observed());
    assert!(settled.cleanup_root_reaped());
    assert!(settled.cleanup_group_signal().is_some());
    assert_eq!(settled.text(), Some(FIXTURE_MARKER));
    assert_eq!(
        settled.settlement.phase,
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
    assert!(settled.settlement.report.unwrap().completion().is_some());
    assert_eq!(ledger.dispatch_commits(), 1);
    assert_eq!(ledger.active_slots(None), 0);
    assert!(ledger.runs()[0].event_sha256().is_some());
    drop(ledger);
    let ledger = Ledger::recover(&tmp.file(), WORKSPACE).unwrap();
    assert_eq!(ledger.runs()[0].identity(), &identity);
    assert_eq!(
        ledger.runs()[0].phase(),
        Phase::Terminal {
            outcome: Terminal::Completed
        }
    );
    assert_eq!(ledger.dispatch_commits(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn malformed_wrong_scope_sequence_and_extra_events_never_publish() {
    for scenario in [
        "fixture:malformed",
        "fixture:wrong-identity",
        "fixture:wrong-channel",
        "fixture:fake-tool",
        "fixture:artifact",
        "fixture:wrong-sequence",
        "fixture:partial-line",
        "fixture:trailing",
        "fixture:duplicate-final",
    ] {
        let tmp = Temp::new();
        let connector = tmp.connector();
        let (mut ledger, worker, _catalog) = admission(&tmp, scenario, descriptor());
        let run = connector.run(worker, &AtomicBool::new(false));
        assert!(run.process_spawned(), "{scenario}");
        assert_eq!(run.error(), Some(ConnectorError::Protocol), "{scenario}");
        let settled = run.settle(&mut ledger).unwrap();
        assert_eq!(
            settled.settlement.phase,
            Phase::Unknown {
                reason: UnknownReason::ProtocolViolation
            },
            "{scenario}"
        );
        assert!(settled.text().is_none());
        assert!(settled.settlement.report.is_none());
        assert_eq!(ledger.dispatch_commits(), 1);
        assert_eq!(ledger.active_slots(None), 1);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn exit_status_agrees_with_final_and_no_raw_stderr() {
    for (scenario, phase) in [
        (
            "fixture:no-final",
            Phase::Unknown {
                reason: UnknownReason::NoFinal,
            },
        ),
        (
            "fixture:nonzero",
            Phase::Unknown {
                reason: UnknownReason::ExitMismatch,
            },
        ),
        (
            "fixture:failed",
            Phase::Terminal {
                outcome: Terminal::Failed {
                    reason: FailureReason::AgentError,
                },
            },
        ),
    ] {
        let tmp = Temp::new();
        let connector = tmp.connector();
        let (mut ledger, worker, _catalog) = admission(&tmp, scenario, descriptor());
        let run = connector.run(worker, &AtomicBool::new(false));
        assert!(run.process_spawned());
        assert!(run.root_exit_observed());
        assert_eq!(run.error(), None);
        let settled = run.settle(&mut ledger).unwrap();
        assert_eq!(settled.settlement.phase, phase, "{scenario}");
        assert!(settled.text().is_none());
        assert!(settled.settlement.report.is_none());
        assert!(!format!("{settled:?}").contains("SYNTHETIC_PRIVATE_DIAGNOSTIC"));
        assert!(
            !serde_json::to_string(&ledger.status().unwrap())
                .unwrap()
                .contains("SYNTHETIC_PRIVATE_DIAGNOSTIC")
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn output_and_diagnostics_limits_terminate_without_retaining_bytes() {
    for (scenario, error) in [
        ("fixture:oversized-stdout", ConnectorError::OutputLimit),
        ("fixture:oversized-stderr", ConnectorError::DiagnosticLimit),
    ] {
        let tmp = Temp::new();
        let connector = tmp.connector();
        let (mut ledger, worker, _catalog) = admission(&tmp, scenario, descriptor());
        let start = Instant::now();
        let run = connector.run(worker, &AtomicBool::new(false));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(run.process_spawned());
        assert_eq!(run.error(), Some(error));
        let settled = run.settle(&mut ledger).unwrap();
        assert_eq!(
            settled.settlement.phase,
            Phase::Unknown {
                reason: UnknownReason::Interrupted
            }
        );
        assert!(settled.text().is_none());
        assert!(settled.settlement.report.is_none());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn timeout_and_live_cancel_keep_uncertain_attempt_no_retry() {
    let tmp = Temp::new();
    let connector = tmp.connector();
    let (mut ledger, worker, _catalog) = admission(&tmp, "fixture:timeout", descriptor());
    let now = Instant::now();
    let run = connector.run(worker, &AtomicBool::new(false));
    assert!(now.elapsed() >= Duration::from_millis(2900));
    assert!(now.elapsed() < Duration::from_secs(6));
    assert!(run.process_spawned());
    assert_eq!(run.error(), Some(ConnectorError::TimedOut));
    assert!(!run.root_exit_observed());
    assert!(run.cleanup_root_reaped());
    assert!(run.cleanup_group_signal().is_some());
    let settled = run.settle(&mut ledger).unwrap();
    assert_eq!(
        settled.settlement.phase,
        Phase::Unknown {
            reason: UnknownReason::TimedOut
        }
    );
    assert!(settled.text().is_none());
    assert_eq!(ledger.active_slots(None), 1);
    assert_eq!(ledger.dispatch_commits(), 1);

    let tmp = Temp::new();
    let connector = tmp.connector();
    let (mut ledger, worker, _catalog) = admission(&tmp, "fixture:timeout", descriptor());
    let cancel = AtomicBool::new(false);
    let run = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(600));
            cancel.store(true, Ordering::Release);
        });
        connector.run(worker, &cancel)
    });
    assert!(run.process_spawned());
    assert_eq!(run.error(), Some(ConnectorError::Cancelled));
    assert!(!run.root_exit_observed());
    assert!(run.cleanup_root_reaped());
    assert!(run.cleanup_group_signal().is_some());
    let settled = run.settle(&mut ledger).unwrap();
    assert_eq!(
        settled.settlement.phase,
        Phase::Unknown {
            reason: UnknownReason::CancelledUnconfirmed
        }
    );
    assert!(settled.text().is_none());
    assert_eq!(ledger.active_slots(None), 1);
    assert_eq!(ledger.dispatch_commits(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn durable_stop_after_process_exit_fences_late_completion() {
    let temp = Temp::new();
    let connector = temp.connector();
    let (mut ledger, worker, _catalog) = admission(&temp, "fixture:ok", descriptor());
    let identity = worker.identity().clone();
    let run = connector.run(worker, &AtomicBool::new(false));
    assert!(run.root_exit_observed());
    assert_eq!(run.error(), None);
    ledger.stop(req(3), &identity).unwrap();
    let settled = run.settle(&mut ledger).unwrap();
    assert_eq!(
        settled.settlement.phase,
        Phase::Unknown {
            reason: UnknownReason::CancelledUnconfirmed
        }
    );
    assert!(settled.text().is_none());
    assert!(settled.settlement.report.is_none());
    assert_eq!(ledger.active_slots(None), 1);
    assert_eq!(ledger.dispatch_commits(), 1);
}
