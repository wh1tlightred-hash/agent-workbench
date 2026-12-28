#![cfg(all(windows, feature = "windows-private-store"))]
mod common;
use agent_workbench::host_lock::HostOwnership;
use awb_agent_contract::{
    AgentEvent, CapabilityManifest, ConnectorDescriptor, ConnectorMode, EventKind,
    FanoutGraphDraft, FanoutReviewGraph, Outcome, OutputChannel, ProcessObservation, ReviewCatalog,
    ReviewPlan, ReviewerNode, Role, RunReport, Sensitivity, WorkOrderDraft, WorkerNode, sha256,
};
use awb_windows_private_store::{PrivateBase, PrivateStoreError, StorageFile, WorkspaceMarker};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::Write,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    process::{Command, Stdio},
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_SHARING_VIOLATION, LocalFree},
    Security::{
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT,
            SetNamedSecurityInfoW,
        },
        DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION,
    },
};

const CHILD_ENV: &str = "AWB_PRIVATE_STORAGE_TEST_CHILD";
fn id() -> String {
    use std::fmt::Write;
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).unwrap();
    let mut out = String::new();
    for x in b {
        write!(out, "{x:02x}").unwrap();
    }
    out
}
fn connector(worker: bool) -> ConnectorDescriptor {
    ConnectorDescriptor {
        id: if worker {
            "awb-synthetic-artifact-worker".into()
        } else {
            "awb-synthetic-reviewer".into()
        },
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
fn graph(ws: &str) -> FanoutReviewGraph {
    FanoutReviewGraph::new(
        ws,
        "test-project",
        "test-goal",
        "test-run",
        FanoutGraphDraft {
            workers: vec![WorkerNode {
                job_id: 1,
                member_id: "worker-a".into(),
            }],
            reviewers: vec![ReviewerNode {
                job_id: 2,
                member_id: "reviewer-a".into(),
                worker_job_id: 1,
            }],
        },
        connector(true),
        connector(false),
        &sha256(b"deterministic test fixture"),
    )
    .unwrap()
}
fn report(graph: &FanoutReviewGraph, dispatch: &str, body: &str) -> RunReport {
    let mut c =
        ReviewCatalog::new(graph.workspace_epoch(), graph.project_id(), graph.goal_id()).unwrap();
    c.register_connector(graph.worker_descriptor().clone())
        .unwrap();
    c.register_connector(graph.reviewer_descriptor().clone())
        .unwrap();
    c.register_fanout_graph(graph).unwrap();
    let scope = graph.task_scope(1, 1).unwrap();
    let order = c
        .review_work_order(WorkOrderDraft {
            scope: scope.clone(),
            role: Role::Worker,
            title: "synthetic storage test".into(),
            instruction: "fixture:artifact-success".into(),
            acceptance: "deterministic test result".into(),
            depends: vec![],
            source_keys: vec![],
            handoff_keys: vec![],
        })
        .unwrap();
    let d = graph.worker_descriptor();
    let spec = c
        .approve_launch(order, &scope, (&d.id, &d.version, &d.profile), dispatch)
        .unwrap();
    let (w, mut gate) = c.start_synthetic(spec, &scope).unwrap();
    for (i, kind) in [
        EventKind::Session {
            session_id: "test-session".into(),
        },
        EventKind::Output {
            channel: OutputChannel::Agent,
            text: body.into(),
        },
        EventKind::Artifact {
            name: "result.txt".into(),
            bytes: body.len() as u64,
            sha256: sha256(body.as_bytes()),
        },
        EventKind::Final {
            outcome: Outcome::Completed,
        },
    ]
    .into_iter()
    .enumerate()
    {
        gate.push_line(
            &serde_json::to_vec(&AgentEvent {
                identity: w.identity.clone(),
                seq: i as u64 + 1,
                kind,
            })
            .unwrap(),
        )
        .unwrap();
    }
    gate.finish(ProcessObservation::ExitSuccess)
}

/// Deliberately change ONLY the allowed SID in the protected explicit
/// DACL of a synthetic fixture artifact (same FA mask/protection flags).
/// No application/user target or production repair.
fn inject_broad_acl(path: &Path) {
    let w: Vec<u16> = "D:P(A;;FA;;;WD)".encode_utf16().chain(Some(0)).collect();
    let mut sd = null_mut();
    // SAFETY: fixed test SDDL and valid pointer; returned SD freed below.
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        },
        0
    );
    let mut present = 0;
    let mut acl = null_mut();
    let mut defaulted = 0;
    // SAFETY: live descriptor, valid outputs; DACL points within descriptor.
    assert_ne!(
        unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut acl, &mut defaulted) },
        0
    );
    assert_ne!(present, 0);
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: generated known fixture-owned file, validated pointer and
    // live SD, changes only test file's DACL. No process token/global policy.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl,
            null_mut(),
        )
    };
    // SAFETY: free sole owned SD.
    unsafe {
        LocalFree(sd);
    }
    assert_eq!(rc, 0);
}

