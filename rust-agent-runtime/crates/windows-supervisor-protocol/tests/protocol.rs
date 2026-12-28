use awb_windows_supervisor_protocol::{
    Cleanup, Control, ControlReader, Error, IoFacts, IoStatus, LaunchStage, MAGIC, MAX_PAYLOAD,
    MAX_RECEIPT_FRAME, MAX_RUN_FRAME, MAX_STDERR, MAX_STDOUT, MAX_TIMEOUT_MS, Outcome, Receipt,
    ReceiptFacts, RunRequest, VERSION, ensure_eof, read_cancel, read_receipt, read_run, sha256,
    write_cancel, write_receipt, write_run,
};
use std::io::{self, Cursor, Read};

const NONCE: [u8; 16] = [0x71; 16];
const FIXTURE: [u8; 32] = [0x42; 32];
const HEADER: usize = 16;
const RUN_META: usize = 84;
const RECEIPT_BINDINGS: usize = 84;
const FACTS: usize = 34;
fn request(data: Vec<u8>) -> RunRequest {
    RunRequest::new(NONCE, FIXTURE, MAX_TIMEOUT_MS, data).unwrap()
}
fn info(count: usize, status: IoStatus) -> IoFacts {
    IoFacts {
        observed_bytes: u32::try_from(count).unwrap(),
        status,
    }
}
fn natural(req: &RunRequest, n: usize) -> ReceiptFacts {
    ReceiptFacts {
        stage: LaunchStage::RunningObserved,
        assignment_verified: true,
        natural_root_exit: Some(259),
        root_signaled_after_stop: true,
        active_after: Some(0),
        job_empty: true,
        pipes_joined: true,
        control_joined: true,
        terminate_requested: false,
        cleanup: Cleanup::Confirmed,
        outcome: Outcome::NaturalExit,
        input: info(req.envelope().len(), IoStatus::Complete),
        stdout: info(n, IoStatus::Eof),
        stderr: info(0, IoStatus::Eof),
    }
}
fn uncertain() -> ReceiptFacts {
    ReceiptFacts {
        stage: LaunchStage::CreateAttempted,
        assignment_verified: false,
        natural_root_exit: None,
        root_signaled_after_stop: false,
        active_after: None,
        job_empty: false,
        pipes_joined: false,
        control_joined: false,
        terminate_requested: false,
        cleanup: Cleanup::Unconfirmed,
        outcome: Outcome::LaunchError,
        input: info(0, IoStatus::NotStarted),
        stdout: info(0, IoStatus::NotStarted),
        stderr: info(0, IoStatus::NotStarted),
    }
}
fn encode_run(req: &RunRequest) -> Vec<u8> {
    let mut wire = vec![];
    write_run(&mut wire, req).unwrap();
    wire
}
fn encode_receipt(req: &RunRequest, f: ReceiptFacts, bytes: Vec<u8>) -> Vec<u8> {
    let receipt = Receipt::new(req, f, bytes).unwrap();
    let mut wire = vec![];
    write_receipt(&mut wire, &receipt).unwrap();
    wire
}
fn overwrite_len(frame: &mut [u8], n: u32) {
    frame[12..16].copy_from_slice(&n.to_le_bytes());
}
/// If an invalid header/meta advertises a huge or mismatched body, the
/// decoder must reject it without touching any more input.
struct PrefixOnly(Cursor<Vec<u8>>);
impl Read for PrefixOnly {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        assert!(
            self.0.position() < self.0.get_ref().len() as u64,
            "decoder read beyond bounded prefix"
        );
        self.0.read(b)
    }
}

