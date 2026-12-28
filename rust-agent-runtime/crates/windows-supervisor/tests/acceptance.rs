#[cfg(not(all(windows, feature = "windows-supervisor")))]
#[test]
fn default_gate_refuses_launch() {
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_awb-win-synthetic-supervisor"))
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("unsupported"));
}
#[cfg(all(
    windows,
    feature = "windows-supervisor-test-host",
    feature = "windows-qa-fixture"
))]
#[path = "support/death_observer.rs"]
mod death_observer;
#[cfg(all(windows, feature = "windows-supervisor-test-host"))]
#[path = "../src/digest.rs"]
mod digest;
#[cfg(all(windows, feature = "windows-supervisor-test-host"))]
#[path = "../src/native.rs"]
#[allow(dead_code)]
mod native;
#[cfg(all(windows, feature = "windows-supervisor-test-host"))]
#[path = "support/parent.rs"]
mod parent;
#[cfg(all(windows, feature = "windows-supervisor-test-host"))]
mod actual {
    use super::parent::{Action, Bundle, Observation, hex_pin};
    use awb_windows_supervisor_protocol::{
        Cleanup, IoStatus, LaunchStage, MAX_STDERR, MAX_STDOUT, Outcome, RunRequest,
    };
    fn run(bytes: Vec<u8>, action: Action, timeout: u32) -> Observation {
        let bundle = Bundle::new();
        let r = RunRequest::new([9; 16], hex_pin(), timeout, bytes).unwrap();
        let o = bundle.run(r, action);
        assert!(
            o.clean && o.response_eof && o.diagnostic_eof && o.diagnostic_count == 0,
            "parent ownership proof"
        );
        o
    }
    fn expect(o: Observation, outcome: Outcome) -> awb_windows_supervisor_protocol::Receipt {
        assert!(!o.forced && o.clean && o.request_written);
        assert_eq!(o.natural, Some(0), "helper transport exit");
        let r = o.receipt.expect("one complete scoped receipt");
        let f = r.facts();
        assert_eq!(f.outcome, outcome);
        assert_eq!(f.cleanup, Cleanup::Confirmed);
        assert!(f.pipes_joined && f.control_joined);
        if f.stage == LaunchStage::RunningObserved {
            assert!(
                f.assignment_verified
                    && f.job_empty
                    && f.active_after == Some(0)
                    && f.root_signaled_after_stop
            );
        }
        if outcome != Outcome::NaturalExit {
            assert!(r.stdout().is_empty());
        }
        r
    }
    #[cfg(not(feature = "windows-qa-fixture"))]
    mod mock {
        use super::*;
        #[test]
        fn actual_mock_normal_enrolled_v1() {
            let r = expect(
                run(
                    include_bytes!("data/normal.json").to_vec(),
                    Action::None,
                    3000,
                ),
                Outcome::NaturalExit,
            );
            assert_eq!(r.facts().natural_root_exit, Some(0));
            assert!(
                r.stdout()
                    .windows(b"WORKBENCH_SYNTHETIC_OK".len())
                    .any(|w| w == b"WORKBENCH_SYNTHETIC_OK")
            );
            assert_eq!(r.facts().input.status, IoStatus::Complete);
        }
        #[test]
        fn actual_mock_nonzero_with_diagnostic_count_only() {
            let r = expect(
                run(
                    include_bytes!("data/failed.json").to_vec(),
                    Action::None,
                    3000,
                ),
                Outcome::NaturalExit,
            );
            assert_eq!(r.facts().natural_root_exit, Some(1));
            assert!(r.facts().stderr.observed_bytes > 0);
            assert!(
                !r.stdout()
                    .windows(b"SYNTHETIC_PRIVATE_DIAGNOSTIC".len())
                    .any(|w| w == b"SYNTHETIC_PRIVATE_DIAGNOSTIC")
            );
        }
        #[test]
        fn actual_mock_malformed_is_raw_transport_not_completion() {
            let r = expect(
                run(
                    include_bytes!("data/malformed.json").to_vec(),
                    Action::None,
                    3000,
                ),
                Outcome::NaturalExit,
            );
            assert_eq!(r.stdout(), b"not-json\n");
        }
        #[test]
        fn actual_mock_timeout_no_publish() {
            let r = expect(
                run(
                    include_bytes!("data/timeout.json").to_vec(),
                    Action::None,
                    1700,
                ),
                Outcome::TimedOut,
            );
            assert_eq!(r.facts().stage, LaunchStage::RunningObserved);
            assert!(
                r.facts().assignment_verified
                    && r.facts().terminate_requested
                    && r.facts().root_signaled_after_stop
                    && r.facts().job_empty
            );
        }
        #[test]
        fn actual_mock_cancel_or_eof_no_publish() {
            for a in [Action::Cancel, Action::Eof] {
                let o = run(include_bytes!("data/timeout.json").to_vec(), a, 3000);
                assert!(o.acted && o.saw_nested);
                let r = expect(o, Outcome::Cancelled);
                assert_eq!(r.facts().stage, LaunchStage::RunningObserved);
                assert!(
                    r.facts().assignment_verified
                        && r.facts().terminate_requested
                        && r.facts().root_signaled_after_stop
                        && r.facts().job_empty
                );
            }
        }
        #[test]
        fn actual_mock_output_caps() {
            let r = expect(
                run(
                    include_bytes!("data/stdout_limit.json").to_vec(),
                    Action::None,
                    3000,
                ),
                Outcome::OutputLimit,
            );
            assert_eq!(r.facts().stdout.observed_bytes, MAX_STDOUT as u32);
            let r = expect(
                run(
                    include_bytes!("data/stderr_limit.json").to_vec(),
                    Action::None,
                    3000,
                ),
                Outcome::DiagnosticLimit,
            );
            assert_eq!(r.facts().stderr.observed_bytes, MAX_STDERR as u32);
        }
        #[test]
        fn actual_mock_tampered_fixture_rejected_without_launch() {
            let b = Bundle::new();
            b.corrupt_fixture();
            assert!(
                b.enrolled().is_err(),
                "tampered fixture must fail before helper creation"
            );
        }
        #[test]
        fn actual_mock_forced_parent_job_stop_has_no_usable_receipt() {
            let o = run(
                include_bytes!("data/timeout.json").to_vec(),
                Action::Kill,
                3000,
            );
            assert!(
                o.acted
                    && o.saw_nested
                    && o.forced
                    && o.forced_live_nested
                    && o.outer_terminate_requested
                    && o.receipt.is_none()
                    && o.clean
            );
        }
        use awb_windows_synthetic_supervisor::dedicated_host::{PausePoint, TestPause};
        use std::{
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
            thread,
            time::Duration,
        };
        fn paused_standard(
            point: PausePoint,
            delay: Duration,
            set_cancel: bool,
            timeout: u32,
        ) -> Observation {
            let b = Bundle::new();
            let cancel = Arc::new(AtomicBool::new(false));
            let thread_cancel = cancel.clone();
            let (pause, reached, release) = TestPause::pair(point);
            let conductor = thread::spawn(move || {
                reached
                    .recv_timeout(Duration::from_secs(6))
                    .expect("real standard path pause point");
                thread::sleep(delay);
                if set_cancel {
                    thread_cancel.store(true, Ordering::Release);
                }
                release.send(()).expect("bounded pause release");
            });
            let req = RunRequest::new(
                [0x42; 16],
                hex_pin(),
                timeout,
                include_bytes!("data/normal.json").to_vec(),
            )
            .unwrap();
            let o = b
                .enrolled()
                .unwrap()
                .with_test_pause(pause)
                .run_dedicated(req, cancel);
            conductor.join().unwrap();
            o
        }
        #[test]
        fn actual_standard_cancel_before_or_partial_run() {
            for point in [PausePoint::BeforeRunWrite, PausePoint::AfterFirstRunChunk] {
                let o = paused_standard(point, Duration::ZERO, true, 3000);
                assert!(o.parent_cancelled && o.receipt.is_none() && o.clean && !o.request_written);
                if point == PausePoint::BeforeRunWrite {
                    assert_eq!(o.run_bytes_written, 0);
                } else {
                    assert!(
                        o.run_bytes_written > 0
                            && o.run_bytes_written < include_bytes!("data/normal.json").len()
                    );
                }
            }
        }
        #[test]
        fn actual_standard_cancel_after_helper_exit_before_delivery() {
            let o = paused_standard(PausePoint::AfterHelperExit, Duration::ZERO, true, 3000);
            assert!(
                o.natural == Some(0)
                    && o.transport_receipt_observed
                    && o.parent_cancelled
                    && o.receipt.is_none()
                    && o.clean
            );
        }
        #[test]
        fn actual_standard_deadline_after_helper_exit_before_delivery() {
            let o = paused_standard(
                PausePoint::AfterHelperExit,
                Duration::from_millis(2550),
                false,
                2400,
            );
            assert!(
                o.natural == Some(0)
                    && o.transport_receipt_observed
                    && o.parent_expired
                    && o.receipt.is_none()
                    && o.clean
            );
        }
        #[test]
        fn actual_standard_prelaunch_cancel_or_deadline() {
            let b = Bundle::new();
            let req = RunRequest::new(
                [7; 16],
                hex_pin(),
                3000,
                include_bytes!("data/normal.json").to_vec(),
            )
            .unwrap();
            let o = b
                .enrolled()
                .unwrap()
                .run_dedicated(req, Arc::new(AtomicBool::new(true)));
            assert!(
                o.stage == LaunchStage::NeverCreated
                    && o.parent_cancelled
                    && o.run_bytes_written == 0
                    && o.receipt.is_none()
            );
            let o = paused_standard(
                PausePoint::BeforeResume,
                Duration::from_millis(1750),
                false,
                1500,
            );
            assert!(
                o.stage == LaunchStage::CreatedSuspended
                    && o.parent_expired
                    && o.run_bytes_written == 0
                    && o.receipt.is_none()
            );
        }
    }
    #[cfg(feature = "windows-qa-fixture")]
    mod qa {
        use super::*;
        use awb_windows_supervisor_protocol::MAX_PAYLOAD;
        #[test]
        fn qa_idle_control_join_and_empty_env() {
            assert!(
                std::env::var_os("AWB_TEST_PARENT_SENTINEL").is_some(),
                "hosted harness must install benign env sentinel"
            );
            let r = expect(
                run(b"AWBQA:env".to_vec(), Action::None, 3000),
                Outcome::NaturalExit,
            );
            assert!(r.facts().control_joined && r.stdout().starts_with(b"AWB_QA_MARKER"));
        }
        #[test]
        fn qa_actual_blocked_write_cancel_preserves_progress() {
            let mut v = b"AWBQA:blocked\n".to_vec();
            v.resize(MAX_PAYLOAD, b'x');
            let r = expect(run(v, Action::None, 1500), Outcome::TimedOut);
            assert_eq!(r.facts().input.status, IoStatus::Cancelled);
            assert!(
                r.facts().input.observed_bytes > 0
                    && r.facts().input.observed_bytes < MAX_PAYLOAD as u32
            );
        }
        #[test]
        fn qa_early_root_live_descendant_and_pipe_drain() {
            let r = expect(
                run(b"AWBQA:early".to_vec(), Action::None, 3000),
                Outcome::NaturalExit,
            );
            // Helper NaturalExit for this QA route is possible only after
            // exact live-before/signaled-after grandchild handle proof.
            assert_eq!(r.facts().natural_root_exit, Some(0));
            assert!(
                r.facts().job_empty
                    && r.facts().pipes_joined
                    && r.stdout().starts_with(b"AWB_QA_MARKER")
            );
        }
        #[test]
        fn qa_marker_reads_fail_closed_at_cap() {
            for bytes in [
                b"AWBQA:marker-oversize".as_slice(),
                b"AWBQA:root-marker-oversize".as_slice(),
            ] {
                expect(
                    run(bytes.to_vec(), Action::None, 3000),
                    Outcome::ProtocolError,
                );
            }
        }
        #[test]
        fn qa_stream_caps_preserve_error_counts() {
            let r = expect(
                run(b"AWBQA:stdout-limit".to_vec(), Action::None, 3000),
                Outcome::OutputLimit,
            );
            assert_eq!(r.facts().stdout.observed_bytes, MAX_STDOUT as u32);
            let r = expect(
                run(b"AWBQA:stderr-limit".to_vec(), Action::None, 3000),
                Outcome::DiagnosticLimit,
            );
            assert_eq!(r.facts().stderr.observed_bytes, MAX_STDERR as u32);
        }
        #[test]
        fn qa_parent_eof_cancel_and_owned_force_stop() {
            for action in [Action::Cancel, Action::Eof] {
                let o = run(b"AWBQA:wait".to_vec(), action, 3000);
                assert!(o.acted && o.saw_nested);
                let r = expect(o, Outcome::Cancelled);
                assert_eq!(r.facts().stage, LaunchStage::RunningObserved);
                assert!(
                    r.facts().assignment_verified
                        && r.facts().terminate_requested
                        && r.facts().root_signaled_after_stop
                        && r.facts().job_empty
                );
            }
            let o = run(b"AWBQA:wait".to_vec(), Action::Kill, 3000);
            assert!(
                o.acted
                    && o.saw_nested
                    && o.forced
                    && o.forced_live_nested
                    && o.outer_terminate_requested
                    && o.receipt.is_none()
                    && o.clean
            );
        }
        #[test]
        fn qa_bad_or_partial_cancel_blocks_natural_receipt() {
            for action in [Action::BadCancel, Action::PartialCancel] {
                let o = run(b"AWBQA:delayed".to_vec(), action, 3000);
                assert!(o.control_sent && o.acted && o.saw_nested);
                let r = expect(o, Outcome::ProtocolError);
                assert_eq!(r.facts().stage, LaunchStage::RunningObserved);
                assert!(r.stdout().is_empty());
            }
        }
        #[test]
        fn qa_parent_death_kill_on_close_independent_handles() {
            super::super::death_observer::prove(false);
        }
        #[test]
        fn qa_force_stop_independent_handles() {
            super::super::death_observer::prove(true);
        }
    }
}
