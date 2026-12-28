//! Trusted private-storage hook order and failure semantics. These are
//! portable synthetic SQLite tests, NOT Windows ACL/NTFS validation.
use awb_agent_contract::*;
use awb_durable_agent_ledger::{
    Error as LedgerError, Ledger, Limits, Phase, Receipt, ReceiptStatus, RequestKey, RouteGrant,
    StorageCheckpoint, Terminal,
};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
const WORKSPACE: &str = "0123456789abcdef0123456789abcdef";
const CLIENT: &str = "ffffffffffffffffffffffffffffffff";
fn req(n: u64) -> RequestKey {
    RequestKey::new(CLIENT, n).unwrap()
}
fn connector() -> ConnectorDescriptor {
    ConnectorDescriptor {
        id: "fake-storage-hook".into(),
        version: "v1".into(),
        profile: "synthetic".into(),
        capabilities: CapabilityManifest {
            mode: ConnectorMode::Fake,
            structured_events: true,
            supports_cancel: true,
            allowed_channels: BTreeSet::from([OutputChannel::Agent]),
            max_sensitivity: Sensitivity::Public,
            max_events: 16,
            max_output_bytes: 4096,
            max_artifacts: 0,
            timeout_ms: 1000,
        },
    }
}
fn limits() -> Limits {
    Limits {
        per_project: 1,
        global: 1,
    }
}
fn grants() -> Vec<RouteGrant> {
    vec![RouteGrant::fake(&connector(), 1).unwrap()]
}
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!("awb-ledger-storage-hook-{}", sha256(&nonce)));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn path(&self) -> PathBuf {
        self.0.join("ledger.sqlite")
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn catalog() -> ReviewCatalog {
    let mut c = ReviewCatalog::new(WORKSPACE, "p", "g").unwrap();
    c.register_connector(connector()).unwrap();
    c
}
fn spec(c: &mut ReviewCatalog) -> LaunchSpec {
    let s = AttemptScope {
        workspace_epoch: WORKSPACE.into(),
        project_id: "p".into(),
        goal_id: "g".into(),
        run_id: "r".into(),
        job_id: 1,
        member_id: "worker".into(),
        step: AgentStep::Work,
        attempt: 1,
    };
    let o = c
        .review_work_order(WorkOrderDraft {
            scope: s.clone(),
            role: Role::Worker,
            title: "synthetic".into(),
            instruction: "synthetic fixture only".into(),
            acceptance: "exact local test".into(),
            depends: vec![],
            source_keys: vec![],
            handoff_keys: vec![],
        })
        .unwrap();
    let d = connector();
    c.approve_launch(
        o,
        &s,
        (&d.id, &d.version, &d.profile),
        "11111111111111111111111111111111",
    )
    .unwrap()
}
fn label(p: StorageCheckpoint<'_>) -> &'static str {
    match p {
        StorageCheckpoint::BeforeOpen => "before_open",
        StorageCheckpoint::CreatedDatabase(_) => "created_db",
        StorageCheckpoint::OpenedHeader(_) => "opened_header",
        StorageCheckpoint::BeforeInitialCommit => "before_initial",
        StorageCheckpoint::BeforeRecoveryCommit => "before_recover",
        StorageCheckpoint::AfterCommit => "after_commit",
        StorageCheckpoint::BeforeCheckpoint => "before_checkpoint",
        StorageCheckpoint::AfterCheckpoint => "after_checkpoint",
    }
}
fn raw(path: &Path) -> (i64, serde_json::Value) {
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    assert!(
        conn.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true
        )
        .unwrap()
    );
    let (revision, bytes): (i64, Vec<u8>) = conn
        .query_row(
            "SELECT revision,payload FROM awb_run_snapshot WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    conn.close().unwrap();
    (revision, serde_json::from_slice(&bytes).unwrap())
}
fn rows(path: &Path) -> i64 {
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    assert!(
        conn.set_db_config(
            rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
            true
        )
        .unwrap()
    );
    let count = conn
        .query_row("SELECT count(*) FROM awb_run_snapshot", [], |r| r.get(0))
        .unwrap();
    conn.close().unwrap();
    count
}
fn launched(path: &Path) -> (i64, Receipt, Receipt) {
    let mut ledger = Ledger::create(path, WORKSPACE, limits(), grants()).unwrap();
    let mut c = catalog();
    let mut r = ledger.reserve(req(1), spec(&mut c), 1).unwrap();
    let activated = ledger
        .activate(req(2), r.prepared.as_mut().unwrap(), &c)
        .unwrap();
    drop(activated.permit.unwrap());
    let revision = ledger.revision();
    assert!(!r.receipt.replayed && !activated.receipt.replayed);
    ledger.close().unwrap();
    (revision, r.receipt, activated.receipt)
}
fn applied_receipt(mut old: Receipt) -> ReceiptStatus {
    assert!(!old.replayed);
    old.replayed = true;
    ReceiptStatus::Applied(old)
}
// Pure file reads, no SQLite reopen (which could otherwise checkpoint and
// obscure the exact last-connection close being tested). SHM is volatile,
// but it must not be removed by a rejected checked operation.
#[derive(Debug, Eq, PartialEq)]
struct WalImage {
    db_sha256: String,
    wal_sha256: String,
}
fn wal_image(path: &Path) -> WalImage {
    let wal = fs::read(path.with_file_name("ledger.sqlite-wal"))
        .expect("committed WAL must remain available");
    assert!(wal.len() > 32, "WAL must contain recovery frames");
    assert!(path.with_file_name("ledger.sqlite-shm").is_file());
    WalImage {
        db_sha256: sha256(&fs::read(path).unwrap()),
        wal_sha256: sha256(&wal),
    }
}

#[test]
fn checked_create_and_recover_observe_exact_handle_and_cas_order_then_close() {
    let dir = Temp::new();
    let path = dir.path();
    let mut calls = Vec::new();
    let ledger = Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |phase, p| {
        assert_eq!(p, path.as_path());
        calls.push(label(phase));
        match phase {
            StorageCheckpoint::BeforeOpen => assert!(!p.exists()),
            StorageCheckpoint::CreatedDatabase(file) => {
                assert!(file.metadata().unwrap().is_file());
                assert_eq!(file.metadata().unwrap().len(), 0);
                assert_eq!(fs::metadata(p).unwrap().len(), 0);
            }
            StorageCheckpoint::BeforeInitialCommit => assert_eq!(rows(p), 0),
            StorageCheckpoint::AfterCommit => {
                let (rev, s) = raw(p);
                assert_eq!(rev, 1);
                assert_eq!(s["owner_epoch"], 1);
            }
            _ => panic!("unexpected create phase"),
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        calls,
        [
            "before_open",
            "created_db",
            "before_initial",
            "after_commit"
        ]
    );
    assert_eq!(ledger.revision(), 1);
    ledger.close().unwrap();
    let mut calls = Vec::new();
    let recovered = Ledger::recover_checked(&path, WORKSPACE, None, |phase, p| {
        assert_eq!(p, path.as_path());
        calls.push(label(phase));
        match phase {
            StorageCheckpoint::BeforeOpen => assert!(p.is_file()),
            StorageCheckpoint::OpenedHeader(mut file) => {
                assert!(file.metadata().unwrap().len() >= 100);
                let mut magic = [0; 16];
                file.read_exact(&mut magic).unwrap();
                assert_eq!(&magic, b"SQLite format 3\0");
            }
            StorageCheckpoint::BeforeRecoveryCommit => {
                let (rev, s) = raw(p);
                assert_eq!(rev, 1);
                assert_eq!(s["owner_epoch"], 1);
            }
            StorageCheckpoint::AfterCommit => {
                let (rev, s) = raw(p);
                assert_eq!(rev, 2);
                assert_eq!(s["owner_epoch"], 2);
            }
            _ => panic!("unexpected recover phase"),
        }
        Ok(())
    })
    .unwrap();
    // The callback borrowed the actual header handle and read it; the Store
    // resets to offset zero before its own header validation.
    assert_eq!(
        calls,
        [
            "before_open",
            "opened_header",
            "before_recover",
            "after_commit"
        ]
    );
    assert_eq!(recovered.status().unwrap().owner_epoch, 2);
    recovered.close().unwrap();
    // No live SQLite connection or verification handle obstructs cleanup.
    fs::remove_dir_all(&dir.0).unwrap();
}

#[test]
fn checked_initialization_failures_leave_no_usable_ledger_or_partial_adoption() {
    for deny in [
        "before_open",
        "created_db",
        "before_initial",
        "after_commit",
    ] {
        let dir = Temp::new();
        let path = dir.path();
        let mut calls = Vec::new();
        let result =
            Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |phase, _| {
                calls.push(label(phase));
                if label(phase) == deny {
                    Err(LedgerError::Authorization)
                } else {
                    Ok(())
                }
            });
        // All checker failures are Storage, not a definitive authorization or
        // business rejection. No Ledger/permit is returned even after CAS.
        assert_eq!(result.err(), Some(LedgerError::Storage));
        assert_eq!(calls.last(), Some(&deny));
        match deny {
            "before_open" => assert!(!path.exists()),
            "created_db" => {
                assert_eq!(fs::metadata(&path).unwrap().len(), 0);
                assert_eq!(
                    Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).err(),
                    Some(LedgerError::ForeignStore)
                );
            }
            "before_initial" => {
                assert_eq!(rows(&path), 0);
                assert_eq!(
                    Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).err(),
                    Some(LedgerError::Missing)
                );
            }
            "after_commit" => {
                let (revision, s) = raw(&path);
                assert_eq!(revision, 1);
                assert_eq!(s["owner_epoch"], 1);
            }
            _ => unreachable!(),
        }
        if path.exists() {
            // Never initialize/adopt an existing partial path. The source
            // runtime additionally refuses its root if marker-last failed.
            let bytes = fs::read(&path).unwrap();
            assert_eq!(
                Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |_, _| Ok(()))
                    .err(),
                Some(LedgerError::AlreadyExists)
            );
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
}

#[test]
fn exact_new_database_handle_must_still_be_empty_before_sqlite_interpretation() {
    let dir = Temp::new();
    let path = dir.path();
    let mut calls = Vec::new();
    let result = Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |phase, _| {
        calls.push(label(phase));
        if let StorageCheckpoint::CreatedDatabase(mut file) = phase {
            file.write_all(b"synthetic sentinel").unwrap();
            file.sync_all().unwrap();
        }
        Ok(())
    });
    assert_eq!(result.err(), Some(LedgerError::Storage));
    assert_eq!(calls, ["before_open", "created_db"]);
    assert_eq!(fs::read(path).unwrap(), b"synthetic sentinel");
}

