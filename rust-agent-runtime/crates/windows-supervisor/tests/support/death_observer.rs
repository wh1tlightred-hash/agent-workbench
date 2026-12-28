//! Independent Windows observer (test process) of the separate actual QA
//! parent-driver process. Duplicates retained exact process handles only and
//! a control write endpoint; NEVER duplicates the kill-on-close Job.
use super::{native, parent::Bundle};
use awb_windows_supervisor_protocol::MAX_TIMEOUT_MS;
#[path = "proof_window.rs"]
mod proof_window;
use proof_window::ProofWindow;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, OwnedHandle},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE},
    Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
    System::Threading::{
        GetCurrentProcess, GetProcessId, PROCESS_DUP_HANDLE, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, TerminateProcess,
    },
};
const TICK: Duration = Duration::from_millis(5);
const DEATH_CODE: u32 = 0xe000cafe;
// Retain acquired witnesses and the non-inheritable control write endpoint
// even if proof fails. Failure cleanup is deliberately a separate window;
// late signals observed during cleanup are never causal acceptance evidence.
struct Driver {
    child: Child,
    targets: Vec<OwnedHandle>,
    control: Option<OwnedHandle>,
    proven: bool,
}
fn tick_until(end: Instant) {
    thread::sleep(TICK.min(end.saturating_duration_since(Instant::now())));
}
impl Driver {
    fn exit_by(&mut self, proof: ProofWindow) -> Option<ExitStatus> {
        loop {
            let observed = proof.sample(Instant::now, || self.child.try_wait())?;
            if let Some(exit) = observed.expect("observe exact driver") {
                return Some(exit);
            }
            tick_until(proof.cutoff());
        }
    }
}
impl Drop for Driver {
    fn drop(&mut self) {
        if self.proven {
            return;
        }
        // No path below can turn a failed observation into a passing proof.
        // Kill only the retained exact driver if needed, never PID lookup.
        let end = Instant::now() + Duration::from_secs(2);
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
        }
        loop {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            if Instant::now() >= end {
                eprintln!(
                    "independent death/force proof failed; driver and descendant cleanup unconfirmed"
                );
                std::process::exit(103);
            }
            tick_until(end);
        }
        // Hold the retained control endpoint throughout this diagnostic wait.
        // Missing witnesses or any unsignaled/failed read is unconfirmed, not
        // a statement that merely reaping the driver cleaned up its tree.
        if self.targets.len() == 3 {
            while Instant::now() < end {
                if self
                    .targets
                    .iter()
                    .all(|h| matches!(native::signaled(h), Ok(true)))
                    && Instant::now() < end
                {
                    eprintln!(
                        "independent death/force proof failed; retained targets later signaled during cleanup only (not causal proof)"
                    );
                    return;
                }
                tick_until(end);
            }
        }
        eprintln!(
            "independent death/force proof failed; driver reaped, independent descendant cleanup unconfirmed"
        );
    }
}
fn marker(
    path: &Path,
    max: usize,
    count: usize,
    driver: &mut Driver,
    proof: ProofWindow,
) -> Vec<usize> {
    loop {
        let observed = proof
            .sample(Instant::now, || {
                assert!(
                    driver.child.try_wait().unwrap().is_none(),
                    "driver exited before exact handle observation"
                );
                match fs::symlink_metadata(path) {
                    Ok(m) => {
                        assert!(
                            m.is_file() && m.len() <= max as u64,
                            "invalid observer marker file"
                        );
                        let mut b = Vec::new();
                        File::open(path)
                            .unwrap()
                            .take(max as u64 + 1)
                            .read_to_end(&mut b)
                            .unwrap();
                        assert!(b.len() <= max);
                        if b.ends_with(b"\n") {
                            let record =
                                std::str::from_utf8(&b).unwrap().strip_suffix('\n').unwrap();
                            let words: Vec<_> = record.split(' ').collect();
                            assert_eq!(words.len(), count);
                            let values = words
                                .into_iter()
                                .map(|w| {
                                    assert!(
                                        !w.is_empty()
                                            && w.len() <= 20
                                            && w.bytes().all(|x| x.is_ascii_digit())
                                    );
                                    let value = w.parse::<usize>().unwrap();
                                    assert_ne!(value, 0);
                                    value
                                })
                                .collect();
                            assert!(driver.child.try_wait().unwrap().is_none());
                            return Some(values);
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => panic!("bounded marker: {e}"),
                }
                None
            })
            .expect("observer marker deadline");
        if let Some(values) = observed {
            return values;
        }
        tick_until(proof.cutoff());
    }
}
fn duplicate(source_process: HANDLE, value: usize, access: u32, options: u32) -> OwnedHandle {
    let mut target = ptr::null_mut();
    // SAFETY: exact source-process handle retained by observer. Source
    // value is published by that dedicated trusted QA process, no PID lookup.
    // The duplicated target is non-inheritable and owned; no Job duplicated.
    assert_ne!(
        unsafe {
            DuplicateHandle(
                source_process,
                value as HANDLE,
                GetCurrentProcess(),
                &mut target,
                access,
                0,
                options,
            )
        },
        0,
        "exact observer handle duplication: {}",
        io::Error::last_os_error()
    );
    let h = native::owned(target).unwrap();
    native::inherited(&h, false).unwrap();
    h
}
fn id(h: &OwnedHandle) -> u32 {
    // SAFETY: valid exact process handle.
    let id = unsafe { GetProcessId(h.as_raw_handle()) };
    assert_ne!(id, 0);
    id
}
fn all_signaled(handles: &[OwnedHandle], proof: ProofWindow) -> bool {
    loop {
        match proof.sample(Instant::now, || {
            handles.iter().all(|h| native::signaled(h).unwrap())
        }) {
            Some(true) => return true,
            None => return false,
            Some(false) => tick_until(proof.cutoff()),
        }
    }
}
pub(crate) fn prove(force: bool) {
    let b = Bundle::new();
    let dir = b.path();
    // This window starts before the driver exists. The real driver uses
    // MAX_TIMEOUT_MS, and the helper's request_started is necessarily later.
    // There is no way for its own 3000ms timeout to yield passing evidence.
    let proof = ProofWindow::new(Instant::now(), MAX_TIMEOUT_MS);
    let child = Command::new(env!("CARGO_BIN_EXE_awb-win-supervisor-death-driver"))
        .arg(if force { "force" } else { "death" })
        .current_dir(dir)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("owned independent parent-driver process");
    let mut driver = Driver {
        child,
        targets: Vec::with_capacity(3),
        control: None,
        proven: false,
    };
    let outer = marker(&dir.join("outer-observer"), 64, 2, &mut driver, proof);
    proof
        .sample(Instant::now, || {
            driver.targets.push(duplicate(
                driver.child.as_raw_handle(),
                outer[0],
                PROCESS_DUP_HANDLE | PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
            ));
            // Hold this write duplicate throughout the causal observation and
            // failed-observation cleanup, excluding control-pipe EOF.
            driver.control = Some(duplicate(
                driver.child.as_raw_handle(),
                outer[1],
                0,
                DUPLICATE_SAME_ACCESS,
            ));
            assert_eq!(
                unsafe { GetFileType(driver.control.as_ref().unwrap().as_raw_handle()) },
                FILE_TYPE_PIPE
            );
        })
        .expect("outer witness deadline");
    let cwd = dir.join("private-run").join("fixture");
    let f = marker(&cwd.join("fixture-observer"), 32, 1, &mut driver, proof);
    let g = marker(&cwd.join("grand-observer"), 32, 1, &mut driver, proof);
    proof
        .sample(Instant::now, || {
            let source = driver.targets[0].as_raw_handle();
            driver.targets.push(duplicate(
                source,
                f[0],
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
            ));
            driver.targets.push(duplicate(
                source,
                g[0],
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
            ));
            let mut identities = [
                driver.child.id(),
                id(&driver.targets[0]),
                id(&driver.targets[1]),
                id(&driver.targets[2]),
            ];
            identities.sort_unstable();
            assert!(
                identities.windows(2).all(|w| w[0] != w[1]),
                "four distinct processes"
            );
        })
        .expect("exact witness deadline");
    // Sample liveness immediately before action, then recheck the same
    // absolute cutoff before making the causal action. A slow synchronous
    // release or termination is rejected after returning, too.
    proof
        .sample(Instant::now, || {
            assert!(
                driver.targets.iter().all(|h| !native::signaled(h).unwrap()),
                "all expected exact handles LIVE before action"
            );
            assert!(driver.child.try_wait().unwrap().is_none());
        })
        .expect("proof live witness deadline");
    proof
        .sample(Instant::now, || {
            if force {
                // Independent observer authorizes only the test driver to force
                // its exact outer Job; driver still must observe current nested
                // liveness and actual TerminateJobObject request.
                let mut release = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(dir.join("observer-release"))
                    .unwrap();
                release.write_all(b"observer-ready").unwrap();
                release.sync_all().unwrap();
            } else {
                // SAFETY: exact retained independent test driver HANDLE, never
                // PID/name. A distinct exit code establishes actual parent death.
                assert_ne!(
                    unsafe { TerminateProcess(driver.child.as_raw_handle(), DEATH_CODE) },
                    0
                );
            }
        })
        .expect("proof action deadline");
    let proof = proof
        .confirm_action(Instant::now())
        .expect("proof action completed before the original cutoff");
    let driver_exit = driver
        .exit_by(proof)
        .expect("owned driver signaled before the original cutoff");
    if force {
        assert_eq!(
            driver_exit.code(),
            Some(0),
            "driver must report actual requested clean forced stop"
        );
    } else {
        assert_eq!(
            driver_exit.code().map(|v| v as u32),
            Some(DEATH_CODE),
            "actual parent death"
        );
    }
    assert!(
        all_signaled(&driver.targets, proof),
        "independently retained helper/fixture/grandchild handles all signaled before the original cutoff"
    );
    // One final independent success sample, with a clock check *after* every
    // handle/control query. No late scheduling success after the proof cutoff.
    let completed = proof.sample(Instant::now, || {
        driver.targets.iter().all(|h| native::signaled(h).unwrap())
            && driver.child.try_wait().unwrap() == Some(driver_exit)
            && unsafe { GetFileType(driver.control.as_ref().unwrap().as_raw_handle()) }
                == FILE_TYPE_PIPE
    });
    assert_eq!(
        completed,
        Some(true),
        "final proof sample and retained control write endpoint must precede the original cutoff"
    );
    driver.proven = true;
    // Only the successful proof's owning Driver now releases its independent
    // process and control-write handles. No duplicated outer Job exists.
}
