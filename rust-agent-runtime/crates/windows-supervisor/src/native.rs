//! Narrow dedicated Win32 process primitives for the fixed helper and test
//! parent only. The caller chooses only a build-enrolled fixed sibling.
use awb_windows_supervisor_protocol::LaunchStage;
use std::{
    ffi::OsStr,
    fs, io, mem,
    os::windows::{
        ffi::OsStrExt,
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_INSUFFICIENT_BUFFER, GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT,
        INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
    System::{JobObjects::*, Pipes::CreatePipe, Threading::*},
};
const POLL: Duration = Duration::from_millis(10);
const JOB_GRACE: Duration = Duration::from_secs(2);
pub(crate) fn owned(raw: HANDLE) -> io::Result<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: caller passes only freshly acquired, uniquely owned, valid Win32 handles.
    Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
}
pub(crate) fn okay(value: i32) -> io::Result<()> {
    if value == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
pub(crate) fn inherited(handle: &OwnedHandle, enable: bool) -> io::Result<()> {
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
pub(crate) fn exact_dir(path: &Path) -> io::Result<()> {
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
pub(crate) fn in_job(process: &OwnedHandle, job: &OwnedHandle) -> io::Result<bool> {
    let mut yes = 0;
    // SAFETY: valid owned process/job handles and output BOOL.
    okay(unsafe { IsProcessInJob(process.as_raw_handle(), job.as_raw_handle(), &mut yes) })?;
    Ok(yes != 0)
}
pub(crate) fn active(job: &OwnedHandle) -> io::Result<u32> {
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
pub(crate) fn signaled(handle: &OwnedHandle) -> io::Result<bool> {
    // SAFETY: valid owned waitable process or event.
    match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}
pub(crate) fn exit_code(root: &OwnedHandle) -> io::Result<Option<u32>> {
    if !signaled(root)? {
        return Ok(None);
    }
    let mut code = 0;
    // SAFETY: exact signaled process handle, valid output.
    okay(unsafe { GetExitCodeProcess(root.as_raw_handle(), &mut code) })?;
    Ok(Some(code))
}
pub(crate) struct Suspended {
    pub(crate) job: OwnedHandle,
    pub(crate) root: OwnedHandle,
    pub(crate) primary: OwnedHandle,
    pub(crate) input: OwnedHandle,
    pub(crate) output: OwnedHandle,
    pub(crate) error: OwnedHandle,
}
pub(crate) fn spawn(exe: &Path, cwd: &Path, stage: &mut LaunchStage) -> io::Result<Suspended> {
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
    *stage = LaunchStage::CreateAttempted;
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
    *stage = LaunchStage::CreatedSuspended;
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
pub(crate) struct Stop {
    pub(crate) confirmed: bool,
    pub(crate) requested: bool,
}
pub(crate) fn stop_tree(job: &OwnedHandle, root: &OwnedHandle) -> Stop {
    if matches!(active(job), Ok(0)) && matches!(signaled(root), Ok(true)) {
        return Stop {
            confirmed: true,
            requested: false,
        };
    }
    // SAFETY: exact private job, never PID-based termination.
    if unsafe { TerminateJobObject(job.as_raw_handle(), 0xe0000001) } == 0 {
        return Stop {
            confirmed: false,
            requested: true,
        };
    }
    let end = Instant::now() + JOB_GRACE;
    loop {
        match (active(job), signaled(root)) {
            (Ok(0), Ok(true)) => {
                return Stop {
                    confirmed: true,
                    requested: true,
                };
            }
            (Err(_), _) | (_, Err(_)) => {
                return Stop {
                    confirmed: false,
                    requested: true,
                };
            }
            _ => {}
        }
        if Instant::now() >= end {
            return Stop {
                confirmed: false,
                requested: true,
            };
        }
        thread::sleep(POLL);
    }
}
pub(crate) fn verified(s: &Suspended) -> bool {
    matches!(in_job(&s.root, &s.job), Ok(true)) && matches!(active(&s.job), Ok(1))
}
pub(crate) fn resume(primary: &OwnedHandle) -> bool {
    // SAFETY: exact retained primary thread of suspended known fixture.
    (unsafe { ResumeThread(primary.as_raw_handle()) }) == 1
}
pub(crate) fn stop_unassigned_root(root: &OwnedHandle) {
    // SAFETY: returned root handle before any resume; no PID lookup/kill.
    let _ = unsafe { TerminateProcess(root.as_raw_handle(), 0xe0000002) };
}