#[test]
fn recovery_checker_failure_before_cas_leaves_owner_and_intent_after_cas_is_uncertain() {
    for deny in [
        "before_open",
        "opened_header",
        "before_recover",
        "after_commit",
    ] {
        let dir = Temp::new();
        let path = dir.path();
        let (rev, reserve_receipt, activate_receipt) = launched(&path);
        let initial = raw(&path);
        let mut calls = Vec::new();
        let result = Ledger::recover_checked(&path, WORKSPACE, None, |phase, _| {
            calls.push(label(phase));
            if label(phase) == deny {
                Err(LedgerError::Invalid)
            } else {
                Ok(())
            }
        });
        assert_eq!(result.err(), Some(LedgerError::Storage));
        assert_eq!(calls.last(), Some(&deny));
        let after = raw(&path);
        if deny == "after_commit" {
            assert_eq!(after.0, rev + 1);
            assert_eq!(after.1["owner_epoch"], 2);
            assert_eq!(after.1["runs"][0]["phase"]["phase"], "unknown");
        } else {
            assert_eq!(after, initial);
            assert_eq!(after.1["runs"][0]["phase"]["phase"], "launch_committed");
        }
        // Explicit subsequent trusted safe recovery only; no automatic retry
        // or new permit on an uncertain returned error. Existing durable
        // receipts stay readable and Unknown must conservatively hold slot.
        let ledger = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
        assert!(matches!(ledger.runs()[0].phase(), Phase::Unknown { .. }));
        assert_eq!(ledger.active_slots(None), 1);
        assert_eq!(ledger.dispatch_commits(), 1);
        assert_eq!(
            ledger.receipt(&req(1)).unwrap(),
            applied_receipt(reserve_receipt)
        );
        assert_eq!(
            ledger.receipt(&req(2)).unwrap(),
            applied_receipt(activate_receipt)
        );
        ledger.close().unwrap();
    }
}

