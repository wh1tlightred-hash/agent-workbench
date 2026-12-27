//! Synthetic-only external Agent CLI adapter. The only launch input is the
//! one-shot, already committed ledger worker carrying its exact reviewed
//! envelope. No user-provided executable, argv, shell, real provider or vault.
//! The trusted host binds the separately compiled fixture executable hash and
//! a private empty directory. This is not a sandbox or real external-agent API.
#![forbid(unsafe_code)]

use awb_agent_contract::{
    AgentEvent, CapabilityManifest, ConnectorDescriptor, ConnectorMode, EventKind, MAX_PAYLOAD,
    Outcome, OutputChannel, ProcessObservation, Sensitivity,
};
use awb_durable_agent_ledger::{
    Error as LedgerError, Ledger, Phase, Settlement, SyntheticWorker, Terminal,
};
pub use awb_owned_process::GroupSignalOutcome;
use awb_owned_process::{LocalStop, OwnedProcess, ProcessExit};
use ring::digest::{Context, SHA256};
use std::{
    collections::BTreeSet,
    fmt,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const MAX_STDOUT: usize = 128 * 1024;
pub const MAX_STDERR: usize = 16 * 1024;
const MAX_LINE: usize = 64 * 1024;
const MAX_BINARY: u64 = 64 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(10);
const DRAIN_GRACE: Duration = Duration::from_secs(1);
const STOP_GRACE: Duration = Duration::from_secs(1);
pub const FIXTURE_MARKER: &str = "WORKBENCH_SYNTHETIC_OK";

/// Fixed text-only route; no artifacts, shell/tools, private data or real
/// providers. The durable catalog/ledger must approve exactly this descriptor.
pub fn descriptor() -> ConnectorDescriptor {
    ConnectorDescriptor {
        id: "awb-synthetic-cli".into(),
        version: "v1".into(),
        profile: "isolated-fixture".into(),
        capabilities: CapabilityManifest {
            mode: ConnectorMode::SyntheticProcess,
            structured_events: true,
            supports_cancel: true,
            allowed_channels: BTreeSet::from([OutputChannel::Agent]),
            max_sensitivity: Sensitivity::Public,
            max_events: 64,
            max_output_bytes: 8192,
            max_artifacts: 0,
            timeout_ms: 3000,
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectorError {
    InvalidFixture,
    WrongDescriptor,
    InvalidEnvelope,
    Cancelled,
    TimedOut,
    Spawn,
    Unsupported,
    Input,
    Read,
    OutputLimit,
    DiagnosticLimit,
    Protocol,
    CleanupUnconfirmed,
}
impl fmt::Display for ConnectorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "synthetic connector: {self:?}")
    }
}
impl std::error::Error for ConnectorError {}
type Result<T> = std::result::Result<T, ConnectorError>;

/// Streaming hash over the trusted bundled fixture executable (not a caller
/// supplied credential or program). Same-user replacement races are outside
/// this preview's boundary; no path or fingerprint is accepted from a task.
pub fn fixture_digest(path: &Path) -> Result<[u8; 32]> {
    let mut file = File::open(path).map_err(|_| ConnectorError::InvalidFixture)?;
    let mut digest = Context::new(&SHA256);
    let mut total = 0u64;
    let mut bytes = [0u8; 8192];
    loop {
        let n = file
            .read(&mut bytes)
            .map_err(|_| ConnectorError::InvalidFixture)?;
        if n == 0 {
            break;
        }
        total = total
            .checked_add(n as u64)
            .ok_or(ConnectorError::InvalidFixture)?;
        if total > MAX_BINARY {
            return Err(ConnectorError::InvalidFixture);
        }
        digest.update(&bytes[..n]);
    }
    if total == 0 {
        return Err(ConnectorError::InvalidFixture);
    }
    digest
        .finish()
        .as_ref()
        .try_into()
        .map_err(|_| ConnectorError::InvalidFixture)
}

pub struct SyntheticConnector {
    fixture: PathBuf,
    fingerprint: [u8; 32],
    cwd: PathBuf,
}
impl fmt::Debug for SyntheticConnector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SyntheticConnector([REDACTED])")
    }
}
impl SyntheticConnector {
    /// Trusted orchestrator setup only: the exact canonical, approved fixture
    /// from this package. Do not expose this constructor to IPC/model input.
    pub fn new(fixture: &Path, fingerprint: [u8; 32], cwd: &Path) -> Result<Self> {
        if !fixture.is_absolute() || !cwd.is_absolute() {
            return Err(ConnectorError::InvalidFixture);
        }
        let canonical = fixture
            .canonicalize()
            .map_err(|_| ConnectorError::InvalidFixture)?;
        let workdir = cwd
            .canonicalize()
            .map_err(|_| ConnectorError::InvalidFixture)?;
        let valid_name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| {
                n == if cfg!(windows) {
                    "awb-mock-agent.exe"
                } else {
                    "awb-mock-agent"
                }
            });
        if !valid_name
            || canonical != fixture
            || workdir != cwd
            || !fs::symlink_metadata(&canonical)
                .map_err(|_| ConnectorError::InvalidFixture)?
                .is_file()
            || !fs::symlink_metadata(&workdir)
                .map_err(|_| ConnectorError::InvalidFixture)?
                .is_dir()
            || workdir
                .read_dir()
                .map_err(|_| ConnectorError::InvalidFixture)?
                .next()
                .is_some()
            || fixture_digest(&canonical)? != fingerprint
        {
            return Err(ConnectorError::InvalidFixture);
        }
        Ok(Self {
            fixture: canonical,
            fingerprint,
            cwd: workdir,
        })
    }

    /// Consumes the exact already admitted worker. Always returns that worker
    /// enclosed in an opaque result, including spawn failure or interruption;
    /// caller must settle it, not retry or drop the durable permit.
    pub fn run(&self, worker: SyntheticWorker, cancel: &AtomicBool) -> ConnectorRun {
        let mut run = ConnectorRun {
            worker,
            observation: ProcessObservation::Uncertain,
            text: None,
            error: None,
            spawned: false,
            lifecycle: ProcessLifecycle::default(),
        };
        let result = self.execute(&mut run, cancel);
        if let Err(error) = result {
            run.text = None;
            run.error = Some(error);
            run.observation = match error {
                ConnectorError::Cancelled => ProcessObservation::Interrupted,
                ConnectorError::TimedOut => ProcessObservation::TimedOut,
                _ => ProcessObservation::Uncertain,
            };
        }
        run
    }
    fn execute(&self, run: &mut ConnectorRun, cancel: &AtomicBool) -> Result<()> {
        let envelope = run.worker.envelope();
        if envelope.connector != descriptor() {
            return Err(ConnectorError::WrongDescriptor);
        }
        let deadline = Instant::now()
            .checked_add(Duration::from_millis(u64::from(
                envelope.connector.capabilities.timeout_ms,
            )))
            .ok_or(ConnectorError::TimedOut)?;
        check_signal(cancel, deadline)?;
        envelope
            .validate()
            .map_err(|_| ConnectorError::InvalidEnvelope)?;
        let wire = serde_json::to_vec(envelope).map_err(|_| ConnectorError::InvalidEnvelope)?;
        if wire.len() > MAX_PAYLOAD {
            return Err(ConnectorError::InvalidEnvelope);
        }
        if fixture_digest(&self.fixture)? != self.fingerprint
            || self
                .cwd
                .read_dir()
                .map_err(|_| ConnectorError::InvalidFixture)?
                .next()
                .is_some()
        {
            return Err(ConnectorError::InvalidFixture);
        }
        check_signal(cancel, deadline)?;
        let mut child = OwnedProcess::spawn_fixture(&self.fixture, &self.cwd).map_err(|e| {
            if e.kind() == io::ErrorKind::Unsupported {
                ConnectorError::Unsupported
            } else {
                ConnectorError::Spawn
            }
        })?;
        run.spawned = true;
        let result = supervise(&mut child, wire, deadline, cancel, &mut run.lifecycle);
        let (bytes, exit) = result?;
        check_signal(cancel, deadline)?;
        match parse_events(&mut run.worker, &bytes) {
            Ok(text) => run.text = Some(text),
            Err(error) => {
                // Invalid framing/unsupported event must poison the already
                // admitted gate even if it had previously seen a final event.
                let _ = run.worker.push_line(b"");
                return Err(error);
            }
        }
        check_signal(cancel, deadline)?;
        run.observation = if exit.success() {
            ProcessObservation::ExitSuccess
        } else {
            ProcessObservation::ExitFailure
        };
        Ok(())
    }
}

