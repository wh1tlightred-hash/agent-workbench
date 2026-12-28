//! Native-only integration of the independent private-store experiment and
//! durable ledger. It does NOT wire the production runtime or launch Agents.
//! Exact self-test child owns fresh runner LocalAppData fixture; no normal
//! workspace, account, global ACL, external fixture or provider is touched.
#![deny(unsafe_op_in_unsafe_fn)]
#[cfg(all(windows, feature = "windows-private-store"))]
mod common;

#[cfg(not(all(windows, feature = "windows-private-store")))]
#[test]
fn ledger_bridge_default_or_unsupported_fails_closed() {
    use awb_windows_private_store::{PrivateBase, PrivateStoreError};
    // Valid-looking synthetic IDs still cannot enable storage in unsupported
    // builds, well before any LocalAppData/root or SQLite access.
    let id = "0123456789abcdef0123456789abcdef";
    assert_eq!(
        PrivateBase::create_new_qa(id).err(),
        Some(PrivateStoreError::Unsupported)
    );
    assert_eq!(
        PrivateBase::open_qa(id).err(),
        Some(PrivateStoreError::Unsupported)
    );
}

#[cfg(all(windows, feature = "windows-private-store"))]
mod native {
    use super::common;
    use agent_workbench::host_lock::{HostLockError, HostOwnership};
    use awb_agent_contract::*;
    use awb_durable_agent_ledger::{
        Error as LedgerError, Ledger, Limits, Phase, Receipt, ReceiptStatus, RequestKey,
        RouteGrant, StorageCheckpoint,
    };
    use awb_windows_private_store::{
        PrivateBase, PrivateStoreError, PrivateWorkspace, StorageFile, WorkspaceMarker,
    };
    use std::{
        collections::BTreeSet,
        fs,
        path::Path,
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    const CHILD_KIND: &str = "AWB_WINDOWS_PRIVATE_STORE_LEDGER_BRIDGE_CHILD";
    const BASE_ID_ENV: &str = "AWB_WINDOWS_PRIVATE_STORE_BRIDGE_BASE_ID";
    const WORKSPACE_ID_ENV: &str = "AWB_WINDOWS_PRIVATE_STORE_BRIDGE_WORKSPACE_ID";
    const CLIENT: &str = "dddddddddddddddddddddddddddddddd";
    const PIN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HELPER_PIN: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    fn id() -> String {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).unwrap();
        sha256(&nonce)[..32].into()
    }
    fn req(seq: u64) -> RequestKey {
        RequestKey::new(CLIENT, seq).unwrap()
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
    fn graph(workspace: &str) -> FanoutReviewGraph {
        FanoutReviewGraph::new(
            workspace,
            "bridge-test-project",
            "bridge-test-goal",
            "bridge-test-run",
            FanoutGraphDraft {
                workers: vec![WorkerNode {
                    job_id: 10,
                    member_id: "worker".into(),
                }],
                reviewers: vec![ReviewerNode {
                    job_id: 11,
                    member_id: "reviewer".into(),
                    worker_job_id: 10,
                }],
            },
            descriptor(true),
            descriptor(false),
            PIN,
        )
        .unwrap()
    }
    fn plan(workspace: &str) -> ReviewPlan {
        ReviewPlan::Fanout(graph(workspace))
    }
    fn marker(workspace: &str) -> WorkspaceMarker {
        WorkspaceMarker::new(plan(workspace), Some(HELPER_PIN)).unwrap()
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
    fn catalog(g: &FanoutReviewGraph) -> ReviewCatalog {
        let mut c = ReviewCatalog::new(g.workspace_epoch(), g.project_id(), g.goal_id()).unwrap();
        c.register_connector(descriptor(true)).unwrap();
        c.register_connector(descriptor(false)).unwrap();
        c.register_fanout_graph(g).unwrap();
        c
    }
    fn spec(c: &mut ReviewCatalog, g: &FanoutReviewGraph) -> LaunchSpec {
        let scope = g.task_scope(10, 1).unwrap();
        let order = c
            .review_work_order(WorkOrderDraft {
                scope: scope.clone(),
                role: Role::Worker,
                title: "Synthetic storage bridge".into(),
                instruction: "fixture:artifact-success".into(),
                acceptance: "Synthetic declaration only".into(),
                depends: vec![],
                source_keys: vec![],
                handoff_keys: vec![],
            })
            .unwrap();
        let route = descriptor(true);
        c.approve_launch(
            order,
            &scope,
            (&route.id, &route.version, &route.profile),
            "11111111111111111111111111111111",
        )
        .unwrap()
    }
    fn own(workspace: &PrivateWorkspace, existing: bool) -> HostOwnership {
        workspace.preflight_ledger_paths(existing).unwrap();
        let owner = HostOwnership::acquire(workspace.db_path()).unwrap();
        assert!(
            owner.db_path() == workspace.db_path(),
            "owner/path identity mismatch"
        );
        workspace.verify_ledger_paths(existing).unwrap();
        owner
    }
    fn label(phase: StorageCheckpoint<'_>) -> &'static str {
        match phase {
            StorageCheckpoint::BeforeOpen => "before_open",
            StorageCheckpoint::CreatedDatabase(_) => "created_database",
            StorageCheckpoint::OpenedHeader(_) => "opened_header",
            StorageCheckpoint::BeforeInitialCommit => "before_initial_commit",
            StorageCheckpoint::BeforeRecoveryCommit => "before_recovery_commit",
            StorageCheckpoint::AfterCommit => "after_commit",
            StorageCheckpoint::BeforeCheckpoint => "before_checkpoint",
            StorageCheckpoint::AfterCheckpoint => "after_checkpoint",
        }
    }
    // Trusted Rust composition: the same actual OS owner and private root are
    // borrowed for every checked call. No secondary lock or caller paths.
    fn check(
        workspace: &PrivateWorkspace,
        owner: &HostOwnership,
        existing: bool,
        phase: StorageCheckpoint<'_>,
        path: &Path,
    ) -> std::result::Result<(), LedgerError> {
        if owner.db_path() != workspace.db_path() || path != owner.db_path() {
            return Err(LedgerError::Storage);
        }
        let result = match phase {
            StorageCheckpoint::BeforeOpen => {
                if !existing {
                    assert!(!path.exists());
                }
                workspace.verify_ledger_paths(existing)
            }
            StorageCheckpoint::CreatedDatabase(file) | StorageCheckpoint::OpenedHeader(file) => {
                // The actual File must be checked, not a path-only stand-in.
                // Its verified identity is a DB, never the locked companion.
                assert!(
                    workspace
                        .verify_ledger_path_handle(StorageFile::Lock, file)
                        .is_err()
                );
                workspace
                    .verify_ledger_path_handle(StorageFile::Database, file)
                    .and_then(|_| workspace.verify_ledger_paths(true))
            }
            StorageCheckpoint::BeforeInitialCommit
            | StorageCheckpoint::BeforeRecoveryCommit
            | StorageCheckpoint::BeforeCheckpoint
            | StorageCheckpoint::AfterCheckpoint => workspace.verify_ledger_paths(true),
            StorageCheckpoint::AfterCommit => {
                // This fixture has a live WAL writer after the committed CAS.
                // Actual materialized WAL and SHM must be covered by checks.
                assert!(
                    workspace.fixed_path(StorageFile::Wal).is_file(),
                    "expected live WAL sidecar"
                );
                assert!(
                    workspace.fixed_path(StorageFile::Shm).is_file(),
                    "expected live SHM sidecar"
                );
                workspace.verify_ledger_paths(true)
            }
        };
        result.map_err(|e| {
            eprintln!("private storage check {} failed: {e:?}", label(phase));
            LedgerError::Storage
        })
    }

    // Actual physical bytes under the same native owner/pinned DB.
    // Never open SQLite to inspect this evidence before comparing it.
    #[derive(Debug, Eq, PartialEq)]
    struct WalImage {
        db_sha256: String,
        wal_sha256: String,
    }
    fn wal_image(workspace: &PrivateWorkspace) -> WalImage {
        let wal = fs::read(workspace.fixed_path(StorageFile::Wal)).unwrap();
        assert!(wal.len() > 32 && workspace.fixed_path(StorageFile::Shm).is_file());
        WalImage {
            db_sha256: sha256(&fs::read(workspace.db_path()).unwrap()),
            wal_sha256: sha256(&wal),
        }
    }
    fn replayed(mut old: Receipt) -> Receipt {
        assert!(!old.replayed);
        old.replayed = true;
        old
    }
    fn create(
        workspace: &PrivateWorkspace,
        owner: &HostOwnership,
        workspace_id: &str,
        deny: Option<&str>,
    ) -> (std::result::Result<Ledger, LedgerError>, Vec<&'static str>) {
        let mut calls = vec![];
        let mut refused_image = None;
        let r = Ledger::create_checked(
            owner.db_path(),
            workspace_id,
            limits(),
            grants(),
            Some(plan(workspace_id)),
            |phase, path| {
                calls.push(label(phase));
                check(workspace, owner, false, phase, path)?;
                if deny == Some(label(phase)) {
                    if matches!(phase, StorageCheckpoint::AfterCommit) {
                        refused_image = Some(wal_image(workspace));
                    }
                    Err(LedgerError::Authorization)
                } else {
                    Ok(())
                }
            },
        );
        if let Some(before) = refused_image {
            assert_eq!(r.as_ref().err(), Some(&LedgerError::Storage));
            assert_eq!(
                sha256(&fs::read(workspace.db_path()).unwrap()),
                before.db_sha256,
                "rejected AfterCommit must not checkpoint the primary DB"
            );
            assert_eq!(wal_image(workspace), before);
            eprintln!("AWB_NATIVE_REJECTED_CHECKPOINT_PRESERVED");
        }
        (r, calls)
    }
    fn recover(
        workspace: &PrivateWorkspace,
        owner: &HostOwnership,
        workspace_id: &str,
        deny: Option<&str>,
    ) -> (std::result::Result<Ledger, LedgerError>, Vec<&'static str>) {
        let expected = plan(workspace_id);
        let mut calls = vec![];
        let mut refused_image = None;
        let r = Ledger::recover_checked(
            owner.db_path(),
            workspace_id,
            Some(&expected),
            |phase, path| {
                calls.push(label(phase));
                check(workspace, owner, true, phase, path)?;
                if deny == Some(label(phase)) {
                    if matches!(phase, StorageCheckpoint::AfterCommit) {
                        refused_image = Some(wal_image(workspace));
                    }
                    Err(LedgerError::Authorization)
                } else {
                    Ok(())
                }
            },
        );
        if let Some(before) = refused_image {
            assert_eq!(r.as_ref().err(), Some(&LedgerError::Storage));
            assert_eq!(
                sha256(&fs::read(workspace.db_path()).unwrap()),
                before.db_sha256,
                "rejected AfterCommit must not checkpoint the primary DB"
            );
            assert_eq!(wal_image(workspace), before);
            eprintln!("AWB_NATIVE_REJECTED_CHECKPOINT_PRESERVED");
        }
        (r, calls)
    }
    fn raw(workspace: &PrivateWorkspace, owner: &HostOwnership) -> (i64, serde_json::Value) {
        assert!(
            owner.db_path() == workspace.db_path(),
            "owner/path identity mismatch"
        );
        workspace.verify_ledger_paths(true).unwrap();
        // Test-only read of this *owned disposable fixture* under actual lock.
        // Never a production/public raw snapshot interface.
        let conn = rusqlite::Connection::open_with_flags(
            owner.db_path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        assert!(
            conn.set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true
            )
            .unwrap()
        );
        let (rev, payload): (i64, Vec<u8>) = conn
            .query_row(
                "SELECT revision,payload FROM awb_run_snapshot WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        conn.close().unwrap();
        workspace.verify_ledger_paths(true).unwrap();
        (rev, serde_json::from_slice(&payload).unwrap())
    }
    fn row_count(workspace: &PrivateWorkspace, owner: &HostOwnership) -> i64 {
        workspace.verify_ledger_paths(true).unwrap();
        let conn = rusqlite::Connection::open_with_flags(
            owner.db_path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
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
    fn launch_child(test: &str, kind: &str, ids: Option<(&str, &str)>, deadline: Duration) {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.env_clear();
        // Windows loader/system temporary environment only; no provider
        // credentials or unrelated parent env passed to test executable.
        for name in ["SystemRoot", "WINDIR", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        cmd.env(CHILD_KIND, kind)
            .env(common::PARENT_TOKEN_ID_ENV, common::test_token_id());
        if let Some((base, workspace)) = ids {
            cmd.env(BASE_ID_ENV, base).env(WORKSPACE_ID_ENV, workspace);
        }
        cmd.args([
            "--exact",
            test,
            "--nocapture",
            "--test-threads=1",
            "--color",
            "never",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
        let mut child = cmd.spawn().expect("start exact bridge test child");
        let until = Instant::now() + deadline;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    assert!(status.success(), "exact test child failed: {status}");
                    break;
                }
                Ok(None) if Instant::now() < until => thread::sleep(Duration::from_millis(25)),
                _ => {
                    let kill = child.kill();
                    let reap_until = Instant::now() + Duration::from_secs(5);
                    let reaped = loop {
                        match child.try_wait() {
                            Ok(Some(_)) => break true,
                            Ok(None) if Instant::now() < reap_until => {
                                thread::sleep(Duration::from_millis(25))
                            }
                            _ => break false,
                        }
                    };
                    panic!(
                        "exact test child deadline exceeded; kill={kill:?}, reap_confirmed={reaped}"
                    );
                }
            }
        }
    }
    #[test]
    fn checked_private_ledger_bridge() {
        launch_child(
            "native::ledger_bridge_child",
            "suite",
            None,
            Duration::from_secs(120),
        );
        eprintln!("AWB_NATIVE_LEDGER_PARENT_COMPLETED");
    }
    #[test]
    fn competitor_child() {
        if std::env::var(CHILD_KIND).as_deref() != Ok("competitor") {
            return;
        }
        common::set_test_token_owner();
        let base_id = std::env::var(BASE_ID_ENV).unwrap();
        let workspace_id = std::env::var(WORKSPACE_ID_ENV).unwrap();
        let base = PrivateBase::open_qa(&base_id).unwrap();
        let workspace = base
            .open_workspace_checked(&workspace_id, &marker(&workspace_id))
            .unwrap();
        workspace.preflight_ledger_paths(true).unwrap();
        // Actual second native process cannot obtain the live owner's lock;
        // never reach checked SQLite open/recovery if Busy.
        assert!(matches!(
            HostOwnership::acquire(workspace.db_path()),
            Err(HostLockError::Busy)
        ));
        eprintln!("AWB_NATIVE_COMPETITOR_LOCK_BUSY");
    }
    fn initialize(base: &PrivateBase, workspace_id: &str) {
        let workspace = base.create_workspace(workspace_id).unwrap();
        let owner = own(&workspace, false);
        let m = marker(workspace_id);
        assert!(workspace.verify_marker(&m).is_err());
        let (result, calls) = create(&workspace, &owner, workspace_id, None);
        let mut ledger = result.unwrap();
        assert_eq!(
            calls,
            [
                "before_open",
                "created_database",
                "before_initial_commit",
                "after_commit"
            ]
        );
        assert_eq!(ledger.status().unwrap().owner_epoch, 1);
        assert_eq!(ledger.revision(), 1);
        assert!(workspace.verify_marker(&m).is_err());
        // Publish only after an explicit verified complete checkpoint, not
        // because we assume SQLite's final close can safely flush anything.
        let mut checkpoints = Vec::new();
        ledger
            .checkpoint_checked(|phase, path| {
                checkpoints.push(label(phase));
                check(&workspace, &owner, true, phase, path)
            })
            .unwrap();
        assert_eq!(checkpoints, ["before_checkpoint", "after_checkpoint"]);
        assert_eq!(
            fs::metadata(workspace.fixed_path(StorageFile::Wal))
                .unwrap()
                .len(),
            0
        );
        assert_eq!(ledger.revision(), 1);
        let flushed = sha256(&fs::read(workspace.db_path()).unwrap());
        ledger.close().unwrap();
        assert_eq!(sha256(&fs::read(workspace.db_path()).unwrap()), flushed);
        workspace.verify_ledger_paths(true).unwrap();
        eprintln!("AWB_NATIVE_GUARDED_CHECKPOINT_COMPLETED");
        // Actual committed SQLite connection is closed before marker-last;
        // owner and private directories remain pinned until after publication.
        workspace.publish_marker(&m).unwrap();
        workspace.verify_marker(&m).unwrap();
        workspace.verify_ledger_paths(true).unwrap();
        drop(owner);
        drop(workspace);
    }
    fn positive_and_live_owner(
        base: &PrivateBase,
        base_id: &str,
        workspace_id: &str,
    ) -> (i64, Receipt, Receipt) {
        initialize(base, workspace_id);
        let expected = marker(workspace_id);
        let workspace = base
            .open_workspace_checked(workspace_id, &expected)
            .unwrap();
        let wrong = WorkspaceMarker::new(plan(workspace_id), Some(&"0".repeat(64))).unwrap();
        assert_eq!(
            base.open_workspace_checked(workspace_id, &wrong).err(),
            Some(PrivateStoreError::PinMismatch)
        );
        let owner = own(&workspace, true);
        let (result, calls) = recover(&workspace, &owner, workspace_id, None);
        let mut ledger = result.unwrap();
        assert_eq!(
            calls,
            [
                "before_open",
                "opened_header",
                "before_recovery_commit",
                "after_commit"
            ]
        );
        assert_eq!(ledger.status().unwrap().owner_epoch, 2);
        let before = raw(&workspace, &owner);
        launch_child(
            "native::competitor_child",
            "competitor",
            Some((base_id, workspace_id)),
            Duration::from_secs(25),
        );
        assert!(
            raw(&workspace, &owner) == before,
            "competing owner changed committed state"
        );
        assert_eq!(ledger.revision(), before.0);
        // Later guard composition is explicit in this QA test, not yet wired
        // into the production runtime. Retain launch intent, no process run.
        let g = graph(workspace_id);
        let mut catalog = catalog(&g);
        workspace.verify_ledger_paths(true).unwrap();
        let mut reservation = ledger.reserve(req(1), spec(&mut catalog, &g), 1).unwrap();
        workspace.verify_ledger_paths(true).unwrap();
        let activation = ledger
            .activate(req(2), reservation.prepared.as_mut().unwrap(), &catalog)
            .unwrap();
        let permit = activation.permit.unwrap();
        workspace.verify_ledger_paths(true).unwrap();
        assert_eq!(ledger.runs()[0].phase(), Phase::LaunchCommitted);
        drop(permit);
        let revision = ledger.revision();
        assert_eq!(ledger.dispatch_commits(), 1);
        ledger.close().unwrap();
        workspace.verify_ledger_paths(true).unwrap();
        workspace.verify_marker(&expected).unwrap();
        drop(owner);
        drop(workspace);
        assert!(!reservation.receipt.replayed && !activation.receipt.replayed);
        (revision, reservation.receipt, activation.receipt)
    }
    fn failed_initializations(base: &PrivateBase) {
        for deny in [
            "before_open",
            "created_database",
            "before_initial_commit",
            "after_commit",
        ] {
            let workspace_id = id();
            let workspace = base.create_workspace(&workspace_id).unwrap();
            let owner = own(&workspace, false);
            let expected = marker(&workspace_id);
            let (result, calls) = create(&workspace, &owner, &workspace_id, Some(deny));
            assert_eq!(result.err(), Some(LedgerError::Storage));
            assert_eq!(calls.last(), Some(&deny));
            assert!(
                workspace.verify_marker(&expected).is_err(),
                "partial root must not be published/adopted"
            );
            match deny {
                "before_open" => assert!(!workspace.db_path().exists()),
                "created_database" => {
                    workspace.verify_ledger_paths(true).unwrap();
                    assert_eq!(fs::metadata(workspace.db_path()).unwrap().len(), 0);
                }
                "before_initial_commit" => assert_eq!(row_count(&workspace, &owner), 0),
                "after_commit" => {
                    let (revision, payload) = raw(&workspace, &owner);
                    assert_eq!(revision, 1);
                    assert_eq!(payload["owner_epoch"], 1);
                }
                _ => unreachable!(),
            }
            let prior = workspace
                .db_path()
                .exists()
                .then(|| fs::read(workspace.db_path()).unwrap());
            assert_eq!(
                base.create_workspace(&workspace_id).err(),
                Some(PrivateStoreError::AlreadyExists)
            );
            assert!(
                workspace
                    .db_path()
                    .exists()
                    .then(|| fs::read(workspace.db_path()).unwrap())
                    == prior,
                "partial database was changed"
            );
            assert!(workspace.verify_marker(&expected).is_err());
            drop(owner);
            drop(workspace);
            // A partial root has no published marker, so even the checked
            // open_workspace capability must be refused. Never attempt
            // checked SQLite recovery of an interrupted initialization.
            assert!(base.open_workspace(&workspace_id).is_err());
        }
    }
    fn failed_recovery_and_explicit_reconcile(
        base: &PrivateBase,
        workspace_id: &str,
        launch_revision: i64,
        original_reserve: Receipt,
        original_activate: Receipt,
    ) {
        let expected = marker(workspace_id);
        for deny in ["opened_header", "before_recovery_commit", "after_commit"] {
            let workspace = base
                .open_workspace_checked(workspace_id, &expected)
                .unwrap();
            let owner = own(&workspace, true);
            let before = raw(&workspace, &owner);
            assert_eq!(before.0, launch_revision);
            assert_eq!(before.1["runs"][0]["phase"]["phase"], "launch_committed");
            let (result, calls) = recover(&workspace, &owner, workspace_id, Some(deny));
            assert_eq!(result.err(), Some(LedgerError::Storage));
            assert_eq!(calls.last(), Some(&deny));
            let after = raw(&workspace, &owner);
            if deny == "after_commit" {
                assert_eq!(after.0, launch_revision + 1);
                assert_eq!(after.1["owner_epoch"], 3);
                assert_eq!(after.1["runs"][0]["phase"]["phase"], "unknown");
            } else {
                assert!(after == before, "pre-CAS failure changed committed state");
            }
            workspace.verify_marker(&expected).unwrap();
            drop(owner);
            drop(workspace);
        }
        // Explicitly verified separate owner acquisition: inspect committed
        // uncertainty and exact original receipts only. Never auto retry a
        // new launch, reconstruct a permit or release the held slot.
        let workspace = base
            .open_workspace_checked(workspace_id, &expected)
            .unwrap();
        let owner = own(&workspace, true);
        let (result, calls) = recover(&workspace, &owner, workspace_id, None);
        let mut ledger = result.unwrap();
        assert_eq!(
            calls,
            [
                "before_open",
                "opened_header",
                "before_recovery_commit",
                "after_commit"
            ]
        );
        assert_eq!(ledger.status().unwrap().owner_epoch, 4);
        assert_eq!(ledger.active_slots(None), 1);
        assert_eq!(ledger.dispatch_commits(), 1);
        assert!(matches!(ledger.runs()[0].phase(), Phase::Unknown { .. }));
        let reserve_receipt = replayed(original_reserve);
        let activation_receipt = replayed(original_activate);
        assert_eq!(
            ledger.receipt(&req(1)).unwrap(),
            ReceiptStatus::Applied(reserve_receipt.clone())
        );
        assert_eq!(
            ledger.receipt(&req(2)).unwrap(),
            ReceiptStatus::Applied(activation_receipt)
        );
        let g = graph(workspace_id);
        let mut c = catalog(&g);
        let revision = ledger.revision();
        workspace.verify_ledger_paths(true).unwrap();
        let replay = ledger.reserve(req(1), spec(&mut c, &g), 1).unwrap();
        assert_eq!(replay.receipt, reserve_receipt);
        assert!(replay.prepared.is_none());
        assert_eq!(ledger.revision(), revision);
        assert_eq!(ledger.dispatch_commits(), 1);
        let before = wal_image(&workspace);
        ledger.fence_storage();
        assert_eq!(ledger.status().err(), Some(LedgerError::StaleRevision));
        assert_eq!(
            ledger.receipt(&req(1)).err(),
            Some(LedgerError::StaleRevision)
        );
        assert_eq!(
            ledger.checkpoint_checked(|_, _| panic!("fence must deny before callback")),
            Err(LedgerError::StaleRevision)
        );
        ledger.close().unwrap();
        assert_eq!(wal_image(&workspace), before);
        workspace.verify_ledger_paths(true).unwrap();
        workspace.verify_marker(&expected).unwrap();
        drop(owner);
        drop(workspace);
        eprintln!("AWB_NATIVE_FENCED_CLOSE_PRESERVED");
    }
    #[test]
    fn ledger_bridge_child() {
        if std::env::var(CHILD_KIND).as_deref() != Ok("suite") {
            return;
        }
        common::set_test_token_owner();
        let base_id = id();
        let base = PrivateBase::create_new_qa(&base_id).unwrap();
        let base_path = base.path().to_owned();
        let workspace_id = id();
        let (revision, reserve_receipt, activate_receipt) =
            positive_and_live_owner(&base, &base_id, &workspace_id);
        failed_initializations(&base);
        failed_recovery_and_explicit_reconcile(
            &base,
            &workspace_id,
            revision,
            reserve_receipt,
            activate_receipt,
        );
        // Only delete our exact freshly created, held and verified QA base
        // after all child/ledger/owner/root handles have closed. On a failure
        // above the test leaves fixture for runner diagnosis rather than
        // auto-removing an unverified path or adopting any partial root.
        drop(base);
        fs::remove_dir_all(base_path).unwrap();
        eprintln!("AWB_NATIVE_LEDGER_BRIDGE_COMPLETED");
    }
}