#[test]
fn wrong_expected_workspace_recovery_stops_before_recovery_checkpoint_or_cas() {
    let dir = Temp::new();
    let path = dir.path();
    let (rev, _, _) = launched(&path);
    let mut calls = Vec::new();
    let result = Ledger::recover_checked(
        &path,
        "00000000000000000000000000000000",
        None,
        |phase, _| {
            calls.push(label(phase));
            Ok(())
        },
    );
    assert_eq!(result.err(), Some(LedgerError::Scope));
    assert_eq!(calls, ["before_open", "opened_header"]);
    assert_eq!(raw(&path).0, rev);
}

#[test]
fn later_storage_fence_is_sticky_and_old_launch_authority_never_released() {
    for before_activation in [true, false] {
        let dir = Temp::new();
        let path = dir.path();
        let mut ledger =
            Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |_, _| Ok(()))
                .unwrap();
        let mut c = catalog();
        let mut reservation = ledger.reserve(req(1), spec(&mut c), 1).unwrap();
        let permit = if before_activation {
            None
        } else {
            Some(
                ledger
                    .activate(req(2), reservation.prepared.as_mut().unwrap(), &c)
                    .unwrap()
                    .permit
                    .unwrap(),
            )
        };
        let revision = ledger.revision();
        let before = raw(&path);
        ledger.fence_storage();
        ledger.fence_storage();
        assert_eq!(ledger.status().err(), Some(LedgerError::StaleRevision));
        assert_eq!(
            ledger.receipt(&req(1)).err(),
            Some(LedgerError::StaleRevision)
        );
        if let Some(permit) = permit {
            assert_eq!(
                ledger.begin_synthetic(permit, &c).err(),
                Some(LedgerError::StaleRevision)
            );
        } else {
            assert_eq!(
                ledger
                    .activate(req(2), reservation.prepared.as_mut().unwrap(), &c)
                    .err(),
                Some(LedgerError::StaleRevision)
            );
        }
        assert_eq!(ledger.revision(), revision);
        assert_eq!(raw(&path), before);
        ledger.close().unwrap();
        let ledger = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
        if before_activation {
            assert_eq!(
                ledger.runs()[0].phase(),
                Phase::Terminal {
                    outcome: Terminal::CancelledBeforeLaunch
                }
            );
            assert_eq!(ledger.active_slots(None), 0);
            assert_eq!(ledger.dispatch_commits(), 0);
            assert_eq!(ledger.receipt(&req(2)).unwrap(), ReceiptStatus::Unknown);
        } else {
            assert!(matches!(ledger.runs()[0].phase(), Phase::Unknown { .. }));
            assert_eq!(ledger.active_slots(None), 1);
            assert_eq!(ledger.dispatch_commits(), 1);
        }
        ledger.close().unwrap();
    }
}