#[test]
fn run_roundtrip_preserves_exact_binary_and_retained_control_stream() {
    let data = b"opaque synthetic envelope\0with\nbytes\xff".to_vec();
    let req = request(data.clone());
    let mut wire = encode_run(&req);
    assert_eq!(&wire[..8], &MAGIC);
    assert_eq!(&wire[8..10], &VERSION.to_le_bytes());
    assert_eq!(wire[10], 1);
    assert_eq!(wire[11], 0);
    assert_eq!(wire.len(), HEADER + RUN_META + data.len());
    write_cancel(&mut wire, NONCE).unwrap();
    let mut input = Cursor::new(wire);
    let parsed = read_run(&mut input).unwrap();
    assert_eq!(parsed.envelope(), data.as_slice());
    assert_eq!(parsed.nonce(), NONCE);
    assert_eq!(parsed.fixture_sha256(), FIXTURE);
    assert_eq!(parsed.envelope_sha256(), sha256(&data));
    assert_eq!(parsed.timeout_ms(), MAX_TIMEOUT_MS);
    let mut control = ControlReader::new(NONCE);
    assert_eq!(control.read(&mut input), Ok(Control::Cancel));
    assert_eq!(control.read(&mut input), Err(Error::Duplicate));
    assert!(ensure_eof(&mut input).is_ok());
    // Opaque binary contents never appear in Debug.
    assert!(!format!("{parsed:?}").contains("opaque synthetic envelope"));
}
#[test]
fn run_bounds_sha256_vectors_and_no_read_after_invalid_prefix() {
    // Established SHA-256 known-answer vectors, independent of protocol bytes.
    fn hex(b: &[u8]) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(b.len() * 2);
        for x in b {
            write!(&mut out, "{x:02x}").unwrap();
        }
        out
    }
    assert_eq!(
        hex(&sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(&sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let req = request(vec![0x36; MAX_PAYLOAD]);
    let wire = encode_run(&req);
    assert_eq!(wire.len(), MAX_RUN_FRAME);
    assert_eq!(
        read_run(&mut Cursor::new(wire)).unwrap().envelope().len(),
        MAX_PAYLOAD
    );
    for size in [0, MAX_PAYLOAD + 1] {
        assert_eq!(
            RunRequest::new(NONCE, FIXTURE, 1, vec![0; size]).err(),
            Some(Error::Length)
        );
    }
    for invalid in [0, MAX_TIMEOUT_MS + 1] {
        assert_eq!(
            RunRequest::new(NONCE, FIXTURE, invalid, b"x".to_vec()).err(),
            Some(Error::Canonical)
        );
    }

    let small = encode_run(&request(b"x".to_vec()));
    for declared in [
        u32::MAX,
        (RUN_META + MAX_PAYLOAD + 1) as u32,
        RUN_META as u32,
    ] {
        let mut header = small[..HEADER].to_vec();
        overwrite_len(&mut header, declared);
        assert_eq!(
            read_run(&mut PrefixOnly(Cursor::new(header))).err(),
            Some(Error::Length)
        );
    }
    let mut invalid = small[..HEADER + RUN_META].to_vec();
    invalid[HEADER + 80..HEADER + 84].copy_from_slice(&(MAX_TIMEOUT_MS + 1).to_le_bytes());
    assert_eq!(
        read_run(&mut PrefixOnly(Cursor::new(invalid))).err(),
        Some(Error::Canonical)
    );
}
#[test]
fn run_rejects_header_mutation_digest_changes_and_every_truncated_prefix() {
    let frame = encode_run(&request(b"small synthetic body".to_vec()));
    for (at, value, error) in [
        (0, 0, Error::Magic),
        (8, 2, Error::Version),
        (10, 2, Error::Kind),
        (11, 1, Error::Canonical),
    ] {
        let mut modified = frame.clone();
        modified[at] = value;
        assert_eq!(read_run(&mut Cursor::new(modified)).err(), Some(error));
    }
    for at in [HEADER + 48, HEADER + RUN_META] {
        let mut modified = frame.clone();
        modified[at] ^= 1;
        assert_eq!(
            read_run(&mut Cursor::new(modified)).err(),
            Some(Error::Digest)
        );
    }
    for n in 0..frame.len() {
        assert_eq!(
            read_run(&mut &frame[..n]).err(),
            Some(Error::Truncated),
            "prefix {n}"
        );
    }
}
#[test]
fn only_one_fixed_control_or_true_initial_eof() {
    let mut wire = vec![];
    write_cancel(&mut wire, NONCE).unwrap();
    assert_eq!(read_cancel(&mut &wire[..], NONCE), Ok(Control::Cancel));
    assert_eq!(read_cancel(&mut &[][..], NONCE), Ok(Control::ParentEof));
    assert_eq!(read_cancel(&mut &wire[..], [1; 16]), Err(Error::Mismatch));
    for n in 1..wire.len() {
        assert_eq!(
            read_cancel(&mut &wire[..n], NONCE),
            Err(Error::Truncated),
            "prefix {n}"
        );
    }
    let req = encode_run(&request(b"x".to_vec()));
    assert_eq!(read_cancel(&mut &req[..], NONCE), Err(Error::Kind));
    let mut control = ControlReader::new(NONCE);
    assert_eq!(control.read(&mut &req[..]), Err(Error::Kind));
    assert_eq!(control.read(&mut &wire[..]), Err(Error::Duplicate));
    let mut duplicate = wire.clone();
    duplicate.extend_from_slice(&wire);
    let mut r = Cursor::new(duplicate);
    assert_eq!(read_cancel(&mut r, NONCE), Ok(Control::Cancel));
    assert_eq!(ensure_eof(&mut r), Err(Error::Trailing));
}
#[test]
fn receipt_roundtrip_exact_request_and_natural_exit_not_business_success() {
    let req = request(b"bounded public request".to_vec());
    let payload = b"raw fixture output, not trusted verdict\n".to_vec();
    let facts = natural(&req, payload.len());
    // Natural exit code 259 is legitimate after the root HANDLE signaled.
    let wire = encode_receipt(&req, facts, payload.clone());
    assert_eq!(
        wire.len(),
        HEADER + RECEIPT_BINDINGS + FACTS + payload.len()
    );
    let mut input = Cursor::new(wire.clone());
    let receipt = read_receipt(&mut input, &req).unwrap();
    assert_eq!(receipt.facts(), &facts);
    assert_eq!(receipt.stdout(), payload.as_slice());
    assert_eq!(receipt.facts().natural_root_exit, Some(259));
    assert!(ensure_eof(&mut input).is_ok());
    assert!(receipt.validate_for(&req).is_ok());
    for wrong in [
        RunRequest::new([0; 16], FIXTURE, MAX_TIMEOUT_MS, req.envelope().to_vec()).unwrap(),
        RunRequest::new(NONCE, [1; 32], MAX_TIMEOUT_MS, req.envelope().to_vec()).unwrap(),
        RunRequest::new(NONCE, FIXTURE, 1, req.envelope().to_vec()).unwrap(),
        RunRequest::new(NONCE, FIXTURE, MAX_TIMEOUT_MS, b"different".to_vec()).unwrap(),
    ] {
        assert_eq!(receipt.validate_for(&wrong), Err(Error::Mismatch));
        let prefix = wire[..HEADER + RECEIPT_BINDINGS + FACTS].to_vec();
        // Reject cross-request replay before touching raw stdout.
        assert_eq!(
            read_receipt(&mut PrefixOnly(Cursor::new(prefix)), &wrong).err(),
            Some(Error::Mismatch)
        );
    }
    assert!(!format!("{receipt:?}").contains("raw fixture output"));
}
#[test]
fn receipt_bounds_canonical_booleans_enums_optional_and_truncation() {
    let req = request(vec![0x11; MAX_PAYLOAD]);
    let mut max = natural(&req, MAX_STDOUT);
    max.stderr = info(MAX_STDERR, IoStatus::Eof);
    let full = encode_receipt(&req, max, vec![0; MAX_STDOUT]);
    assert_eq!(full.len(), MAX_RECEIPT_FRAME);
    assert_eq!(
        read_receipt(&mut Cursor::new(full), &req)
            .unwrap()
            .stdout()
            .len(),
        MAX_STDOUT
    );
    assert_eq!(
        Receipt::new(&req, max, vec![0; MAX_STDOUT + 1]).err(),
        Some(Error::Length)
    );

    let wire = encode_receipt(&req, natural(&req, 4), b"text".to_vec());
    let mut invalid = wire[..HEADER].to_vec();
    overwrite_len(&mut invalid, u32::MAX);
    assert_eq!(
        read_receipt(&mut PrefixOnly(Cursor::new(invalid)), &req).err(),
        Some(Error::Length)
    );
    for at in [
        HEADER + RECEIPT_BINDINGS,      // stage enum
        HEADER + RECEIPT_BINDINGS + 1,  // assignment bool
        HEADER + RECEIPT_BINDINGS + 2,  // option presence
        HEADER + RECEIPT_BINDINGS + 8,  // active_after presence
        HEADER + RECEIPT_BINDINGS + 13, // job_empty
        HEADER + RECEIPT_BINDINGS + 17, // cleanup enum
        HEADER + RECEIPT_BINDINGS + 18, // outcome enum
        HEADER + RECEIPT_BINDINGS + 19, // IO status
    ] {
        let mut malformed = wire.clone();
        malformed[at] = 0xff;
        assert_eq!(
            read_receipt(&mut &malformed[..], &req).err(),
            Some(Error::Canonical),
            "at {at}"
        );
    }
    // Absent option value must be canonical zero, not hidden trailing bits.
    let mut noncanonical = wire.clone();
    noncanonical[HEADER + RECEIPT_BINDINGS + 2] = 0;
    assert_eq!(
        read_receipt(&mut &noncanonical[..], &req).err(),
        Some(Error::Canonical)
    );
    for n in 0..wire.len() {
        assert_eq!(
            read_receipt(&mut &wire[..n], &req).err(),
            Some(Error::Truncated),
            "prefix {n}"
        );
    }
    let mut duplicate = wire.clone();
    duplicate.extend_from_slice(&wire);
    let mut input = Cursor::new(duplicate);
    assert!(read_receipt(&mut input, &req).is_ok());
    assert_eq!(ensure_eof(&mut input), Err(Error::Trailing));
}
#[test]
fn natural_exit_requires_every_consistent_local_stream_fact() {
    let req = request(b"public".to_vec());
    let good = natural(&req, 1);
    let mut variants = vec![];
    for stage in [
        LaunchStage::NeverCreated,
        LaunchStage::CreateAttempted,
        LaunchStage::CreatedSuspended,
        LaunchStage::MayHaveRun,
    ] {
        variants.push(ReceiptFacts { stage, ..good });
    }
    variants.extend([
        ReceiptFacts {
            assignment_verified: false,
            ..good
        },
        ReceiptFacts {
            natural_root_exit: None,
            ..good
        },
        ReceiptFacts {
            active_after: None,
            job_empty: false,
            ..good
        },
        ReceiptFacts {
            active_after: Some(1),
            job_empty: false,
            ..good
        },
        ReceiptFacts {
            active_after: Some(1),
            job_empty: true,
            ..good
        },
        ReceiptFacts {
            job_empty: false,
            ..good
        },
        ReceiptFacts {
            pipes_joined: false,
            ..good
        },
        ReceiptFacts {
            control_joined: false,
            ..good
        },
        ReceiptFacts {
            cleanup: Cleanup::Unconfirmed,
            ..good
        },
        ReceiptFacts {
            input: info(1, IoStatus::Complete),
            ..good
        },
        ReceiptFacts {
            input: info(req.envelope().len(), IoStatus::Cancelled),
            ..good
        },
        ReceiptFacts {
            stdout: info(1, IoStatus::Cancelled),
            ..good
        },
        ReceiptFacts {
            stderr: info(0, IoStatus::Unknown),
            ..good
        },
        ReceiptFacts {
            stdout: info(0, IoStatus::Eof),
            ..good
        },
        ReceiptFacts {
            stdout: info(1, IoStatus::Complete),
            ..good
        },
    ]);
    for facts in variants {
        assert_eq!(
            Receipt::new(&req, facts, b"x".to_vec()).err(),
            Some(Error::Proof),
            "{facts:?}"
        );
    }
    // Normal cleanup may confirm root signaled without sending termination.
    assert!(Receipt::new(&req, good, b"x".to_vec()).is_ok());
}
#[test]
fn non_natural_receipt_never_contains_raw_partial_output_and_retains_counts() {
    let req = request(b"public".to_vec());
    let u = uncertain();
    let r = Receipt::new(&req, u, vec![]).unwrap();
    assert!(r.stdout().is_empty());
    assert_eq!(r.facts().stage, LaunchStage::CreateAttempted);
    let mut inconsistent = u;
    inconsistent.cleanup = Cleanup::Confirmed;
    inconsistent.pipes_joined = true;
    inconsistent.control_joined = true;
    assert_eq!(
        Receipt::new(&req, inconsistent, vec![]).err(),
        Some(Error::Proof)
    );
    assert_eq!(
        Receipt::new(
            &req,
            ReceiptFacts {
                assignment_verified: true,
                ..u
            },
            vec![]
        )
        .err(),
        Some(Error::Proof)
    );
    assert_eq!(
        Receipt::new(
            &req,
            ReceiptFacts {
                natural_root_exit: Some(0),
                ..u
            },
            vec![]
        )
        .err(),
        Some(Error::Proof)
    );
    assert_eq!(
        Receipt::new(
            &req,
            ReceiptFacts {
                stage: LaunchStage::NeverCreated,
                stdout: info(1, IoStatus::Error),
                ..u
            },
            vec![]
        )
        .err(),
        Some(Error::Proof)
    );
    let partial = ReceiptFacts {
        stage: LaunchStage::RunningObserved,
        assignment_verified: true,
        active_after: Some(0),
        job_empty: true,
        outcome: Outcome::Cancelled,
        stdout: info(5, IoStatus::Cancelled),
        ..u
    };
    // Independent job-empty fact does not imply root HANDLE signal, cleanup
    // confirmation, remote effects or a completed result.
    let encoded = encode_receipt(&req, partial, vec![]);
    let r = read_receipt(&mut &encoded[..], &req).unwrap();
    assert_eq!(r.facts(), &partial);
    assert!(r.stdout().is_empty());
    assert_eq!(
        Receipt::new(&req, partial, b"raw partial".to_vec()).err(),
        Some(Error::Proof)
    );
    assert_eq!(
        Receipt::new(
            &req,
            ReceiptFacts {
                cleanup: Cleanup::Confirmed,
                pipes_joined: true,
                control_joined: true,
                ..partial
            },
            vec![]
        )
        .err(),
        Some(Error::Proof)
    );

    for (outcome, stdout, stderr) in [
        (
            Outcome::OutputLimit,
            info(MAX_STDOUT, IoStatus::Limit),
            info(0, IoStatus::Cancelled),
        ),
        (
            Outcome::DiagnosticLimit,
            info(4, IoStatus::Cancelled),
            info(MAX_STDERR, IoStatus::Limit),
        ),
    ] {
        let f = ReceiptFacts {
            outcome,
            stdout,
            stderr,
            ..partial
        };
        assert!(Receipt::new(&req, f, vec![]).is_ok());
        assert_eq!(
            Receipt::new(&req, f, b"never store partial raw".to_vec()).err(),
            Some(Error::Proof)
        );
    }
    let bad = ReceiptFacts {
        outcome: Outcome::OutputLimit,
        stdout: info(MAX_STDOUT - 1, IoStatus::Limit),
        ..partial
    };
    assert_eq!(Receipt::new(&req, bad, vec![]).err(), Some(Error::Proof));
    let bad = ReceiptFacts {
        stdout: info(MAX_STDOUT + 1, IoStatus::Error),
        ..partial
    };
    assert_eq!(Receipt::new(&req, bad, vec![]).err(), Some(Error::Proof));
    let bad = ReceiptFacts {
        stdout: info(1, IoStatus::NotStarted),
        ..partial
    };
    assert_eq!(Receipt::new(&req, bad, vec![]).err(), Some(Error::Proof));
}
struct HiddenFailure;
impl Read for HiddenFailure {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "private diagnostics not public",
        ))
    }
}
#[test]
fn io_error_is_redacted_and_eof_check_rejects_extra_bytes() {
    let error = read_run(&mut HiddenFailure).unwrap_err();
    assert_eq!(error, Error::Io(io::ErrorKind::BrokenPipe));
    assert!(!error.to_string().contains("private diagnostics"));
    assert_eq!(ensure_eof(&mut &b"extra"[..]), Err(Error::Trailing));
}