/// Opaque, non-clone worker result. Candidate text cannot escape before the
/// exact durable completion commit. No caller-supplied process observation.
pub struct ConnectorRun {
    worker: SyntheticWorker,
    observation: ProcessObservation,
    text: Option<String>,
    error: Option<ConnectorError>,
    spawned: bool,
    lifecycle: ProcessLifecycle,
}
impl fmt::Debug for ConnectorRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ConnectorRun([REDACTED])")
    }
}
impl ConnectorRun {
    pub fn process_spawned(&self) -> bool {
        self.spawned
    }
    /// Root exit observed before requesting group termination.
    pub fn root_exit_observed(&self) -> bool {
        self.lifecycle.root_exit_observed
    }
    /// Actual direct root reaped by explicit supervisor cleanup. No claim
    /// about descendants or external/provider effects.
    pub fn cleanup_root_reaped(&self) -> bool {
        self.lifecycle.group_signal.is_some()
    }
    pub fn cleanup_group_signal(&self) -> Option<GroupSignalOutcome> {
        self.lifecycle.group_signal
    }
    pub fn error(&self) -> Option<ConnectorError> {
        self.error
    }
    pub fn settle(
        self,
        ledger: &mut Ledger,
    ) -> std::result::Result<ConnectorSettlement, LedgerError> {
        let outcome = ledger.finish(self.worker, self.observation)?;
        let text = if outcome.phase
            == (Phase::Terminal {
                outcome: Terminal::Completed,
            })
            && outcome.report.is_some()
        {
            self.text.filter(|text| !text.trim().is_empty())
        } else {
            None
        };
        Ok(ConnectorSettlement {
            settlement: outcome,
            text,
            error: self.error,
            spawned: self.spawned,
            lifecycle: self.lifecycle,
        })
    }
}
pub struct ConnectorSettlement {
    pub settlement: Settlement,
    text: Option<String>,
    error: Option<ConnectorError>,
    spawned: bool,
    lifecycle: ProcessLifecycle,
}
impl ConnectorSettlement {
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
    pub fn process_spawned(&self) -> bool {
        self.spawned
    }
    /// Root exit observed before requesting group termination.
    pub fn root_exit_observed(&self) -> bool {
        self.lifecycle.root_exit_observed
    }
    /// Actual direct root reaped by explicit supervisor cleanup. No claim
    /// about descendants or external/provider effects.
    pub fn cleanup_root_reaped(&self) -> bool {
        self.lifecycle.group_signal.is_some()
    }
    pub fn cleanup_group_signal(&self) -> Option<GroupSignalOutcome> {
        self.lifecycle.group_signal
    }
    pub fn error(&self) -> Option<ConnectorError> {
        self.error
    }
}
impl fmt::Debug for ConnectorSettlement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ConnectorSettlement([REDACTED])")
    }
}