#[test]
fn rejected_initial_after_commit_never_checkpoints_on_close() {
    let dir = Temp::new();
    let path = dir.path();
    let mut before = None;
    let result = Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |phase, _| {
        if matches!(phase, StorageCheckpoint::AfterCommit) {
            before = Some(wal_image(&path));
            Err(LedgerError::Invalid)
        } else {
            Ok(())
        }
    });
    assert_eq!(result.err(), Some(LedgerError::Storage));
    // Must compare the main DB bytes first, without reopening SQLite.
    let before = before.unwrap();
    assert_eq!(
        sha256(&fs::read(&path).unwrap()),
        before.db_sha256,
        "rejected AfterCommit must not checkpoint on Drop"
    );
    assert_eq!(wal_image(&path), before);
    let ledger = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
    assert_eq!(ledger.revision(), 2, "rejection was not rollback proof");
    ledger.close().unwrap();
}

#[test]
fn rejected_recovery_after_commit_never_checkpoints_on_close() {
    let dir = Temp::new();
    let path = dir.path();
    let (revision, reserve_receipt, activate_receipt) = launched(&path);
    let mut before = None;
    let result = Ledger::recover_checked(&path, WORKSPACE, None, |phase, _| {
        if matches!(phase, StorageCheckpoint::AfterCommit) {
            before = Some(wal_image(&path));
            Err(LedgerError::Invalid)
        } else {
            Ok(())
        }
    });
    assert_eq!(result.err(), Some(LedgerError::Storage));
    let before = before.unwrap();
    assert_eq!(
        sha256(&fs::read(&path).unwrap()),
        before.db_sha256,
        "rejected recovery AfterCommit must not checkpoint on Drop"
    );
    assert_eq!(wal_image(&path), before);
    let ledger = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
    assert_eq!(ledger.revision(), revision + 2);
    assert_eq!(ledger.status().unwrap().owner_epoch, 3);
    assert_eq!(
        ledger.receipt(&req(1)).unwrap(),
        applied_receipt(reserve_receipt)
    );
    assert_eq!(
        ledger.receipt(&req(2)).unwrap(),
        applied_receipt(activate_receipt)
    );
    assert!(matches!(ledger.runs()[0].phase(), Phase::Unknown { .. }));
    assert_eq!(ledger.active_slots(None), 1);
    ledger.close().unwrap();
}

#[test]
fn fenced_close_and_drop_never_checkpoint() {
    for close in [true, false] {
        let dir = Temp::new();
        let path = dir.path();
        let mut ledger =
            Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |_, _| Ok(()))
                .unwrap();
        let mut c = catalog();
        let mut reservation = ledger.reserve(req(1), spec(&mut c), 1).unwrap();
        let activated = ledger
            .activate(req(2), reservation.prepared.as_mut().unwrap(), &c)
            .unwrap();
        drop(activated.permit.unwrap());
        let revision = ledger.revision();
        let before = wal_image(&path);
        ledger.fence_storage();
        if close {
            ledger.close().unwrap();
        } else {
            drop(ledger);
        }
        assert_eq!(
            sha256(&fs::read(&path).unwrap()),
            before.db_sha256,
            "fenced close/Drop must not checkpoint"
        );
        assert_eq!(wal_image(&path), before);
        let ledger = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
        assert_eq!(ledger.revision(), revision + 1);
        assert_eq!(
            ledger.receipt(&req(1)).unwrap(),
            applied_receipt(reservation.receipt)
        );
        assert_eq!(
            ledger.receipt(&req(2)).unwrap(),
            applied_receipt(activated.receipt)
        );
        assert!(matches!(ledger.runs()[0].phase(), Phase::Unknown { .. }));
        assert_eq!(ledger.active_slots(None), 1);
        ledger.close().unwrap();
    }
}

#[test]
fn checked_header_distinguishes_absence_short_and_other_io_errors() {
    let dir = Temp::new();
    let path = dir.path();
    let recover = || Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).err();
    assert_eq!(recover(), Some(LedgerError::Missing));
    fs::write(&path, b"SQLite format 3\0").unwrap();
    assert_eq!(recover(), Some(LedgerError::ForeignStore));
    fs::remove_file(&path).unwrap();
    // Directory instead of DB yields open or read IO error, not missing or
    // valid/short foreign header. Portable and deterministic, unlike ACLs.
    fs::create_dir(&path).unwrap();
    assert_eq!(recover(), Some(LedgerError::Storage));
}