#[test]
fn confirmed_created_cleanup_requires_a_post_stop_root_handle_observation() {
    let req = request(b"normal already-exited fixture".to_vec());
    let good = natural(&req, 1);
    // A normal empty Job does not require calling TerminateJobObject.
    assert!(!good.terminate_requested);
    assert!(good.root_signaled_after_stop);
    let frame = encode_receipt(&req, good, b"x".to_vec());
    let parsed = read_receipt(&mut &frame[..], &req).unwrap();
    assert!(!parsed.facts().terminate_requested);
    assert!(parsed.facts().root_signaled_after_stop);

    // A natural-exit sample is not the independent post-cleanup sample.
    // Never upgrade a created process to confirmed cleanup on that basis.
    let natural_only = ReceiptFacts {
        root_signaled_after_stop: false,
        ..good
    };
    assert_eq!(
        Receipt::new(&req, natural_only, b"x".to_vec()).err(),
        Some(Error::Proof)
    );
    let cancelled = ReceiptFacts {
        outcome: Outcome::Cancelled,
        ..natural_only
    };
    assert_eq!(
        Receipt::new(&req, cancelled, vec![]).err(),
        Some(Error::Proof)
    );
    // Preserve the honest partial observation, but no confirmed result.
    let partial = ReceiptFacts {
        cleanup: Cleanup::Unconfirmed,
        ..cancelled
    };
    let receipt = Receipt::new(&req, partial, vec![]).unwrap();
    assert_eq!(receipt.facts().cleanup, Cleanup::Unconfirmed);
    assert!(receipt.stdout().is_empty());

    // The same contradiction must be rejected when decoded from wire,
    // not just when constructing a typed receipt.
    let mut forged = frame;
    forged[HEADER + RECEIPT_BINDINGS + 7] = 0;
    assert_eq!(
        read_receipt(&mut &forged[..], &req).err(),
        Some(Error::Proof)
    );
}

