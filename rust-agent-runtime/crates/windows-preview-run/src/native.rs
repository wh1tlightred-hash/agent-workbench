//! Opt-in one-shot. Never imported by Tauri, the product runtime, or a daemon.
use crate::Action;
use agent_workbench::host_lock::{HostLockError, HostOwnership};
use awb_agent_contract::{
    ArtifactKey, DispatchIdentity, FanoutGraphDraft, FanoutReviewGraph, ReviewCatalog, ReviewPlan,
    ReviewerNode, Role, UnknownReason, WorkOrderDraft, WorkerNode,
};
use awb_durable_agent_ledger::{
    Error as Le, Ledger, Limits, Phase, RequestKey, RouteGrant, StorageCheckpoint, Terminal,
};
use awb_synthetic_agent_cli::{
    ConnectorError, ConnectorSettlement, RESULT_ARTIFACT_NAME, multi_reviewer_descriptor,
    multi_worker_descriptor, windows_pair::settle_in_dedicated_pair,
};
use awb_windows_private_store::{
    PrivateBase, PrivateStoreError, PrivateWorkspace, StorageFile, WorkspaceMarker,
};
use serde_json::{Value, json};
use std::{
    error::Error,
    io::{self, Write},
    path::Path,
    sync::{Arc, atomic::AtomicBool},
};
type R<T> = Result<T, Box<dyn Error>>;
fn invalid(m: &'static str) -> io::Error {
    io::Error::other(m)
}
// These markers are emitted only at the predicate that proves them. Never
// print underlying IO / SQLite errors: a rejected path may be private.
#[derive(Debug)]
enum EvidenceTag {
    DigestMismatch(&'static str),
    CheckpointGuardRejected,
    Settlement(ConnectorError),
}
impl std::fmt::Display for EvidenceTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("synthetic QA evidence")
    }
}
impl Error for EvidenceTag {}
pub(crate) struct Ticket {
    base: String,
    workspace: String,
}
impl Ticket {
    // Checked, flushed STDERR only. If the caller can't receive these opaque
    // locators, do not cross the first state-mutating reservation boundary.
    fn announce(&self) -> R<()> {
        let record = json!({"version":1,"mode":"synthetic","action":"inspection_ticket",
            "base_id":self.base,"workspace_id":self.workspace});
        let mut stream = io::stderr().lock();
        writeln!(stream, "{record}")?;
        stream.flush()?;
        Ok(())
    }
}
// Identifies the operation that failed, never a guessed root cause or arbitrary
// exception. Only closed variants and static tokens reach the diagnostic wire.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Step {
    Pins,
    Identity,
    Graph,
    BundleHost,
    FixtureMetadata,
    FixtureHashRead,
    SupervisorMetadata,
    SupervisorHashRead,
    BaseCreate,
    WorkspaceCreate,
    InitialOwner,
    LedgerCreate,
    InitialCheckpoint,
    PublishMarker,
    VerifyMarker,
    SessionWorkspace,
    SessionOwner,
    SessionRecover,
    Catalog,
    Ticket,
    WorkerAdmission,
    WorkerReserve,
    WorkerActivate,
    WorkerBegin,
    WorkerSettlement,
    WorkerEvidence,
    ArtifactPublish,
    ArtifactRead,
    Handoff,
    ReviewerAdmission,
    ReviewerReserve,
    ReviewerActivate,
    ReviewerBegin,
    ReviewerSettlement,
    ReviewerEvidence,
    Status,
    FinalCheckpoint,
    InspectBase,
}
impl Step {
    fn role(job: u32, worker: Self, reviewer: Self) -> Self {
        if job == 1 { worker } else { reviewer }
    }
}
fn connector_fault(error: ConnectorError) -> &'static str {
    match error {
        ConnectorError::InvalidFixture => "connector_invalid_fixture",
        ConnectorError::WrongDescriptor => "connector_wrong_descriptor",
        ConnectorError::InvalidEnvelope => "connector_invalid_envelope",
        ConnectorError::Cancelled => "connector_cancelled",
        ConnectorError::TimedOut => "connector_timed_out",
        ConnectorError::Spawn => "connector_spawn",
        ConnectorError::Unsupported => "connector_unsupported",
        ConnectorError::Input => "connector_input",
        ConnectorError::Read => "connector_read",
        ConnectorError::OutputLimit => "connector_output_limit",
        ConnectorError::DiagnosticLimit => "connector_diagnostic_limit",
        ConnectorError::Protocol => "connector_protocol",
        ConnectorError::MalformedEventJson => "connector_malformed_event_json",
        ConnectorError::CleanupUnconfirmed => "connector_cleanup_unconfirmed",
    }
}
fn safe_fault(e: &(dyn Error + 'static)) -> &'static str {
    if let Some(tag) = e.downcast_ref::<EvidenceTag>() {
        match tag {
            EvidenceTag::CheckpointGuardRejected => "checkpoint_guard_rejected",
            EvidenceTag::DigestMismatch(_) => "digest_mismatch",
            EvidenceTag::Settlement(error) => connector_fault(*error),
        }
    } else if let Some(error) = e.downcast_ref::<ConnectorError>() {
        connector_fault(*error)
    } else if let Some(error) = e.downcast_ref::<PrivateStoreError>() {
        match error {
            PrivateStoreError::Unsupported => "store_unsupported",
            PrivateStoreError::InvalidId => "store_invalid_id",
            PrivateStoreError::UnsafePath => "store_unsafe_path",
            PrivateStoreError::UnsafeAcl => "store_unsafe_acl",
            PrivateStoreError::AlreadyExists => "store_exists",
            PrivateStoreError::Missing => "store_missing",
            PrivateStoreError::InvalidData => "store_invalid_data",
            PrivateStoreError::PinMismatch => "store_pin_mismatch",
            PrivateStoreError::Io(_) => "store_io",
            PrivateStoreError::PublicationUncertain => "store_publication_uncertain",
        }
    } else if let Some(error) = e.downcast_ref::<HostLockError>() {
        match error {
            HostLockError::Busy => "owner_busy",
            HostLockError::UnsafePath => "owner_unsafe_path",
            HostLockError::Io(_) => "owner_io",
        }
    } else if let Some(error) = e.downcast_ref::<Le>() {
        match error {
            Le::Storage => "ledger_storage",
            Le::StaleRevision => "ledger_stale_revision",
            Le::CorruptStore => "ledger_corrupt_store",
            Le::ForeignStore => "ledger_foreign_store",
            _ => "ledger_other",
        }
    } else if let Some(error) = e.downcast_ref::<io::Error>() {
        match error.kind() {
            io::ErrorKind::NotFound => "io_not_found",
            io::ErrorKind::PermissionDenied => "io_permission_denied",
            io::ErrorKind::Other => "checked_refusal",
            _ => "io_other",
        }
    } else {
        "checked_refusal"
    }
}
fn no_evidence(settlement: &ConnectorSettlement) -> Box<dyn Error> {
    match settlement.error() {
        Some(error) => Box::new(EvidenceTag::Settlement(error)),
        None => Box::new(invalid("no exact scoped evidence")),
    }
}
pub(crate) enum Failure {
    Preflight(Step, &'static str),
    Digest(&'static str),
    Inspect(Step, &'static str),
    Uncertain(Ticket, &'static str, Step, &'static str),
}
impl Failure {
    pub(crate) fn reply(self) -> (u8, Value) {
        match self {
            Self::Preflight(step, fault) => (
                3,
                json!({"version":1,"mode":"synthetic","action":"refused","stage":"pre_dispatch","reason":"preflight_refused","step":format!("{step:?}"),"fault":fault}),
            ),
            Self::Digest(member) => (
                4,
                json!({"version":1,"mode":"synthetic","action":"refused","stage":"preflight_digest","reason":"digest_mismatch","member":member}),
            ),
            Self::Inspect(step, fault) => (
                5,
                json!({"version":1,"mode":"synthetic","action":"inspect_failed","reason":"checked_inspection_unavailable","spawned_now":false,"step":format!("{step:?}"),"fault":fault}),
            ),
            Self::Uncertain(t, reason, step, fault) => (
                6,
                json!({"version":1,"mode":"synthetic","action":"uncertain","stage":"after_dispatch_attempt","reason":reason,"base_id":t.base,"workspace_id":t.workspace,"next":"inspect_only","step":format!("{step:?}"),"fault":fault}),
            ),
        }
    }
}
#[derive(Clone, Copy)]
enum CheckpointMode {
    Normal,
    #[cfg(feature = "checkpoint-refusal-fixture")]
    RefuseFinalGuard,
}
impl CheckpointMode {
    fn refuse_after(self) -> bool {
        match self {
            Self::Normal => false,
            #[cfg(feature = "checkpoint-refusal-fixture")]
            Self::RefuseFinalGuard => true,
        }
    }
}
fn exact_pin(s: Option<&'static str>) -> R<&'static str> {
    s.filter(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    })
    .ok_or_else(|| invalid("compile-time enrollment missing or invalid").into())
}
fn preflight_installation(fixture: &str, helper: &str, step: &mut Step) -> R<()> {
    *step = Step::BundleHost;
    use std::os::windows::fs::MetadataExt;
    let exe = std::env::current_exe()?.canonicalize()?;
    if exe.file_name().and_then(|n| n.to_str()) != Some("awb-win-preview-run.exe") {
        return Err(invalid("dedicated preview host required").into());
    }
    let root = exe.parent().ok_or_else(|| invalid("missing bundle"))?;
    for (name, expected, member, metadata_step, hash_step) in [
        (
            "awb-mock-agent.exe",
            fixture,
            "fixture",
            Step::FixtureMetadata,
            Step::FixtureHashRead,
        ),
        (
            "awb-win-synthetic-supervisor.exe",
            helper,
            "supervisor",
            Step::SupervisorMetadata,
            Step::SupervisorHashRead,
        ),
    ] {
        *step = metadata_step;
        let path = root.join(name);
        let m = std::fs::symlink_metadata(&path)?;
        if !m.is_file() || m.file_attributes() & 0x400 != 0 || path.canonicalize()? != path {
            return Err(invalid("unsafe enrolled member").into());
        }
        *step = hash_step;
        let digest = awb_synthetic_agent_cli::fixture_digest(&path)?;
        let actual: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        if actual != expected {
            return Err(EvidenceTag::DigestMismatch(member).into());
        }
    }
    Ok(())
}
fn id() -> R<String> {
    let mut a = [0; 16];
    getrandom::fill(&mut a).map_err(|_| invalid("random identity unavailable"))?;
    Ok(a.iter().map(|b| format!("{b:02x}")).collect())
}
fn graph(workspace: &str, pin: &str) -> R<FanoutReviewGraph> {
    Ok(FanoutReviewGraph::new(
        workspace,
        "pair-project",
        "pair-goal",
        "pair-run",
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
        multi_worker_descriptor(),
        multi_reviewer_descriptor(),
        pin,
    )?)
}
fn checked(
    w: &PrivateWorkspace,
    owner: &HostOwnership,
    existing: bool,
    phase: StorageCheckpoint<'_>,
    path: &Path,
) -> Result<(), Le> {
    if path != w.db_path() || owner.db_path() != path {
        return Err(Le::Storage);
    }
    match phase {
        StorageCheckpoint::BeforeOpen => w.verify_ledger_paths(existing),
        StorageCheckpoint::CreatedDatabase(file) | StorageCheckpoint::OpenedHeader(file) => w
            .verify_ledger_path_handle(StorageFile::Database, file)
            .and_then(|()| w.verify_ledger_paths(true)),
        StorageCheckpoint::BeforeInitialCommit
        | StorageCheckpoint::BeforeRecoveryCommit
        | StorageCheckpoint::AfterCommit
        | StorageCheckpoint::BeforeCheckpoint
        | StorageCheckpoint::AfterCheckpoint => w.verify_ledger_paths(true),
    }
    .map_err(|_| Le::Storage)
}
fn owner(w: &PrivateWorkspace, existing: bool) -> R<HostOwnership> {
    w.preflight_ledger_paths(existing)?;
    let owner = HostOwnership::acquire(w.db_path())?;
    if owner.db_path() != w.db_path() {
        return Err(invalid("different owned database").into());
    }
    w.verify_ledger_paths(existing)?;
    Ok(owner)
}
fn flush_close(
    mut l: Ledger,
    w: &PrivateWorkspace,
    o: &HostOwnership,
    mode: CheckpointMode,
) -> R<()> {
    let mut rejected = false;
    let result = l.checkpoint_checked(|s, p| {
        let after = matches!(s, StorageCheckpoint::AfterCheckpoint);
        checked(w, o, true, s, p)?;
        // The opt-in fixture rejects the actual post-SQLite checkpoint guard.
        // A different operational failure cannot produce this evidence tag.
        if after && mode.refuse_after() {
            rejected = true;
            return Err(Le::Storage);
        }
        Ok(())
    });
    if rejected && matches!(result, Err(Le::Storage)) {
        return Err(EvidenceTag::CheckpointGuardRejected.into());
    }
    result?;
    l.close()?;
    w.verify_ledger_paths(true)?;
    Ok(())
}
fn initialize(
    base: &PrivateBase,
    ws: &str,
    p: &ReviewPlan,
    m: &WorkspaceMarker,
    step: &mut Step,
) -> R<()> {
    *step = Step::WorkspaceCreate;
    let w = base.create_workspace(ws)?;
    *step = Step::InitialOwner;
    let o = owner(&w, false)?;
    *step = Step::LedgerCreate;
    let grants = vec![
        RouteGrant::synthetic(p.worker_descriptor(), 1)?,
        RouteGrant::synthetic(p.reviewer_descriptor(), 1)?,
    ];
    let l = Ledger::create_checked(
        o.db_path(),
        ws,
        Limits {
            per_project: 1,
            global: 1,
        },
        grants,
        Some(p.clone()),
        |s, path| checked(&w, &o, false, s, path),
    )?;
    *step = Step::InitialCheckpoint;
    flush_close(l, &w, &o, CheckpointMode::Normal)?;
    *step = Step::PublishMarker;
    w.publish_marker(m)?;
    *step = Step::VerifyMarker;
    w.verify_marker(m)?;
    Ok(())
}
struct Session {
    ledger: Ledger,
    owner: HostOwnership,
    w: PrivateWorkspace,
}
struct Stage<'a> {
    job: u32,
    instruction: &'a str,
    handoff: Option<ArtifactKey>,
    diagnostic: &'a mut Step,
}
impl Session {
    fn open(
        b: &PrivateBase,
        wid: &str,
        p: &ReviewPlan,
        m: &WorkspaceMarker,
        step: &mut Step,
    ) -> R<Self> {
        *step = Step::SessionWorkspace;
        let w = b.open_workspace_checked(wid, m)?;
        *step = Step::SessionOwner;
        let owner = owner(&w, true)?;
        *step = Step::SessionRecover;
        let ledger = Ledger::recover_checked(owner.db_path(), wid, Some(p), |s, path| {
            checked(&w, &owner, true, s, path)
        })?;
        Ok(Self { ledger, owner, w })
    }
    fn close(self, mode: CheckpointMode) -> R<()> {
        flush_close(self.ledger, &self.w, &self.owner, mode)
    }
    // The private guards cover EACH mutation, not only SQLite open. A
    // rejected post-CAS check is indeterminate: propagate failure and exit;
    // no permit/preview/result is delivered and no automatic retry occurs.
    fn guarded<T>(&mut self, f: impl FnOnce(&mut Ledger) -> Result<T, Le>) -> R<T> {
        self.w.verify_ledger_paths(true)?;
        let out = f(&mut self.ledger)?;
        self.w.verify_ledger_paths(true)?;
        Ok(out)
    }
    fn dispatch(
        &mut self,
        c: &mut ReviewCatalog,
        g: &FanoutReviewGraph,
        client: &str,
        stage: Stage<'_>,
        before_attempt: impl FnOnce(),
    ) -> R<(DispatchIdentity, ConnectorSettlement)> {
        let Stage {
            job,
            instruction,
            handoff,
            diagnostic,
        } = stage;
        *diagnostic = Step::role(job, Step::WorkerAdmission, Step::ReviewerAdmission);
        let scope = g.task_scope(job, 1)?;
        let role = if job == 1 {
            Role::Worker
        } else {
            Role::Reviewer
        };
        let route = if job == 1 {
            multi_worker_descriptor()
        } else {
            multi_reviewer_descriptor()
        };
        let order = c.review_work_order(WorkOrderDraft {
            scope: scope.clone(),
            role,
            title: format!("Fixed synthetic {role:?}"),
            instruction: instruction.into(),
            acceptance: "Fixed public fixture output only".into(),
            depends: if handoff.is_some() { vec![1] } else { vec![] },
            source_keys: vec![],
            handoff_keys: handoff.into_iter().collect(),
        })?;
        let spec = c.approve_launch(
            order,
            &scope,
            (&route.id, &route.version, &route.profile),
            &id()?,
        )?;
        let seq = u64::from(job) * 2 - 1;
        let reserve_key = RequestKey::new(client, seq)?;
        *diagnostic = Step::role(job, Step::WorkerReserve, Step::ReviewerReserve);
        let mut prepared = self
            .guarded(|l| {
                // The diagnostic flush happened before the private pre-check;
                // classify uncertainty only as the first mutation is attempted.
                before_attempt();
                l.reserve(reserve_key, spec, 1)
            })?
            .prepared
            .ok_or_else(|| invalid("no new reservation"))?;
        *diagnostic = Step::role(job, Step::WorkerActivate, Step::ReviewerActivate);
        let permit = self
            .guarded(|l| l.activate(RequestKey::new(client, seq + 1)?, &mut prepared, c))?
            .permit
            .ok_or_else(|| invalid("no new activation"))?;
        *diagnostic = Step::role(job, Step::WorkerBegin, Step::ReviewerBegin);
        let worker = self.guarded(|l| l.begin_synthetic(permit, c))?;
        let identity = worker.identity().clone();
        *diagnostic = Step::role(job, Step::WorkerSettlement, Step::ReviewerSettlement);
        Ok((
            identity,
            settle_in_dedicated_pair(
                &mut self.ledger,
                &self.w,
                worker,
                Arc::new(AtomicBool::new(false)),
            )?,
        ))
    }
    fn view(&self) -> R<Value> {
        self.w.verify_ledger_paths(true)?;
        let v = self.ledger.status()?;
        Ok(
            json!({"dispatch_count":v.dispatch_commits,"active_slots":v.active_slots,"runs":v.runs.iter().map(|r|json!({"job_id":r.identity().job_id,"dispatch_id":r.identity().dispatch_id,"phase":r.phase(),"event_sha256":r.event_sha256(),"predecessor":r.predecessor().map(|a|&a.producer_dispatch_id)})).collect::<Vec<_>>() }),
        )
    }
}
pub(crate) fn run(action: Action) -> Result<Value, Failure> {
    let inspect = matches!(action, Action::Inspect(..));
    let mut ticket = None;
    let mut step = Step::Pins;
    run_inner(action, &mut ticket, &mut step).map_err(|err| {
        let fault = safe_fault(err.as_ref());
        let tag = err.downcast_ref::<EvidenceTag>();
        if let Some(t) = ticket {
            Failure::Uncertain(
                t,
                if matches!(tag, Some(EvidenceTag::CheckpointGuardRejected)) {
                    "final_checkpoint_guard_rejected"
                } else {
                    "inspect_required"
                },
                step,
                fault,
            )
        } else if inspect {
            Failure::Inspect(step, fault)
        } else if let Some(EvidenceTag::DigestMismatch(member)) = tag {
            Failure::Digest(member)
        } else {
            Failure::Preflight(step, fault)
        }
    })
}
fn run_inner(action: Action, attempted: &mut Option<Ticket>, step: &mut Step) -> R<Value> {
    // No flags, environment variables or UI parameters can supply pins. An
    // unavailable build refuses before making a private directory.
    let fixture = exact_pin(option_env!("AWB_FIXED_MOCK_AGENT_SHA256"))?;
    let helper = exact_pin(option_env!("AWB_FIXED_WIN_SUPERVISOR_SHA256"))?;
    *step = Step::Identity;
    let (bid, wid) = match &action {
        Action::Inspect(b, w) => (b.clone(), w.clone()),
        _ => (id()?, id()?),
    };
    *step = Step::Graph;
    let g = graph(&wid, fixture)?;
    let p = ReviewPlan::Fanout(g.clone());
    let m = WorkspaceMarker::new(p.clone(), Some(helper))?;
    if matches!(action, Action::Inspect(..)) {
        // Recovery increments ownership epoch but constructs no catalog,
        // envelope, worker or executable. Stored receipts never authorize a run.
        *step = Step::InspectBase;
        let b = PrivateBase::open_qa(&bid)?;
        let s = Session::open(&b, &wid, &p, &m, step)?;
        *step = Step::Status;
        let view = s.view()?;
        *step = Step::FinalCheckpoint;
        s.close(CheckpointMode::Normal)?;
        return Ok(
            json!({"version":1,"mode":"synthetic","action":"inspect","base_id":bid,"workspace_id":wid,"spawned_now":false,"view":view}),
        );
    }
    preflight_installation(fixture, helper, step)?;
    *step = Step::BaseCreate;
    let b = PrivateBase::create_new_qa(&bid)?;
    initialize(&b, &wid, &p, &m, step)?;
    let mut s = Session::open(&b, &wid, &p, &m, step)?;
    *step = Step::Catalog;
    let mut c = ReviewCatalog::new(g.workspace_epoch(), g.project_id(), g.goal_id())?;
    c.register_connector(multi_worker_descriptor())?;
    c.register_connector(multi_reviewer_descriptor())?;
    c.register_fanout_graph(&g)?;
    let cl = id()?;
    let instruction = match action {
        Action::Pair => "fixture:artifact-success",
        #[cfg(feature = "checkpoint-refusal-fixture")]
        Action::CheckpointRefusal => "fixture:artifact-success",
        Action::RejectedPair => "fixture:artifact-review-fail",
        Action::Malformed => "fixture:malformed",
        Action::Inspect(..) => unreachable!(),
    };
    let ticket = Ticket {
        base: bid.clone(),
        workspace: wid.clone(),
    };
    *step = Step::Ticket;
    ticket.announce()?;
    let (worker_id, worker) = s.dispatch(
        &mut c,
        &g,
        &cl,
        Stage {
            job: 1,
            instruction,
            handoff: None,
            diagnostic: step,
        },
        || *attempted = Some(ticket),
    )?;
    *step = Step::WorkerEvidence;
    let completed = Phase::Terminal {
        outcome: Terminal::Completed,
    };
    if matches!(action, Action::Malformed) {
        // Reject timeout/cancel, transport or receipt rejection, missing/failed
        // root exit and a merely unknown row. This exact error is assigned
        // only when the connector's event JSON parser rejects actual stdout.
        let expected = Phase::Unknown {
            reason: UnknownReason::ProtocolViolation,
        };
        let status = s.ledger.status()?;
        if !worker.process_spawned()
            || !worker.root_exit_observed()
            || worker.cleanup_group_signal().is_some()
            || worker.error() != Some(ConnectorError::MalformedEventJson)
            || worker.settlement.phase != expected
            || worker.settlement.report.is_some()
            || worker.text().is_some()
            || worker.declared_artifact().is_some()
            || worker.review_verdict().is_some()
            || status.active_slots != 1
            || status.dispatch_commits != 1
            || !matches!(status.runs, [r] if r.identity() == &worker_id
                && r.phase() == expected && r.event_sha256().is_none() && r.predecessor().is_none())
        {
            return Err(no_evidence(&worker));
        }
        *step = Step::Status;
        let v = s.view()?;
        *step = Step::FinalCheckpoint;
        s.close(CheckpointMode::Normal)?;
        return Ok(
            json!({"version":1,"mode":"synthetic","action":"malformed","parser_rejection":"malformed_event_json","worker_dispatch_id":worker_id.dispatch_id,"worker_root_exit_observed":true,"base_id":bid,"workspace_id":wid,"worker_spawn_observed":true,"reviewer_spawn_observed":false,"view":v}),
        );
    }
    let receipt = worker
        .settlement
        .report
        .as_ref()
        .and_then(|r| r.completion())
        .ok_or_else(|| no_evidence(&worker))?;
    let text = worker.text().ok_or_else(|| no_evidence(&worker))?;
    let durable = s.ledger.status()?.runs.iter().any(|r| {
        r.identity() == receipt.identity()
            && r.phase() == completed
            && r.event_sha256() == Some(receipt.event_sha256())
    });
    if !durable
        || receipt.identity() != &worker_id
        || !worker.root_exit_observed()
        || worker.cleanup_group_signal().is_some()
        || worker.settlement.phase != completed
        || !worker.process_spawned()
        || worker.declared_artifact().is_none()
    {
        return Err(no_evidence(&worker));
    }
    *step = Step::ArtifactPublish;
    let published = s.w.publish_artifact(receipt, text)?;
    *step = Step::ArtifactRead;
    let verified = s.w.read_artifact(&published, receipt)?;
    // --run-synthetic-pair authorizes exactly these two fixed public stages,
    // not production/human handoff. The capability is live, never recreated.
    *step = Step::Handoff;
    let approved = c.approve_fanout_handoff(&g, receipt, RESULT_ARTIFACT_NAME, verified, 2)?;
    let (reviewer_id, reviewer) = s.dispatch(
        &mut c,
        &g,
        &cl,
        Stage {
            job: 2,
            instruction: "fixture:review",
            handoff: Some(approved.key.clone()),
            diagnostic: step,
        },
        || (),
    )?;
    *step = Step::ReviewerEvidence;
    let verdict = reviewer
        .review_verdict()
        .ok_or_else(|| no_evidence(&reviewer))?;
    if reviewer.settlement.phase != completed
        || !reviewer.process_spawned()
        || !reviewer.root_exit_observed()
        || reviewer.cleanup_group_signal().is_some()
        || verdict.producer != *receipt.identity()
        || verdict.reviewed_sha256 != published.content_sha256()
    {
        return Err(no_evidence(&reviewer));
    }
    *step = Step::Status;
    let v = s.view()?;
    *step = Step::FinalCheckpoint;
    let checkpoint = CheckpointMode::Normal;
    #[cfg(feature = "checkpoint-refusal-fixture")]
    let checkpoint = if matches!(action, Action::CheckpointRefusal) {
        CheckpointMode::RefuseFinalGuard
    } else {
        checkpoint
    };
    s.close(checkpoint)?;
    Ok(
        json!({"version":1,"mode":"synthetic","action":"pair","base_id":bid,"workspace_id":wid,"worker_spawn_observed":true,"reviewer_spawn_observed":true,
      "worker_root_exit_observed":true,"reviewer_root_exit_observed":true,"worker_dispatch_id":worker_id.dispatch_id,"reviewer_dispatch_id":reviewer_id.dispatch_id,"worker_output":text,"worker_artifact_sha256":published.content_sha256(),"review_verdict":verdict,"view":v}),
    )
}
