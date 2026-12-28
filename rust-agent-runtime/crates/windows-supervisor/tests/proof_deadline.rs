//! Deterministic portable tests of the same proof window used by the actual
//! Windows death/force observer. No Windows process or Job claim on Linux.
#[path = "support/proof_window.rs"]
mod proof_window;
use proof_window::ProofWindow;
use std::time::{Duration, Instant};
fn at(start: Instant, ms: u64) -> Instant {
    start + Duration::from_millis(ms)
}
#[test]
fn proof_cutoff_precedes_earliest_helper_timeout() {
    let start = Instant::now();
    let proof = ProofWindow::new(start, 3000);
    assert!(proof.cutoff() < at(start, 3000));
    assert!(std::panic::catch_unwind(|| ProofWindow::new(start, 2500)).is_err());
}
#[test]
fn proof_action_cannot_refresh_deadline() {
    let start = Instant::now();
    let proof = ProofWindow::new(start, 3000);
    let after = proof.confirm_action(at(start, 2400)).unwrap();
    assert_eq!(after.cutoff(), proof.cutoff());
    // Realistic counterexample: observer acts while all live; signals arrive
    // later from the helper's own 3000ms timeout. Never count as proof.
    assert_eq!(after.sample(|| at(start, 3100), || true), None);
}
#[test]
fn proof_action_completed_at_cutoff_is_denied() {
    let start = Instant::now();
    let proof = ProofWindow::new(start, 3000);
    assert!(proof.confirm_action(proof.cutoff()).is_none());
    assert!(proof.confirm_action(at(start, 3000)).is_none());
}
#[test]
fn proof_success_sample_crossing_cutoff_is_denied() {
    let start = Instant::now();
    let proof = ProofWindow::new(start, 3000);
    let moments = [at(start, 2499), proof.cutoff()];
    let mut clock = moments.into_iter();
    // An exact handle query can start before deadline but return success
    // after scheduling delay. A late success is not evidence.
    assert_eq!(proof.sample(|| clock.next().unwrap(), || true), None);
}
#[test]
fn proof_early_action_and_witnesses_pass_same_cutoff() {
    let start = Instant::now();
    let proof = ProofWindow::new(start, 3000);
    assert_eq!(proof.sample(|| at(start, 100), || true), Some(true));
    let after = proof.confirm_action(at(start, 150)).unwrap();
    assert_eq!(
        after.sample(|| at(start, 200), || 0xe000cafeu32),
        Some(0xe000cafe)
    );
    assert_eq!(
        after.sample(|| at(start, 300), || [true, true, true]),
        Some([true; 3])
    );
}
