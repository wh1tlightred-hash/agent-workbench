//! Synchronous, private synthetic session. One pending approval; no arbitrary
//! executable, user tool, real source or external model. Bounded graphs may
//! hand off exact synthetic results with explicit per-reader session approval.
use crate::{
    artifact,
    workspace::{self, OpenWorkspace},
};
use awb_agent_contract::{
    AgentStep, ArtifactRef, AttemptScope, ReviewCatalog, ReviewPlan, Role, RunReport, WorkOrder,
    WorkOrderDraft, sha256,
};
use awb_durable_agent_ledger::{Error as LedgerError, Phase, ReceiptStatus, RequestKey, Terminal};
use awb_synthetic_agent_cli::{RESULT_ARTIFACT_NAME, SyntheticConnector, descriptor};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::atomic::AtomicBool,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scenario {
    Success,
    ReviewFail,
    Failed,
    Timeout,
    Malformed,
}
impl Scenario {
    fn instruction(self) -> &'static str {
        match self {
            Self::Success => "fixture:success",
            Self::ReviewFail => "fixture:artifact-review-fail",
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
    ApproveHandoff {
        approval_sha256: String,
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
struct HandoffOffer {
    approval_sha256: String,
    reader: String,
}
struct HandoffCandidate {
    // The genuine report is held once per producer. Each eligible reviewer
    // has its own immutable approval digest; identical content isn't identity.
    report: RunReport,
    artifact: artifact::ArtifactReceipt,
    offers: BTreeMap<u32, HandoffOffer>,
    preview_text: String,
}
impl HandoffCandidate {
    fn offer(&self, reviewer_job_id: u32, approved: bool) -> Reply {
        let completed = self.report.completion().ok_or("handoff_unavailable")?;
        let offer = self
            .offers
            .get(&reviewer_job_id)
            .ok_or("handoff_unavailable")?;
        Ok(json!({"approval_sha256":offer.approval_sha256,
            "name":RESULT_ARTIFACT_NAME,"producer":completed.identity(),
            "producer_launch_sha256":completed.launch_sha256(),"producer_event_sha256":completed.event_sha256(),
            "content_sha256":self.artifact.content_sha256,"content_bytes":self.preview_text.len(),
            "preview_text":self.preview_text,"artifact":self.artifact,
            "reviewer_job_id":reviewer_job_id,"reader":offer.reader,
            "approved_in_session":approved,"session_only":true}))
    }
}
pub struct RuntimeSession {
    workspace: OpenWorkspace,
    catalog: ReviewCatalog,
    connector: SyntheticConnector,
    pending: Option<Review>,
    handoffs: BTreeMap<u32, HandoffCandidate>,
    approved_handoffs: BTreeMap<u32, ArtifactRef>,
    // A locally sealed launch consumes the catalog watermark even if durable
    // reservation subsequently refuses/has uncertain outcome. Readiness
    // reflects that volatile limit without pretending it is durable history.
    consumed_attempts: BTreeMap<u32, u32>,
}
impl RuntimeSession {
    pub fn open(root: &Path) -> Result<Self, &'static str> {
        let workspace = workspace::reopen(root).map_err(|e| match e {
            workspace::WorkspaceError::UnsupportedPlatform => "unsupported_platform",
            _ => "workspace_open_failed",
        })?;
        let mut catalog = ReviewCatalog::new(
            &workspace.marker.workspace_id,
            workspace::PROJECT,
            workspace::GOAL,
        )
        .map_err(|_| "catalog_invalid")?;
        if let Some(graph) = &workspace.graph {
            catalog
                .register_connector(graph.worker_descriptor().clone())
                .map_err(|_| "catalog_invalid")?;
            catalog
                .register_connector(graph.reviewer_descriptor().clone())
                .map_err(|_| "catalog_invalid")?;
            if let ReviewPlan::Fanout(g) = graph {
                catalog
                    .register_fanout_graph(g)
                    .map_err(|_| "catalog_invalid")?;
            }
        } else {
            catalog
                .register_connector(descriptor())
                .map_err(|_| "catalog_invalid")?;
        }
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
            handoffs: BTreeMap::new(),
            approved_handoffs: BTreeMap::new(),
            consumed_attempts: BTreeMap::new(),
        })
    }
    pub fn ready(&self) -> Reply {
        self.status_reply("ready")
    }
    fn status_reply(&self, event: &str) -> Reply {
        let view = self
            .workspace
            .ledger
            .status()
            .map_err(|_| "ledger_status_failed")?;
        // Readiness is a bounded projection of current checked durable state
        // and live in-session grants. It is never a permit or an auto-launch.
        let mut nodes = Vec::new();
        let mut offers = Vec::new();
        if let Some(graph) = &self.workspace.graph {
            for job in graph.job_ids() {
                let role = graph.role_for(job).map_err(|_| "invalid_graph_task")?;
                let base_scope = graph.task_scope(job, 1).map_err(|_| "invalid_graph_task")?;
                let predecessor = graph.predecessor(job).map_err(|_| "invalid_graph_task")?;
                let latest = view
                    .runs
                    .iter()
                    .filter(|r| r.identity().job_id == job)
                    .max_by_key(|r| r.identity().attempt);
                let latest_phase = latest.map(|r| r.phase());
                let latest_attempt = latest.map(|r| r.identity().attempt);
                let watermark = latest_attempt
                    .into_iter()
                    .chain(self.consumed_attempts.get(&job).copied())
                    .max();
                let candidate_attempt = watermark.map_or(Some(1), |a| a.checked_add(1));
                let approved = self.approved_handoffs.contains_key(&job);
                let readiness = match latest_phase {
                    Some(Phase::Terminal {
                        outcome: Terminal::Completed,
                    }) => "completed",
                    Some(Phase::Unknown { .. }) => "unknown_holds_slot",
                    Some(
                        Phase::Reserved | Phase::LaunchCommitted | Phase::Running | Phase::Stopping,
                    ) => "in_flight",
                    _ => {
                        // If predecessor is durable Completed but no actual
                        // current-session receipt survives, describe it as blocked,
                        // not ready; disk/history cannot recreate approval.
                        let blocked = if let Some(producer) = predecessor {
                            let completed = view.runs.iter().any(|r| {
                                r.identity().job_id == producer
                                    && r.phase()
                                        == (Phase::Terminal {
                                            outcome: Terminal::Completed,
                                        })
                            });
                            if !completed {
                                Some("blocked_predecessor")
                            } else if !self.handoffs.contains_key(&producer) {
                                Some("blocked_session_authority")
                            } else if self.checked_handoff_text(producer).is_err() {
                                Some("blocked_artifact_invalid")
                            } else if !approved {
                                Some("needs_handoff_approval")
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        if let Some(reason) = blocked {
                            reason
                        } else if let Some(attempt) = candidate_attempt {
                            let scope = graph
                                .task_scope(job, attempt)
                                .map_err(|_| "invalid_graph_task")?;
                            match self
                                .workspace
                                .ledger
                                .check_reservation_available_at(&scope, 1)
                            {
                                Ok(()) if watermark.is_some() => "ready_for_retry_review",
                                Ok(()) => "ready_for_review",
                                Err(LedgerError::Capacity | LedgerError::Limit) => {
                                    "blocked_capacity"
                                }
                                Err(LedgerError::Authorization) => "blocked_authorization",
                                Err(LedgerError::Dependency) => "blocked_session_authority",
                                Err(LedgerError::DuplicateAttempt) => "attempt_unavailable",
                                Err(_) => return Err("reservation_status_unavailable"),
                            }
                        } else {
                            "attempt_limit"
                        }
                    }
                };
                let next_attempt =
                    if matches!(readiness, "ready_for_review" | "ready_for_retry_review") {
                        candidate_attempt
                    } else {
                        None
                    };
                nodes.push(json!({"job_id":job,"member_id":base_scope.member_id,"role":role,
                    "predecessor_job_id":predecessor,"latest_attempt":latest_attempt,"latest_phase":latest_phase,
                    "next_attempt":next_attempt,"handoff_approval_in_session":approved,"readiness":readiness}));
            }
            for (producer, h) in &self.handoffs {
                // A status offer can recover a lost response only in this
                // exact session; never present a changed/missing file as valid.
                if self.checked_handoff_text(*producer).is_ok() {
                    for reviewer in h.offers.keys() {
                        offers.push(
                            h.offer(*reviewer, self.approved_handoffs.contains_key(reviewer))?,
                        );
                    }
                }
            }
        }
        Ok(
            json!({"ok":true,"event":event,"workspace_id":self.workspace.marker.workspace_id,
            "graph_sha256":self.workspace.marker.graph_sha256,
            "handoff_approval_in_session":!self.approved_handoffs.is_empty(),"nodes":nodes,
            "handoff_offers":offers,"view":view}),
        )
    }
    pub fn handle(&mut self, cmd: Command) -> Reply {
        match cmd {
            Command::Status => self.status_reply("status"),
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
            Command::ApproveHandoff { approval_sha256 } => self.approve_handoff(&approval_sha256),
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
    // Current local file stability is checked at user approval, reviewer review
    // and immediately before reviewer reservation. The verified published
    // wrapper is never used to synthesize CompletionReceipt authority.
    fn checked_handoff_text(&self, producer_job: u32) -> Result<String, &'static str> {
        let h = self
            .handoffs
            .get(&producer_job)
            .ok_or("handoff_unavailable")?;
        let completed = h.report.completion().ok_or("handoff_unavailable")?;
        let view = self
            .workspace
            .ledger
            .status()
            .map_err(|_| "ledger_status_failed")?;
        if !view.runs.iter().any(|r| {
            r.identity() == completed.identity()
                && r.phase()
                    == (Phase::Terminal {
                        outcome: Terminal::Completed,
                    })
                && r.event_sha256() == Some(completed.event_sha256())
        }) {
            return Err("handoff_unavailable");
        }
        let text = artifact::read_verified(
            &self.workspace.artifacts,
            &h.artifact,
            completed.identity(),
            completed.event_sha256(),
        )
        .map_err(|_| "handoff_artifact_invalid")?;
        if text != h.preview_text {
            return Err("handoff_artifact_invalid");
        }
        Ok(text)
    }
    fn approve_handoff(&mut self, approval: &str) -> Reply {
        let graph = self.workspace.graph.as_ref().ok_or("handoff_unavailable")?;
        if self.handoffs.is_empty() {
            return Err("handoff_unavailable");
        }
        let mut matches = self.handoffs.iter().flat_map(|(producer, h)| {
            h.offers
                .iter()
                .filter(move |(_, offer)| offer.approval_sha256 == approval)
                .map(move |(reviewer, offer)| (*producer, *reviewer, offer))
        });
        let (producer, reviewer, offer) = matches.next().ok_or("handoff_approval_mismatch")?;
        if matches.next().is_some() {
            return Err("handoff_approval_mismatch");
        }
        if graph
            .predecessor(reviewer)
            .map_err(|_| "invalid_graph_task")?
            != Some(producer)
        {
            return Err("handoff_approval_rejected");
        }
        let text = self.checked_handoff_text(producer)?;
        let h = self.handoffs.get(&producer).ok_or("handoff_unavailable")?;
        let completed = h.report.completion().ok_or("handoff_unavailable")?;
        if let Some(reference) = self.approved_handoffs.get(&reviewer) {
            if reference.producer_dispatch_id != completed.identity().dispatch_id
                || reference.sha256 != sha256(text.as_bytes())
            {
                return Err("handoff_approval_rejected");
            }
            return Ok(
                json!({"ok":true,"event":"handoff_approved","replayed":true,"reviewer_job_id":reviewer,
                "reader":offer.reader,"session_only":true,"reference":reference,"process_spawned":false}),
            );
        }
        let reference = match graph {
            ReviewPlan::Fixed(_) => self.catalog.approve_handoff(
                completed,
                RESULT_ARTIFACT_NAME,
                text,
                BTreeSet::from([offer.reader.clone()]),
            ),
            ReviewPlan::Fanout(g) => self.catalog.approve_fanout_handoff(
                g,
                completed,
                RESULT_ARTIFACT_NAME,
                text,
                reviewer,
            ),
        }
        .map_err(|_| "handoff_approval_rejected")?;
        let reply = json!({"ok":true,"event":"handoff_approved","replayed":false,"reviewer_job_id":reviewer,
            "reader":offer.reader,"session_only":true,"reference":reference,"process_spawned":false});
        self.approved_handoffs.insert(reviewer, reference);
        Ok(reply)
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
        let (scope, role, instruction, depends, handoff_keys) =
            if let Some(graph) = &self.workspace.graph {
                let scope = graph
                    .task_scope(job_id, attempt)
                    .map_err(|_| "invalid_graph_task")?;
                let role = graph.role_for(job_id).map_err(|_| "invalid_graph_task")?;
                match role {
                    Role::Worker => {
                        let instruction = if scenario == Scenario::Success {
                            "fixture:artifact-success"
                        } else {
                            scenario.instruction()
                        };
                        (scope, role, instruction, vec![], vec![])
                    }
                    Role::Reviewer => {
                        if scenario != Scenario::Success {
                            return Err("invalid_reviewer_scenario");
                        }
                        let producer = graph
                            .predecessor(job_id)
                            .map_err(|_| "invalid_graph_task")?
                            .ok_or("invalid_graph_task")?;
                        let reference = self
                            .approved_handoffs
                            .get(&job_id)
                            .ok_or("handoff_unavailable")?;
                        let text = self.checked_handoff_text(producer)?;
                        if reference.key.job_id != producer
                            || reference.sha256 != sha256(text.as_bytes())
                        {
                            return Err("handoff_artifact_invalid");
                        }
                        (
                            scope,
                            role,
                            "fixture:review",
                            vec![producer],
                            vec![reference.key.clone()],
                        )
                    }
                    _ => return Err("invalid_graph_task"),
                }
            } else {
                if scenario == Scenario::ReviewFail {
                    return Err("invalid_scenario");
                }
                (
                    AttemptScope {
                        workspace_epoch: self.workspace.marker.workspace_id.clone(),
                        project_id: workspace::PROJECT.into(),
                        goal_id: workspace::GOAL.into(),
                        run_id: workspace::RUN.into(),
                        job_id,
                        member_id: format!("synthetic-worker-{job_id}"),
                        step: AgentStep::Work,
                        attempt,
                    },
                    Role::Worker,
                    scenario.instruction(),
                    vec![],
                    vec![],
                )
            };
        let order = self
            .catalog
            .review_work_order(WorkOrderDraft {
                scope: scope.clone(),
                role,
                title: format!("Synthetic work item {job_id}"),
                instruction: instruction.into(),
                acceptance: "Accept only the exact scoped synthetic event stream".into(),
                depends: depends.clone(),
                source_keys: vec![],
                handoff_keys,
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
                &self.workspace.marker.graph_sha256,
            ))
            .map_err(|_| "review_encoding_failed")?,
        );
        let reply = json!({"ok":true,"event":"review","approval_sha256":approval_sha256,
            "dispatch_id":dispatch_id,"job_id":job_id,"attempt":attempt,"scenario":scenario,"role":role,
            "member_id":scope.member_id,"depends":depends,"graph_sha256":self.workspace.marker.graph_sha256,
            "work_sha256":order.work_sha256(),"fixture_sha256":self.workspace.marker.fixture_sha256,
            "handoff":if role==Role::Reviewer{self.approved_handoffs.get(&job_id)}else{None},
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
        let pending = self.pending.as_ref().ok_or("fresh_review_required")?;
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
        // Request ledger capacity is independent of task/slot capacity.
        // Reject known identity-registration exhaustion before consuming the
        // approval, so the same reviewed intent can use an existing client.
        self.workspace
            .ledger
            .check_request_keys_available(&reserve_key, &activate_key)
            .map_err(|e| match e {
                LedgerError::Limit => "request_key_capacity",
                LedgerError::ConflictingRequest
                | LedgerError::ExpiredRequest
                | LedgerError::Invalid => "request_key_not_new",
                _ => "request_key_status_unavailable",
            })?;
        let dag_job = if self.workspace.graph.is_some() {
            Some(pending.scope.job_id)
        } else {
            None
        };
        let dag_role = match (&self.workspace.graph, dag_job) {
            (Some(graph), Some(job)) => {
                Some(graph.role_for(job).map_err(|_| "invalid_graph_task")?)
            }
            (None, None) => None,
            _ => return Err("invalid_graph_task"),
        };
        if dag_role == Some(Role::Reviewer) {
            let job = dag_job.ok_or("invalid_graph_task")?;
            let graph = self.workspace.graph.as_ref().ok_or("invalid_graph_task")?;
            let producer = graph
                .predecessor(job)
                .map_err(|_| "invalid_graph_task")?
                .ok_or("invalid_graph_task")?;
            let reference = self
                .approved_handoffs
                .get(&job)
                .ok_or("handoff_unavailable")?;
            let text = self.checked_handoff_text(producer)?;
            if reference.key.job_id != producer || reference.sha256 != sha256(text.as_bytes()) {
                return Err("handoff_artifact_invalid");
            }
        }
        let pending = self.pending.as_mut().ok_or("fresh_review_required")?;
        // A deterministic admission rejection must not consume the catalog
        // approval/watermark or bind a request with no durable receipt.
        self.workspace
            .ledger
            .check_reservation_available_at(&pending.scope, 1)
            .map_err(|e| match e {
                LedgerError::Authorization => "authorization_unavailable",
                LedgerError::Capacity
                | LedgerError::DuplicateAttempt
                | LedgerError::Limit
                | LedgerError::Dependency => "reservation_unavailable",
                _ => "reservation_status_unavailable",
            })?;
        let order = pending.order.take().ok_or("fresh_review_required")?;
        pending.bound = Some((client.to_owned(), reserve_seq, activate_seq));
        let dispatch_id = pending.dispatch_id.clone();
        let route = match (&self.workspace.graph, dag_job) {
            (Some(graph), Some(job)) => graph
                .descriptor_for(job)
                .map_err(|_| "invalid_graph_task")?
                .clone(),
            (None, None) => descriptor(),
            _ => return Err("invalid_graph_task"),
        };
        let spec = self
            .catalog
            .approve_launch(
                order,
                &pending.scope,
                (&route.id, &route.version, &route.profile),
                &dispatch_id,
            )
            .map_err(|_| "approval_rejected")?;
        if dag_job.is_some() {
            self.consumed_attempts
                .insert(pending.scope.job_id, pending.scope.attempt);
        }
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
        let mut finished = self
            .connector
            .run(worker, &AtomicBool::new(false))
            .settle(&mut self.workspace.ledger)
            .map_err(|_| "settlement_failed_check_status")?;
        let phase = finished.settlement.phase;
        let mut local_artifact = None;
        let mut artifact_error = None;
        let mut handoff_offer = None;
        let mut handoff_offers = Vec::new();
        let review_verdict = finished
            .review_verdict()
            .map(serde_json::to_value)
            .transpose()
            .map_err(|_| "review_verdict_encoding_failed")?;
        if phase
            == (Phase::Terminal {
                outcome: Terminal::Completed,
            })
        {
            let text = if dag_role == Some(Role::Reviewer) {
                review_verdict
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|_| "review_verdict_encoding_failed")?
            } else {
                finished.text().map(str::to_owned)
            };
            if let Some(text) = text {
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
                    // A DAG producer must have the real validated declaration
                    // *and* a genuine completion receipt matching terminal CAS.
                    let declared_ok = if dag_role == Some(Role::Worker) {
                        finished.declared_artifact().is_some_and(|a| {
                            a.name == RESULT_ARTIFACT_NAME
                                && a.bytes == text.len() as u64
                                && a.sha256 == sha256(text.as_bytes())
                        }) && finished
                            .settlement
                            .report
                            .as_ref()
                            .and_then(RunReport::completion)
                            .is_some_and(|receipt| {
                                receipt.identity() == run.identity()
                                    && receipt.event_sha256() == event_hash
                            })
                    } else {
                        true
                    };
                    if !declared_ok {
                        artifact_error = Some("verified_declaration_missing");
                    } else {
                        match artifact::publish(
                            &self.workspace.artifacts,
                            run.identity(),
                            event_hash,
                            &text,
                        ) {
                            Ok(r) => {
                                local_artifact = Some(r.clone());
                                if dag_role == Some(Role::Worker) {
                                    let report = finished
                                        .settlement
                                        .report
                                        .take()
                                        .ok_or("completed_report_missing")?;
                                    let receipt =
                                        report.completion().ok_or("completed_report_missing")?;
                                    let job = dag_job.ok_or("invalid_graph_task")?;
                                    let graph = self
                                        .workspace
                                        .graph
                                        .as_ref()
                                        .ok_or("invalid_graph_task")?;
                                    let mut offers = BTreeMap::new();
                                    for reviewer in
                                        graph.successors(job).map_err(|_| "invalid_graph_task")?
                                    {
                                        let scope = graph
                                            .task_scope(reviewer, 1)
                                            .map_err(|_| "invalid_graph_task")?;
                                        // Keep fixed v1 offer identity semantics; v2
                                        // binds the specific reader job and member.
                                        let bytes = match graph {
                                            ReviewPlan::Fixed(_) => serde_json::to_vec(&(
                                                "awb-synthetic-explicit-handoff-v1",
                                                &self.workspace.marker.graph_sha256,
                                                receipt.identity(),
                                                receipt.launch_sha256(),
                                                receipt.event_sha256(),
                                                RESULT_ARTIFACT_NAME,
                                                &r.relative_path,
                                                &r.sha256,
                                                r.bytes,
                                                &r.content_sha256,
                                                text.len(),
                                                scope.member_id.as_str(),
                                            )),
                                            ReviewPlan::Fanout(_) => serde_json::to_vec(&(
                                                "awb-synthetic-explicit-handoff-v2",
                                                &self.workspace.marker.graph_sha256,
                                                receipt.identity(),
                                                receipt.launch_sha256(),
                                                receipt.event_sha256(),
                                                RESULT_ARTIFACT_NAME,
                                                &r.relative_path,
                                                &r.sha256,
                                                r.bytes,
                                                &r.content_sha256,
                                                text.len(),
                                                reviewer,
                                                &scope.member_id,
                                            )),
                                        }
                                        .map_err(|_| "handoff_encoding_failed")?;
                                        offers.insert(
                                            reviewer,
                                            HandoffOffer {
                                                approval_sha256: sha256(&bytes),
                                                reader: scope.member_id,
                                            },
                                        );
                                    }
                                    let candidate = HandoffCandidate {
                                        report,
                                        artifact: r,
                                        offers,
                                        preview_text: text,
                                    };
                                    for reviewer in candidate.offers.keys() {
                                        let offer = candidate.offer(*reviewer, false)?;
                                        if matches!(graph, ReviewPlan::Fixed(_)) {
                                            handoff_offer = Some(offer.clone());
                                        }
                                        handoff_offers.push(offer);
                                    }
                                    // The newly completed producer cannot replace
                                    // another branch or revoke broadened readers.
                                    if self.handoffs.contains_key(&job) {
                                        return Err("completed_handoff_already_present");
                                    }
                                    self.handoffs.insert(job, candidate);
                                }
                            }
                            Err(_) => artifact_error = Some("artifact_publication_failed_no_retry"),
                        }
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
            "connector_error":finished.error().map(|e|format!("{e:?}")),"artifact":local_artifact,
            "artifact_error":artifact_error,"handoff_offer":handoff_offer,"handoff_offers":handoff_offers,"review_verdict":review_verdict}),
        )
    }
}
