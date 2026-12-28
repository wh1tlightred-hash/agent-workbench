//! One framed request, one fixed enrolled fixture, no reusable launch broker.
mod control;
use self::control::ControlActor;
use crate::{
    digest, native,
    pipes::{self, Actors, Kind, SyncPipe},
    scratch::{Workdir, bounded_marker},
};
use awb_windows_supervisor_protocol::{
    self as protocol, Cleanup, IoFacts, IoStatus, LaunchStage, Outcome, Receipt, ReceiptFacts,
    RunRequest,
};
use std::{
    fs,
    io::{self, Write},
    os::windows::io::{AsRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    ptr,
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::{
    Console::{STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
    Threading::{
        CreateEventW, GetProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE,
    },
};
const PRE_REQUEST: Duration = Duration::from_secs(3);
const IO_GRACE: Duration = Duration::from_secs(2);
const PIN: Option<&str> = option_env!("AWB_FIXED_MOCK_AGENT_SHA256");
const FIXTURE: &str = "awb-mock-agent.exe";
fn pin() -> io::Result<[u8; 32]> {
    let s = PIN.ok_or_else(|| io::Error::other("fixture not enrolled"))?;
    if s.len() != 64
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(io::Error::other("invalid enrollment"));
    }
    let mut out = [0; 32];
    for (i, v) in out.iter_mut().enumerate() {
        *v = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(io::Error::other)?;
    }
    Ok(out)
}
fn not_started() -> IoFacts {
    IoFacts {
        observed_bytes: 0,
        status: IoStatus::NotStarted,
    }
}
fn initial(outcome: Outcome) -> ReceiptFacts {
    ReceiptFacts {
        stage: LaunchStage::NeverCreated,
        assignment_verified: false,
        natural_root_exit: None,
        root_signaled_after_stop: false,
        active_after: None,
        job_empty: false,
        pipes_joined: true,
        control_joined: false,
        terminate_requested: false,
        cleanup: Cleanup::Unconfirmed,
        outcome,
        input: not_started(),
        stdout: not_started(),
        stderr: not_started(),
    }
}
impl ControlActor {
    fn finish(&mut self, provisional: Outcome) -> (bool, Outcome) {
        self.finish_with(
            provisional,
            Instant::now() + IO_GRACE,
            pipes::POLL,
            pipes::cancel_io,
        )
    }
}
fn emit(request: &RunRequest, facts: ReceiptFacts, raw: Vec<u8>, mut output: SyncPipe) -> i32 {
    let receipt = match Receipt::new(request, facts, raw) {
        Ok(r) => r,
        Err(_) => return 4,
    };
    // Fixed capped terminal frame; owned response thread prevents blocked
    // parent pipe from making this single-use helper hang indefinitely.
    let h = match thread::Builder::new()
        .name("awb-terminal-response".into())
        .spawn(move || protocol::write_receipt(&mut output, &receipt).is_ok())
    {
        Ok(h) => h,
        Err(_) => return 4,
    };
    if !pipes::wait_join(&h, Instant::now() + IO_GRACE, false)
        && !pipes::wait_join(&h, Instant::now() + IO_GRACE, true)
    {
        std::process::exit(4); // no detached thread in reusable host
    }
    if h.join().unwrap_or(false) && facts.cleanup == Cleanup::Confirmed {
        0
    } else {
        4
    }
}
fn finish_no_fixture(
    request: &RunRequest,
    mut facts: ReceiptFacts,
    ctl: &mut ControlActor,
    output: SyncPipe,
) -> i32 {
    (facts.control_joined, facts.outcome) = ctl.finish(facts.outcome);
    if facts.control_joined && facts.stage == LaunchStage::NeverCreated {
        facts.cleanup = Cleanup::Confirmed;
    }
    let code = emit(request, facts, Vec::new(), output);
    if !facts.control_joined {
        std::process::exit(4);
    }
    code
}
#[derive(Clone, Copy, Eq, PartialEq)]
enum Qa {
    Normal,
    Early,
    Blocked,
    Wait,
    StdoutLimit,
    StderrLimit,
    MarkerOversize,
    RootMarkerOversize,
    Env,
    Observe,
    Delayed,
}
impl Qa {
    fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Early => "early",
            Self::Blocked => "blocked",
            Self::Wait => "wait",
            Self::StdoutLimit => "stdout-limit",
            Self::StderrLimit => "stderr-limit",
            Self::MarkerOversize => "marker-oversize",
            Self::RootMarkerOversize => "root-marker-oversize",
            Self::Env => "env",
            Self::Observe => "observe",
            Self::Delayed => "delayed",
        }
    }
    fn parse(b: &[u8]) -> Option<Self> {
        Some(match b {
            b"AWBQA:normal" => Self::Normal,
            b"AWBQA:early" => Self::Early,
            b"AWBQA:wait" => Self::Wait,
            b"AWBQA:stdout-limit" => Self::StdoutLimit,
            b"AWBQA:stderr-limit" => Self::StderrLimit,
            b"AWBQA:marker-oversize" => Self::MarkerOversize,
            b"AWBQA:root-marker-oversize" => Self::RootMarkerOversize,
            b"AWBQA:env" => Self::Env,
            b"AWBQA:observe" => Self::Observe,
            b"AWBQA:delayed" => Self::Delayed,
            v if v.len() == protocol::MAX_PAYLOAD
                && v.starts_with(b"AWBQA:blocked\n")
                && v[b"AWBQA:blocked\n".len()..].iter().all(|&x| x == b'x') =>
            {
                Self::Blocked
            }
            _ => return None,
        })
    }
    fn observes_grand(self) -> bool {
        matches!(self, Self::Early | Self::MarkerOversize | Self::Observe)
    }
}
fn marker_pid(bytes: &[u8]) -> io::Result<Option<u32>> {
    let s = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    if s.len() > 12 {
        return Err(io::Error::other("oversized PID marker"));
    }
    let Some(s) = s.strip_suffix('\n') else {
        return Ok(None);
    };
    let s = s.strip_suffix('\r').unwrap_or(s);
    if s.is_empty() || s.len() > 10 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::Error::other("bad PID marker"));
    }
    match s.parse::<u32>() {
        Ok(pid) if pid != 0 => Ok(Some(pid)),
        _ => Err(io::Error::other("bad PID")),
    }
}
fn grand(cwd: &Path, job: &OwnedHandle, root: &OwnedHandle) -> io::Result<Option<OwnedHandle>> {
    let Some(record) = bounded_marker(&cwd.join("grand.pid"), 12)? else {
        return Ok(None);
    };
    let Some(pid) = marker_pid(&record)? else {
        return Ok(None);
    };
    // SAFETY: only observational PID-to-handle lookup; never terminate by PID.
    let root_pid = unsafe { GetProcessId(root.as_raw_handle()) };
    if root_pid == 0 || pid == root_pid {
        return Err(io::Error::other("not distinct descendant"));
    }
    let h = native::owned(unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    })?;
    if !native::in_job(&h, job)? {
        return Err(io::Error::other("not private job member"));
    }
    Ok(Some(h))
}
fn write_observer_handle(cwd: &Path, name: &str, handle: &OwnedHandle) -> io::Result<()> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(cwd.join(name))?;
    writeln!(&mut f, "{}", handle.as_raw_handle() as usize)?;
    f.sync_all()
}
fn qa_sentinel(cwd: &Path) -> io::Result<OwnedHandle> {
    // SAFETY: inert standalone benign event, excluded from inner HANDLE_LIST.
    let h = native::owned(unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) })?;
    native::inherited(&h, true)?;
    fs::write(
        cwd.join("sentinel"),
        format!("{}", h.as_raw_handle() as usize),
    )?;
    Ok(h)
}
fn locate() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let dir = exe
        .parent()
        .ok_or_else(|| io::Error::other("missing fixed binary dir"))?;
    native::exact_dir(dir)?;
    Ok(dir.join(FIXTURE))
}
pub(crate) fn run() -> i32 {
    let request_started = Instant::now();
    // No command-line flags, ambient configuration, or supplied paths.
    if std::env::args_os().count() != 1 {
        return 2;
    }
    let stdin = match SyncPipe::inherited_std(STD_INPUT_HANDLE) {
        Ok(h) => h,
        Err(_) => return 2,
    };
    let stdout = match SyncPipe::inherited_std(STD_OUTPUT_HANDLE) {
        Ok(h) => h,
        Err(_) => return 2,
    };
    let mut ctl = match ControlActor::start(stdin) {
        Ok(t) => t,
        Err(_) => return 2,
    };
    let Some(request) = ctl.request(PRE_REQUEST) else {
        if !ctl.finish(Outcome::ProtocolError).0 {
            std::process::exit(4);
        }
        return 2;
    };
    let deadline = request_started + Duration::from_millis(request.timeout_ms() as u64);
    let mut facts = initial(Outcome::LaunchError);
    if let Some(c) = ctl.poll() {
        facts.outcome = c;
        return finish_no_fixture(&request, facts, &mut ctl, stdout);
    }
    let qa = if cfg!(feature = "windows-qa-fixture") {
        Qa::parse(request.envelope())
    } else {
        None
    };
    if cfg!(feature = "windows-qa-fixture") && qa.is_none() {
        facts.outcome = Outcome::ProtocolError;
        return finish_no_fixture(&request, facts, &mut ctl, stdout);
    }
    // Parent sentinel deliberately inserted in CI; neither helper nor fixture
    // may see it. Build-time pins are not runtime environment inputs.
    if cfg!(feature = "windows-qa-fixture")
        && std::env::var_os("AWB_TEST_PARENT_SENTINEL").is_some()
    {
        return finish_no_fixture(&request, facts, &mut ctl, stdout);
    }
    let start = (|| -> io::Result<_> {
        let expected = pin()?;
        if request.fixture_sha256() != expected {
            return Err(io::Error::other("wrong build pin"));
        }
        let exe = locate()?;
        let file = digest::validated_file(&exe)?;
        if digest::digest_file(&file)? != digest::hex(&expected) {
            return Err(io::Error::other("fixture hash mismatch"));
        }
        let cwd = Workdir::create()?;
        let sentinel = if let Some(mode) = qa {
            fs::write(cwd.0.join("mode"), mode.name())?;
            Some(qa_sentinel(&cwd.0)?)
        } else {
            None
        };
        // Fixed sibling only, no args; payload is separately framed stdin.
        if let Some(reason) = ctl.stop_reason(deadline) {
            facts.outcome = reason;
            return Err(io::Error::other("stopped prelaunch"));
        }
        let p = native::spawn(&exe, &cwd.0, &mut facts.stage)?;
        Ok((p, cwd, sentinel, file))
    })();
    let (process, cwd, sentinel, _fixture_guard) = match start {
        Ok(v) => v,
        Err(_) => {
            if facts.stage == LaunchStage::NeverCreated {
                facts.outcome = ctl.stop_reason(deadline).unwrap_or(facts.outcome);
            }
            return finish_no_fixture(&request, facts, &mut ctl, stdout);
        }
    };
    let verified = native::verified(&process);
    let native::Suspended {
        job,
        root,
        primary,
        input,
        output,
        error,
    } = process;
    if !verified {
        native::stop_unassigned_root(&root);
        let _ = native::stop_tree(&job, &root);
        facts.terminate_requested = true;
        facts.root_signaled_after_stop = matches!(native::signaled(&root), Ok(true));
        facts.active_after = native::active(&job).ok();
        facts.job_empty = facts.active_after == Some(0);
        drop(input);
        drop(output);
        drop(error);
        drop(primary);
        (facts.control_joined, facts.outcome) = ctl.finish(Outcome::CleanupUnconfirmed);
        let _ = emit(&request, facts, Vec::new(), stdout);
        std::process::exit(4);
    }
    facts.assignment_verified = true;
    // Close inheritable QA sentinel flag once creation is done.
    let sentinel_flags_ok = sentinel
        .as_ref()
        .is_none_or(|h| native::inherited(h, false).is_ok());
    let early = ctl.stop_reason(deadline);
    if !sentinel_flags_ok || early.is_some() {
        drop(input);
        drop(output);
        drop(error);
        drop(primary);
        let stopped = native::stop_tree(&job, &root);
        facts.terminate_requested = stopped.requested;
        facts.root_signaled_after_stop = matches!(native::signaled(&root), Ok(true));
        facts.active_after = native::active(&job).ok();
        facts.job_empty = facts.active_after == Some(0);
        (facts.control_joined, facts.outcome) = ctl.finish(early.unwrap_or(Outcome::ProtocolError));
        facts.cleanup = if stopped.confirmed
            && facts.root_signaled_after_stop
            && facts.job_empty
            && facts.control_joined
            && sentinel_flags_ok
        {
            Cleanup::Confirmed
        } else {
            Cleanup::Unconfirmed
        };
        if facts.cleanup != Cleanup::Confirmed {
            facts.outcome = Outcome::CleanupUnconfirmed;
        }
        let code = emit(&request, facts, Vec::new(), stdout);
        if facts.cleanup != Cleanup::Confirmed {
            std::process::exit(4)
        }
        return code;
    }
    facts.stage = LaunchStage::MayHaveRun;
    if !native::resume(&primary) {
        drop(input);
        drop(output);
        drop(error);
        drop(primary);
        let stopped = native::stop_tree(&job, &root);
        facts.terminate_requested = stopped.requested;
        facts.root_signaled_after_stop = native::signaled(&root).unwrap_or(false);
        facts.active_after = native::active(&job).ok();
        facts.job_empty = facts.active_after == Some(0);
        (facts.control_joined, facts.outcome) = ctl.finish(Outcome::CleanupUnconfirmed);
        let _ = emit(&request, facts, Vec::new(), stdout);
        std::process::exit(4);
    }
    facts.stage = LaunchStage::RunningObserved;
    drop(primary);
    let observer_root_ok =
        qa != Some(Qa::Observe) || write_observer_handle(&cwd.0, "fixture-observer", &root).is_ok();
    let mut actors = Actors::new();
    let workers = actors
        .writer(input, request.envelope().to_vec())
        .and_then(|()| actors.reader(Kind::Output, output, protocol::MAX_STDOUT, true))
        .and_then(|()| actors.reader(Kind::Error, error, protocol::MAX_STDERR, false));
    let mut grandchild = None;
    let mut outcome = if !observer_root_ok {
        Outcome::ProtocolError
    } else if workers.is_ok() {
        Outcome::NaturalExit
    } else {
        Outcome::ReadError
    };
    let mut blocked_proof = false;
    let mut last_progress = (0u32, Instant::now());
    if workers.is_ok() && observer_root_ok {
        loop {
            actors.harvest();
            if let Some(o) = ctl.poll() {
                outcome = o;
                break;
            }
            if let Some(mode) = qa {
                match bounded_marker(&cwd.0.join("root.ready"), 16) {
                    Err(_) => {
                        outcome = Outcome::ProtocolError;
                        break;
                    }
                    Ok(Some(b)) if !b"fixture-ready".starts_with(&b) => {
                        outcome = Outcome::ProtocolError;
                        break;
                    }
                    _ => {}
                }
                if mode.observes_grand() && grandchild.is_none() {
                    match grand(&cwd.0, &job, &root) {
                        Ok(h) => {
                            if qa == Some(Qa::Observe)
                                && h.as_ref().is_some_and(|h| {
                                    write_observer_handle(&cwd.0, "grand-observer", h).is_err()
                                })
                            {
                                outcome = Outcome::ProtocolError;
                                break;
                            }
                            grandchild = h;
                        }
                        Err(_) => {
                            outcome = Outcome::ProtocolError;
                            break;
                        }
                    }
                }
            }
            if let Some(done) = actors.done(Kind::Output) {
                match done.facts.status {
                    IoStatus::Limit => {
                        outcome = Outcome::OutputLimit;
                        break;
                    }
                    IoStatus::Error | IoStatus::Unknown => {
                        outcome = Outcome::ReadError;
                        break;
                    }
                    _ => {}
                }
            }
            if let Some(done) = actors.done(Kind::Error) {
                match done.facts.status {
                    IoStatus::Limit => {
                        outcome = Outcome::DiagnosticLimit;
                        break;
                    }
                    IoStatus::Error | IoStatus::Unknown => {
                        outcome = Outcome::ReadError;
                        break;
                    }
                    _ => {}
                }
            }
            if actors
                .done(Kind::Input)
                .is_some_and(|d| d.facts.status != IoStatus::Complete)
            {
                outcome = Outcome::InputError;
                break;
            }
            match native::exit_code(&root) {
                Ok(Some(code)) => {
                    facts.natural_root_exit = Some(code);
                    if Instant::now() >= deadline {
                        outcome = Outcome::TimedOut;
                    }
                    if qa == Some(Qa::Early) && grandchild.is_none() {
                        match grand(&cwd.0, &job, &root) {
                            Ok(h) => grandchild = h,
                            Err(_) => outcome = Outcome::ProtocolError,
                        }
                    }
                    break;
                }
                Ok(None) => {}
                Err(_) => {
                    outcome = Outcome::ReadError;
                    break;
                }
            }
            let progress = actors.input_progress.bytes.load(Ordering::Acquire);
            if progress != last_progress.0 {
                last_progress = (progress, Instant::now());
            }
            if qa == Some(Qa::Blocked)
                && Instant::now() >= deadline
                && matches!(native::signaled(&root), Ok(false))
                && progress > 0
                && actors.input_progress.in_flight.load(Ordering::Acquire)
                && last_progress.1.elapsed() > Duration::from_millis(100)
                && matches!(bounded_marker(&cwd.0.join("root.ready"),16),Ok(Some(b)) if b==b"fixture-ready")
            {
                // QA-only proof of an actual pending synchronous WriteFile:
                // first confirmed writes, then a pending call, native cancel
                // accepted, and actual ERROR_OPERATION_ABORTED on writer.
                let cancel_end = Instant::now() + Duration::from_millis(100);
                let mut accepted = false;
                while Instant::now() < cancel_end {
                    if matches!(actors.cancel_pending_input(), Ok(true)) {
                        accepted = true;
                        break;
                    }
                    thread::sleep(pipes::POLL);
                }
                if accepted {
                    let end = Instant::now() + Duration::from_millis(200);
                    while Instant::now() < end
                        && !actors.input_progress.aborted.load(Ordering::Acquire)
                    {
                        thread::sleep(pipes::POLL)
                    }
                    blocked_proof = actors.input_progress.aborted.load(Ordering::Acquire);
                    outcome = if blocked_proof {
                        Outcome::TimedOut
                    } else {
                        Outcome::ProtocolError
                    };
                    break;
                }
            }
            if Instant::now() >= deadline {
                outcome = if qa == Some(Qa::Blocked) {
                    Outcome::ProtocolError
                } else {
                    Outcome::TimedOut
                };
                break;
            }
            thread::sleep(pipes::POLL);
        }
    }
    let order_proven = if qa == Some(Qa::Early) {
        facts.natural_root_exit == Some(0)
            && matches!(native::signaled(&root), Ok(true))
            && grandchild.as_ref().is_some_and(|h| {
                matches!(native::in_job(h, &job), Ok(true))
                    && matches!(native::signaled(h), Ok(false))
            })
            && matches!(native::active(&job), Ok(1 | 2))
    } else {
        true
    };
    let stopped = native::stop_tree(&job, &root);
    facts.terminate_requested = stopped.requested;
    facts.pipes_joined = actors.join_after_stop();
    (facts.control_joined, outcome) = ctl.finish(outcome);
    facts.root_signaled_after_stop = matches!(native::signaled(&root), Ok(true));
    facts.active_after = native::active(&job).ok();
    facts.job_empty = facts.active_after == Some(0);
    facts.input = actors.facts(Kind::Input);
    facts.stdout = actors.facts(Kind::Output);
    facts.stderr = actors.facts(Kind::Error);
    let grand_done = !matches!(qa, Some(Qa::Early | Qa::Observe))
        || grandchild
            .as_ref()
            .is_some_and(|h| matches!(native::signaled(h), Ok(true)));
    let sentinel_clear = sentinel
        .as_ref()
        .is_none_or(|h| matches!(native::signaled(h), Ok(false)));
    let clean = stopped.confirmed
        && facts.pipes_joined
        && facts.control_joined
        && facts.root_signaled_after_stop
        && facts.job_empty
        && grand_done
        && sentinel_clear
        && ![facts.input.status, facts.stdout.status, facts.stderr.status]
            .contains(&IoStatus::Unknown);
    facts.cleanup = if clean {
        Cleanup::Confirmed
    } else {
        Cleanup::Unconfirmed
    };
    if outcome == Outcome::NaturalExit {
        if facts.stdout.status == IoStatus::Limit {
            outcome = Outcome::OutputLimit
        } else if facts.stderr.status == IoStatus::Limit {
            outcome = Outcome::DiagnosticLimit
        } else if facts.input.status != IoStatus::Complete {
            outcome = Outcome::InputError
        } else if facts.stdout.status != IoStatus::Eof || facts.stderr.status != IoStatus::Eof {
            outcome = Outcome::ReadError
        } else if !order_proven || facts.natural_root_exit.is_none() {
            outcome = Outcome::ProtocolError
        }
    }
    if qa == Some(Qa::Blocked) && !blocked_proof && outcome == Outcome::TimedOut {
        outcome = Outcome::ProtocolError;
    }
    if !clean {
        outcome = Outcome::CleanupUnconfirmed;
    }
    // OutputLimit/DiagnosticLimit status and byte count remain truthful even
    // when the cleanup outcome is Unknown; every non-natural body is omitted.
    facts.outcome = outcome;
    let raw = if outcome == Outcome::NaturalExit {
        actors
            .done(Kind::Output)
            .map(|d| d.data.clone())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let code = emit(&request, facts, raw, stdout);
    if !clean {
        std::process::exit(4);
    } // retain ownership until OS closes job on process exit
    code
}
#[cfg(test)]
#[test]
fn marker_pid_requires_complete_line() {
    assert_eq!(marker_pid(b"123").unwrap(), None);
    assert_eq!(marker_pid(b"123\r\n").unwrap(), Some(123));
    assert!(marker_pid(b"1\n2\n").is_err());
    assert!(marker_pid(b"0\n").is_err());
    assert!(marker_pid(b"1234567890123").is_err());
    assert!(marker_pid(b"00000000123\n").is_err());
}
