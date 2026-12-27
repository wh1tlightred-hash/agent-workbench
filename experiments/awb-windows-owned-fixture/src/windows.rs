//! Dedicated single-use Win32 synthetic fixture supervisor. Never library-load
//! into a host with unrelated subprocess creation or a real agent API.
use crate::digest;
use std::{
    ffi::OsStr,
    fs, io, mem,
    os::windows::{
        ffi::OsStrExt,
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_DATA, ERROR_NOT_FOUND,
        GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, ReadFile, WriteFile},
    System::{IO::CancelSynchronousIo, JobObjects::*, Pipes::CreatePipe, Threading::*},
};
const OUT_MAX: usize = 128 * 1024;
const ERR_MAX: usize = 16 * 1024;
const POLL: Duration = Duration::from_millis(10);
const JOB_GRACE: Duration = Duration::from_secs(2);
const IO_GRACE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    NeverCreated,
    CreateAttempted,
    CreatedSuspended,
    MayHaveRun,
    RunningObserved,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Ok,
    Failed,
    Early,
    Wait,
    Cancel,
    Blocked,
    OutLimit,
    ErrLimit,
    PreCancel,
    SuspendedCancel,
}
impl Mode {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "ok" => Self::Ok,
            "failed" => Self::Failed,
            "early" => Self::Early,
            "wait" => Self::Wait,
            "cancel" => Self::Cancel,
            "blocked" => Self::Blocked,
            "stdout-limit" => Self::OutLimit,
            "stderr-limit" => Self::ErrLimit,
            "pre-cancel" => Self::PreCancel,
            "suspended-cancel" => Self::SuspendedCancel,
            _ => return None,
        })
    }
    fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Early => "early",
            Self::Wait => "wait",
            Self::Cancel => "cancel",
            Self::Blocked => "blocked",
            Self::OutLimit => "stdout-limit",
            Self::ErrLimit => "stderr-limit",
            Self::PreCancel => "pre-cancel",
            Self::SuspendedCancel => "suspended-cancel",
        }
    }
    fn grand(self) -> bool {
        matches!(self, Self::Early | Self::Wait | Self::Cancel)
    }
}
fn owned(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: caller passes only freshly acquired, uniquely owned, valid Win32 handles.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}
fn okay(value: i32) -> io::Result<()> {
    if value == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
fn inherited(handle: &OwnedHandle, enable: bool) -> io::Result<()> {
    // SAFETY: valid owned handle, public file/event/job handle flags.
    okay(unsafe {
        SetHandleInformation(
            handle.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            if enable { HANDLE_FLAG_INHERIT } else { 0 },
        )
    })?;
    let mut flags = 0;
    okay(unsafe { GetHandleInformation(handle.as_raw_handle(), &mut flags) })?;
    if (flags & HANDLE_FLAG_INHERIT != 0) != enable {
        return Err(io::Error::other("handle inheritance mismatch"));
    }
    Ok(())
}
fn wide(s: &OsStr) -> io::Result<Vec<u16>> {
    let mut out: Vec<u16> = s.encode_wide().collect();
    if out.contains(&0) {
        return Err(io::Error::other("NUL path"));
    }
    out.push(0);
    Ok(out)
}
fn argv0(path: &Path) -> io::Result<Vec<u16>> {
    let mut w = wide(path.as_os_str())?;
    w.pop();
    if w.contains(&(b'"' as u16)) {
        return Err(io::Error::other("quoted path"));
    }
    let mut argv = vec![b'"' as u16];
    argv.extend(w);
    argv.extend([b'"' as u16, 0]);
    Ok(argv)
}
fn exact_dir(path: &Path) -> io::Result<()> {
    let m = fs::symlink_metadata(path)?;
    if !path.is_absolute()
        || !m.is_dir()
        || m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || path.canonicalize()? != path
    {
        return Err(io::Error::other("unsafe synthetic directory"));
    }
    Ok(())
}
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> io::Result<Self> {
        let base = std::env::temp_dir().canonicalize()?;
        exact_dir(&base)?;
        for n in 0..16 {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| io::Error::other("clock"))?
                .as_nanos();
            let p = base.join(format!("awb-fixture-{}-{stamp}-{n}", std::process::id()));
            match fs::create_dir(&p) {
                Ok(()) => {
                    exact_dir(&p)?;
                    return Ok(Self(p));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("scratch collision"))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        // Only this newly-created, checked synthetic directory; preserve on
        // unconfirmed cleanup (that path explicitly exits without destructors).
        if exact_dir(&self.0).is_ok() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
#[repr(C, align(16))]
#[derive(Clone, Copy)]
struct Aligned {
    _bytes: [u8; 16],
}
struct AttrList {
    // Holds aligned byte storage for the opaque Windows attribute list.
    storage: Vec<Aligned>,
}
impl AttrList {
    fn new() -> io::Result<Self> {
        let mut bytes = 0usize;
        // SAFETY: documented sizing call with null list, valid size pointer.
        let first = unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 2, 0, &mut bytes) };
        if first != 0
            || io::Error::last_os_error().raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
            || bytes == 0
            || bytes > 64 * 1024
        {
            return Err(io::Error::other("attribute list sizing"));
        }
        let mut storage = vec![Aligned { _bytes: [0; 16] }; bytes.div_ceil(16)];
        let raw = storage.as_mut_ptr().cast();
        // SAFETY: aligned allocation of at least requested bytes, valid size pointer.
        okay(unsafe { InitializeProcThreadAttributeList(raw, 2, 0, &mut bytes) })?;
        Ok(Self { storage })
    }
    fn raw(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.storage.as_mut_ptr().cast()
    }
    fn add<const N: usize>(&mut self, key: u32, handles: &[HANDLE; N]) -> io::Result<()> {
        // SAFETY: initialized list and live array. Caller keeps arrays alive
        // until the list is dropped after CreateProcessW.
        okay(unsafe {
            UpdateProcThreadAttribute(
                self.raw(),
                0,
                key as usize,
                handles.as_ptr().cast(),
                mem::size_of_val(handles),
                ptr::null_mut(),
                ptr::null(),
            )
        })
    }
}
impl Drop for AttrList {
    fn drop(&mut self) {
        // SAFETY: initialized storage owned by this instance, exactly one Delete.
        unsafe { DeleteProcThreadAttributeList(self.raw()) };
    }
}
struct Pipe {
    read: OwnedHandle,
    write: OwnedHandle,
}
fn pipe() -> io::Result<Pipe> {
    let (mut r, mut w) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: two valid output slots; no inheritable handle by default.
    okay(unsafe { CreatePipe(&mut r, &mut w, ptr::null(), 4096) })?;
    let read = owned(r)?;
    let write = owned(w)?;
    inherited(&read, false)?;
    inherited(&write, false)?;
    Ok(Pipe { read, write })
}
fn make_job() -> io::Result<OwnedHandle> {
    // SAFETY: unnamed private job; default non-inheritable handle.
    let job = owned(unsafe { CreateJobObjectW(ptr::null(), ptr::null()) })?;
    inherited(&job, false)?;
    // SAFETY: plain Win32 information structure containing flags.
    let mut limits = unsafe { mem::zeroed::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() };
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    okay(unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            mem::size_of_val(&limits) as u32,
        )
    })?;
    // SAFETY: same writable Win32 output.
    let mut got = unsafe { mem::zeroed::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() };
    okay(unsafe {
        QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&mut got as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            mem::size_of_val(&got) as u32,
            ptr::null_mut(),
        )
    })?;
    if got.BasicLimitInformation.LimitFlags != JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE {
        return Err(io::Error::other("job limits mismatch"));
    }
    Ok(job)
}
fn in_job(process: &OwnedHandle, job: &OwnedHandle) -> io::Result<bool> {
    let mut yes = 0;
    // SAFETY: valid owned process/job handles and output BOOL.
    okay(unsafe { IsProcessInJob(process.as_raw_handle(), job.as_raw_handle(), &mut yes) })?;
    Ok(yes != 0)
}
fn active(job: &OwnedHandle) -> io::Result<u32> {
    // SAFETY: valid job and writable information structure.
    let mut info = unsafe { mem::zeroed::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() };
    okay(unsafe {
        QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicAccountingInformation,
            (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            mem::size_of_val(&info) as u32,
            ptr::null_mut(),
        )
    })?;
    Ok(info.ActiveProcesses)
}
fn signaled(handle: &OwnedHandle) -> io::Result<bool> {
    // SAFETY: valid owned waitable process or event.
    match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}