fn check_signal(cancel: &AtomicBool, deadline: Instant) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(ConnectorError::Cancelled)
    } else if Instant::now() >= deadline {
        Err(ConnectorError::TimedOut)
    } else {
        Ok(())
    }
}
fn parse_events(worker: &mut SyntheticWorker, bytes: &[u8]) -> Result<String> {
    if bytes.len() > MAX_STDOUT {
        return Err(ConnectorError::OutputLimit);
    }
    if bytes.is_empty() {
        return Err(ConnectorError::Protocol);
    }
    if !bytes.ends_with(b"\n") {
        return Err(ConnectorError::Protocol);
    }
    let max = worker.envelope().connector.capabilities.max_output_bytes as usize;
    let mut text = String::new();
    let mut completed_final = false;
    for line in bytes[..bytes.len() - 1].split(|b| *b == b'\n') {
        if line.is_empty() || line.len() > MAX_LINE {
            return Err(ConnectorError::Protocol);
        }
        let event: AgentEvent =
            serde_json::from_slice(line).map_err(|_| ConnectorError::Protocol)?;
        // Reject non-Agent channels and artifacts even if another route could
        // allow them. The shared gate owns exact identity, sequence, all
        // capability limits, terminal order and source/provenance bindings.
        match event.kind {
            EventKind::Output {
                channel: OutputChannel::Agent,
                text: delta,
            } => {
                if delta.len() > max.saturating_sub(text.len()) {
                    return Err(ConnectorError::OutputLimit);
                }
                text.push_str(&delta);
            }
            EventKind::Output { .. } | EventKind::Artifact { .. } => {
                return Err(ConnectorError::Protocol);
            }
            EventKind::Final {
                outcome: Outcome::Completed,
            } => completed_final = true,
            _ => {}
        }
        worker
            .push_line(line)
            .map_err(|_| ConnectorError::Protocol)?;
    }
    // Gate independently rejects missing or invalid final/meaningful output.
    // Never carry partial text beyond the process supervisor as evidence.
    if !completed_final {
        text.clear();
    }
    Ok(text)
}
enum IoDone {
    Input(Result<()>),
    Stdout(Result<Vec<u8>>),
    Stderr(Result<()>),
}
fn read_stdout(mut pipe: impl Read) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = pipe.read(&mut buf).map_err(|_| ConnectorError::Read)?;
        if n == 0 {
            return Ok(data);
        }
        if n > MAX_STDOUT - data.len() {
            return Err(ConnectorError::OutputLimit);
        }
        data.extend_from_slice(&buf[..n]);
    }
}
fn discard_stderr(mut pipe: impl Read) -> Result<()> {
    let mut count = 0usize;
    let mut buf = [0u8; 4096];
    loop {
        let n = pipe.read(&mut buf).map_err(|_| ConnectorError::Read)?;
        if n == 0 {
            return Ok(());
        }
        count = count
            .checked_add(n)
            .ok_or(ConnectorError::DiagnosticLimit)?;
        if count > MAX_STDERR {
            return Err(ConnectorError::DiagnosticLimit);
        }
    }
}
#[derive(Clone, Copy, Default)]
struct ProcessLifecycle {
    root_exit_observed: bool,
    // Stored only after the exact owned root was actually reaped. No claim
    // that all descendants or external effects have stopped.
    group_signal: Option<GroupSignalOutcome>,
}
fn stop(child: &mut OwnedProcess, lifecycle: &mut ProcessLifecycle) -> Result<()> {
    match child.stop_for(STOP_GRACE) {
        Ok(LocalStop::RootReaped { group }) => {
            lifecycle.group_signal = Some(group);
            Ok(())
        }
        _ => Err(ConnectorError::CleanupUnconfirmed),
    }
}
fn join_bounded(workers: Vec<JoinHandle<()>>) -> Result<()> {
    let deadline = Instant::now() + DRAIN_GRACE;
    while workers.iter().any(|w| !w.is_finished()) && Instant::now() < deadline {
        thread::sleep(POLL);
    }
    // Only the known cooperative fixture is permitted. If a pipe worker
    // cannot be joined within the bounded cleanup grace, do not block the
    // orchestrator and do not report success. A future real connector needs
    // OS-interruptible I/O and proven descendant containment before enabling.
    if workers.iter().any(|w| !w.is_finished()) {
        return Err(ConnectorError::CleanupUnconfirmed);
    }
    for worker in workers {
        worker
            .join()
            .map_err(|_| ConnectorError::CleanupUnconfirmed)?;
    }
    Ok(())
}
fn supervise(
    child: &mut OwnedProcess,
    wire: Vec<u8>,
    deadline: Instant,
    cancel: &AtomicBool,
    lifecycle: &mut ProcessLifecycle,
) -> Result<(Vec<u8>, ProcessExit)> {
    let (Some(mut input), Some(output), Some(errors)) =
        (child.take_stdin(), child.take_stdout(), child.take_stderr())
    else {
        stop(child, lifecycle)?;
        return Err(ConnectorError::Spawn);
    };
    let (tx, rx) = mpsc::sync_channel(3);
    let mut workers = Vec::with_capacity(3);
    let x = tx.clone();
    let input_worker = thread::Builder::new()
        .name("awb-fixture-input".into())
        .spawn(move || {
            let r = input.write_all(&wire).map_err(|_| ConnectorError::Input);
            drop(input);
            let _ = x.send(IoDone::Input(r));
        });
    match input_worker {
        Ok(w) => workers.push(w),
        Err(_) => {
            stop(child, lifecycle)?;
            return Err(ConnectorError::Spawn);
        }
    }
    let x = tx.clone();
    let stdout_worker = thread::Builder::new()
        .name("awb-fixture-output".into())
        .spawn(move || {
            let _ = x.send(IoDone::Stdout(read_stdout(output)));
        });
    match stdout_worker {
        Ok(w) => workers.push(w),
        Err(_) => {
            let cleanup = stop(child, lifecycle);
            let drained = join_bounded(workers);
            cleanup?;
            drained?;
            return Err(ConnectorError::Spawn);
        }
    }
    let stderr_worker = thread::Builder::new()
        .name("awb-fixture-diag".into())
        .spawn(move || {
            let _ = tx.send(IoDone::Stderr(discard_stderr(errors)));
        });
    match stderr_worker {
        Ok(w) => workers.push(w),
        Err(_) => {
            let cleanup = stop(child, lifecycle);
            let drained = join_bounded(workers);
            cleanup?;
            drained?;
            return Err(ConnectorError::Spawn);
        }
    }
    let mut bytes = None;
    let mut input_done = false;
    let mut stderr_done = false;
    let mut exit = None;
    let result = loop {
        if let Err(error) = check_signal(cancel, deadline) {
            break Err(error);
        }
        let mut pipe_error = None;
        while let Ok(done) = rx.try_recv() {
            let result = match done {
                IoDone::Input(r) => r.map(|()| input_done = true),
                IoDone::Stdout(r) => r.map(|v| bytes = Some(v)),
                IoDone::Stderr(r) => r.map(|()| stderr_done = true),
            };
            if let Err(error) = result {
                pipe_error = Some(error);
                break;
            }
        }
        if let Some(error) = pipe_error {
            break Err(error);
        }
        if exit.is_none() {
            match child.try_wait() {
                Ok(Some(observed)) => {
                    lifecycle.root_exit_observed = true;
                    // Do not join possibly inherited pipes until the owned
                    // group signal request is accepted or the kernel reports
                    // it absent, and the root has actually been reaped.
                    if let Err(error) = stop(child, lifecycle) {
                        break Err(error);
                    }
                    match child.try_wait() {
                        Ok(Some(reaped)) if reaped == observed => exit = Some(reaped),
                        _ => break Err(ConnectorError::CleanupUnconfirmed),
                    }
                }
                Ok(None) => {}
                Err(_) => break Err(ConnectorError::CleanupUnconfirmed),
            }
        }
        if input_done && stderr_done {
            if let Some(status) = exit {
                if let Some(data) = bytes.take() {
                    break Ok((data, status));
                }
            }
        }
        thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
    };
    let cleanup = if exit.is_some() {
        Ok(())
    } else {
        stop(child, lifecycle)
    };
    let drained = join_bounded(workers);
    cleanup?;
    drained?;
    result
}
