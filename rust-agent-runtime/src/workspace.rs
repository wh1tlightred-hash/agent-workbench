use agent_workbench::host_lock::HostOwnership;
use awb_agent_contract::{FixedReviewGraph, sha256};
use awb_durable_agent_ledger::{Ledger, Limits, RouteGrant};
use awb_synthetic_agent_cli::{
    artifact_worker_descriptor, descriptor, fixture_digest, reviewer_descriptor,
};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
pub(crate) const FORMAT: &str = "awb-synthetic-runtime-v1";
const DAG_FORMAT: &str = "awb-synthetic-dag-v1";
pub(crate) const PROJECT: &str = "synthetic-project";
pub(crate) const GOAL: &str = "synthetic-goal";
pub(crate) const RUN: &str = "synthetic-run";
pub(crate) const WORKER_MEMBER: &str = "synthetic-producer";
pub(crate) const REVIEWER_MEMBER: &str = "synthetic-reviewer";
const MARKER: &str = "workspace.json";
const LEDGER: &str = "ledger.sqlite";
const WORKDIR: &str = "fixture-workdir";
const ARTIFACTS: &str = "artifacts";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceError {
    UnsupportedPlatform,
    InvalidPath,
    AlreadyExists,
    Fixture,
    InvalidMarker,
    Storage,
    Ownership,
}
impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "synthetic workspace: {self:?}")
    }
}
impl std::error::Error for WorkspaceError {}

