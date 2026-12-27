//! Synchronous, private synthetic session. One pending approval; no arbitrary
//! executable, user tool, external model, source or file handoff.
use crate::{
    artifact,
    workspace::{self, OpenWorkspace},
};
use awb_agent_contract::{
    AgentStep, AttemptScope, ReviewCatalog, Role, WorkOrder, WorkOrderDraft, sha256,
};
use awb_durable_agent_ledger::{Error as LedgerError, Phase, ReceiptStatus, RequestKey, Terminal};
use awb_synthetic_agent_cli::{SyntheticConnector, descriptor};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::Path, sync::atomic::AtomicBool};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scenario {
    Success,
    Failed,
    Timeout,
    Malformed,
}
impl Scenario {
    fn instruction(self) -> &'static str {
        match self {
            Self::Success => "fixture:success",
            Self::Failed => "fixture:failed",
            Self::Timeout => "fixture:timeout",
            Self::Malformed => "fixture:malformed",
        }
    }
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Status,
    Review {
        job_id: u32,
        attempt: u32,
        scenario: Scenario,
    },
    Execute {
        approval_sha256: String,
        client_id: String,
        reserve_seq: u64,
        activate_seq: u64,
    },
    Receipt {
        client_id: String,
        request_seq: u64,
    },
    Exit,
}
type Reply = Result<Value, &'static str>;
struct Review {
    scope: AttemptScope,
    order: Option<WorkOrder>,
    dispatch_id: String,
    approval_sha256: String,
    bound: Option<(String, u64, u64)>,
}
pub struct RuntimeSession {
    workspace: OpenWorkspace,
    catalog: ReviewCatalog,
    connector: SyntheticConnector,
    pending: Option<Review>,
}
impl RuntimeSession {
    pub fn open(root: &Path) -> Result<Self, &'static str> {
        let workspace = workspace::reopen(root).map_err(|e| match e {
            workspace::WorkspaceError::UnsupportedPlatform => "unsupported_platform",
            _ => "workspace_open_failed",
        })?;
        let mut catalog = ReviewCatalog::new(
            &workspace.marker.workspace_id,
            "synthetic-project",
            "synthetic-goal",
        )
        .map_err(|_| "catalog_invalid")?;
        catalog
            .register_connector(descriptor())
            .map_err(|_| "catalog_invalid")?;
        let connector = SyntheticConnector::new(
            &workspace.fixture,
            workspace.fingerprint,
            &workspace.workdir,
        )
        .map_err(|_| "fixture_invalid")?;
        Ok(Self {
            workspace,
            catalog,
            connector,
            pending: None,
        })
    }
    pub fn ready(&self) -> Reply {
        Ok(
            json!({"ok":true,"event":"ready","workspace_id":self.workspace.marker.workspace_id,
            "view":self.workspace.ledger.status().map_err(|_|"ledger_status_failed")?}),
        )
    }
    pub fn handle(&mut self, cmd: Command) -> Reply {
        match cmd {
            Command::Status => Ok(
                json!({"ok":true,"event":"status","view":self.workspace.ledger.status().map_err(|_|"ledger_status_failed")?}),
            ),
            Command::Review {
                job_id,
                attempt,
                scenario,
            } => self.review(job_id, attempt, scenario),
            Command::Execute {
                approval_sha256,
                client_id,
                reserve_seq,
                activate_seq,
            } => self.execute(&approval_sha256, &client_id, reserve_seq, activate_seq),
            Command::Receipt {
                client_id,
                request_seq,
            } => {
                let key =
                    RequestKey::new(&client_id, request_seq).map_err(|_| "invalid_request_key")?;
                let receipt = self
                    .workspace
                    .ledger
                    .receipt(&key)
                    .map_err(|_| "receipt_lookup_failed")?;
                Ok(json!({"ok":true,"event":"receipt","status":receipt}))
            }
            Command::Exit => Ok(json!({"ok":true,"event":"bye"})),
        }
    }
    fn review(&mut self, job_id: u32, attempt: u32, scenario: Scenario) -> Reply {
        if job_id == 0 || attempt == 0 {
            return Err("invalid_scope");
        }
        let view = self
            .workspace
            .ledger
            .status()
            .map_err(|_| "ledger_status_failed")?;
        if view.runs.iter().any(|r| {
            r.identity().job_id == job_id
                && (r.identity().attempt >= attempt
                    || !matches!(r.phase(), Phase::Terminal { .. })
                    || r.phase()
                        == (Phase::Terminal {
                            outcome: Terminal::Completed,
                        }))
        }) {
            return Err("attempt_not_available");
        }
        let scope = AttemptScope {
            workspace_epoch: self.workspace.marker.workspace_id.clone(),
            project_id: "synthetic-project".into(),
            goal_id: "synthetic-goal".into(),
            run_id: "synthetic-run".into(),
            job_id,
            member_id: format!("synthetic-worker-{job_id}"),
            step: AgentStep::Work,
            attempt,
        };
        let order = self
            .catalog
            .review_work_order(WorkOrderDraft {
                scope: scope.clone(),
                role: Role::Worker,
                title: format!("Synthetic work item {job_id}"),
                instruction: scenario.instruction().into(),
                acceptance: "Accept only the exact scoped synthetic event stream".into(),
                depends: vec![],
                source_keys: vec![],
                handoff_keys: vec![],
            })
            .map_err(|_| "review_rejected")?;
        let dispatch_id = workspace::random_id().map_err(|_| "random_id_failed")?;
        let approval_sha256 = sha256(
            &serde_json::to_vec(&(
                "awb-synthetic-explicit-approval-v1",
                &scope,
                order.work_sha256(),
                &dispatch_id,
                &self.workspace.marker.fixture_sha256,
                &self.workspace.marker.connector_sha256,
            ))
            .map_err(|_| "review_encoding_failed")?,
        );
        let reply = json!({"ok":true,"event":"review","approval_sha256":approval_sha256,
            "dispatch_id":dispatch_id,"job_id":job_id,"attempt":attempt,"scenario":scenario,
            "work_sha256":order.work_sha256(),"fixture_sha256":self.workspace.marker.fixture_sha256,
            "process_spawned":false});
        self.pending = Some(Review {
            scope,
            order: Some(order),
            dispatch_id,
            approval_sha256,
            bound: None,
        });
        Ok(reply)
    }
    fn execute(
        &mut self,
        approval: &str,
        client: &str,
        reserve_seq: u64,
        activate_seq: u64,
    ) -> Reply {
        if reserve_seq.checked_add(1) != Some(activate_seq) {
            return Err("invalid_sequence");
        }
        let reserve_key =
            RequestKey::new(client, reserve_seq).map_err(|_| "invalid_request_key")?;
        let activate_key =
            RequestKey::new(client, activate_seq).map_err(|_| "invalid_request_key")?;
        let pending = self.pending.as_mut().ok_or("fresh_review_required")?;
        if pending.approval_sha256 != approval {
            return Err("approval_mismatch");
        }
        if let Some((c, r, a)) = &pending.bound {
            if c != client || *r != reserve_seq || *a != activate_seq {
                return Err("approval_already_used");
            }
            let reserve_receipt = self
                .workspace
                .ledger
                .receipt(&reserve_key)
                .map_err(|_| "receipt_lookup_failed")?;
            let activate_receipt = self
                .workspace
                .ledger
                .receipt(&activate_key)
                .map_err(|_| "receipt_lookup_failed")?;
            let reserved = matches!(&reserve_receipt, ReceiptStatus::Applied(r)
                if r.dispatch_id.as_deref() == Some(pending.dispatch_id.as_str())
                && r.phase == Some(Phase::Reserved));
            let activated = matches!(&activate_receipt, ReceiptStatus::Applied(r)
                if r.dispatch_id.as_deref() == Some(pending.dispatch_id.as_str())
                && r.phase == Some(Phase::LaunchCommitted));
            // A consumed approval alone is not evidence that either CAS
            // succeeded. Never report successful replay on missing or partial
            // receipts, nor consume the approval again. Surface reconciliation.
            return if reserved && activated {
                Ok(json!({"ok":true,"event":"replayed","process_spawned":false,
                    "dispatch_id":pending.dispatch_id,"reserve_receipt":reserve_receipt,
                    "activate_receipt":activate_receipt}))
            } else {
                Ok(json!({"ok":false,"event":"reconcile_required",
                    "error":"dispatch_not_fully_receipted","process_spawned":false,
                    "dispatch_id":pending.dispatch_id,"reserve_receipt":reserve_receipt,
                    "activate_receipt":activate_receipt}))
            };
        }
        // Check both request identities before committing anything. A receipt
        // alone is never permission to launch or to relabel an unrelated run.
        if !matches!(
            self.workspace
                .ledger
                .receipt(&reserve_key)
                .map_err(|_| "receipt_lookup_failed")?,
            ReceiptStatus::Unknown
        ) || !matches!(
            self.workspace
                .ledger
                .receipt(&activate_key)
                .map_err(|_| "receipt_lookup_failed")?,
            ReceiptStatus::Unknown
        ) {
            return Err("request_key_not_new");
        }
        // A deterministic admission rejection must not consume the catalog
        // approval/watermark or bind a request with no durable receipt.
        self.workspace
            .ledger
            .check_reservation_available(&pending.scope)
            .map_err(|e| match e {
                LedgerError::Capacity | LedgerError::DuplicateAttempt | LedgerError::Limit => {
                    "reservation_unavailable"
                }
                _ => "reservation_status_unavailable",
            })?;
        let order = pending.order.take().ok_or("fresh_review_required")?;
        pending.bound = Some((client.to_owned(), reserve_seq, activate_seq));
        let dispatch_id = pending.dispatch_id.clone();
        let route = descriptor();
        let spec = self
            .catalog
            .approve_launch(
                order,
                &pending.scope,
                (&route.id, &route.version, &route.profile),
                &dispatch_id,
            )
            .map_err(|_| "approval_rejected")?;
        let reservation = self
            .workspace
            .ledger
            .reserve(reserve_key, spec, 1)
            .map_err(|_| "reserve_failed_check_receipt")?;
        let mut prepared = reservation.prepared.ok_or("reserve_replayed_no_dispatch")?;
        let activated = self
            .workspace
            .ledger
            .activate(activate_key, &mut prepared, &self.catalog)
            .map_err(|_| "activate_failed_check_receipt")?;
        let permit = activated.permit.ok_or("activate_replayed_no_dispatch")?;
        // The owning session serializes catalog, launch and process settlement.
        // No external mutation/source revocation path while this run is active.
        let worker = self
            .workspace
            .ledger
            .begin_synthetic(permit, &self.catalog)
            .map_err(|_| "begin_failed_check_status")?;
        let finished = self
            .connector
            .run(worker, &AtomicBool::new(false))
            .settle(&mut self.workspace.ledger)
            .map_err(|_| "settlement_failed_check_status")?;
        let phase = finished.settlement.phase;
        let mut local_artifact = None;
        let mut artifact_error = None;
        if phase
            == (Phase::Terminal {
                outcome: Terminal::Completed,
            })
        {
            if let Some(text) = finished.text() {
                let view = self
                    .workspace
                    .ledger
                    .status()
                    .map_err(|_| "terminal_status_failed")?;
                let run = view
                    .runs
                    .iter()
                    .find(|r| r.identity().dispatch_id == dispatch_id && r.phase() == phase)
                    .ok_or("terminal_status_failed")?;
                if let Some(event_hash) = run.event_sha256() {
                    match artifact::publish(
                        &self.workspace.artifacts,
                        run.identity(),
                        event_hash,
                        text,
                    ) {
                        Ok(r) => local_artifact = Some(r),
                        Err(_) => artifact_error = Some("artifact_publication_failed_no_retry"),
                    }
                } else {
                    artifact_error = Some("terminal_event_digest_missing");
                }
            } else {
                artifact_error = Some("verified_text_missing");
            }
        }
        Ok(
            json!({"ok":true,"event":"executed","dispatch_id":dispatch_id,
            "reserve_receipt":reservation.receipt,"activate_receipt":activated.receipt,
            "phase":phase,"process_spawned":finished.process_spawned(),"root_exit_observed":finished.root_exit_observed(),
            "cleanup_root_reaped":finished.cleanup_root_reaped(),
            "cleanup_group_signal":finished.cleanup_group_signal().map(|outcome|outcome.as_str()),
            "connector_error":finished.error().map(|e|format!("{e:?}")),"artifact":local_artifact,"artifact_error":artifact_error}),
        )
    }
}