#[test]
fn explicit_checked_checkpoint_requires_live_checks_complete_result_and_current_revision() {
    let dir = Temp::new();
    let path = dir.path();
    let mut ledger =
        Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |_, _| Ok(())).unwrap();
    let before = wal_image(&path);
    let revision = ledger.revision();
    let mut calls = Vec::new();
    ledger
        .checkpoint_checked(|phase, p| {
            assert_eq!(p, path);
            calls.push(label(phase));
            match phase {
                StorageCheckpoint::BeforeCheckpoint => assert_eq!(wal_image(p), before),
                StorageCheckpoint::AfterCheckpoint => {
                    assert_ne!(sha256(&fs::read(p).unwrap()), before.db_sha256);
                    assert_eq!(
                        fs::metadata(p.with_file_name("ledger.sqlite-wal"))
                            .unwrap()
                            .len(),
                        0
                    );
                }
                _ => panic!("unexpected checkpoint phase"),
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(calls, ["before_checkpoint", "after_checkpoint"]);
    assert_eq!(ledger.revision(), revision);
    assert_eq!(ledger.status().unwrap().owner_epoch, 1);
    let flushed = sha256(&fs::read(&path).unwrap());
    ledger.close().unwrap();
    assert_eq!(sha256(&fs::read(&path).unwrap()), flushed);
    assert_eq!(raw(&path).0, revision);
    let recovered = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
    assert_eq!(recovered.revision(), revision + 1);
    recovered.close().unwrap();
}

#[test]
fn checkpoint_denials_fence_without_retry_or_implicit_close_write() {
    for reject in ["before_checkpoint", "after_checkpoint"] {
        let dir = Temp::new();
        let path = dir.path();
        let mut ledger =
            Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |_, _| Ok(()))
                .unwrap();
        let old = wal_image(&path);
        let revision = ledger.revision();
        let mut stopped = None;
        let mut calls = Vec::new();
        assert_eq!(
            ledger.checkpoint_checked(|phase, p| {
                calls.push(label(phase));
                if label(phase) == reject {
                    stopped = Some(sha256(&fs::read(p).unwrap()));
                    Err(LedgerError::Authorization)
                } else {
                    Ok(())
                }
            }),
            Err(LedgerError::Storage)
        );
        assert_eq!(calls.last(), Some(&reject));
        assert_eq!(ledger.status().err(), Some(LedgerError::StaleRevision));
        assert_eq!(
            ledger.checkpoint_checked(|_, _| panic!("fence must deny before callback")),
            Err(LedgerError::StaleRevision)
        );
        ledger.close().unwrap();
        let stopped = stopped.unwrap();
        assert_eq!(sha256(&fs::read(&path).unwrap()), stopped);
        if reject == "before_checkpoint" {
            assert_eq!(wal_image(&path), old);
        } else {
            assert_ne!(stopped, old.db_sha256, "post-check denial is not rollback");
            assert_eq!(
                fs::metadata(path.with_file_name("ledger.sqlite-wal"))
                    .unwrap()
                    .len(),
                0
            );
        }
        let ledger = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
        assert_eq!(ledger.revision(), revision + 1);
        ledger.close().unwrap();
    }
}

#[test]
fn busy_checkpoint_does_not_claim_flush_success_or_retry() {
    let dir = Temp::new();
    let path = dir.path();
    let mut ledger =
        Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |_, _| Ok(())).unwrap();
    // Another connection in this disposable fixture holds a real WAL
    // snapshot. TRUNCATE cannot complete while its reader is live.
    let reader =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    assert!(
        reader
            .set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true
            )
            .unwrap()
    );
    reader.execute_batch("BEGIN").unwrap();
    let revision: i64 = reader
        .query_row(
            "SELECT revision FROM awb_run_snapshot WHERE id=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(revision, 1);
    let mut c = catalog();
    ledger.reserve(req(1), spec(&mut c), 1).unwrap();
    let mut calls = Vec::new();
    assert_eq!(
        ledger.checkpoint_checked(|phase, _| {
            calls.push(label(phase));
            Ok(())
        }),
        Err(LedgerError::Storage)
    );
    assert_eq!(calls, ["before_checkpoint"]);
    assert_eq!(ledger.status().err(), Some(LedgerError::StaleRevision));
    let after = wal_image(&path); // partial checkpoint is allowed; no later implicit writes
    reader.execute_batch("ROLLBACK").unwrap();
    reader.close().unwrap();
    ledger.close().unwrap();
    assert_eq!(wal_image(&path), after);
    let ledger = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
    assert_eq!(ledger.revision(), 3);
    ledger.close().unwrap();
}

#[test]
fn legacy_store_keeps_old_close_checkpoint_and_rejects_checked_flush() {
    let dir = Temp::new();
    let path = dir.path();
    let mut ledger = Ledger::create(&path, WORKSPACE, limits(), grants()).unwrap();
    let before = wal_image(&path);
    assert_eq!(
        ledger.checkpoint_checked(|_, _| panic!("legacy store not checked")),
        Err(LedgerError::Invalid)
    );
    assert_eq!(ledger.revision(), 1);
    ledger.close().unwrap();
    // No SQLite reopen before proof of original close checkpoint behavior.
    assert_ne!(sha256(&fs::read(&path).unwrap()), before.db_sha256);
    assert!(!path.with_file_name("ledger.sqlite-wal").exists());
}

#[test]
fn checked_recovery_rejects_rollback_mode_header_before_sqlite_opens_it() {
    let dir = Temp::new();
    let path = dir.path();
    let (revision, _, _) = launched(&path);
    // Explicit synthetic legacy diagnostic: create a real rollback-mode
    // SQLite header with the otherwise valid application's schema/data.
    let conn = rusqlite::Connection::open(&path).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    conn.close().unwrap();
    let before = fs::read(&path).unwrap();
    assert_eq!(before[18..20], [1, 1]);
    let journal = path.with_file_name("ledger.sqlite-journal");
    fs::write(&journal, b"synthetic unexpected journal").unwrap();
    let mut phases = Vec::new();
    assert_eq!(
        Ledger::recover_checked(&path, WORKSPACE, None, |phase, _| {
            phases.push(label(phase));
            Ok(())
        })
        .err(),
        Some(LedgerError::ForeignStore)
    );
    assert_eq!(phases, ["before_open", "opened_header"]);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&journal).unwrap(), b"synthetic unexpected journal");
    // Disposable synthetic fixture only: legacy can still read the old
    // valid application and set WAL mode as before (remove our own trap).
    fs::remove_file(&journal).unwrap();
    let legacy = Ledger::recover(&path, WORKSPACE).unwrap();
    assert_eq!(legacy.revision(), revision + 1);
    legacy.close().unwrap();
}

