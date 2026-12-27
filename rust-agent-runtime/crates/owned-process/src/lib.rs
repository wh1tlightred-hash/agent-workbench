//! Synthetic external-agent worker process lifetime. No shell, argv override,
//! real connector execution, credentials, or untrusted program paths. The
//! trusted caller must independently verify the compiled fixture identity and
//! the private working directory. This module is not an OS sandbox.
//!
//! Linux uses a new process group. Root exit observation does not reap:
//! retain the owned PID until the group signal request is accepted or the group
//! is reported absent and the root is reaped. No external
//! reaper, detached/hostile descendants, remote effect or host-crash cleanup
//! guarantee. Windows fails closed until the separate Job List + exact
//! handle-inheritance prototype is integrated and tested with pipes.
use std::{
    io,
    path::Path,
    process::{ChildStderr, ChildStdin, ChildStdout},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessExit {
    code: Option<i32>,
    signal: Option<i32>,
}
impl ProcessExit {
    pub fn success(self) -> bool {
        self.code == Some(0)
    }
    pub fn code(self) -> Option<i32> {
        self.code
    }
    pub fn signal(self) -> Option<i32> {
        self.signal
    }
}
/// Result of the local group signal request. Neither variant proves all
/// descendants stopped or any external/provider effect was undone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupSignalOutcome {
    /// kill(-pgid, SIGKILL) returned success, not proof of delivery to
    /// every process or that the group is now empty.
    SignalRequestAccepted,
    /// kill returned ESRCH; no matching process group was reported by the
    /// kernel at that instant. This is not a successful signal.
    GroupAbsent,
}
impl GroupSignalOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SignalRequestAccepted => "signal_request_accepted",
            Self::GroupAbsent => "group_absent",
        }
    }
}
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalStop {
    /// Direct child was actually reaped, after the documented group signal
    /// outcome. Do not interpret as descendant drain or completion of effects.
    RootReaped { group: GroupSignalOutcome },
    /// No clean termination assertion; keep owning the child and retry or
    /// surface unknown process outcome.
    TimedOut,
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::{
        fs,
        mem::MaybeUninit,
        os::unix::process::{CommandExt, ExitStatusExt},
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    /// Pure mapping from OS result; never probe or signal an unrelated PID.
    fn classify_group_signal(result: io::Result<()>) -> io::Result<GroupSignalOutcome> {
        match result {
            Ok(()) => Ok(GroupSignalOutcome::SignalRequestAccepted),
            Err(e) if e.raw_os_error() == Some(libc::ESRCH) => Ok(GroupSignalOutcome::GroupAbsent),
            Err(e) => Err(e),
        }
    }
    #[cfg(test)]
    #[test]
    fn group_absence_is_not_signal_success_and_other_errors_fail_closed() {
        assert_eq!(
            classify_group_signal(Ok(())).unwrap(),
            GroupSignalOutcome::SignalRequestAccepted
        );
        assert_eq!(
            classify_group_signal(Err(io::Error::from_raw_os_error(libc::ESRCH))).unwrap(),
            GroupSignalOutcome::GroupAbsent
        );
        assert_ne!(
            GroupSignalOutcome::SignalRequestAccepted,
            GroupSignalOutcome::GroupAbsent
        );
        assert_eq!(
            classify_group_signal(Err(io::Error::from_raw_os_error(libc::EPERM)))
                .unwrap_err()
                .raw_os_error(),
            Some(libc::EPERM)
        );
    }
    pub struct OwnedProcess {
        child: Option<Child>,
        pgid: libc::pid_t,
        group_signal: Option<GroupSignalOutcome>,
        exit: Option<ProcessExit>,
    }
    impl OwnedProcess {
        /// Synthetic fixture only, approved absolute path, no arguments,
        /// inherited environment, or shell. Do not expose this API to IPC.
        pub fn spawn_fixture(executable: &Path, cwd: &Path) -> io::Result<Self> {
            if !executable.is_absolute()
                || !cwd.is_absolute()
                || !fs::symlink_metadata(executable)?.file_type().is_file()
                || !fs::symlink_metadata(cwd)?.file_type().is_dir()
                || executable.canonicalize()? != executable
                || cwd.canonicalize()? != cwd
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "exact canonical fixture executable and directory required",
                ));
            }
            // Reaping ownership is necessary for safe numeric PGID use.
            // SAFETY: query-only sigaction, writable initialized result.
            let mut action = MaybeUninit::<libc::sigaction>::uninit();
            if unsafe { libc::sigaction(libc::SIGCHLD, std::ptr::null(), action.as_mut_ptr()) } != 0
            {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: successful sigaction populated the entire structure.
            let action = unsafe { action.assume_init() };
            if action.sa_sigaction == libc::SIG_IGN || action.sa_flags & libc::SA_NOCLDWAIT != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "child ownership unavailable",
                ));
            }
            let mut child = Command::new(executable)
                .current_dir(cwd)
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0)
                .spawn()?;
            let pgid = match libc::pid_t::try_from(child.id()) {
                Ok(pid) if pid > 1 => pid,
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(io::Error::other("invalid owned process group"));
                }
            };
            Ok(Self {
                child: Some(child),
                pgid,
                group_signal: None,
                exit: None,
            })
        }
        pub fn take_stdin(&mut self) -> Option<ChildStdin> {
            self.child.as_mut()?.stdin.take()
        }
        pub fn take_stdout(&mut self) -> Option<ChildStdout> {
            self.child.as_mut()?.stdout.take()
        }
        pub fn take_stderr(&mut self) -> Option<ChildStderr> {
            self.child.as_mut()?.stderr.take()
        }
        /// Observe exit without reaping. The caller must not use this as a
        /// process tree drain or release project capacity yet.
        pub fn try_wait(&self) -> io::Result<Option<ProcessExit>> {
            if self.child.is_none() {
                return Ok(self.exit);
            }
            loop {
                let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
                // SAFETY: child exclusively owned by this guard. WNOWAIT
                // leaves it waitable; libc writes the valid siginfo buffer.
                let result = unsafe {
                    libc::waitid(
                        libc::P_PID,
                        self.pgid as libc::id_t,
                        info.as_mut_ptr(),
                        libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                    )
                };
                if result == 0 {
                    // SAFETY: waitid succeeded; zeroed output handles no event.
                    let info = unsafe { info.assume_init() };
                    let pid = unsafe { info.si_pid() };
                    if pid == 0 {
                        return Ok(None);
                    }
                    if pid != self.pgid {
                        return Err(io::Error::other("child identity mismatch"));
                    }
                    let status = unsafe { info.si_status() };
                    return match info.si_code {
                        libc::CLD_EXITED => Ok(Some(ProcessExit {
                            code: Some(status),
                            signal: None,
                        })),
                        libc::CLD_KILLED | libc::CLD_DUMPED => Ok(Some(ProcessExit {
                            code: None,
                            signal: Some(status),
                        })),
                        _ => Err(io::Error::other("unexpected child observation")),
                    };
                }
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
        pub fn terminate_and_wait(&mut self) -> io::Result<LocalStop> {
            self.stop_for(Duration::from_secs(5))
        }
        pub fn stop_for(&mut self, grace: Duration) -> io::Result<LocalStop> {
            if self.child.is_none() {
                return self
                    .group_signal
                    .map(|group| LocalStop::RootReaped { group })
                    .ok_or_else(|| {
                        io::Error::other("reaped child has no group signal observation")
                    });
            }
            if self.group_signal.is_none() {
                // Detect unexpected reaping before using numeric group ID.
                // External concurrent reaping is outside this contract.
                self.try_wait()?;
                // SAFETY: positive pgid derived from the exclusive retained
                // child; a negative pid signals its process group only.
                let signal = if unsafe { libc::kill(-self.pgid, libc::SIGKILL) } == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                };
                self.group_signal = Some(classify_group_signal(signal)?);
            }
            let group = self
                .group_signal
                .ok_or_else(|| io::Error::other("missing group signal observation"))?;
            let started = Instant::now();
            loop {
                let Some(child) = self.child.as_mut() else {
                    return Err(io::Error::other("child ownership lost"));
                };
                if let Some(exit) = child.try_wait()? {
                    self.exit = Some(ProcessExit {
                        code: exit.code(),
                        signal: exit.signal(),
                    });
                    self.child.take(); // no further use of numeric PGID
                    return Ok(LocalStop::RootReaped { group });
                }
                let remaining = grace.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Ok(LocalStop::TimedOut);
                }
                thread::sleep(remaining.min(Duration::from_millis(10)));
            }
        }
    }
    impl Drop for OwnedProcess {
        fn drop(&mut self) {
            if self.child.is_some() {
                let _ = self.stop_for(Duration::from_millis(500));
            }
        }
    }
}
#[cfg(target_os = "linux")]
pub use linux::OwnedProcess;

#[cfg(not(target_os = "linux"))]
pub struct OwnedProcess;
#[cfg(not(target_os = "linux"))]
impl OwnedProcess {
    pub fn spawn_fixture(_: &Path, _: &Path) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no tested synthetic fixture containment and pipe adapter for this platform",
        ))
    }
    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        None
    }
    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        None
    }
    pub fn take_stderr(&mut self) -> Option<ChildStderr> {
        None
    }
    pub fn try_wait(&self) -> io::Result<Option<ProcessExit>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no owned fixture process",
        ))
    }
    pub fn terminate_and_wait(&mut self) -> io::Result<LocalStop> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no owned fixture process",
        ))
    }
    pub fn stop_for(&mut self, _: std::time::Duration) -> io::Result<LocalStop> {
        self.terminate_and_wait()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_relative_program_path() {
        assert!(
            OwnedProcess::spawn_fixture(Path::new("synthetic-fixture"), Path::new(".")).is_err()
        );
    }
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn untested_platform_rejects_before_spawn() {
        let error = match OwnedProcess::spawn_fixture(Path::new("unused"), Path::new("unused")) {
            Ok(_) => panic!("unsupported platform launched process"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
    }
}