#[derive(Clone, Serialize, Deserialize, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Marker {
    pub format: String,
    pub workspace_id: String,
    pub fixture_sha256: String,
    pub connector_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_sha256: Option<String>,
}
pub(crate) fn hex(bytes: &[u8]) -> String {
    use fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(&mut s, "{b:02x}").expect("write to string");
    }
    s
}
pub(crate) fn random_id() -> Result<String, WorkspaceError> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| WorkspaceError::Storage)?;
    Ok(hex(&b))
}
fn valid_hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn plain(path: &Path, dir: bool) -> Result<(), WorkspaceError> {
    let m = fs::symlink_metadata(path).map_err(|_| WorkspaceError::InvalidPath)?;
    if m.file_type().is_symlink() || (if dir { !m.is_dir() } else { !m.is_file() }) {
        return Err(WorkspaceError::InvalidPath);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(WorkspaceError::InvalidPath);
        }
    }
    #[cfg(unix)]
    if !dir {
        use std::os::unix::fs::MetadataExt;
        if m.nlink() != 1 {
            return Err(WorkspaceError::InvalidPath);
        }
    }
    Ok(())
}
// Private synthetic workspace data must remain owned by the current effective
// user and inaccessible to group/other. This is an additional open-time
// defense, not a filesystem sandbox or guarantee against a hostile same UID.
pub(crate) fn private_owned(path: &Path, dir: bool) -> Result<(), WorkspaceError> {
    plain(path, dir)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path).map_err(|_| WorkspaceError::InvalidPath)?;
        // SAFETY: geteuid has no arguments or memory accesses and cannot fail.
        let uid = unsafe { libc::geteuid() };
        let mode = if dir { 0o700 } else { 0o600 };
        if meta.uid() != uid || meta.mode() & 0o7777 != mode {
            return Err(WorkspaceError::InvalidPath);
        }
    }
    Ok(())
}
fn private_ledger_paths(root: &Path, require_db: bool) -> Result<(), WorkspaceError> {
    let db = root.join(LEDGER);
    if require_db {
        private_owned(&db, false)?;
    }
    for suffix in [".awb-host.lock", "-wal", "-shm", "-journal"] {
        let path = root.join(format!("{LEDGER}{suffix}"));
        match fs::symlink_metadata(&path) {
            Ok(_) => private_owned(&path, false)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err(WorkspaceError::InvalidPath),
        }
    }
    Ok(())
}
fn create_private_dir(path: &Path) -> Result<(), WorkspaceError> {
    let b = fs::DirBuilder::new();
    #[cfg(unix)]
    let b = {
        use std::os::unix::fs::DirBuilderExt;
        let mut b = b;
        b.mode(0o700);
        b
    };
    b.create(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            WorkspaceError::AlreadyExists
        } else {
            WorkspaceError::Storage
        }
    })?;
    private_owned(path, true)
}
pub(crate) fn fixed_fixture() -> Result<(PathBuf, [u8; 32]), WorkspaceError> {
    let exe = std::env::current_exe()
        .map_err(|_| WorkspaceError::Fixture)?
        .canonicalize()
        .map_err(|_| WorkspaceError::Fixture)?;
    let fixture = exe
        .parent()
        .ok_or(WorkspaceError::Fixture)?
        .join(if cfg!(windows) {
            "awb-mock-agent.exe"
        } else {
            "awb-mock-agent"
        });
    plain(&fixture, false).map_err(|_| WorkspaceError::Fixture)?;
    let canonical = fixture
        .canonicalize()
        .map_err(|_| WorkspaceError::Fixture)?;
    if canonical != fixture {
        return Err(WorkspaceError::Fixture);
    }
    let digest = fixture_digest(&fixture).map_err(|_| WorkspaceError::Fixture)?;
    Ok((fixture, digest))
}
fn connector_hash(dag: bool) -> Result<String, WorkspaceError> {
    let bytes = if dag {
        serde_json::to_vec(&(artifact_worker_descriptor(), reviewer_descriptor()))
    } else {
        serde_json::to_vec(&descriptor())
    }
    .map_err(|_| WorkspaceError::Storage)?;
    Ok(sha256(&bytes))
}
fn graph_for(workspace_id: &str, fixture_sha256: &str) -> Result<FixedReviewGraph, WorkspaceError> {
    FixedReviewGraph::new(
        workspace_id,
        PROJECT,
        GOAL,
        RUN,
        WORKER_MEMBER,
        REVIEWER_MEMBER,
        artifact_worker_descriptor(),
        reviewer_descriptor(),
        fixture_sha256,
    )
    .map_err(|_| WorkspaceError::InvalidMarker)
}
fn graph_hash(graph: Option<&FixedReviewGraph>) -> Result<Option<String>, WorkspaceError> {
    graph
        .map(|g| g.digest().map_err(|_| WorkspaceError::InvalidMarker))
        .transpose()
}
fn write_marker(root: &Path, marker: &Marker) -> Result<(), WorkspaceError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options
        .open(root.join(MARKER))
        .map_err(|_| WorkspaceError::Storage)?;
    let bytes = serde_json::to_vec(marker).map_err(|_| WorkspaceError::Storage)?;
    f.write_all(&bytes)
        .and_then(|_| f.sync_all())
        .map_err(|_| WorkspaceError::Storage)
}
/// Explicitly creates a NEW private synthetic workspace. A partial directory
/// or existing file is never deleted/adopted: choose a fresh path on failure.
pub fn initialize(root: &Path) -> Result<Marker, WorkspaceError> {
    initialize_with_mode(root, false)
}
/// Create a separate workspace with the one fixed two-node collaboration graph.
/// No task list, roles, executable, input path, or external connector may be supplied.
pub fn initialize_dag(root: &Path) -> Result<Marker, WorkspaceError> {
    initialize_with_mode(root, true)
}
fn initialize_with_mode(root: &Path, dag: bool) -> Result<Marker, WorkspaceError> {
    if !cfg!(target_os = "linux") {
        return Err(WorkspaceError::UnsupportedPlatform);
    }
    let (_, digest) = fixed_fixture()?;
    let workspace_id = random_id()?;
    let fixture_sha256 = hex(&digest);
    let graph = if dag {
        Some(graph_for(&workspace_id, &fixture_sha256)?)
    } else {
        None
    };
    let marker = Marker {
        format: if dag {
            DAG_FORMAT.into()
        } else {
            FORMAT.into()
        },
        workspace_id,
        fixture_sha256,
        connector_sha256: connector_hash(dag)?,
        graph_sha256: graph_hash(graph.as_ref())?,
    };
    create_private_dir(root)?;
    let root = root
        .canonicalize()
        .map_err(|_| WorkspaceError::InvalidPath)?;
    create_private_dir(&root.join(WORKDIR))?;
    create_private_dir(&root.join(ARTIFACTS))?;
    let lock = HostOwnership::acquire(root.join(LEDGER)).map_err(|_| WorkspaceError::Ownership)?;
    private_ledger_paths(&root, false)?;
    let limits = Limits {
        per_project: 2,
        global: 2,
    };
    let ledger = if let Some(plan) = graph {
        let worker = RouteGrant::synthetic(&artifact_worker_descriptor(), 1)
            .map_err(|_| WorkspaceError::InvalidMarker)?;
        let reviewer = RouteGrant::synthetic(&reviewer_descriptor(), 1)
            .map_err(|_| WorkspaceError::InvalidMarker)?;
        Ledger::create_with_plan(
            lock.db_path(),
            &marker.workspace_id,
            limits,
            vec![worker, reviewer],
            plan,
        )
    } else {
        let grant =
            RouteGrant::synthetic(&descriptor(), 1).map_err(|_| WorkspaceError::InvalidMarker)?;
        Ledger::create(lock.db_path(), &marker.workspace_id, limits, vec![grant])
    }
    .map_err(|_| WorkspaceError::Storage)?;
    private_ledger_paths(&root, true)?;
    write_marker(&root, &marker)?;
    private_owned(&root.join(MARKER), false)?;
    drop(ledger);
    drop(lock);
    Ok(marker)
}
pub(crate) struct OpenWorkspace {
    pub marker: Marker,
    pub graph: Option<FixedReviewGraph>,
    pub fixture: PathBuf,
    pub fingerprint: [u8; 32],
    pub workdir: PathBuf,
    pub artifacts: PathBuf,
    pub ledger: Ledger,
    pub _ownership: HostOwnership,
}
pub(crate) fn reopen(root: &Path) -> Result<OpenWorkspace, WorkspaceError> {
    if !cfg!(target_os = "linux") {
        return Err(WorkspaceError::UnsupportedPlatform);
    }
    private_owned(root, true)?;
    let root = root
        .canonicalize()
        .map_err(|_| WorkspaceError::InvalidPath)?;
    let marker_path = root.join(MARKER);
    private_owned(&marker_path, false)?;
    let mut bytes = Vec::new();
    File::open(marker_path)
        .map_err(|_| WorkspaceError::InvalidMarker)?
        .take(4097)
        .read_to_end(&mut bytes)
        .map_err(|_| WorkspaceError::InvalidMarker)?;
    if bytes.len() > 4096 {
        return Err(WorkspaceError::InvalidMarker);
    }
    let marker: Marker =
        serde_json::from_slice(&bytes).map_err(|_| WorkspaceError::InvalidMarker)?;
    let dag = match marker.format.as_str() {
        FORMAT => false,
        DAG_FORMAT => true,
        _ => return Err(WorkspaceError::InvalidMarker),
    };
    if !valid_hex(&marker.workspace_id, 32)
        || !valid_hex(&marker.fixture_sha256, 64)
        || marker.connector_sha256 != connector_hash(dag)?
    {
        return Err(WorkspaceError::InvalidMarker);
    }
    let graph = if dag {
        Some(graph_for(&marker.workspace_id, &marker.fixture_sha256)?)
    } else {
        None
    };
    if marker.graph_sha256 != graph_hash(graph.as_ref())? {
        return Err(WorkspaceError::InvalidMarker);
    }
    let (fixture, fingerprint) = fixed_fixture()?;
    if marker.fixture_sha256 != hex(&fingerprint) {
        return Err(WorkspaceError::Fixture);
    }
    let workdir = root.join(WORKDIR);
    let artifacts = root.join(ARTIFACTS);
    private_owned(&workdir, true)?;
    private_owned(&artifacts, true)?;
    if workdir
        .read_dir()
        .map_err(|_| WorkspaceError::InvalidPath)?
        .next()
        .is_some()
    {
        return Err(WorkspaceError::InvalidPath);
    }
    private_ledger_paths(&root, true)?;
    let ownership =
        HostOwnership::acquire(root.join(LEDGER)).map_err(|_| WorkspaceError::Ownership)?;
    // Reject a widened lock/sidecar before opening/recovery. The cooperating
    // owner lock also prevents another live host from changing the ledger.
    private_ledger_paths(&root, true)?;
    let ledger =
        Ledger::recover_with_plan(ownership.db_path(), &marker.workspace_id, graph.as_ref())
            .map_err(|_| WorkspaceError::Storage)?;
    Ok(OpenWorkspace {
        marker,
        graph,
        fixture,
        fingerprint,
        workdir,
        artifacts,
        ledger,
        _ownership: ownership,
    })
}