#[test]
fn failure_receipts_cannot_claim_fixture_io_before_confirmed_resume() {
    let req = request(b"bounded fixture task".to_vec());
    let finished = natural(&req, 4);
    let false_suspended = ReceiptFacts {
        stage: LaunchStage::CreatedSuspended,
        outcome: Outcome::Cancelled,
        natural_root_exit: None,
        terminate_requested: true,
        ..finished
    };
    // Actual supervisor starts its pipe actors only after RunningObserved.
    // A suspended-but-not-resumed child cannot provide completed ingress or
    // an observed stdout body, even in an otherwise consistent failure.
    assert_eq!(
        Receipt::new(&req, false_suspended, vec![]).err(),
        Some(Error::Proof)
    );
    for stage in [
        LaunchStage::NeverCreated,
        LaunchStage::CreateAttempted,
        LaunchStage::CreatedSuspended,
        LaunchStage::MayHaveRun,
    ] {
        let not_running = ReceiptFacts {
            stage,
            assignment_verified: matches!(
                stage,
                LaunchStage::CreatedSuspended | LaunchStage::MayHaveRun
            ),
            stdout: info(0, IoStatus::Eof),
            ..uncertain()
        };
        assert_eq!(
            Receipt::new(&req, not_running, vec![]).err(),
            Some(Error::Proof),
            "{stage:?}"
        );
    }
    // A raw contradictory frame must be rejected too. Start with valid
    // running-but-cancelled evidence, then claim the child stayed suspended.
    let running_cancelled = ReceiptFacts {
        outcome: Outcome::Cancelled,
        natural_root_exit: None,
        terminate_requested: true,
        ..finished
    };
    let mut forged = encode_receipt(&req, running_cancelled, vec![]);
    forged[HEADER + RECEIPT_BINDINGS] = LaunchStage::CreatedSuspended as u8;
    assert_eq!(
        read_receipt(&mut &forged[..], &req).err(),
        Some(Error::Proof)
    );

    let not_started = info(0, IoStatus::NotStarted);
    let honest_suspended = ReceiptFacts {
        input: not_started,
        stdout: not_started,
        stderr: not_started,
        ..false_suspended
    };
    assert!(Receipt::new(&req, honest_suspended, vec![]).is_ok());
    let uncertain_resume = ReceiptFacts {
        stage: LaunchStage::MayHaveRun,
        cleanup: Cleanup::Unconfirmed,
        outcome: Outcome::CleanupUnconfirmed,
        ..honest_suspended
    };
    assert!(Receipt::new(&req, uncertain_resume, vec![]).is_ok());
    // These fixture-I/O outcomes are only available after the actual
    // acknowledged resume and actor-setup path.
    for outcome in [Outcome::InputError, Outcome::ReadError] {
        assert_eq!(
            Receipt::new(
                &req,
                ReceiptFacts {
                    outcome,
                    ..uncertain_resume
                },
                vec![]
            )
            .err(),
            Some(Error::Proof)
        );
    }
    // It may have run, but we do not pretend the supervisor observed a
    // natural root exit before it had an actual resume confirmation.
    assert_eq!(
        Receipt::new(
            &req,
            ReceiptFacts {
                natural_root_exit: Some(0),
                ..uncertain_resume
            },
            vec![]
        )
        .err(),
        Some(Error::Proof)
    );
    assert_eq!(
        Receipt::new(
            &req,
            ReceiptFacts {
                outcome: Outcome::InputError,
                ..running_cancelled
            },
            vec![]
        )
        .err(),
        Some(Error::Proof)
    );
}