#[test]
fn stale_revision_denies_checked_checkpoint_without_main_database_write() {
    let dir = Temp::new();
    let path = dir.path();
    let mut a =
        Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |_, _| Ok(())).unwrap();
    // Deliberately violate the owner lock in this isolated CAS test.
    let b = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
    let before = wal_image(&path);
    let mut calls = Vec::new();
    assert_eq!(
        a.checkpoint_checked(|phase, _| {
            calls.push(label(phase));
            Ok(())
        }),
        Err(LedgerError::Storage)
    );
    assert_eq!(calls, ["before_checkpoint"]);
    assert_eq!(a.status().err(), Some(LedgerError::StaleRevision));
    a.close().unwrap();
    b.close().unwrap();
    assert_eq!(wal_image(&path), before);
}

#[test]
fn preexisting_rollback_journal_in_valid_wal_store_is_refused_without_sqlite_reopen() {
    let dir = Temp::new();
    let path = dir.path();
    let (revision, reserve_receipt, activate_receipt) = launched(&path);
    let before = fs::read(&path).unwrap();
    assert_eq!(before[18..20], [2, 2], "authentic initialized WAL header");
    let journal = path.with_file_name("ledger.sqlite-journal");
    // One owned synthetic nonempty rollback-journal trap. SQLite's hot
    // journal probe may process/remove it even with a WAL main header.
    let mut contents = vec![0; 4096];
    contents[0] = 1;
    fs::write(&journal, &contents).unwrap();
    let mut phases = Vec::new();
    let result = Ledger::recover_checked(&path, WORKSPACE, None, |phase, _| {
        phases.push(label(phase));
        if matches!(phase, StorageCheckpoint::BeforeRecoveryCommit) {
            // A later verifier denial cannot authorize hidden prior I/O.
            Err(LedgerError::Authorization)
        } else {
            Ok(())
        }
    });
    assert_eq!(result.err(), Some(LedgerError::Storage));
    // Actual raw primary/journal before ANY further SQLite access.
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(
        fs::read(&journal)
            .ok()
            .is_some_and(|bytes| bytes == contents),
        "rollback journal trap must remain unchanged"
    );
    assert_eq!(phases, ["before_open", "opened_header"]);
    // Remove only our disposable synthetic trap. Valid WAL recovery with
    // the original full historical receipts and conservative slot remains.
    fs::remove_file(&journal).unwrap();
    let ledger = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
    assert_eq!(ledger.revision(), revision + 1);
    assert_eq!(
        ledger.receipt(&req(1)).unwrap(),
        applied_receipt(reserve_receipt)
    );
    assert_eq!(
        ledger.receipt(&req(2)).unwrap(),
        applied_receipt(activate_receipt)
    );
    assert!(matches!(ledger.runs()[0].phase(), Phase::Unknown { .. }));
    assert_eq!(ledger.active_slots(None), 1);
    ledger.close().unwrap();
}

// A single exact test is both the parent driver and, only with a fresh
// per-test marker/directory, the subprocess. The child makes a genuine
// SQLite hot journal by letting a transaction spill dirty pages and then
// exiting without Rust destructors or SQLite connection cleanup. No external
// SQLite executable, manually constructed journal header, or user DB.
const HOT_TEST: &str = "genuine_hot_rollback_journal_is_refused_before_sqlite_recovery";
const HOT_CHILD: &str = "AWB_LEDGER_HOT_JOURNAL_CHILD";
const HOT_EXIT: i32 = 87;
const HOT_REVISION: i64 = 909_090;
const HOT_PAYLOAD_SIZE: usize = 512 * 1024;
const JOURNAL_MAGIC: [u8; 8] = [0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7];

