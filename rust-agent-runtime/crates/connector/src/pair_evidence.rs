//! Pure validation used only by the dedicated pair after checking the outer
//! helper's process, pipe and deadline observations. No transport or launch.
use super::{
    ConnectorError, FixtureRoute, ProcessLifecycle, Result, SyntheticWorker, ValidatedOutput,
    parse_events,
};
use awb_windows_supervisor_protocol::{
    Cleanup, IoStatus, LaunchStage, Outcome as InnerOutcome, Receipt, RunRequest,
};

pub(super) struct ReceiptBinding {
    nonce: [u8; 16],
    fixture: [u8; 32],
    envelope: [u8; 32],
    timeout: u32,
}
impl ReceiptBinding {
    pub(super) fn from_request(request: &RunRequest) -> Self {
        Self {
            nonce: request.nonce(),
            fixture: request.fixture_sha256(),
            envelope: request.envelope_sha256(),
            timeout: request.timeout_ms(),
        }
    }
    pub(super) fn parse_output(
        &self,
        receipt: Option<&Receipt>,
        worker: &mut SyntheticWorker,
        lifecycle: &mut ProcessLifecycle,
        role: FixtureRoute,
    ) -> Result<(u32, ValidatedOutput)> {
        let (exit, bytes) = self.natural_output(receipt, lifecycle)?;
        let output = parse_events(worker, bytes, role).inspect_err(|_| {
            // Reject even a stream that supplied a final event before its bad line.
            // Only parser rejection poisons the gate; missing receipts and timeouts do not.
            let _ = worker.push_line(b"");
        })?;
        Ok((exit, output))
    }
    fn natural_output<'a>(
        &self,
        receipt: Option<&'a Receipt>,
        lifecycle: &mut ProcessLifecycle,
    ) -> Result<(u32, &'a [u8])> {
        let receipt = receipt.ok_or(ConnectorError::Protocol)?;
        if receipt.nonce() != self.nonce
            || receipt.fixture_sha256() != self.fixture
            || receipt.envelope_sha256() != self.envelope
            || receipt.timeout_ms() != self.timeout
        {
            return Err(ConnectorError::Protocol);
        }
        let f = receipt.facts();
        if f.outcome == InnerOutcome::Cancelled {
            return Err(ConnectorError::Cancelled);
        }
        if f.outcome == InnerOutcome::TimedOut {
            return Err(ConnectorError::TimedOut);
        }
        if f.outcome != InnerOutcome::NaturalExit
            || f.cleanup != Cleanup::Confirmed
            || !f.assignment_verified
            || !f.job_empty
            || f.active_after != Some(0)
            || !f.root_signaled_after_stop
            || !f.pipes_joined
            || !f.control_joined
            || f.stage != LaunchStage::RunningObserved
            || f.input.status != IoStatus::Complete
            || f.stdout.status != IoStatus::Eof
            || f.stderr.status != IoStatus::Eof
            || f.stderr.observed_bytes != 0
        {
            return Err(ConnectorError::Protocol);
        }
        let exit = f.natural_root_exit.ok_or(ConnectorError::Protocol)?;
        // Only this bound, verified *fixture* natural exit is direct evidence.
        // Nothing here observed a local group signal; leave it untouched.
        lifecycle.root_exit_observed = true;
        Ok((exit, receipt.stdout()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ConnectorRun, Phase, ProcessObservation, multi_reviewer_descriptor, multi_worker_descriptor,
    };
    use awb_agent_contract::{
        FanoutGraphDraft, FanoutReviewGraph, ReviewCatalog, ReviewPlan, ReviewerNode, Role,
        UnknownReason, WorkOrderDraft, WorkerNode,
    };
    use awb_durable_agent_ledger::{Ledger, Limits, RequestKey, RouteGrant};
    use awb_windows_supervisor_protocol::{IoFacts, ReceiptFacts};
    use std::{fs, path::Path};

    fn request(raw: &[u8]) -> RunRequest {
        RunRequest::new([1; 16], [2; 32], 3000, raw.to_vec()).unwrap()
    }
    fn natural(r: &RunRequest, stdout: &[u8], exit: u32) -> ReceiptFacts {
        ReceiptFacts {
            stage: LaunchStage::RunningObserved,
            assignment_verified: true,
            natural_root_exit: Some(exit),
            root_signaled_after_stop: true,
            active_after: Some(0),
            job_empty: true,
            pipes_joined: true,
            control_joined: true,
            terminate_requested: false,
            cleanup: Cleanup::Confirmed,
            outcome: InnerOutcome::NaturalExit,
            input: IoFacts {
                observed_bytes: r.envelope().len() as u32,
                status: IoStatus::Complete,
            },
            stdout: IoFacts {
                observed_bytes: stdout.len() as u32,
                status: IoStatus::Eof,
            },
            stderr: IoFacts {
                observed_bytes: 0,
                status: IoStatus::Eof,
            },
        }
    }

    #[test]
    fn natural_root_exit_is_recorded_without_inventing_a_group_signal() {
        let r = request(b"fixed");
        for code in [0, 17, 259] {
            let receipt = Receipt::new(&r, natural(&r, b"", code), vec![]).unwrap();
            let mut life = ProcessLifecycle::default();
            assert_eq!(
                ReceiptBinding::from_request(&r).natural_output(Some(&receipt), &mut life),
                Ok((code, b"".as_slice()))
            );
            assert!(life.root_exit_observed);
            assert!(life.group_signal.is_none());
        }
    }

    #[test]
    fn missing_unbound_and_timed_out_receipts_are_not_parser_or_root_exit_evidence() {
        let r = request(b"fixed");
        let binding = ReceiptBinding::from_request(&r);
        let stale = request(b"different envelope");
        let unbound = Receipt::new(&stale, natural(&stale, b"", 0), vec![]).unwrap();
        let expired = Receipt::new(
            &r,
            ReceiptFacts {
                outcome: InnerOutcome::TimedOut,
                ..natural(&r, b"", 0)
            },
            vec![],
        )
        .unwrap();
        for (r, kind) in [
            (None, ConnectorError::Protocol),
            (Some(&unbound), ConnectorError::Protocol),
            (Some(&expired), ConnectorError::TimedOut),
        ] {
            let mut life = ProcessLifecycle::default();
            assert_eq!(binding.natural_output(r, &mut life), Err(kind));
            assert!(!life.root_exit_observed);
            assert!(life.group_signal.is_none());
        }
    }

    #[test]
    fn syntax_rejection_is_distinct_from_valid_json_with_the_wrong_schema() {
        assert_eq!(
            crate::decode_event_line(b"not-json").err(),
            Some(ConnectorError::MalformedEventJson)
        );
        assert_eq!(
            crate::decode_event_line(br#"{"type":"wrong"}"#).err(),
            Some(ConnectorError::Protocol)
        );
    }

    const WORKSPACE: &str = "0123456789abcdef0123456789abcdef";
    const CLIENT: &str = "22222222222222222222222222222222";
    fn admit(path: &Path) -> (Ledger, SyntheticWorker, ReviewPlan) {
        let w = multi_worker_descriptor();
        let v = multi_reviewer_descriptor();
        let g = FanoutReviewGraph::new(
            WORKSPACE,
            "project",
            "goal",
            "run",
            FanoutGraphDraft {
                workers: vec![WorkerNode {
                    job_id: 1,
                    member_id: "worker".into(),
                }],
                reviewers: vec![ReviewerNode {
                    job_id: 2,
                    member_id: "reviewer".into(),
                    worker_job_id: 1,
                }],
            },
            w.clone(),
            v.clone(),
            &"02".repeat(32),
        )
        .unwrap();
        let mut c = ReviewCatalog::new(WORKSPACE, "project", "goal").unwrap();
        c.register_connector(w.clone()).unwrap();
        c.register_connector(v.clone()).unwrap();
        c.register_fanout_graph(&g).unwrap();
        let scope = g.task_scope(1, 1).unwrap();
        let order = c
            .review_work_order(WorkOrderDraft {
                scope: scope.clone(),
                role: Role::Worker,
                title: "fixed parser test".into(),
                instruction: "fixture:malformed".into(),
                acceptance: "fixed".into(),
                depends: vec![],
                source_keys: vec![],
                handoff_keys: vec![],
            })
            .unwrap();
        let spec = c
            .approve_launch(
                order,
                &scope,
                (&w.id, &w.version, &w.profile),
                "33333333333333333333333333333333",
            )
            .unwrap();
        let plan = ReviewPlan::Fanout(g);
        let mut ledger = Ledger::create_with_review_plan(
            path,
            WORKSPACE,
            Limits {
                per_project: 1,
                global: 1,
            },
            vec![
                RouteGrant::synthetic(&w, 1).unwrap(),
                RouteGrant::synthetic(&v, 1).unwrap(),
            ],
            plan.clone(),
        )
        .unwrap();
        let mut p = ledger
            .reserve(RequestKey::new(CLIENT, 1).unwrap(), spec, 1)
            .unwrap()
            .prepared
            .unwrap();
        let permit = ledger
            .activate(RequestKey::new(CLIENT, 2).unwrap(), &mut p, &c)
            .unwrap()
            .permit
            .unwrap();
        let worker = ledger.begin_synthetic(permit, &c).unwrap();
        (ledger, worker, plan)
    }

    // Platform-independent receipt and real ledger only: this does not exercise Windows processes.
    #[test]
    fn malformed_or_timeout_reopens_with_the_same_exact_dispatch_reason_and_held_slot() {
        for timeout in [false, true] {
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce).unwrap();
            let dir = std::env::temp_dir().join(format!(
                "awb-pair-evidence-{}",
                awb_agent_contract::sha256(&nonce)
            ));
            fs::create_dir(&dir).unwrap();
            let path = dir.join("ledger.sqlite");
            let (mut ledger, worker, plan) = admit(&path);
            let id = worker.envelope().identity.clone();
            let r = request(&serde_json::to_vec(worker.envelope()).unwrap());
            let stdout = if timeout {
                b"".as_slice()
            } else {
                b"not-json\n"
            };
            let mut facts = natural(&r, stdout, 0);
            let (reason, error) = if timeout {
                facts.outcome = InnerOutcome::TimedOut;
                (UnknownReason::TimedOut, ConnectorError::TimedOut)
            } else {
                (
                    UnknownReason::ProtocolViolation,
                    ConnectorError::MalformedEventJson,
                )
            };
            let recv = Receipt::new(&r, facts, stdout.to_vec()).unwrap();
            let mut run = ConnectorRun {
                worker,
                observation: ProcessObservation::Uncertain,
                output: None,
                error: None,
                spawned: true,
                lifecycle: ProcessLifecycle::default(),
            };
            let result = ReceiptBinding::from_request(&r).parse_output(
                Some(&recv),
                &mut run.worker,
                &mut run.lifecycle,
                FixtureRoute::MultiWorker,
            );
            run.error = result.err();
            if run.error == Some(ConnectorError::TimedOut) {
                run.observation = ProcessObservation::TimedOut;
            }
            let s = run.settle(&mut ledger).unwrap();
            assert_eq!(s.error(), Some(error));
            assert_eq!(s.root_exit_observed(), !timeout);
            assert!(s.cleanup_group_signal().is_none());
            assert!(
                s.text().is_none()
                    && s.declared_artifact().is_none()
                    && s.review_verdict().is_none()
            );
            assert_eq!(s.settlement.phase, Phase::Unknown { reason });
            assert!(s.settlement.report.is_none());
            drop(ledger);
            let reopened = Ledger::recover_with_review_plan(&path, WORKSPACE, Some(&plan)).unwrap();
            assert_eq!(
                (reopened.dispatch_commits(), reopened.active_slots(None)),
                (1, 1)
            );
            assert_eq!(reopened.runs().len(), 1);
            assert_eq!(reopened.runs()[0].identity(), &id);
            assert_eq!(reopened.runs()[0].phase(), Phase::Unknown { reason });
            drop(reopened);
            fs::remove_dir_all(dir).unwrap();
        }
    }
}
