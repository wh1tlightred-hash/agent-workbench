//! One immutable independent-observer proof cutoff, measured before the
//! dedicated driver is spawned. Pure timing policy, shared by actual Windows
//! observer and deterministic Linux/Windows tests.
use std::time::{Duration, Instant};
const PROOF_MS: u64 = 2500;
#[derive(Clone, Copy)]
pub(crate) struct ProofWindow(Instant);
impl ProofWindow {
    pub(crate) fn new(start: Instant, helper_timeout_ms: u32) -> Self {
        // The helper records request_started only after its process starts,
        // hence start + the actual request bound is the earliest timeout.
        assert!(PROOF_MS < u64::from(helper_timeout_ms));
        Self(start + Duration::from_millis(PROOF_MS))
    }
    pub(crate) fn cutoff(self) -> Instant {
        self.0
    }
    pub(crate) fn confirm_action(self, finished: Instant) -> Option<Self> {
        // An action never resets or extends the initial proof window.
        (finished < self.0).then_some(self)
    }
    pub(crate) fn sample<T>(
        self,
        mut clock: impl FnMut() -> Instant,
        observe: impl FnOnce() -> T,
    ) -> Option<T> {
        if clock() >= self.0 {
            return None;
        }
        let observed = observe();
        // A successful OS sample can return after a scheduling delay;
        // require the completed sample, not just its start, before cutoff.
        (clock() < self.0).then_some(observed)
    }
}
