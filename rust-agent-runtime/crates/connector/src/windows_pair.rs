//! Fixed transport available only in the dedicated, short-lived QA binary.
//! Not a Tauri backend, general external-Agent route, or authority from mere wire data.
use super::pair_evidence::ReceiptBinding;
use super::*;
use awb_windows_private_store::PrivateWorkspace;
use awb_windows_supervisor_protocol::{LaunchStage, RunRequest};
use awb_windows_synthetic_supervisor::dedicated_host::EnrolledHelper;
use std::sync::Arc;

fn pin(s: &str) -> Result<[u8; 32]> {
    if s.len() != 64
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(ConnectorError::InvalidFixture);
    }
    let mut out = [0; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16)
            .map_err(|_| ConnectorError::InvalidFixture)?;
    }
    Ok(out)
}

/// Only a currently admitted graph-backed worker and verified private store
/// are accepted. The caller owns the exact OS lock and sends no arbitrary
/// program, argv, environment, directory, receipt or process observation.
/// This function must NOT be made reachable from any shared/desktop process.
pub fn settle_in_dedicated_pair(
    ledger: &mut Ledger,
    workspace: &PrivateWorkspace,
    worker: SyntheticWorker,
    cancel: Arc<AtomicBool>,
) -> std::result::Result<ConnectorSettlement, LedgerError> {
    let mut run = ConnectorRun {
        worker,
        observation: ProcessObservation::Uncertain,
        output: None,
        error: None,
        spawned: false,
        lifecycle: ProcessLifecycle::default(),
    };
    let deadline = Instant::now()
        + Duration::from_millis(u64::from(
            run.worker.envelope().connector.capabilities.timeout_ms,
        ));
    let result = (|| {
        let envelope = run.worker.envelope();
        let role = validate_fixture_envelope(envelope)?;
        if !matches!(
            role,
            FixtureRoute::MultiWorker | FixtureRoute::MultiReviewer
        ) || !matches!(
            (role, envelope.work.instruction.as_str()),
            (
                FixtureRoute::MultiWorker,
                "fixture:artifact-success" | "fixture:artifact-review-fail" | "fixture:malformed"
            ) | (FixtureRoute::MultiReviewer, "fixture:review")
        ) {
            return Err(ConnectorError::WrongDescriptor);
        }
        let sealed = run
            .worker
            .graph_sha256()
            .ok_or(ConnectorError::InvalidEnvelope)?;
        let pinned =
            option_env!("AWB_FIXED_MOCK_AGENT_SHA256").ok_or(ConnectorError::InvalidFixture)?;
        if envelope.graph_sha256.as_deref() != Some(sealed)
            || run.worker.graph_fixture_sha256() != Some(pinned)
            || workspace.root_path().file_name().and_then(|n| n.to_str())
                != Some(envelope.work.scope.workspace_epoch.as_str())
        {
            return Err(ConnectorError::InvalidEnvelope);
        }
        let fixture = pin(pinned)?;
        let exe = std::env::current_exe()
            .and_then(|p| p.canonicalize())
            .map_err(|_| ConnectorError::InvalidFixture)?;
        if exe.file_name().and_then(|n| n.to_str()) != Some("awb-win-preview-run.exe") {
            return Err(ConnectorError::Unsupported);
        }
        workspace
            .verify_ledger_paths(true)
            .map_err(|_| ConnectorError::InvalidFixture)?;
        let host = EnrolledHelper::open(
            exe.parent().ok_or(ConnectorError::InvalidFixture)?,
            &workspace.root_path().join("fixture-workdir"),
        )
        .map_err(|_| ConnectorError::InvalidFixture)?;
        let bytes = serde_json::to_vec(envelope).map_err(|_| ConnectorError::InvalidEnvelope)?;
        if bytes.len() > MAX_PAYLOAD {
            return Err(ConnectorError::InvalidEnvelope);
        }
        // Use fresh request identity for each one-shot helper, never chosen
        // by the child or reused from a stored receipt.
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|_| ConnectorError::Input)?;
        let request = RunRequest::new(
            nonce,
            fixture,
            envelope.connector.capabilities.timeout_ms,
            bytes,
        )
        .map_err(|_| ConnectorError::InvalidEnvelope)?;
        let binding = ReceiptBinding::from_request(&request);
        check_signal(&cancel, deadline)?;
        let observed = host.run_dedicated(request, Arc::clone(&cancel));
        // Outer helper and nested actual fixture have distinct lifetimes.
        // Unknown or LaunchCommitted is not evidence of a fixture spawn.
        let stopped = observed.parent_cancelled || cancel.load(Ordering::Acquire);
        let expired = observed.parent_expired || Instant::now() >= deadline;
        let r = observed.receipt.as_ref();
        run.spawned = r.is_some_and(|r| {
            r.facts().stage == LaunchStage::RunningObserved && r.facts().assignment_verified
        });
        if stopped {
            return Err(ConnectorError::Cancelled);
        }
        if expired {
            return Err(ConnectorError::TimedOut);
        }
        if observed.forced
            || observed.acted
            || !observed.clean
            || !observed.request_written
            || observed.natural != Some(0)
            || !observed.response_eof
            || !observed.diagnostic_eof
            || observed.diagnostic_count != 0
        {
            return Err(ConnectorError::CleanupUnconfirmed);
        }
        let (exit, out) = binding.parse_output(r, &mut run.worker, &mut run.lifecycle, role)?;
        check_signal(&cancel, deadline)?;
        run.output = Some(out);
        run.observation = if exit == 0 {
            ProcessObservation::ExitSuccess
        } else {
            ProcessObservation::ExitFailure
        };
        Ok(())
    })();
    // Fresh host-side cancellation/cutoff check after validating all output.
    let result = result.and_then(|()| check_signal(&cancel, deadline));
    if let Err(error) = result {
        run.output = None;
        run.error = Some(error);
        run.observation = match error {
            ConnectorError::Cancelled => ProcessObservation::Interrupted,
            ConnectorError::TimedOut => ProcessObservation::TimedOut,
            _ => ProcessObservation::Uncertain,
        };
    }
    // A changed private store must not be mutated, including by marking an
    // uncertain dispatch. Recovery may report unknown, never authorize retry.
    workspace
        .verify_ledger_paths(true)
        .map_err(|_| LedgerError::Storage)?;
    // Final check immediately adjacent to durable settlement, including time
    // spent checking actual path/ACL/sidecar pins.
    if let Err(error) = check_signal(&cancel, deadline) {
        run.output = None;
        run.error = Some(error);
        run.observation = if error == ConnectorError::Cancelled {
            ProcessObservation::Interrupted
        } else {
            ProcessObservation::TimedOut
        };
    }
    let settled = run.settle(ledger)?;
    workspace
        .verify_ledger_paths(true)
        .map_err(|_| LedgerError::Storage)?;
    Ok(settled)
}