fn exit_code(root: &OwnedHandle) -> io::Result<Option<u32>> {
    if !signaled(root)? {
        return Ok(None);
    }
    let mut code = 0;
    // SAFETY: exact signaled process handle, valid output.
    okay(unsafe { GetExitCodeProcess(root.as_raw_handle(), &mut code) })?;
    Ok(Some(code))
}
struct Suspended {
    job: OwnedHandle,
    root: OwnedHandle,
    primary: OwnedHandle,
    input: OwnedHandle,
    output: OwnedHandle,
    error: OwnedHandle,
}
fn spawn(exe: &Path, cwd: &Path, stage: &mut Stage) -> io::Result<Suspended> {
    exact_dir(cwd)?;
    let job = make_job()?;
    let input = pipe()?;
    let output = pipe()?;
    let error = pipe()?;
    for end in [&input.read, &output.write, &error.write] {
        inherited(end, true)?;
    }
    let handle_list = [
        input.read.as_raw_handle(),
        output.write.as_raw_handle(),
        error.write.as_raw_handle(),
    ];
    let job_list = [job.as_raw_handle()];
    let mut attrs = AttrList::new()?;
    attrs.add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handle_list)?;
    attrs.add(PROC_THREAD_ATTRIBUTE_JOB_LIST, &job_list)?;
    // SAFETY: valid zeroed Win32 plain structures, fields set explicitly.
    let mut info = unsafe { mem::zeroed::<STARTUPINFOEXW>() };
    let mut result = unsafe { mem::zeroed::<PROCESS_INFORMATION>() };
    info.StartupInfo.cb = mem::size_of::<STARTUPINFOEXW>() as u32;
    info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    info.StartupInfo.hStdInput = handle_list[0];
    info.StartupInfo.hStdOutput = handle_list[1];
    info.StartupInfo.hStdError = handle_list[2];
    info.lpAttributeList = attrs.raw();
    let application = wide(exe.as_os_str())?;
    let mut command = argv0(exe)?;
    let cwd = wide(cwd.as_os_str())?;
    let env = [0u16; 2]; // explicit empty UTF16 block
    *stage = Stage::CreateAttempted;
    // SAFETY: exact fixed application and mutable argv, live UTF16 buffers,
    // explicitly valid startup handles + job/handle attribute arrays. No shell.
    okay(unsafe {
        CreateProcessW(
            application.as_ptr(),
            command.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            CREATE_SUSPENDED
                | CREATE_UNICODE_ENVIRONMENT
                | EXTENDED_STARTUPINFO_PRESENT
                | CREATE_NO_WINDOW,
            env.as_ptr().cast(),
            cwd.as_ptr(),
            &info.StartupInfo,
            &mut result,
        )
    })?;
    *stage = Stage::CreatedSuspended;
    // API success yields two distinct owned handles. In unexpected failure
    // the job remains kill-on-close; the caller cannot claim zero creation.
    let root = owned(result.hProcess);
    let primary = owned(result.hThread);
    let root = root?;
    let primary = primary?;
    drop(attrs);
    // Close every parent reference to child-side handles BEFORE resume.
    drop(input.read);
    drop(output.write);
    drop(error.write);
    Ok(Suspended {
        job,
        root,
        primary,
        input: input.write,
        output: output.read,
        error: error.read,
    })
}
fn stop_tree(job: &OwnedHandle, root: &OwnedHandle) -> bool {
    // If tree accounting/root signal are already conclusively drained, no kill needed.
    if matches!(active(job), Ok(0)) && matches!(signaled(root), Ok(true)) {
        return true;
    }
    // SAFETY: exact private job object. This is not a PID-based kill.
    if unsafe { TerminateJobObject(job.as_raw_handle(), 0xe0000001) } == 0 {
        return false;
    }
    let end = Instant::now() + JOB_GRACE;
    loop {
        match (active(job), signaled(root)) {
            (Ok(0), Ok(true)) => return true,
            (Err(_), _) | (_, Err(_)) => return false,
            _ => {}
        }
        if Instant::now() >= end {
            return false;
        }
        thread::sleep(POLL);
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Input,
    Output,
    Error,
}
#[derive(Debug)]
struct IoDone {
    bytes: usize,
    text: Vec<u8>,
    status: &'static str,
}
impl IoDone {
    fn error(status: &'static str) -> Self {
        Self {
            bytes: 0,
            text: Vec::new(),
            status,
        }
    }
}
fn sync_reader(handle: OwnedHandle, kind: Kind, cancel: Arc<AtomicBool>) -> IoDone {
    let max = if kind == Kind::Output {
        OUT_MAX
    } else {
        ERR_MAX
    };
    let mut bytes = 0;
    let mut text = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if cancel.load(Ordering::Acquire) {
            return IoDone::error("io_cancelled");
        }
        let mut n = 0;
        // SAFETY: synchronous pipe and stable stack buffer; no OVERLAPPED.
        let ok = unsafe {
            ReadFile(
                handle.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut n,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            let e = io::Error::last_os_error().raw_os_error();
            if matches!(e, Some(v) if v==ERROR_BROKEN_PIPE as i32 || v==ERROR_NO_DATA as i32) {
                break;
            }
            return IoDone::error("read_failed");
        }
        if n == 0 {
            break;
        }
        let n = n as usize;
        if n > buf.len() || n > max - bytes {
            return IoDone::error(if kind == Kind::Output {
                "stdout_limit"
            } else {
                "stderr_limit"
            });
        }
        bytes += n;
        if kind == Kind::Output {
            text.extend_from_slice(&buf[..n]);
        }
    }
    IoDone {
        bytes,
        text,
        status: "eof",
    }
}
fn sync_writer(handle: OwnedHandle, mode: Mode, cancel: Arc<AtomicBool>) -> IoDone {
    let bytes = if mode == Mode::Blocked {
        vec![b'x'; 128 * 1024]
    } else {
        b"AWB_FIXTURE_INPUT".to_vec()
    };
    let mut offset = 0;
    while offset < bytes.len() {
        if cancel.load(Ordering::Acquire) {
            return IoDone::error("io_cancelled");
        }
        let len = (bytes.len() - offset).min(4096);
        let mut n = 0;
        // SAFETY: unique synchronous pipe handle, valid stable input and output count.
        let ok = unsafe {
            WriteFile(
                handle.as_raw_handle(),
                bytes[offset..].as_ptr(),
                len as u32,
                &mut n,
                ptr::null_mut(),
            )
        };
        if ok == 0 || n == 0 || n as usize > len {
            return IoDone::error("write_failed");
        }
        offset += n as usize;
    }
    IoDone {
        bytes: offset,
        text: Vec::new(),
        status: "written",
    }
}
struct Workers {
    pending: Vec<(Kind, JoinHandle<IoDone>)>,
    results: Vec<(Kind, IoDone)>,
    cancel: Arc<AtomicBool>,
}
impl Workers {
    fn new() -> Self {
        Self {
            pending: Vec::new(),
            results: Vec::new(),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
    fn start(&mut self, kind: Kind, handle: OwnedHandle, mode: Mode) -> io::Result<()> {
        let cancel = self.cancel.clone();
        let worker = thread::Builder::new()
            .name(format!("awb-fixture-{kind:?}"))
            .spawn(move || {
                if kind == Kind::Input {
                    sync_writer(handle, mode, cancel)
                } else {
                    sync_reader(handle, kind, cancel)
                }
            })?;
        self.pending.push((kind, worker));
        Ok(())
    }
    fn harvest(&mut self) {
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].1.is_finished() {
                let (kind, h) = self.pending.swap_remove(i);
                self.results.push((
                    kind,
                    h.join()
                        .unwrap_or_else(|_| IoDone::error("thread_panicked")),
                ));
            } else {
                i += 1;
            }
        }
    }
    fn io_error(&self) -> Option<&'static str> {
        self.results
            .iter()
            .find_map(|(_, r)| (!matches!(r.status, "written" | "eof")).then_some(r.status))
    }
    fn result(&self, kind: Kind) -> Option<&IoDone> {
        self.results
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, r)| r)
    }
    fn join_after_stop(&mut self) -> bool {
        let graceful = Instant::now() + IO_GRACE;
        loop {
            self.harvest();
            if self.pending.is_empty() {
                return true;
            }
            if Instant::now() >= graceful {
                break;
            }
            thread::sleep(POLL);
        }
        self.cancel.store(true, Ordering::Release);
        let deadline = Instant::now() + IO_GRACE;
        loop {
            self.harvest();
            if self.pending.is_empty() {
                return true;
            }
            for (_, h) in &self.pending {
                // SAFETY: live uniquely retained native thread handle.
                // A cancel call is not completion. Retried while worker lives.
                if unsafe { CancelSynchronousIo(h.as_raw_handle()) } == 0 {
                    // ERROR_NOT_FOUND can be a race before I/O was issued.
                    let _not_found =
                        io::Error::last_os_error().raw_os_error() == Some(ERROR_NOT_FOUND as i32);
                }
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(POLL);
        }
    }
}
fn parse_grand_pid(record: &str) -> io::Result<Option<u32>> {
    // The create-new marker can be visible before the full write completes.
    // Never interpret a numeric prefix as a different process identity.
    if record.len() > 12 {
        return Err(io::Error::other("oversized grandchild PID marker"));
    }
    let Some(record) = record.strip_suffix('\n') else {
        return Ok(None);
    };
    let digits = record.strip_suffix('\r').unwrap_or(record);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::Error::other("malformed grandchild PID marker"));
    }
    match digits.parse::<u32>() {
        Ok(pid) if pid > 0 => Ok(Some(pid)),
        _ => Err(io::Error::other("invalid grandchild PID")),
    }
}
#[cfg(test)]
#[test]
fn grand_pid_marker_requires_complete_record() {
    assert_eq!(parse_grand_pid("12").unwrap(), None);
    assert_eq!(parse_grand_pid("123\r").unwrap(), None);
    assert_eq!(parse_grand_pid("123\n").unwrap(), Some(123));
    assert_eq!(parse_grand_pid("4294967295\r\n").unwrap(), Some(u32::MAX));
    assert!(parse_grand_pid("123\n456\n").is_err());
    assert!(parse_grand_pid("0\n").is_err());
}
fn grand_handle(
    cwd: &Path,
    job: &OwnedHandle,
    root: &OwnedHandle,
) -> io::Result<Option<OwnedHandle>> {
    let record = match fs::read_to_string(cwd.join("grand.pid")) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let Some(pid) = parse_grand_pid(&record)? else {
        return Ok(None);
    };
    // SAFETY: exact retained root handle; GetProcessId is observational.
    let root_pid = unsafe { GetProcessId(root.as_raw_handle()) };
    if root_pid == 0 || root_pid == pid {
        return Err(io::Error::other(
            "grandchild identity is not distinct from root",
        ));
    }
    // SAFETY: observational handle only. Never terminate by numeric PID.
    let handle = owned(unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    })?;
    if !in_job(&handle, job)? {
        return Err(io::Error::other("grandchild not in exact job"));
    }
    Ok(Some(handle))
}
#[derive(Default)]
struct Evidence {
    root: Option<u32>,
    clean: bool,
    grand: bool,
    active_before: u32,
    active_after: Option<u32>,
    root_signaled_before_stop: bool,
    grand_live_before_stop: bool,
    root_signaled_after_stop: bool,
    pipes_joined: bool,
    streams_complete: bool,
    sentinel_clear: bool,
    input: usize,
    out: usize,
    err: usize,
    marker: bool,
}
fn report(mode: Mode, stage: Stage, reason: &str, e: Evidence) {
    let Evidence {
        root,
        clean,
        grand,
        active_before,
        active_after,
        root_signaled_before_stop,
        grand_live_before_stop,
        root_signaled_after_stop,
        pipes_joined,
        streams_complete,
        sentinel_clear,
        input,
        out,
        err,
        marker,
    } = e;
    println!(
        "mode={} stage={stage:?} reason={reason} root={} cleanup={} grand_signaled={grand} active_before={active_before} active_after={} root_signaled_before_stop={root_signaled_before_stop} grand_live_before_stop={grand_live_before_stop} root_signaled_after_stop={root_signaled_after_stop} pipes_joined={pipes_joined} streams_complete={streams_complete} sentinel_clear={sentinel_clear} input={input} stdout={out} stderr={err} marker={marker}",
        mode.name(),
        root.map_or_else(|| "unknown".into(), |c| c.to_string()),
        if clean {
            "JobEmptyRootSignaledPipesJoined"
        } else {
            "Unconfirmed"
        },
        active_after.map_or_else(|| "unknown".into(), |n| n.to_string())
    );
}
pub(super) fn run_cli() -> i32 {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [mode] = args.as_slice() else {
        eprintln!("only a fixed fixture scenario is accepted");
        return 2;
    };
    let Some(mode) = Mode::parse(mode) else {
        return 2;
    };
    // Build-enrolled exact fixture, not a caller-controlled expected hash.
    let Some(digest_expected) = option_env!("AWB_FIXED_FIXTURE_SHA256") else {
        report(
            mode,
            Stage::NeverCreated,
            "fixture_not_enrolled",
            Evidence::default(),
        );
        return 2;
    };
    if digest_expected.len() != 64
        || !digest_expected
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return 2;
    }
    if mode == Mode::PreCancel {
        report(
            mode,
            Stage::NeverCreated,
            "pre_cancelled",
            Evidence {
                sentinel_clear: true,
                ..Evidence::default()
            },
        );
        return 3;
    }
    let mut stage = Stage::NeverCreated;
    let start = (|| -> io::Result<_> {
        let exe = std::env::current_exe()?
            .canonicalize()?
            .parent()
            .ok_or_else(|| io::Error::other("no binary directory"))?
            .join("awb-windows-fixture.exe");
        let file = digest::validated_file(&exe)?;
        if digest::digest_file(&file)? != digest_expected {
            return Err(io::Error::other("fixture digest mismatch"));
        }
        let scratch = Scratch::new()?;
        // SAFETY: inert test event, deliberately inheritable, excluded from
        // actual handle list. No user handle; no other subprocess spawns.
        let sentinel = owned(unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) })?;
        inherited(&sentinel, true)?;
        fs::write(
            scratch.0.join("sentinel-handle"),
            format!("{}", sentinel.as_raw_handle() as usize),
        )?;
        fs::write(scratch.0.join("mode"), mode.name())?;
        let process = spawn(&exe, &scratch.0, &mut stage)?;
        Ok((process, scratch, sentinel, file))
    })();
    let (process, scratch, sentinel, _file) = match start {
        Ok(p) => p,
        Err(_) => {
            report(mode, stage, "launch_failed", Evidence::default());
            return 2;
        }
    };
    let Suspended {
        job,
        root,
        primary,
        input,
        output,
        error,
    } = process;
    if inherited(&sentinel, false).is_err() {
        let _ = stop_tree(&job, &root);
        report(mode, stage, "sentinel_flags_failed", Evidence::default());
        std::process::exit(4);
    }
    let verified = matches!(in_job(&root, &job), Ok(true)) && matches!(active(&job), Ok(1));
    if !verified {
        // Exact returned root, still suspended because no ResumeThread was issued.
        // In the unexpected membership failure, stop root directly as well.
        let _ = unsafe { TerminateProcess(root.as_raw_handle(), 0xe0000002) };
        let _ = stop_tree(&job, &root);
        report(
            mode,
            stage,
            "membership_failed",
            Evidence {
                sentinel_clear: matches!(signaled(&sentinel), Ok(false)),
                ..Evidence::default()
            },
        );
        std::process::exit(4);
    }
    if mode == Mode::SuspendedCancel {
        // Explicit synthetic test scenario, no ResumeThread, no I/O worker.
        // All parent-side copies are dropped and the exact job/root drained.
        drop(primary);
        drop(input);
        drop(output);
        drop(error);
        let active_before = active(&job);
        let stopped = stop_tree(&job, &root);
        let root_code = exit_code(&root).ok().flatten();
        let active_after = active(&job).ok();
        let root_signaled_after_stop = matches!(signaled(&root), Ok(true));
        let sentinel_clear = matches!(signaled(&sentinel), Ok(false));
        let ready_missing = matches!(fs::symlink_metadata(scratch.0.join("root.ready")),Err(e) if e.kind()==io::ErrorKind::NotFound);
        let clean = stopped
            && matches!(active_before, Ok(1))
            && root_code.is_some()
            && active_after == Some(0)
            && root_signaled_after_stop
            && sentinel_clear
            && ready_missing;
        report(
            mode,
            stage,
            if clean {
                "suspended_cancelled"
            } else {
                "suspended_cleanup_unconfirmed"
            },
            Evidence {
                root: root_code,
                clean,
                active_before: active_before.unwrap_or(u32::MAX),
                active_after,
                root_signaled_after_stop,
                pipes_joined: true, // no workers started; parent ends dropped
                sentinel_clear,
                ..Evidence::default()
            },
        );
        if !clean {
            std::process::exit(4);
        }
        return 3;
    }
    stage = Stage::MayHaveRun;
    // SAFETY: exact still-owned suspended initial thread.
    if unsafe { ResumeThread(primary.as_raw_handle()) } != 1 {
        let _ = stop_tree(&job, &root);
        report(
            mode,
            stage,
            "resume_failed",
            Evidence {
                sentinel_clear: matches!(signaled(&sentinel), Ok(false)),
                ..Evidence::default()
            },
        );
        std::process::exit(4);
    }
    drop(primary);
    let mut workers = Workers::new();
    let worker_start = workers
        .start(Kind::Input, input, mode)
        .and_then(|()| workers.start(Kind::Output, output, mode))
        .and_then(|()| workers.start(Kind::Error, error, mode));
    let started = Instant::now();
    let deadline = started
        + if matches!(mode, Mode::Blocked | Mode::Wait) {
            Duration::from_secs(3)
        } else {
            Duration::from_secs(5)
        };
    let mut root_exit = None;
    let mut grand = None;
    let mut reason = if worker_start.is_ok() {
        "normal"
    } else {
        "worker_start_failed"
    };
    if worker_start.is_ok() {
        loop {
            workers.harvest();
            if stage == Stage::MayHaveRun
                && fs::read(scratch.0.join("root.ready")).is_ok_and(|v| v == b"fixture-ready")
            {
                stage = Stage::RunningObserved;
            }
            if mode.grand() && grand.is_none() {
                match grand_handle(&scratch.0, &job, &root) {
                    Ok(h) => grand = h,
                    Err(_) => {
                        reason = "grand_observation_failed";
                        break;
                    }
                }
            }
            if let Some(e) = workers.io_error() {
                reason = e;
                break;
            }
            match exit_code(&root) {
                Ok(Some(code)) => {
                    root_exit = Some(code);
                    // Root exit can race this poll's earlier PID marker read.
                    // The fixture closes its complete marker before returning.
                    if mode.grand() && grand.is_none() {
                        match grand_handle(&scratch.0, &job, &root) {
                            Ok(handle) => grand = handle,
                            Err(_) => reason = "grand_observation_failed",
                        }
                    }
                    break;
                }
                Ok(None) => {}
                Err(_) => {
                    reason = "root_observation_failed";
                    break;
                }
            }
            if mode == Mode::Cancel
                && grand.is_some()
                && started.elapsed() > Duration::from_millis(200)
            {
                reason = "cancelled";
                break;
            }
            if Instant::now() >= deadline {
                reason = "timed_out";
                break;
            }
            thread::sleep(POLL);
        }
    }
    let active_before = match active(&job) {
        Ok(n) => n,
        Err(_) => {
            reason = "job_query_failed";
            u32::MAX
        }
    };
    // Root termination and job membership accounting are separate Win32
    // observations. A signaled root can still be included in ActiveProcesses.
    // Prove early-exit order from the exact retained process handles, not a
    // requirement that the pre-stop accounting sample already be one.
    let root_signaled_before_stop = matches!(signaled(&root), Ok(true));
    let grand_live_before_stop = grand
        .as_ref()
        .is_some_and(|h| matches!(in_job(h, &job), Ok(true)) && matches!(signaled(h), Ok(false)));
    if mode == Mode::Early
        && reason == "normal"
        && (!root_signaled_before_stop
            || !grand_live_before_stop
            || !matches!(active_before, 1 | 2))
    {
        reason = "early_order_unconfirmed";
    }
    let tree_clean = stop_tree(&job, &root);
    let joined = workers.join_after_stop();
    let active_after = active(&job).ok();
    let root_signaled_after_stop = matches!(signaled(&root), Ok(true));
    let streams_complete = workers
        .result(Kind::Input)
        .is_some_and(|r| r.status == "written")
        && workers
            .result(Kind::Output)
            .is_some_and(|r| r.status == "eof")
        && workers
            .result(Kind::Error)
            .is_some_and(|r| r.status == "eof");
    let grand_stopped = grand
        .as_ref()
        .is_some_and(|h| matches!(signaled(h), Ok(true)));
    let sentinel_clear = matches!(signaled(&sentinel), Ok(false));
    let clean = tree_clean
        && joined
        && active_after == Some(0)
        && root_signaled_after_stop
        && (!mode.grand() || grand_stopped)
        && sentinel_clear;
    let input = workers.result(Kind::Input).map_or(0, |r| r.bytes);
    let stdout = workers.result(Kind::Output).map_or(0, |r| r.bytes);
    let stderr = workers.result(Kind::Error).map_or(0, |r| r.bytes);
    let marker = workers.result(Kind::Output).is_some_and(|r| {
        r.status == "eof" && (r.text == b"AWB_FIXTURE_OK\r\n" || r.text == b"AWB_FIXTURE_OK\n")
    });
    if stage == Stage::MayHaveRun
        && fs::read(scratch.0.join("root.ready")).is_ok_and(|v| v == b"fixture-ready")
    {
        stage = Stage::RunningObserved;
    }
    if reason == "normal" {
        if stage != Stage::RunningObserved {
            reason = "root_unobserved";
        } else if let Some(e) = workers.io_error() {
            reason = e;
        } else if !streams_complete {
            reason = "streams_incomplete";
        } else if root_exit != Some(0) {
            reason = "root_failed";
        } else if !marker {
            reason = "bad_marker";
        }
    }
    if !sentinel_clear {
        reason = "sentinel_leaked";
    }
    report(
        mode,
        stage,
        reason,
        Evidence {
            root: root_exit,
            clean,
            grand: grand_stopped,
            active_before,
            active_after,
            root_signaled_before_stop,
            grand_live_before_stop,
            root_signaled_after_stop,
            pipes_joined: joined,
            streams_complete,
            sentinel_clear,
            input,
            out: stdout,
            err: stderr,
            marker,
        },
    );
    if !clean {
        // Dedicated one-shot process. Do NOT drop possibly live JoinHandles
        // or return to a reusable host. OS closes the private job handle on
        // exit; report did not claim cleanup confirmation. Scratch retained.
        std::process::exit(4);
    }
    if reason == "normal" && root_exit == Some(0) && marker && sentinel_clear {
        0
    } else {
        3
    }
}