/// A DELETE-capable open must be denied by the live data-access pin,
/// not merely by an ACL or malformed target. All targets have full
/// current-user access and are independently renamed after releasing pins.
fn assert_delete_sharing_denied(path: &Path, directory: bool) {
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let err = OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT
                | if directory {
                    FILE_FLAG_BACKUP_SEMANTICS
                } else {
                    0
                },
        )
        .open(path)
        .expect_err("DELETE open must conflict with held data-access pin");
    assert_eq!(err.raw_os_error(), Some(ERROR_SHARING_VIOLATION as i32));
}

/// Independent actual FileIdInfo value for the native two-object
/// regression. This is not a path or content hash comparison.
fn native_file_id(file: &fs::File) -> (u64, [u8; 16]) {
    use std::mem::{MaybeUninit, size_of};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };
    let mut info = MaybeUninit::<FILE_ID_INFO>::uninit();
    // SAFETY: live file and exact documented matching output structure.
    assert_ne!(
        unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                info.as_mut_ptr().cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        },
        0
    );
    // SAFETY: successful API initialized the entire documented structure.
    let info = unsafe { info.assume_init() };
    (info.VolumeSerialNumber, info.FileId.Identifier)
}

/// Native NTFS junction fixture, no shell, no external/user-data target.
/// Target is the generated runner-owned sentinel directory.
fn create_junction(junction: &Path, target: &Path) {
    use windows_sys::Win32::{
        Foundation::GENERIC_WRITE,
        Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT},
        System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_REPARSE_POINT},
    };
    fs::create_dir(junction).unwrap();
    let target = target.to_str().expect("generated QA target UTF-16");
    let target_dos = target.strip_prefix(r"\\?\").unwrap_or(target);
    assert!(target_dos.as_bytes().get(1) == Some(&b':'));
    let substitute: Vec<_> = format!(r"\??\{}", target_dos).encode_utf16().collect();
    let print: Vec<_> = target_dos.encode_utf16().collect();
    let sub_len = u16::try_from(substitute.len() * 2).unwrap();
    let print_len = u16::try_from(print.len() * 2).unwrap();
    let print_offset = sub_len.checked_add(2).unwrap();
    let path_bytes = usize::from(print_offset) + usize::from(print_len) + 2;
    let data_len = u16::try_from(8 + path_bytes).unwrap();
    // REPARSE_DATA_BUFFER mount-point variant: common 8-byte header,
    // four u16 relative byte offsets/lengths, then both UTF-16 strings.
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&0xa0000003u32.to_le_bytes()); // IO_REPARSE_TAG_MOUNT_POINT
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.extend_from_slice(&0u16.to_le_bytes());
    for value in [0u16, sub_len, print_offset, print_len] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    for unit in substitute.into_iter().chain([0]).chain(print).chain([0]) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    assert_eq!(bytes.len(), usize::from(data_len) + 8);
    let dir = OpenOptions::new()
        .access_mode(GENERIC_WRITE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(junction)
        .unwrap();
    let mut returned = 0;
    // SAFETY: known test-owned empty directory, valid reparse buffer with
    // documented checked offsets/lengths, synchronous non-overlapped call.
    let ok = unsafe {
        DeviceIoControl(
            dir.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            bytes.as_ptr().cast(),
            bytes.len() as u32,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    };
    assert_ne!(
        ok,
        0,
        "native junction fixture: {}",
        std::io::Error::last_os_error()
    );
}

fn suite() {
    // This child contains all token adjustment and fixture file mutations.
    common::set_test_token_owner();
    let base_id = id();
    let base = PrivateBase::create_new_qa(&base_id).unwrap();
    let owned_base = base.path().to_owned();
    assert!(matches!(
        PrivateBase::create_new_qa(&base_id),
        Err(PrivateStoreError::AlreadyExists)
    ));
    assert!(matches!(
        PrivateBase::create_new_qa("../not-an-id"),
        Err(PrivateStoreError::InvalidId)
    ));
    // P1: isolate directory sharing. A fully private, empty artifacts
    // directory cannot be opened for DELETE or renamed while the guard
    // is live; after exact guard drop the same operation succeeds.
    let pin_id = id();
    let pin_ws = base.create_workspace(&pin_id).unwrap();
    let artifacts = pin_ws.root_path().join("artifacts");
    let moved = pin_ws.root_path().join("artifacts-rename-test");
    assert!(fs::read_dir(&artifacts).unwrap().next().is_none());
    assert_delete_sharing_denied(&artifacts, true);
    assert!(fs::rename(&artifacts, &moved).is_err());
    assert!(artifacts.is_dir() && !moved.exists());
    drop(pin_ws);
    fs::rename(&artifacts, &moved).unwrap();
    assert!(moved.is_dir() && !artifacts.exists());
    fs::write(moved.join("sentinel.txt"), b"directory identity").unwrap();
    fs::rename(&moved, &artifacts).unwrap();
    assert_eq!(
        fs::read(artifacts.join("sentinel.txt")).unwrap(),
        b"directory identity"
    );

    let ws_id = id();
    let ws = base.create_workspace(&ws_id).unwrap();
    assert!(matches!(
        base.create_workspace(&ws_id),
        Err(PrivateStoreError::AlreadyExists)
    ));
    assert!(ws.preflight_ledger_paths(false).is_ok());
    assert!(matches!(
        ws.verify_ledger_paths(false),
        Err(PrivateStoreError::Missing)
    ));

    // This test uses an inert owner-guarded placeholder DB to isolate file
    // primitives. Actual SQLite commit/checkpoints/marker-last proof in
    // ledger_bridge test; this is not evidence of a durable ledger CAS.
    // Fresh paths must reject every legal inherited companion without
    // opening or deleting it: exact sentinel survives each denial.
    let owner = HostOwnership::acquire(ws.db_path()).unwrap();
    assert_eq!(owner.db_path(), ws.db_path());
    for kind in [StorageFile::Wal, StorageFile::Shm, StorageFile::Journal] {
        let path = ws.fixed_path(kind);
        fs::write(&path, b"orphan sidecar sentinel").unwrap();
        assert_eq!(
            ws.preflight_ledger_paths(false),
            Err(PrivateStoreError::UnsafePath)
        );
        assert_eq!(
            ws.verify_ledger_paths(false),
            Err(PrivateStoreError::UnsafePath)
        );
        assert_eq!(fs::read(&path).unwrap(), b"orphan sidecar sentinel");
        assert!(!ws.db_path().exists());
        fs::remove_file(path).unwrap();
    }
    ws.verify_ledger_paths(false).unwrap();
    let mut db = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(ws.db_path())
        .unwrap();
    db.write_all(b"synthetic placeholder").unwrap();
    ws.verify_ledger_path_handle(StorageFile::Database, &db)
        .unwrap();
    drop(db);
    ws.verify_ledger_paths(true).unwrap();

    for kind in [StorageFile::Wal, StorageFile::Shm] {
        let path = ws.fixed_path(kind);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        ws.verify_ledger_paths(true).unwrap();
        fs::remove_file(path).unwrap();
    }

    // Strict WAL recovery rejects *any* preexisting rollback journal
    // before SQLite can interpret or remove it. This includes a private
    // nonempty regular file, a live or dangling file reparse point,
    // a directory, and a sharing-locked object. The sentinel bytes and
    // directory/reparse objects remain untouched after each denial.
    let journal = ws.fixed_path(StorageFile::Journal);
    let journal_sentinel = b"fixture rollback journal sentinel";
    fs::write(&journal, journal_sentinel).unwrap();
    assert_eq!(
        ws.preflight_ledger_paths(true),
        Err(PrivateStoreError::UnsafePath)
    );
    assert_eq!(
        ws.verify_ledger_paths(true),
        Err(PrivateStoreError::UnsafePath)
    );
    assert_eq!(fs::read(&journal).unwrap(), journal_sentinel);
    let exclusively_held = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(&journal)
        .unwrap();
    assert!(ws.preflight_ledger_paths(true).is_err());
    assert!(ws.verify_ledger_paths(true).is_err());
    drop(exclusively_held);
    assert_eq!(fs::read(&journal).unwrap(), journal_sentinel);
    fs::remove_file(&journal).unwrap();

    let journal_target = ws.root_path().join("journal-target-test");
    fs::write(&journal_target, journal_sentinel).unwrap();
    std::os::windows::fs::symlink_file(&journal_target, &journal).unwrap();
    assert_eq!(
        ws.preflight_ledger_paths(true),
        Err(PrivateStoreError::UnsafePath)
    );
    assert_eq!(
        ws.verify_ledger_paths(true),
        Err(PrivateStoreError::UnsafePath)
    );
    assert!(
        fs::symlink_metadata(&journal)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read(&journal_target).unwrap(), journal_sentinel);
    // Keep the link while its test-owned target is removed: no path
    // dereference may make this existing dangling reparse point absent.
    fs::remove_file(&journal_target).unwrap();
    assert_eq!(
        ws.preflight_ledger_paths(true),
        Err(PrivateStoreError::UnsafePath)
    );
    assert_eq!(
        ws.verify_ledger_paths(true),
        Err(PrivateStoreError::UnsafePath)
    );
    assert!(
        fs::symlink_metadata(&journal)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!journal_target.exists());
    fs::remove_file(&journal).unwrap();
    fs::create_dir(&journal).unwrap();
    assert_eq!(
        ws.preflight_ledger_paths(true),
        Err(PrivateStoreError::UnsafePath)
    );
    assert_eq!(
        ws.verify_ledger_paths(true),
        Err(PrivateStoreError::UnsafePath)
    );
    assert!(journal.is_dir());
    fs::remove_dir(&journal).unwrap();
    ws.verify_ledger_paths(true).unwrap();

    assert_eq!(
        ws.verify_ledger_paths(false),
        Err(PrivateStoreError::AlreadyExists)
    );
    // Sole invalid link is a sidecar alias, NOT a link to the valid main
    // DB. This prevents the DB single-link check hiding a missed WAL check.
    let wal = ws.fixed_path(StorageFile::Wal);
    let sidecar_source = ws.root_path().join("sidecar-source-test");
    fs::write(&sidecar_source, b"sidecar sentinel").unwrap();
    fs::hard_link(&sidecar_source, &wal).unwrap();
    assert_eq!(
        ws.verify_ledger_paths(true),
        Err(PrivateStoreError::UnsafePath)
    );
    assert_eq!(fs::read(&sidecar_source).unwrap(), b"sidecar sentinel");
    fs::remove_file(&wal).unwrap();
    fs::remove_file(&sidecar_source).unwrap();
    ws.verify_ledger_paths(true).unwrap();

    // Reparse target is itself a fully valid structurally private
    // workspace with an exact marker and the synthetic placeholder DB.
    // The bridge separately proves actual SQLite commit and close.
    let g = graph(&ws_id);
    let marker = WorkspaceMarker::new(ReviewPlan::Fanout(g.clone()), None).unwrap();
    ws.publish_marker(&marker).unwrap();
    drop(base.open_workspace_checked(&ws_id, &marker).unwrap());
    let trap_id = id();
    let trap = base.path().join(&trap_id);
    let outside = ws.root_path().to_owned();
    fs::write(outside.join("sentinel.txt"), b"untouched").unwrap();
    // Native actual symlink fixture failure is not silently skipped.
    std::os::windows::fs::symlink_dir(&outside, &trap).expect("native symlink fixture");
    assert_eq!(
        base.open_workspace(&trap_id).unwrap_err(),
        PrivateStoreError::UnsafePath
    );
    assert_eq!(
        fs::read(outside.join("sentinel.txt")).unwrap(),
        b"untouched"
    );
    fs::remove_dir(&trap).unwrap();
    let junction_id = id();
    let junction = base.path().join(&junction_id);
    create_junction(&junction, &outside);
    assert_eq!(
        base.open_workspace(&junction_id).unwrap_err(),
        PrivateStoreError::UnsafePath
    );
    assert_eq!(
        fs::read(outside.join("sentinel.txt")).unwrap(),
        b"untouched"
    );
    fs::remove_dir(&junction).unwrap();

    let body = "verified synthetic artifact body";
    // Isolate broad SID rejection, not an inherited/explicit protection
    // mismatch: exact private artifact first verifies, then replace the
    // single allow SID while retaining explicit protected DACL and mask.
    let broad_dispatch = id();
    let broad_result = report(&g, &broad_dispatch, body);
    let broad_receipt = broad_result.completion().unwrap();
    let broad = ws.publish_artifact(broad_receipt, body).unwrap();
    assert_eq!(ws.read_artifact(&broad, broad_receipt).unwrap(), body);
    let broad_path = ws
        .root_path()
        .join("artifacts")
        .join(format!("{broad_dispatch}.json"));
    inject_broad_acl(&broad_path);
    assert_eq!(
        ws.read_artifact(&broad, broad_receipt),
        Err(PrivateStoreError::UnsafeAcl)
    );
    fs::remove_file(broad_path).unwrap();
    let dispatch = id();
    let done = report(&g, &dispatch, body);
    let receipt = done.completion().unwrap();
    let published = ws.publish_artifact(receipt, body).unwrap();
    assert_eq!(ws.read_artifact(&published, receipt).unwrap(), body);
    assert_eq!(published.content_sha256(), sha256(body.as_bytes()));
    let final_path = ws
        .root_path()
        .join("artifacts")
        .join(format!("{dispatch}.json"));
    let original = fs::read(&final_path).unwrap();
    assert_eq!(sha256(&original), published.sha256());
    assert_eq!(original.len(), published.bytes());
    assert!(ws.publish_artifact(receipt, body).is_err());
    assert_eq!(fs::read(&final_path).unwrap(), original);

    // Distinct new dispatch targeting existing final, and existing stage.
    let collision = id();
    let collision_result = report(&g, &collision, body);
    let colliding_path = ws
        .root_path()
        .join("artifacts")
        .join(format!("{collision}.json"));
    fs::write(&colliding_path, b"do not replace").unwrap();
    assert!(
        ws.publish_artifact(collision_result.completion().unwrap(), body)
            .is_err()
    );
    assert_eq!(fs::read(&colliding_path).unwrap(), b"do not replace");
    let stage_id = id();
    let stage_result = report(&g, &stage_id, body);
    let stage_path = ws
        .root_path()
        .join("artifacts")
        .join(format!(".{stage_id}.pending"));
    fs::write(&stage_path, b"do not replace stage").unwrap();
    assert!(
        ws.publish_artifact(stage_result.completion().unwrap(), body)
            .is_err()
    );
    assert_eq!(fs::read(&stage_path).unwrap(), b"do not replace stage");
    assert!(
        !ws.root_path()
            .join("artifacts")
            .join(format!("{stage_id}.json"))
            .exists()
    );

    let link = ws.root_path().join("artifacts").join("extra-hardlink-test");
    fs::hard_link(&final_path, &link).unwrap();
    assert!(ws.read_artifact(&published, receipt).is_err());
    fs::remove_file(&link).unwrap();
    assert_eq!(ws.read_artifact(&published, receipt).unwrap(), body);
    let mut altered = original.clone();
    let len = altered.len();
    altered[len / 2] ^= 1;
    fs::write(&final_path, &altered).unwrap();
    assert!(ws.read_artifact(&published, receipt).is_err());
    fs::write(&final_path, &original).unwrap();
    assert_eq!(ws.read_artifact(&published, receipt).unwrap(), body);

    // Replace with byte-identical different protected file object; identity
    // proof must reject even though SHA, owner, ACL and size are valid.
    let other_id = id();
    let other = report(&g, &other_id, body);
    let other_receipt = other.completion().unwrap();
    let _other_publish = ws.publish_artifact(other_receipt, body).unwrap();
    let other_path = ws
        .root_path()
        .join("artifacts")
        .join(format!("{other_id}.json"));
    fs::write(&other_path, &original).unwrap();
    fs::remove_file(&final_path).unwrap();
    fs::rename(&other_path, &final_path).unwrap();
    assert_eq!(fs::read(&final_path).unwrap(), original);
    assert!(ws.read_artifact(&published, receipt).is_err());
    // DB identity stays bound across the verified actual create handle
    // and later checks. A distinct same-owner/inherited-ACL, byte-identical
    // object cannot replace the DB while the specific live pin remains.
    let db_path = ws.db_path().to_owned();
    let replacement = ws.root_path().join("replacement-db-test");
    let old_db = ws.root_path().join("old-db-test");
    let db_bytes = fs::read(&db_path).unwrap();
    fs::write(&replacement, &db_bytes).unwrap();
    let expected = fs::File::open(&db_path).unwrap();
    let alternate = fs::File::open(&replacement).unwrap();
    let actual_id = native_file_id(&expected);
    let alternate_id = native_file_id(&alternate);
    assert_eq!(actual_id.0, alternate_id.0);
    assert_ne!(actual_id.1, alternate_id.1);
    assert_eq!(fs::read(&replacement).unwrap(), db_bytes);
    ws.verify_ledger_path_handle(StorageFile::Database, &expected)
        .unwrap();
    // Separate precise error proves the actual object comparison was
    // performed before final path rejection, not merely wrong alias.
    assert_eq!(
        ws.verify_ledger_path_handle(StorageFile::Database, &alternate),
        Err(PrivateStoreError::PinMismatch)
    );
    drop(expected);
    drop(alternate);
    assert_delete_sharing_denied(&db_path, false);
    assert!(fs::rename(&db_path, &old_db).is_err());
    assert_eq!(fs::read(&db_path).unwrap(), db_bytes);
    assert_eq!(fs::read(&replacement).unwrap(), db_bytes);
    ws.verify_ledger_paths(true).unwrap();

    drop(owner);
    drop(ws);
    // Positive control proves no static ACL or malformed-file condition
    // caused the denial. No active workspace/DB capability survives.
    fs::rename(&db_path, &old_db).unwrap();
    fs::rename(&replacement, &db_path).unwrap();
    assert_eq!(fs::read(&db_path).unwrap(), db_bytes);
    fs::remove_file(&db_path).unwrap();
    fs::rename(&old_db, &db_path).unwrap();
    assert_eq!(fs::read(&db_path).unwrap(), db_bytes);
    drop(base);
    // Test-owned generated base only. All deliberately injected links removed
    // first; no arbitrary user paths/files are touched.
    fs::remove_dir_all(owned_base).unwrap();
    println!("AWB_NATIVE_PRIVATE_STORE_CHILD_COMPLETED");
}

#[test]
fn native_storage_suite() {
    if std::env::var_os(CHILD_ENV).is_some() {
        suite();
        return;
    }
    // Use a disposable self-test child for default owner adjustment; never
    // modify the parent test harness/process token or global account policy.
    let system_root = std::env::var_os("SystemRoot").expect("native SystemRoot");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "native_storage_suite", "--nocapture"])
        .env_clear()
        .env("SystemRoot", system_root)
        .env(CHILD_ENV, "1")
        .env(common::PARENT_TOKEN_ID_ENV, common::test_token_id())
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "native isolated child failed: {status}");
            println!("AWB_NATIVE_PRIVATE_STORE_PARENT_COMPLETED");
            break;
        }
        if Instant::now() >= deadline {
            let kill = child.kill();
            let reap_deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < reap_deadline {
                if let Some(status) = child.try_wait().expect("bounded child status") {
                    panic!(
                        "native storage child exceeded deadline; reaped {status}, kill={kill:?}"
                    );
                }
                thread::sleep(Duration::from_millis(25));
            }
            panic!("native storage child unresolved after bounded kill: {kill:?}");
        }
        thread::sleep(Duration::from_millis(25));
    }
}
