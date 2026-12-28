//! Narrow standalone **dedicated-process-only** host transport. This module
//! accepts a typed bounded request, not commands, runtime authority, paths
//! from the request, or ambient environment. On unconfirmed lifetime cleanup
//! it fail-stops its own dedicated process; do NOT embed in Tauri.
use crate::{digest, native, pipes};
use awb_windows_supervisor_protocol::{self as protocol, LaunchStage, Receipt, RunRequest};
use pipes::SyncPipe;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
const FIXTURE_PIN: Option<&str> = option_env!("AWB_FIXED_MOCK_AGENT_SHA256");
const HELPER_PIN: Option<&str> = option_env!("AWB_FIXED_WIN_SUPERVISOR_SHA256");
const HELPER: &str = "awb-win-synthetic-supervisor.exe";
const FIXTURE: &str = "awb-mock-agent.exe";
fn decode_pin(pin: Option<&str>) -> io::Result<[u8; 32]> {
    let s = pin.ok_or_else(|| io::Error::other("not build enrolled"))?;
    if s.len() != 64
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(io::Error::other("invalid build enrollment"));
    }
    let mut out = [0; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(io::Error::other)?;
    }
    Ok(out)
}
/// Trusted one-shot installation binding, never constructed by IPC/task data.
pub struct EnrolledHelper {
    helper: PathBuf,
    cwd: PathBuf,
    fixture_pin: [u8; 32],
    _helper_guard: File,
    _fixture_guard: File,
    pause: Option<TestPause>,
}
impl EnrolledHelper {
    pub fn open(trusted_bundle: &Path, private_empty_cwd: &Path) -> io::Result<Self> {
        native::exact_dir(trusted_bundle)?;
        native::exact_dir(private_empty_cwd)?;
        if private_empty_cwd.read_dir()?.next().is_some() {
            return Err(io::Error::other("expected empty private cwd"));
        }
        let helper = trusted_bundle.join(HELPER);
        let fixture = trusted_bundle.join(FIXTURE);
        let helper_guard = digest::validated_file(&helper)?;
        let fixture_guard = digest::validated_file(&fixture)?;
        let helper_pin = decode_pin(HELPER_PIN)?;
        let fixture_pin = decode_pin(FIXTURE_PIN)?;
        if digest::digest_file(&helper_guard)? != digest::hex(&helper_pin)
            || digest::digest_file(&fixture_guard)? != digest::hex(&fixture_pin)
        {
            return Err(io::Error::other("fixed binary enrollment mismatch"));
        }
        Ok(Self {
            helper,
            cwd: private_empty_cwd.to_owned(),
            fixture_pin,
            _helper_guard: helper_guard,
            _fixture_guard: fixture_guard,
            pause: None,
        })
    }
    /// Test-host-only bounded synchronization seam. Does not authorize a Run.
    #[doc(hidden)]
    pub fn with_test_pause(mut self, pause: TestPause) -> Self {
        self.pause = Some(pause);
        self
    }
    /// Dedicated host only. A timeout/cancel is never completion authority;
    /// this experimental test-host feature fail-stops its own dedicated process
    /// if cleanup cannot be verified. Never load into Tauri.
    pub fn run_dedicated(self, request: RunRequest, cancel: Arc<AtomicBool>) -> Observation {
        self.run_inner(request, cancel, None)
    }
    #[doc(hidden)]
    pub fn run_test_dedicated(self, request: RunRequest, action: TestAction) -> Observation {
        self.run_inner(request, Arc::new(AtomicBool::new(false)), Some(action))
    }
    fn run_inner(
        mut self,
        request: RunRequest,
        cancel: Arc<AtomicBool>,
        test: Option<TestAction>,
    ) -> Observation {
        let start = Instant::now();
        let execution_deadline = start + Duration::from_millis(request.timeout_ms() as u64);
        let standard = test.is_none();
        let mut parent_cancelled = standard && cancel.load(Ordering::Acquire);
        let mut parent_expired = standard && Instant::now() >= execution_deadline;
        let mut stage = LaunchStage::NeverCreated;
        if request.fixture_sha256() != self.fixture_pin || parent_cancelled || parent_expired {
            return Observation::no_receipt(stage, parent_cancelled, parent_expired);
        }
        if matches!(
            test,
            Some(
                TestAction::ObserveDeath
                    | TestAction::ObserveForce
                    | TestAction::PartialCancel
                    | TestAction::BadCancel
            )
        ) && !cfg!(feature = "windows-qa-fixture")
        {
            return Observation::no_receipt(stage, false, false);
        }
        let p = match native::spawn(&self.helper, &self.cwd, &mut stage) {
            Ok(p) => p,
            Err(_) => return Observation::no_receipt(stage, parent_cancelled, parent_expired),
        };
        let verified = native::verified(&p);
        let native::Suspended {
            job,
            root,
            primary,
            input,
            output,
            error,
        } = p;
        if !verified {
            native::stop_unassigned_root(&root);
            let s = native::stop_tree(&job, &root);
            if !s.confirmed {
                std::process::exit(101)
            }
            return Observation::no_receipt(stage, parent_cancelled, parent_expired);
        }
        let pause_ok =
            take_pause(&mut self.pause, PausePoint::BeforeResume).is_none_or(TestPause::wait);
        parent_cancelled |= standard && cancel.load(Ordering::Acquire);
        parent_expired |= standard && Instant::now() >= execution_deadline;
        if !pause_ok || parent_cancelled || parent_expired {
            let s = native::stop_tree(&job, &root);
            if !s.confirmed {
                std::process::exit(101)
            }
            return Observation::no_receipt(stage, parent_cancelled, parent_expired);
        }
        // QA observer records exact source HANDLE values from this dedicated
        // driver only; test observer duplicates process/write-pipe handles,
        // NEVER the outer Job (which must die with this owning driver).
        if matches!(
            test,
            Some(TestAction::ObserveDeath | TestAction::ObserveForce)
        ) {
            let base = self.helper.parent().expect("fixed bundle root");
            if write_marker(
                &base.join("outer-observer"),
                format!(
                    "{} {}\n",
                    root.as_raw_handle() as usize,
                    input.as_raw_handle() as usize
                )
                .as_bytes(),
            )
            .is_err()
            {
                let s = native::stop_tree(&job, &root);
                if !s.confirmed {
                    std::process::exit(101)
                }
                return Observation::no_receipt(stage, false, false);
            }
        }
        stage = LaunchStage::MayHaveRun;
        if !native::resume(&primary) {
            let s = native::stop_tree(&job, &root);
            if !s.confirmed {
                std::process::exit(101)
            }
            return Observation::no_receipt(stage, parent_cancelled, parent_expired);
        }
        stage = LaunchStage::RunningObserved;
        drop(primary);
        let request = Arc::new(request);
        let action_flag = Arc::new(AtomicU8::new(0));
        let abort_run = Arc::new(AtomicBool::new(false));
        let run_complete = Arc::new(AtomicBool::new(false));
        let run_bytes = Arc::new(AtomicUsize::new(0));
        let control_sent = Arc::new(AtomicBool::new(false));
        let state = action_flag.clone();
        let sent = control_sent.clone();
        let abort = abort_run.clone();
        let complete = run_complete.clone();
        let bytes = run_bytes.clone();
        let r = request.clone();
        let writer_cancel = cancel.clone();
        let pause_before = take_pause(&mut self.pause, PausePoint::BeforeRunWrite);
        let pause_after = take_pause(&mut self.pause, PausePoint::AfterFirstRunChunk);
        let writer = thread::Builder::new()
            .name("awb-parent-writer".into())
            .spawn(move || {
                let mut pipe = GatedRunWriter {
                    pipe: SyncPipe::new(input),
                    abort,
                    cancel: writer_cancel,
                    deadline: standard.then_some(execution_deadline),
                    count: bytes,
                    pause_after,
                };
                if !pause_before.is_none_or(TestPause::wait)
                    || protocol::write_run(&mut pipe, &r).is_err()
                {
                    return false;
                }
                // Complete means all bytes sent and gated flush passed. Anything
                // less is possibly partial; no Cancel bytes may follow a prefix.
                complete.store(true, Ordering::Release);
                let mut pipe = pipe.pipe;
                let mut cancel_sent = false;
                loop {
                    match state.load(Ordering::Acquire) {
                        1 if !cancel_sent => {
                            if protocol::write_cancel(&mut pipe, r.nonce()).is_err() {
                                return false;
                            }
                            cancel_sent = true;
                            sent.store(true, Ordering::Release);
                        }
                        4 if !cancel_sent => {
                            // QA-only partial fixed Cancel header prefix,
                            // then deliberately hold control write endpoint.
                            if pipe.write_all(&protocol::MAGIC[..5]).is_err() {
                                return false;
                            }
                            cancel_sent = true;
                            sent.store(true, Ordering::Release);
                        }
                        5 if !cancel_sent => {
                            // QA-only structurally valid foreign nonce.
                            let mut nonce = r.nonce();
                            nonce[0] ^= 1;
                            if protocol::write_cancel(&mut pipe, nonce).is_err() {
                                return false;
                            }
                            cancel_sent = true;
                            sent.store(true, Ordering::Release);
                        }
                        2 | 3 => return true,
                        _ => {}
                    }
                    thread::sleep(pipes::POLL)
                }
            })
            .unwrap_or_else(|_| std::process::exit(101));
        let r = request.clone();
        let response = thread::Builder::new()
            .name("awb-parent-receipt".into())
            .spawn(move || {
                let mut stream = BoundedReader {
                    inner: SyncPipe::new(output),
                    count: 0,
                    cap: protocol::MAX_RECEIPT_FRAME,
                    eof: false,
                };
                let receipt = protocol::read_receipt(&mut stream, &r).ok();
                let receipt = receipt.filter(|_| protocol::ensure_eof(&mut stream).is_ok());
                if !stream.eof {
                    let mut buf = [0; 4096];
                    while matches!(stream.read(&mut buf),Ok(n) if n!=0) {}
                }
                (receipt, stream.eof)
            })
            .unwrap_or_else(|_| std::process::exit(101));
        let diagnostics = thread::Builder::new()
            .name("awb-parent-diagnostics".into())
            .spawn(move || {
                let mut s = BoundedReader {
                    inner: SyncPipe::new(error),
                    count: 0,
                    cap: 4096,
                    eof: false,
                };
                let mut b = [0; 256];
                while matches!(s.read(&mut b),Ok(n) if n!=0) {}
                (s.count, s.eof)
            })
            .unwrap_or_else(|_| std::process::exit(101));
        let absolute = start + Duration::from_secs(12);
        let mut acted = false;
        let mut saw_nested = false;
        let mut forced = false;
        let mut forced_live_nested = false;
        let mut natural = None;
        let mut cancel_grace = None;
        let mut pause_failed = false;
        loop {
            // Current, not merely historical, liveness proof for intentional force-stop.
            let root_live = matches!(native::signaled(&root), Ok(false));
            let nested_now = root_live && native::active(&job).is_ok_and(|n| n >= 2);
            saw_nested |= nested_now;
            if let Some(action) = test {
                if !acted && nested_now && start.elapsed() > Duration::from_millis(120) {
                    match action {
                        TestAction::None | TestAction::ObserveDeath => {}
                        TestAction::Cancel if run_complete.load(Ordering::Acquire) => {
                            action_flag.store(1, Ordering::Release);
                            acted = true;
                        }
                        TestAction::Eof if run_complete.load(Ordering::Acquire) => {
                            action_flag.store(2, Ordering::Release);
                            acted = true;
                        }
                        TestAction::PartialCancel if run_complete.load(Ordering::Acquire) => {
                            action_flag.store(4, Ordering::Release);
                            acted = true;
                        }
                        TestAction::BadCancel if run_complete.load(Ordering::Acquire) => {
                            action_flag.store(5, Ordering::Release);
                            acted = true;
                        }
                        TestAction::Kill => {
                            acted = true;
                            forced = true;
                            forced_live_nested = true;
                            break;
                        }
                        TestAction::ObserveForce
                            if self
                                .helper
                                .parent()
                                .is_some_and(|p| p.join("observer-release").is_file()) =>
                        {
                            // Independent observer acquired exact live handles.
                            if matches!(native::signaled(&root), Ok(false))
                                && native::active(&job).is_ok_and(|n| n >= 2)
                            {
                                acted = true;
                                forced = true;
                                forced_live_nested = true;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
            } else {
                parent_cancelled |= cancel.load(Ordering::Acquire);
                parent_expired |= Instant::now() >= execution_deadline;
                if !acted && (parent_cancelled || parent_expired) {
                    acted = true;
                    abort_run.store(true, Ordering::Release);
                    if run_complete.load(Ordering::Acquire) {
                        action_flag.store(1, Ordering::Release);
                    } else {
                        action_flag.store(2, Ordering::Release);
                    }
                    cancel_grace = Some(Instant::now() + Duration::from_secs(4));
                }
                if acted && !run_complete.load(Ordering::Acquire) && !writer.is_finished() {
                    let _ = pipes::cancel_io(&writer);
                }
                if cancel_grace.is_some_and(|end| Instant::now() >= end) {
                    forced = true;
                    break;
                }
            }
            match native::exit_code(&root) {
                Ok(Some(code)) => {
                    natural = Some(code);
                    if !take_pause(&mut self.pause, PausePoint::AfterHelperExit)
                        .is_none_or(TestPause::wait)
                    {
                        pause_failed = true;
                    }
                    // Recheck at root exit and again at final handoff.
                    parent_cancelled |= standard && cancel.load(Ordering::Acquire);
                    parent_expired |= standard && Instant::now() >= execution_deadline;
                    break;
                }
                Ok(None) => {}
                Err(_) => {
                    forced = true;
                    break;
                }
            }
            if Instant::now() >= absolute {
                forced = true;
                break;
            }
            thread::sleep(pipes::POLL);
        }
        let stopped = native::stop_tree(&job, &root);
        abort_run.store(true, Ordering::Release);
        action_flag.store(3, Ordering::Release);
        let end = Instant::now() + Duration::from_secs(2);
        let w = pipes::wait_join(&writer, end, true);
        let r = pipes::wait_join(&response, end, false);
        let e = pipes::wait_join(&diagnostics, end, false);
        if !(w && r && e) {
            eprintln!("unconfirmed outer helper actor cleanup");
            std::process::exit(101)
        }
        let request_written =
            writer.join().unwrap_or(false) && run_complete.load(Ordering::Acquire);
        let (mut receipt, response_eof) = response.join().unwrap_or((None, false));
        let (diagnostic_count, diagnostic_eof) = diagnostics.join().unwrap_or((0, false));
        let clean = stopped.confirmed
            && matches!(native::active(&job), Ok(0))
            && matches!(native::signaled(&root), Ok(true))
            && response_eof
            && diagnostic_eof;
        if !clean {
            eprintln!("outer job/pipe cleanup unconfirmed");
            std::process::exit(102)
        }
        let transport_receipt_observed = receipt.is_some();
        // Explicit standard delivery cutoff after all joins. The ledger owner
        // must independently recheck its own cancel/authority before commit.
        parent_cancelled |= standard && cancel.load(Ordering::Acquire);
        parent_expired |= standard && Instant::now() >= execution_deadline;
        if forced
            || natural != Some(0)
            || parent_cancelled
            || parent_expired
            || !request_written
            || diagnostic_count != 0
            || pause_failed
        {
            receipt = None;
        }
        Observation {
            stage,
            receipt,
            natural,
            clean,
            forced,
            forced_live_nested,
            acted,
            saw_nested,
            request_written,
            run_bytes_written: run_bytes.load(Ordering::Acquire),
            transport_receipt_observed,
            control_sent: control_sent.load(Ordering::Acquire),
            diagnostic_count,
            response_eof,
            diagnostic_eof,
            parent_cancelled,
            parent_expired,
            outer_terminate_requested: stopped.requested,
        }
    }
}
/// Test-only bounded synchronization for the actual run_dedicated path.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum PausePoint {
    BeforeResume,
    BeforeRunWrite,
    AfterFirstRunChunk,
    AfterHelperExit,
}
pub struct TestPause {
    point: PausePoint,
    reached: mpsc::SyncSender<()>,
    release: mpsc::Receiver<()>,
}
impl TestPause {
    pub fn pair(point: PausePoint) -> (Self, mpsc::Receiver<()>, mpsc::SyncSender<()>) {
        let (reached, rx) = mpsc::sync_channel(1);
        let (tx, release) = mpsc::sync_channel(1);
        (
            Self {
                point,
                reached,
                release,
            },
            rx,
            tx,
        )
    }
    fn wait(self) -> bool {
        self.reached.send(()).is_ok() && self.release.recv_timeout(Duration::from_secs(3)).is_ok()
    }
}
fn take_pause(p: &mut Option<TestPause>, point: PausePoint) -> Option<TestPause> {
    if p.as_ref().is_some_and(|p| p.point == point) {
        p.take()
    } else {
        None
    }
}
fn write_marker(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}
struct GatedRunWriter {
    pipe: SyncPipe,
    abort: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    deadline: Option<Instant>,
    count: Arc<AtomicUsize>,
    pause_after: Option<TestPause>,
}
impl GatedRunWriter {
    fn gate(&self) -> io::Result<()> {
        if self.abort.load(Ordering::Acquire)
            || self.cancel.load(Ordering::Acquire)
            || self.deadline.is_some_and(|d| Instant::now() >= d)
        {
            // Do not return Interrupted: a generic write_all may retry it.
            Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Run cancelled or expired",
            ))
        } else {
            Ok(())
        }
    }
}
impl Write for GatedRunWriter {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.gate()?;
        let n = self.pipe.write(&b[..b.len().min(4096)])?;
        self.count.fetch_add(n, Ordering::Release);
        if n != 0 && !self.pause_after.take().is_none_or(TestPause::wait) {
            return Err(io::Error::other("test pause failed"));
        }
        self.gate()?;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.gate()?;
        self.pipe.flush()?;
        self.gate()
    }
}

