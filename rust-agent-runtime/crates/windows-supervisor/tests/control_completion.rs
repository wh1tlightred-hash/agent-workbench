//! Deterministic control races: a real framed Run is consumed first; the
//! reader acknowledges entering the next read *after* consuming the prefix.
//! No sleeps are used to arrange event delivery relative to the deadline.
#[path = "../src/supervisor/control.rs"]
mod control;

use awb_windows_supervisor_protocol::{Outcome, RunRequest, write_cancel, write_run};
use control::ControlActor;
use std::{
    io::{self, Cursor, Read},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};
const WATCHDOG: Duration = Duration::from_secs(3);
const TICK: Duration = Duration::from_millis(1);
const NONCE: [u8; 16] = [2; 16];

fn frames() -> (Vec<u8>, Vec<u8>) {
    let run = RunRequest::new(NONCE, [9; 32], 1000, b"fixture".to_vec()).unwrap();
    let (mut wire, mut cancel) = (Vec::new(), Vec::new());
    write_run(&mut wire, &run).unwrap();
    write_cancel(&mut cancel, NONCE).unwrap();
    (wire, cancel)
}
enum ReadEnd {
    Eof,
    Error(i32),
    Bytes(Vec<u8>),
}
struct GatedReader {
    wire: Cursor<Vec<u8>>,
    entered: Option<Sender<()>>,
    release: Receiver<ReadEnd>,
}
impl Read for GatedReader {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.wire.read(b)?;
        if n != 0 {
            return Ok(n);
        }
        let Some(entered) = self.entered.take() else {
            return Ok(0);
        };
        entered.send(()).unwrap();
        match self.release.recv_timeout(WATCHDOG).unwrap() {
            ReadEnd::Eof => Ok(0),
            ReadEnd::Error(e) => Err(io::Error::from_raw_os_error(e)),
            ReadEnd::Bytes(beyond_gate) => {
                self.wire = Cursor::new(beyond_gate);
                self.wire.read(b)
            }
        }
    }
}
fn blocked(prefix: usize) -> (ControlActor, Sender<ReadEnd>) {
    let (mut wire, cancel) = frames();
    wire.extend_from_slice(&cancel[..prefix]);
    let (entered, ready) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let actor = ControlActor::start(GatedReader {
        wire: Cursor::new(wire),
        entered: Some(entered),
        release: gate,
    })
    .unwrap();
    assert_eq!(actor.request(WATCHDOG).unwrap().nonce(), NONCE);
    ready.recv_timeout(WATCHDOG).unwrap();
    (actor, release)
}
// Use the same provisional stop and completion decisions as CreatedSuspended;
// open the reader gate only inside the shutdown interrupt callback.
fn finish_during_join(
    prefix: usize,
    end: ReadEnd,
    accepted: bool,
    provisional: Outcome,
) -> Outcome {
    let (mut actor, release) = blocked(prefix);
    assert_eq!(actor.stop_reason(Instant::now()), Some(Outcome::TimedOut));
    let mut once = Some(end);
    let (joined, result) = actor.finish_with(provisional, Instant::now() + WATCHDOG, TICK, |_| {
        if let Some(end) = once.take() {
            release.send(end).unwrap();
        }
        Ok(accepted)
    });
    assert!(joined && once.is_none());
    result
}