fn assert_failure_evidence(req: &RunRequest, facts: ReceiptFacts, expected: Result<(), Error>) {
    // Start from a valid frame with the same facts. Change just the outcome
    // byte so that an invalid combination reaches the decoder independently.
    let neutral = ReceiptFacts {
        outcome: Outcome::Cancelled,
        ..facts
    };
    let mut wire = encode_receipt(req, neutral, vec![]);
    wire[HEADER + RECEIPT_BINDINGS + 18] = facts.outcome as u8;
    let check = |r: Receipt| {
        assert_eq!(r.facts(), &facts);
        assert!(r.stdout().is_empty());
    };
    let typed = Receipt::new(req, facts, vec![]).map(check);
    let decoded = read_receipt(&mut &wire[..], req).map(check);
    assert_eq!((typed, decoded), (expected, expected), "{facts:?}");
}

#[test]
fn read_error_requires_possible_helper_evidence() {
    let req = request(b"bounded fixture task".to_vec());
    let complete = ReceiptFacts {
        outcome: Outcome::ReadError,
        ..natural(&req, 0)
    };
    let eof = info(0, IoStatus::Eof);
    let missing = info(0, IoStatus::NotStarted);
    let err = info(2, IoStatus::Error);
    let cancelled = info(0, IoStatus::Cancelled);
    // Once a natural root code was sampled, only the post-exit drain can
    // select ReadError. Complete ingress, no limit, and an actual incomplete
    // reader are required. Dropping the raw payload does not prove a failure.
    for (input, stdout, stderr) in [
        (complete.input, eof, eof),
        (cancelled, eof, eof),
        (cancelled, err, eof),
        (complete.input, err, info(MAX_STDERR, IoStatus::Limit)),
        (complete.input, missing, err),
    ] {
        let facts = ReceiptFacts {
            input,
            stdout,
            stderr,
            ..complete
        };
        assert_failure_evidence(&req, facts, Err(Error::Proof));
    }
    for (stdout, stderr) in [(err, eof), (eof, cancelled)] {
        let facts = ReceiptFacts {
            stdout,
            stderr,
            ..complete
        };
        assert_failure_evidence(&req, facts, Ok(()));
    }
    // A failed root query can coexist with fully successful pipe actors.
    // Failure to create an actor leaves this and all later actors NotStarted.
    for (input, stdout, stderr, expected) in [
        (complete.input, eof, eof, Ok(())),
        (missing, missing, missing, Ok(())),
        (complete.input, missing, missing, Ok(())),
        (complete.input, eof, missing, Ok(())),
        (missing, eof, missing, Err(Error::Proof)),
        (complete.input, missing, eof, Err(Error::Proof)),
    ] {
        let facts = ReceiptFacts {
            natural_root_exit: None,
            input,
            stdout,
            stderr,
            ..complete
        };
        assert_failure_evidence(&req, facts, expected);
    }
}

