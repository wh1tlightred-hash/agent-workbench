//! Bounded synchronous pipe ownership. Never coerce synchronous handles into
//! Windows std ChildStdin/ChildStdout, which have different I/O semantics.
use crate::native::{inherited, owned};
use awb_windows_supervisor_protocol::{IoFacts, IoStatus};
use std::{
    io::{self, Read, Write},
    os::windows::io::{AsRawHandle, OwnedHandle},
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_NOT_FOUND,
        ERROR_OPERATION_ABORTED,
    },
    Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType, ReadFile, WriteFile},
    System::{Console::GetStdHandle, IO::CancelSynchronousIo, Threading::GetCurrentProcess},
};
pub(crate) const POLL: Duration = Duration::from_millis(10);
pub(crate) const DRAIN: Duration = Duration::from_secs(2);
pub(crate) struct SyncPipe(OwnedHandle);
impl SyncPipe {
    pub(crate) fn new(h: OwnedHandle) -> Self {
        Self(h)
    }
    pub(crate) fn inherited_std(std_handle: u32) -> io::Result<Self> {
        // SAFETY: GetStdHandle returns a borrowed process standard handle.
        // Require pipe type, duplicate exact handle non-inheritable and own
        // the duplicate only. No use of ambient file or console handles.
        let raw = unsafe { GetStdHandle(std_handle) };
        if raw.is_null() || unsafe { GetFileType(raw) } != FILE_TYPE_PIPE {
            return Err(io::Error::other("standard handle not a pipe"));
        }
        let mut copy = ptr::null_mut();
        let current = unsafe { GetCurrentProcess() };
        if unsafe {
            DuplicateHandle(
                current,
                raw,
                current,
                &mut copy,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let copy = owned(copy)?;
        inherited(&copy, false)?;
        Ok(Self(copy))
    }
}
impl Read for SyncPipe {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        let cap = b.len().min(u32::MAX as usize) as u32;
        let mut n = 0;
        // SAFETY: exact synchronous unique pipe, stable valid buffer and count.
        if unsafe {
            ReadFile(
                self.0.as_raw_handle(),
                b.as_mut_ptr(),
                cap,
                &mut n,
                ptr::null_mut(),
            )
        } == 0
        {
            let e = io::Error::last_os_error();
            if matches!(e.raw_os_error(),Some(v) if v==ERROR_BROKEN_PIPE as i32||v==ERROR_NO_DATA as i32)
            {
                return Ok(0);
            }
            return Err(e);
        }
        if n > cap {
            return Err(io::Error::other("invalid read count"));
        }
        Ok(n as usize)
    }
}
impl Write for SyncPipe {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        let cap = b.len().min(u32::MAX as usize) as u32;
        let mut n = 0;
        // SAFETY: exact synchronous owned handle, stable valid source/count.
        if unsafe {
            WriteFile(
                self.0.as_raw_handle(),
                b.as_ptr(),
                cap,
                &mut n,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if n > cap {
            return Err(io::Error::other("invalid write count"));
        }
        Ok(n as usize)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    } // no blocking FlushFileBuffers
}
pub(crate) fn cancel_io<T>(h: &JoinHandle<T>) -> io::Result<bool> {
    // SAFETY: exact live thread handle owned by the retained JoinHandle.
    if unsafe { CancelSynchronousIo(h.as_raw_handle()) } != 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
        Ok(false)
    } else {
        Err(e)
    }
}
pub(crate) fn wait_join<T>(h: &JoinHandle<T>, end: Instant, stop: bool) -> bool {
    while !h.is_finished() && Instant::now() < end {
        if stop {
            let _ = cancel_io(h);
        }
        thread::sleep(POLL);
    }
    h.is_finished()
}
#[derive(Default)]
pub(crate) struct Progress {
    pub(crate) bytes: AtomicU32,
    pub(crate) in_flight: AtomicBool,
    pub(crate) aborted: AtomicBool,
}
#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub(crate) enum Kind {
    Input,
    Output,
    Error,
}
pub(crate) struct Done {
    pub(crate) facts: IoFacts,
    pub(crate) data: Vec<u8>,
}
fn result(count: u32, status: IoStatus, data: Vec<u8>) -> Done {
    Done {
        facts: IoFacts {
            observed_bytes: count,
            status,
        },
        data,
    }
}
fn writer(mut p: SyncPipe, bytes: Vec<u8>, stop: Arc<AtomicBool>, progress: Arc<Progress>) -> Done {
    let mut offset = 0;
    while offset < bytes.len() {
        if stop.load(Ordering::Acquire) {
            return result(offset as u32, IoStatus::Cancelled, Vec::new());
        }
        progress.in_flight.store(true, Ordering::Release);
        let n = p.write(&bytes[offset..bytes.len().min(offset + 4096)]);
        progress.in_flight.store(false, Ordering::Release);
        match n {
            Ok(n) if n > 0 => {
                offset += n;
                progress.bytes.store(offset as u32, Ordering::Release);
            }
            Err(e) if e.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) => {
                progress.aborted.store(true, Ordering::Release);
                return result(offset as u32, IoStatus::Cancelled, Vec::new());
            }
            _ => return result(offset as u32, IoStatus::Error, Vec::new()),
        }
    }
    result(offset as u32, IoStatus::Complete, Vec::new())
}
fn reader(
    mut p: SyncPipe,
    cap: usize,
    retain: bool,
    stop: Arc<AtomicBool>,
    progress: Arc<Progress>,
) -> Done {
    let mut count = 0usize;
    let mut out = Vec::new();
    let mut b = [0u8; 4096];
    loop {
        if stop.load(Ordering::Acquire) {
            return result(count as u32, IoStatus::Cancelled, Vec::new());
        }
        progress.in_flight.store(true, Ordering::Release);
        let n = p.read(&mut b);
        progress.in_flight.store(false, Ordering::Release);
        match n {
            Ok(0) => return result(count as u32, IoStatus::Eof, out),
            Ok(n) => {
                if n > cap - count {
                    progress.bytes.store(cap as u32, Ordering::Release);
                    return result(cap as u32, IoStatus::Limit, Vec::new());
                }
                count += n;
                progress.bytes.store(count as u32, Ordering::Release);
                if retain {
                    out.extend_from_slice(&b[..n]);
                }
            }
            Err(e) if e.raw_os_error() == Some(ERROR_OPERATION_ABORTED as i32) => {
                progress.aborted.store(true, Ordering::Release);
                return result(count as u32, IoStatus::Cancelled, Vec::new());
            }
            Err(_) => return result(count as u32, IoStatus::Error, Vec::new()),
        }
    }
}
pub(crate) struct Actors {
    pending: Vec<(Kind, JoinHandle<Done>, Arc<Progress>)>,
    results: Vec<(Kind, Done)>,
    stop: Arc<AtomicBool>,
    pub(crate) input_progress: Arc<Progress>,
}
impl Actors {
    pub(crate) fn new() -> Self {
        Self {
            pending: Vec::new(),
            results: Vec::new(),
            stop: Arc::new(AtomicBool::new(false)),
            input_progress: Arc::new(Progress::default()),
        }
    }
    pub(crate) fn writer(&mut self, p: OwnedHandle, bytes: Vec<u8>) -> io::Result<()> {
        let stop = self.stop.clone();
        let progress = self.input_progress.clone();
        let work = progress.clone();
        let h = thread::Builder::new()
            .name("awb-inner-input".into())
            .spawn(move || writer(SyncPipe::new(p), bytes, stop, work))?;
        self.pending.push((Kind::Input, h, progress));
        Ok(())
    }
    pub(crate) fn reader(
        &mut self,
        kind: Kind,
        p: OwnedHandle,
        cap: usize,
        retain: bool,
    ) -> io::Result<()> {
        let stop = self.stop.clone();
        let progress = Arc::new(Progress::default());
        let work = progress.clone();
        let h = thread::Builder::new()
            .name("awb-inner-reader".into())
            .spawn(move || reader(SyncPipe::new(p), cap, retain, stop, work))?;
        self.pending.push((kind, h, progress));
        Ok(())
    }
    pub(crate) fn harvest(&mut self) {
        let mut i = 0;
        while i < self.pending.len() {
            if self.pending[i].1.is_finished() {
                let (k, h, progress) = self.pending.swap_remove(i);
                let done = h.join().unwrap_or_else(|_| {
                    result(
                        progress.bytes.load(Ordering::Acquire),
                        IoStatus::Unknown,
                        Vec::new(),
                    )
                });
                self.results.push((k, done));
            } else {
                i += 1;
            }
        }
    }
    pub(crate) fn done(&self, kind: Kind) -> Option<&Done> {
        self.results
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, d)| d)
    }
    pub(crate) fn facts(&self, kind: Kind) -> IoFacts {
        if let Some(d) = self.done(kind) {
            return d.facts;
        }
        if let Some((_, _, p)) = self.pending.iter().find(|(k, _, _)| *k == kind) {
            return IoFacts {
                observed_bytes: p.bytes.load(Ordering::Acquire),
                status: IoStatus::Unknown,
            };
        }
        IoFacts {
            observed_bytes: 0,
            status: IoStatus::NotStarted,
        }
    }
    pub(crate) fn cancel_pending_input(&self) -> io::Result<bool> {
        if let Some((_, h, _)) = self.pending.iter().find(|(k, _, _)| *k == Kind::Input) {
            cancel_io(h)
        } else {
            Ok(false)
        }
    }
    pub(crate) fn join_after_stop(&mut self) -> bool {
        let end = Instant::now() + DRAIN;
        loop {
            self.harvest();
            if self.pending.is_empty() {
                return true;
            }
            if Instant::now() >= end {
                break;
            }
            thread::sleep(POLL);
        }
        self.stop.store(true, Ordering::Release);
        let end = Instant::now() + DRAIN;
        loop {
            self.harvest();
            if self.pending.is_empty() {
                return true;
            }
            for (_, h, _) in &self.pending {
                let _ = cancel_io(h);
            }
            if Instant::now() >= end {
                return false;
            }
            thread::sleep(POLL);
        }
    }
}