struct BoundedReader {
    inner: SyncPipe,
    count: usize,
    cap: usize,
    eof: bool,
}
impl Read for BoundedReader {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        let allowed = b.len().min(self.cap.saturating_sub(self.count) + 1);
        let n = self.inner.read(&mut b[..allowed])?;
        if n == 0 {
            self.eof = true;
            return Ok(0);
        }
        if n > self.cap - self.count {
            return Err(io::Error::other("parent frame cap exceeded"));
        }
        self.count += n;
        Ok(n)
    }
}
#[derive(Clone, Copy)]
pub enum TestAction {
    None,
    Cancel,
    Eof,
    Kill,
    ObserveDeath,
    ObserveForce,
    PartialCancel,
    BadCancel,
}
/// Non-authorizing local evidence only; no ledger completion.
pub struct Observation {
    pub stage: LaunchStage,
    pub receipt: Option<Receipt>,
    pub natural: Option<u32>,
    pub clean: bool,
    pub forced: bool,
    pub forced_live_nested: bool,
    pub acted: bool,
    pub saw_nested: bool,
    pub request_written: bool,
    pub run_bytes_written: usize,
    pub transport_receipt_observed: bool,
    pub control_sent: bool,
    pub diagnostic_count: usize,
    pub response_eof: bool,
    pub diagnostic_eof: bool,
    pub parent_cancelled: bool,
    pub parent_expired: bool,
    pub outer_terminate_requested: bool,
}
impl Observation {
    fn no_receipt(stage: LaunchStage, parent_cancelled: bool, parent_expired: bool) -> Self {
        Self {
            stage,
            receipt: None,
            natural: None,
            clean: false,
            forced: false,
            forced_live_nested: false,
            acted: false,
            saw_nested: false,
            request_written: false,
            run_bytes_written: 0,
            transport_receipt_observed: false,
            control_sent: false,
            diagnostic_count: 0,
            response_eof: false,
            diagnostic_eof: false,
            parent_cancelled,
            parent_expired,
            outer_terminate_requested: false,
        }
    }
}