fn hot_rollback_child(marker: &std::ffi::OsStr) -> ! {
    let root = std::env::current_dir().unwrap();
    let canonical = root.canonicalize().unwrap();
    let temp = std::env::temp_dir().canonicalize().unwrap();
    assert_eq!(canonical.parent(), Some(temp.as_path()));
    assert_eq!(canonical.file_name(), Some(marker));
    assert!(
        marker
            .to_string_lossy()
            .starts_with("awb-ledger-storage-hook-")
    );
    assert_eq!(
        fs::read(root.join("hot-child.marker")).unwrap(),
        b"owned synthetic fixture"
    );
    let path = root.join("ledger.sqlite");
    let db =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
            .unwrap();
    let mode: String = db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    db.execute_batch(
        "PRAGMA synchronous=FULL; PRAGMA cache_size=1; PRAGMA cache_spill=ON; BEGIN IMMEDIATE;",
    )
    .unwrap();
    assert_eq!(
        db.execute(
            "UPDATE awb_run_snapshot SET revision=?1, payload=?2 WHERE id=1",
            rusqlite::params![HOT_REVISION, vec![b'X'; HOT_PAYLOAD_SIZE]]
        )
        .unwrap(),
        1
    );
    assert!(!db.is_autocommit());
    let revision: i64 = db
        .query_row(
            "SELECT revision FROM awb_run_snapshot WHERE id=1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(revision, HOT_REVISION);
    // process::exit does not drop the open SQLite connection. Only the
    // parent reads journal bytes, once OS handles/locks are gone, avoiding
    // a second open of SQLite's live journal (especially on Windows).
    std::process::exit(HOT_EXIT);
}

#[test]
fn genuine_hot_rollback_journal_is_refused_before_sqlite_recovery() {
    if let Some(marker) = std::env::var_os(HOT_CHILD) {
        hot_rollback_child(&marker);
    }
    let dir = Temp::new();
    let path = dir.path();
    let journal = path.with_file_name("ledger.sqlite-journal");
    let (revision, _, _) = launched(&path);
    // The initial, real application's schema and payload remain valid.
    // Pad its JSON with whitespace to obtain many committed existing pages;
    // dirtying them in a tiny page cache forces SQLite's own rollback spill.
    let original = rusqlite::Connection::open(&path).unwrap();
    let mode: String = original
        .query_row("PRAGMA journal_mode=DELETE", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "delete");
    let mut payload: Vec<u8> = original
        .query_row("SELECT payload FROM awb_run_snapshot WHERE id=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(payload.len() < HOT_PAYLOAD_SIZE);
    payload.resize(HOT_PAYLOAD_SIZE, b' ');
    assert_eq!(
        original
            .execute(
                "UPDATE awb_run_snapshot SET payload=?1 WHERE id=1",
                [&payload]
            )
            .unwrap(),
        1
    );
    original.close().unwrap();
    assert!(!journal.exists());
    let committed = fs::read(&path).unwrap();
    assert_eq!(committed[18..20], [1, 1]);

    // Also prepare a same-origin, genuinely WAL-mode database before the
    // crash, for the strict WAL-header plus journal-entry refusal below.
    let wal_dir = Temp::new();
    let wal_path = wal_dir.path();
    fs::copy(&path, &wal_path).unwrap();
    let wal_db = rusqlite::Connection::open(&wal_path).unwrap();
    let mode: String = wal_db
        .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
    wal_db.close().unwrap();
    let wal_before = fs::read(&wal_path).unwrap();
    assert_eq!(wal_before[18..20], [2, 2]);
    assert!(!wal_path.with_file_name("ledger.sqlite-wal").exists());
    assert!(!wal_path.with_file_name("ledger.sqlite-shm").exists());

    let marker = dir.0.file_name().unwrap();
    fs::write(dir.0.join("hot-child.marker"), b"owned synthetic fixture").unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", HOT_TEST, "--nocapture", "--test-threads=1"])
        .current_dir(&dir.0)
        .env(HOT_CHILD, marker)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("SQLite hot-journal child timed out");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    // An ordinary successful test return (0), failure (101), or arbitrary
    // kill cannot substitute for the proven uncommitted transaction exit.
    assert_eq!(status.code(), Some(HOT_EXIT));
    let hot_db = fs::read(&path).unwrap();
    let hot_journal = fs::read(&journal).unwrap();
    assert_eq!(hot_db[18..20], [1, 1]);
    assert_ne!(
        hot_db, committed,
        "uncommitted pages must have reached the primary"
    );
    assert!(hot_journal.len() > 512 && hot_journal.starts_with(&JOURNAL_MAGIC));
    assert_ne!(
        u32::from_be_bytes(hot_journal[8..12].try_into().unwrap()),
        0
    );

    let mut phases = Vec::new();
    assert_eq!(
        Ledger::recover_checked(&path, WORKSPACE, None, |phase, _| {
            phases.push(label(phase));
            Ok(())
        })
        .err(),
        Some(LedgerError::ForeignStore)
    );
    // Exact source pair, no SQLite reopen before or after strict refusal.
    assert_eq!(fs::read(&path).unwrap(), hot_db);
    assert_eq!(fs::read(&journal).unwrap(), hot_journal);
    assert_eq!(phases, ["before_open", "opened_header"]);

    // WAL and rollback modes are mutually exclusive normally; do not label
    // this second pairing a naturally generated WAL hot journal. The real
    // journal bytes (not a fabricated trap) are placed beside the valid WAL
    // copy to exercise the separate WAL-header/journal guard.
    let wal_journal = wal_path.with_file_name("ledger.sqlite-journal");
    assert!(!wal_journal.exists());
    fs::write(&wal_journal, &hot_journal).unwrap();
    phases.clear();
    assert_eq!(
        Ledger::recover_checked(&wal_path, WORKSPACE, None, |phase, _| {
            phases.push(label(phase));
            Ok(())
        })
        .err(),
        Some(LedgerError::Storage)
    );
    assert_eq!(fs::read(&wal_path).unwrap(), wal_before);
    assert_eq!(fs::read(&wal_journal).unwrap(), hot_journal);
    assert!(!wal_path.with_file_name("ledger.sqlite-wal").exists());
    assert!(!wal_path.with_file_name("ledger.sqlite-shm").exists());
    assert_eq!(phases, ["before_open", "opened_header"]);

    // Prove that the actual paired source journal is recoverable, not just
    // a nonzero magic number. SQLite recovery is permitted ONLY on this
    // disposable copy of the crash images, never the source or WAL pair.
    let recovery = Temp::new();
    let recovery_path = recovery.path();
    let recovery_journal = recovery_path.with_file_name("ledger.sqlite-journal");
    fs::write(&recovery_path, &hot_db).unwrap();
    fs::write(&recovery_journal, &hot_journal).unwrap();
    let recovered = rusqlite::Connection::open_with_flags(
        &recovery_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .unwrap();
    let (restored_revision, restored_payload): (i64, Vec<u8>) = recovered
        .query_row(
            "SELECT revision,payload FROM awb_run_snapshot WHERE id=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(restored_revision, revision);
    assert_ne!(restored_revision, HOT_REVISION);
    assert_eq!(restored_payload, payload);
    let integrity: String = recovered
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    recovered.close().unwrap();
    assert!(!recovery_journal.exists());
    assert_eq!(fs::read(&path).unwrap(), hot_db);
    assert_eq!(fs::read(&journal).unwrap(), hot_journal);
}

#[test]
fn checkpoint_callback_panic_leaves_sticky_fence_even_if_trusted_caller_catches_unwind() {
    for panic_phase in ["before_checkpoint", "after_checkpoint"] {
        let dir = Temp::new();
        let path = dir.path();
        let mut ledger =
            Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |_, _| Ok(()))
                .unwrap();
        let previous = wal_image(&path);
        let mut boundary = None;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = ledger.checkpoint_checked(|phase, _| {
                if label(phase) == panic_phase {
                    boundary = Some((
                        sha256(&fs::read(&path).unwrap()),
                        fs::read(path.with_file_name("ledger.sqlite-wal")).unwrap(),
                    ));
                    panic!("synthetic trusted verifier panic");
                }
                Ok(())
            });
        }));
        assert!(result.is_err());
        assert_eq!(ledger.status().err(), Some(LedgerError::StaleRevision));
        assert_eq!(
            ledger.receipt(&req(1)).err(),
            Some(LedgerError::StaleRevision)
        );
        assert_eq!(
            ledger.checkpoint_checked(|_, _| panic!("sticky fence must deny before callback")),
            Err(LedgerError::StaleRevision)
        );
        ledger.close().unwrap();
        let (primary, wal) = boundary.unwrap();
        assert_eq!(sha256(&fs::read(&path).unwrap()), primary);
        assert_eq!(
            fs::read(path.with_file_name("ledger.sqlite-wal")).unwrap(),
            wal
        );
        if panic_phase == "before_checkpoint" {
            assert_eq!(wal_image(&path), previous);
        } else {
            assert_ne!(primary, previous.db_sha256);
            assert!(wal.is_empty());
        }
        let recovered = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
        assert_eq!(recovered.revision(), 2);
        recovered.close().unwrap();
    }
}