#[test]
fn launch_error_cannot_follow_verified_launch() {
    let req = request(b"bounded fixture task".to_vec());
    let suspended = ReceiptFacts {
        stage: LaunchStage::CreatedSuspended,
        ..uncertain()
    };
    let uncertain_resume = ReceiptFacts {
        stage: LaunchStage::MayHaveRun,
        assignment_verified: true,
        root_signaled_after_stop: true,
        active_after: Some(0),
        job_empty: true,
        terminate_requested: true,
        ..suspended
    };
    for f in [
        ReceiptFacts {
            outcome: Outcome::LaunchError,
            ..natural(&req, 0)
        },
        ReceiptFacts {
            assignment_verified: true,
            ..suspended
        },
        ReceiptFacts {
            root_signaled_after_stop: true,
            ..suspended
        },
        ReceiptFacts {
            active_after: Some(1),
            ..suspended
        },
        ReceiptFacts {
            terminate_requested: true,
            ..suspended
        },
        uncertain_resume,
    ] {
        assert_failure_evidence(&req, f, Err(Error::Proof));
    }
    // Pin/create failure, including unusable handles after suspended creation,
    // is distinct from uncertain resume with separately recorded stop facts.
    for f in [
        ReceiptFacts {
            stage: LaunchStage::NeverCreated,
            pipes_joined: true,
            control_joined: true,
            cleanup: Cleanup::Confirmed,
            ..uncertain()
        },
        uncertain(),
        suspended,
        ReceiptFacts {
            outcome: Outcome::CleanupUnconfirmed,
            ..uncertain_resume
        },
    ] {
        assert_failure_evidence(&req, f, Ok(()));
    }
}

