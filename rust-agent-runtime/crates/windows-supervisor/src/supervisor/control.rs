//! Single terminal control event, retained through checked shutdown. The actual
//! helper supplies its owned synchronous pipe and exact-thread interrupt.
use awb_windows_supervisor_protocol::{self as protocol, Control, Outcome, RunRequest};
use std::{
    io::{self, Read},
    sync::mpsc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const ERROR_OPERATION_ABORTED: i32 = 995;
enum ControlEvent {
    Request(RunRequest),
    Invalid,
    Terminal(Result<Control, protocol::ControlFailure>),
}
#[derive(PartialEq, Eq)]
enum Phase {
    Running,
    Joined,
    JoinedAfterIoCancel,
}
pub(super) struct ControlActor {
    thread: Option<JoinHandle<()>>,
    rx: mpsc::Receiver<ControlEvent>,
    observed: Option<Outcome>,
}
impl ControlActor {
    pub(super) fn start(mut pipe: impl Read + Send + 'static) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(2);
        let thread = thread::Builder::new()
            .name("awb-parent-control".into())
            .spawn(move || {
                let request = match protocol::read_run(&mut pipe) {
                    Ok(r) => r,
                    Err(_) => {
                        let _ = tx.send(ControlEvent::Invalid);
                        return;
                    }
                };
                let nonce = request.nonce();
                if tx.send(ControlEvent::Request(request)).is_err() {
                    return;
                }
                let event = protocol::read_cancel_observed(&mut pipe, nonce);
                let _ = tx.send(ControlEvent::Terminal(event));
            })?;
        Ok(Self {
            thread: Some(thread),
            rx,
            observed: None,
        })
    }
    pub(super) fn request(&self, wait: Duration) -> Option<RunRequest> {
        match self.rx.recv_timeout(wait) {
            Ok(ControlEvent::Request(r)) => Some(r),
            _ => None,
        }
    }
    // After a valid Run this actor can publish exactly one terminal event. Keep
    // its reason even if a launch-stage check has already consumed the message.
    pub(super) fn poll(&mut self) -> Option<Outcome> {
        self.observe(Phase::Running)
    }
    pub(super) fn stop_reason(&mut self, deadline: Instant) -> Option<Outcome> {
        self.poll()
            .or_else(|| (Instant::now() >= deadline).then_some(Outcome::TimedOut))
    }
    fn observe(&mut self, phase: Phase) -> Option<Outcome> {
        if self.observed.is_none() {
            self.observed = match self.rx.try_recv() {
                Ok(ControlEvent::Terminal(Ok(Control::Cancel | Control::ParentEof))) => {
                    Some(Outcome::Cancelled)
                }
                Ok(ControlEvent::Terminal(Err(f)))
                    if phase == Phase::JoinedAfterIoCancel
                        && f.observed_bytes == 0
                        && f.raw_os_error == Some(ERROR_OPERATION_ABORTED)
                        && matches!(f.error, protocol::Error::Io(_)) =>
                {
                    None
                }
                Ok(_) => Some(Outcome::ProtocolError),
                // A joined actor must have sent its terminal evidence. Missing
                // evidence is never interchangeable with an intentional idle stop.
                Err(_) if phase != Phase::Running => Some(Outcome::ProtocolError),
                Err(_) => None,
            };
        }
        self.observed
    }
    // No caller can join and discard a terminal event. Once joined, the last
    // send has completed, including a read failure caused by our own interrupt.
    pub(super) fn finish_with(
        &mut self,
        provisional: Outcome,
        end: Instant,
        tick: Duration,
        mut interrupt: impl FnMut(&JoinHandle<()>) -> io::Result<bool>,
    ) -> (bool, Outcome) {
        let Some(h) = self.thread.as_ref() else {
            return (false, Outcome::CleanupUnconfirmed);
        };
        let mut accepted_cancel = false;
        while !h.is_finished() && Instant::now() < end {
            if matches!(interrupt(h), Ok(true)) {
                accepted_cancel = true;
            }
            thread::sleep(tick);
        }
        if !h.is_finished() || self.thread.take().is_none_or(|h| h.join().is_err()) {
            return (false, Outcome::CleanupUnconfirmed);
        }
        let observed = self.observe(if accepted_cancel {
            Phase::JoinedAfterIoCancel
        } else {
            Phase::Joined
        });
        // Lost cleanup proof cannot be upgraded. A protocol failure from
        // another checked source cannot be overwritten by a late clean Cancel.
        let outcome = match provisional {
            Outcome::CleanupUnconfirmed | Outcome::ProtocolError => provisional,
            other => observed.unwrap_or(other),
        };
        (true, outcome)
    }
}