#[test]
fn strict_wal_recovery_refuses_every_journal_entry_without_touching_wal_material() {
    let dir = Temp::new();
    let path = dir.path();
    let ledger =
        Ledger::create_checked(&path, WORKSPACE, limits(), grants(), None, |_, _| Ok(())).unwrap();
    let before = wal_image(&path);
    ledger.close().unwrap();
    assert_eq!(wal_image(&path), before);
    let journal = path.with_file_name("ledger.sqlite-journal");
    let reject = || {
        let mut phases = Vec::new();
        assert_eq!(
            Ledger::recover_checked(&path, WORKSPACE, None, |phase, _| {
                phases.push(label(phase));
                Ok(())
            })
            .err(),
            Some(LedgerError::Storage)
        );
        assert_eq!(phases, ["before_open", "opened_header"]);
        assert_eq!(wal_image(&path), before);
    };
    // Empty regular entry still fails closed regardless of apparent hotness.
    fs::write(&journal, b"").unwrap();
    reject();
    assert!(fs::metadata(&journal).unwrap().is_file());
    assert_eq!(fs::metadata(&journal).unwrap().len(), 0);
    fs::remove_file(&journal).unwrap();
    fs::create_dir(&journal).unwrap();
    reject();
    assert!(fs::metadata(&journal).unwrap().is_dir());
    fs::remove_dir(&journal).unwrap();
    #[cfg(unix)]
    {
        let missing = dir.0.join("missing-target");
        std::os::unix::fs::symlink(&missing, &journal).unwrap();
        reject();
        assert!(
            fs::symlink_metadata(&journal)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_link(&journal).unwrap(), missing);
        assert!(!missing.exists());
        fs::remove_file(&journal).unwrap();
        // Even an unpinned direct-call alias must not hide the canonical
        // target's companion suffix. Production source rejects aliasing.
        let alias = dir.0.join("db-alias.sqlite");
        std::os::unix::fs::symlink(&path, &alias).unwrap();
        fs::write(&journal, b"canonical sentinel").unwrap();
        assert_eq!(
            Ledger::recover_checked(&alias, WORKSPACE, None, |_, _| Ok(())).err(),
            Some(LedgerError::Storage)
        );
        assert_eq!(fs::read(&journal).unwrap(), b"canonical sentinel");
        assert_eq!(wal_image(&path), before);
        fs::remove_file(&journal).unwrap();
        fs::remove_file(&alias).unwrap();
    }
    // Genuine surviving WAL/SHM alone remain recoverable.
    let ledger = Ledger::recover_checked(&path, WORKSPACE, None, |_, _| Ok(())).unwrap();
    assert_eq!(ledger.revision(), 2);
    ledger.close().unwrap();
}