/// Delivers a finite prefix, then the chosen exact OS error. No retry is
/// permitted after it and no error diagnostic string is retained.
struct PrefixThenError {
    prefix: Cursor<Vec<u8>>,
    raw: i32,
    failed: bool,
}
impl Read for PrefixThenError {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.prefix.read(b)?;
        if n != 0 {
            return Ok(n);
        }
        assert!(!self.failed, "cancelled read retried");
        self.failed = true;
        Err(io::Error::from_raw_os_error(self.raw))
    }
}
#[test]
fn control_observer_preserves_idle_abort_partial_abort_and_parser_errors() {
    use awb_windows_supervisor_protocol::read_cancel_observed;
    // Windows ERROR_OPERATION_ABORTED is 995. On Linux ErrorKind mapping
    // differs; raw OS numeric evidence must survive on both targets.
    let raw = 995;
    let interrupted = |prefix: Vec<u8>| PrefixThenError {
        prefix: Cursor::new(prefix),
        raw,
        failed: false,
    };
    let mut wire = Vec::new();
    write_cancel(&mut wire, NONCE).unwrap();
    for consumed in 0..wire.len() {
        let e =
            read_cancel_observed(&mut interrupted(wire[..consumed].to_vec()), NONCE).unwrap_err();
        assert_eq!(e.observed_bytes, consumed);
        assert_eq!(e.raw_os_error, Some(raw));
        assert!(matches!(e.error, Error::Io(_)));
        // The native supervisor may acknowledge only the zero-byte case
        // after an independently initiated exact local cancellation; the
        // codec never converts raw995 into ParentEof or clean shutdown.
    }
    assert_eq!(
        read_cancel_observed(&mut &[][..], NONCE),
        Ok(Control::ParentEof)
    );
    for n in 1..wire.len() {
        let e = read_cancel_observed(&mut &wire[..n], NONCE).unwrap_err();
        assert_eq!(e.error, Error::Truncated);
        assert_eq!(e.observed_bytes, n);
        assert_eq!(e.raw_os_error, None);
    }
    let mut bad_kind = wire.clone();
    bad_kind[10] = 1;
    let e = read_cancel_observed(&mut interrupted(bad_kind), NONCE).unwrap_err();
    assert_eq!(
        (e.error, e.observed_bytes, e.raw_os_error),
        (Error::Kind, HEADER, None)
    );
    let e = read_cancel_observed(&mut interrupted(wire.clone()), [3; 16]).unwrap_err();
    assert_eq!(
        (e.error, e.observed_bytes, e.raw_os_error),
        (Error::Mismatch, wire.len(), None)
    );
    let mut reader = ControlReader::new(NONCE);
    assert_eq!(reader.read_observed(&mut &wire[..]), Ok(Control::Cancel));
    assert_eq!(
        reader.read_observed(&mut &wire[..]).unwrap_err().error,
        Error::Duplicate
    );
}

#[test]
fn protocol_io_never_retries_an_underlying_interrupted_operation() {
    struct InterruptedOnce(bool);
    impl Read for InterruptedOnce {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            assert!(!self.0, "interrupted read retried");
            self.0 = true;
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "private message",
            ))
        }
    }
    impl std::io::Write for InterruptedOnce {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            assert!(!self.0, "interrupted write retried");
            self.0 = true;
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "private message",
            ))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let req = request(b"fixture".to_vec());
    let error = Error::Io(io::ErrorKind::Interrupted);
    assert_eq!(read_run(&mut InterruptedOnce(false)).err(), Some(error));
    assert_eq!(write_run(&mut InterruptedOnce(false), &req), Err(error));
    assert_eq!(read_cancel(&mut InterruptedOnce(false), NONCE), Err(error));
    assert_eq!(ensure_eof(&mut InterruptedOnce(false)), Err(error));
    assert_eq!(
        read_receipt(&mut InterruptedOnce(false), &req).err(),
        Some(error)
    );
}