#[test]
fn suspended_deadline_keeps_partial_cancel_failure_at_join() {
    for (prefix, end, accepted) in [(1, ReadEnd::Error(995), true), (4, ReadEnd::Eof, false)] {
        assert_eq!(
            finish_during_join(prefix, end, accepted, Outcome::TimedOut),
            Outcome::ProtocolError
        );
    }
}
#[test]
fn prelaunch_observed_control_survives_later_expiry() {
    for (end, expected) in [
        (ReadEnd::Error(5), Outcome::ProtocolError),
        (ReadEnd::Eof, Outcome::Cancelled),
    ] {
        let (mut actor, release) = blocked(0);
        release.send(end).unwrap();
        let guard = Instant::now() + WATCHDOG;
        while actor.poll() != Some(expected) {
            assert!(Instant::now() < guard, "control not observed");
            thread::yield_now();
        }
        assert_eq!(actor.stop_reason(Instant::now()), Some(expected));
        assert_eq!(
            actor.finish_with(Outcome::TimedOut, guard, TICK, |_| Ok(false)),
            (true, expected)
        );
    }
}
#[test]
fn idle_shutdown_exception_requires_all_three_observations() {
    for (prefix, errno, accepted, expected) in [
        (0, 995, true, Outcome::TimedOut),
        (0, 995, false, Outcome::ProtocolError),
        (0, 5, true, Outcome::ProtocolError),
        (1, 995, true, Outcome::ProtocolError),
    ] {
        assert_eq!(
            finish_during_join(prefix, ReadEnd::Error(errno), accepted, Outcome::TimedOut),
            expected
        );
    }
}
#[test]
fn late_cancel_and_eof_cannot_erase_existing_protocol_failure() {
    for (end, provisional, expected) in [
        (
            ReadEnd::Bytes(frames().1),
            Outcome::TimedOut,
            Outcome::Cancelled,
        ),
        (ReadEnd::Eof, Outcome::TimedOut, Outcome::Cancelled),
        (ReadEnd::Eof, Outcome::ProtocolError, Outcome::ProtocolError),
        (
            ReadEnd::Error(5),
            Outcome::NaturalExit,
            Outcome::ProtocolError,
        ),
        (
            ReadEnd::Error(5),
            Outcome::Cancelled,
            Outcome::ProtocolError,
        ),
        (
            ReadEnd::Error(5),
            Outcome::CleanupUnconfirmed,
            Outcome::CleanupUnconfirmed,
        ),
    ] {
        assert_eq!(finish_during_join(0, end, false, provisional), expected);
    }
}
#[test]
fn incomplete_control_join_remains_unconfirmed() {
    let (mut actor, release) = blocked(1);
    assert_eq!(
        actor.finish_with(Outcome::ProtocolError, Instant::now(), TICK, |_| panic!(
            "expired"
        )),
        (false, Outcome::CleanupUnconfirmed)
    );
    // Reap the test reader; the real single-use helper fail-stops here.
    release.send(ReadEnd::Eof).unwrap();
    assert_eq!(
        actor.finish_with(Outcome::TimedOut, Instant::now() + WATCHDOG, TICK, |_| Ok(
            false
        )),
        (true, Outcome::ProtocolError)
    );
}

#[cfg(all(windows, feature = "windows-supervisor"))]
#[allow(dead_code)]
#[path = "../src/native.rs"]
mod native;
#[cfg(all(windows, feature = "windows-supervisor"))]
#[allow(dead_code)]
#[path = "../src/pipes.rs"]
mod pipes;

#[cfg(all(windows, feature = "windows-supervisor"))]
#[test]
fn native_pending_partial_cancel_is_not_an_idle_interrupt() {
    use std::{io::Write, ptr};
    use windows_sys::Win32::System::Pipes::CreatePipe;
    struct Boundary {
        pipe: pipes::SyncPipe,
        remaining: usize,
        entered: Option<Sender<()>>,
    }
    impl Read for Boundary {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            if self.remaining == 0 {
                if let Some(entered) = self.entered.take() {
                    entered.send(()).unwrap();
                }
            }
            let n = self.pipe.read(b)?;
            self.remaining = self.remaining.saturating_sub(n);
            Ok(n)
        }
    }
    let (mut r, mut w) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: two writable output slots; default non-inheritable anonymous
    // pipe, both handles passed into their owning wrappers exactly once.
    assert_ne!(unsafe { CreatePipe(&mut r, &mut w, ptr::null(), 4096) }, 0);
    let mut writer = pipes::SyncPipe::new(native::owned(w).unwrap());
    let (mut wire, cancel) = frames();
    wire.extend_from_slice(&cancel[..4]);
    let (entered, ready) = mpsc::channel();
    let mut actor = ControlActor::start(Boundary {
        pipe: pipes::SyncPipe::new(native::owned(r).unwrap()),
        remaining: wire.len(),
        entered: Some(entered),
    })
    .unwrap();
    writer.write_all(&wire).unwrap();
    assert_eq!(actor.request(WATCHDOG).unwrap().nonce(), NONCE);
    ready.recv_timeout(WATCHDOG).unwrap();
    let provisional = actor.stop_reason(Instant::now()).unwrap();
    assert_eq!(provisional, Outcome::TimedOut);
    let mut accepted = false;
    let observed = actor.finish_with(provisional, Instant::now() + WATCHDOG, TICK, |thread| {
        let hit = pipes::cancel_io(thread)?;
        accepted |= hit;
        Ok(hit)
    });
    assert!(
        accepted,
        "actual CancelSynchronousIo must hit the pending exact reader"
    );
    assert_eq!(observed, (true, Outcome::ProtocolError));
    drop(writer); // keep the *real* writer alive through join; this was not EOF
}
