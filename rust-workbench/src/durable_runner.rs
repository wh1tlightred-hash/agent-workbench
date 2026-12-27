//! Transactional, local hosting of one fake-executor Execution.
//!
//! A dedicated Store (one typed snapshot per project/goal) is supplied by
//! the caller; this module does not discover/open default workspaces and does
//! not call providers. Create initializes an empty Store only. Reopening an
//! existing runner first validates the expected scope and commits a fresh
//! recovery command, before any caller can access executable state. Normal
//! commits reserve space for repeated recoveries and minimal terminal
//! commands on every accepted live lease. A legacy full snapshot can
//! store a shorter lossless "apply one Recover to this base" marker. Every
//! re-open, including a marker re-open, fences older writers with a new CAS.
//! No executable base is ever returned to a caller.
//!
//! New command receipts are returned only AFTER the Store's revision CAS and
//! durable transaction succeed. Failed or uncertain commits never return
//! claims. An old writer is fenced upon detecting a stale/uncertain write.
//! Exact replays are acknowledged only while their bound revision is current.
//!
//! This is a local transition durability boundary, NOT exactly-once external
//! execution. A real host still needs exclusive dispatch ownership (or
//! fencing at the dispatch point), actual cancellation/waiting for providers,
//! project-wide resource accounting, and authorization before external effects.
//! In particular, a receipt already committed elsewhere cannot be recalled
//! by a subsequent recovery. No real providers or secrets belong here.

use crate::{
    execution::{
        Command, Disposition, Execution, ExecutionError, MAX_COMMANDS, MAX_EVENTS, Request,
        RunStatus, Scope, Transition,
    },
    scheduler::MAX_PARALLELISM,
    store::{MAX_SNAPSHOT_BYTES, Revision, Store, StoreError},
};
use serde::{Deserialize, Serialize};
use std::{error::Error, fmt, io};

// <=64 retained recover command records of <=64 bytes each, <=256 recover
// event records of <=96 bytes (including max 20-digit ID and separators);
// each running task is stopped only once, adding <=128 bytes/job including
// its fixed UTF-8 interruption reason and <=10-digit ID to the first event.
// Old history only rotates out. Scalar lastCommandId growth <=20 bytes;
// the paused flag cannot grow. The padded real wire bounds are tested.
const RECOVERY_HEADROOM: usize = MAX_COMMANDS * 64 + MAX_EVENTS * 96 + MAX_PARALLELISM * 128 + 32;
const RECOVERY_SAFE_LIMIT: usize = MAX_SNAPSHOT_BYTES - RECOVERY_HEADROOM;
// A minimal "ok"/"stopped"/"failed" record contains bounded scope IDs
// (two 256-byte strings), IDs/attempt, a short duplicated result, event
// and delimiters. 2 KiB per occupied slot is a conservative bound.
// Large results may fail, but a small completion/stop must fit.
const TERMINAL_PER_LEASE: usize = 2_048;
const PAUSE_HEADROOM: usize = 256;
// Preserve one explicit recovery continuation for a newly admitted ordinary
// wave: Recover (including <=8 short stopped reasons), Retry for each of the
// stopped leases, Resume, and one ClaimReady. Recovery's full long-run log
// allowance and the per-lease terminal allowance remain independently held.
// Continuation is bounded; a second interruption at the extended cap may
// require migration rather than unlimited automatic fresh admission.
const CONTINUATION_HEADROOM: usize = MAX_PARALLELISM * 1024 + 2048;
const RECOVERY_CONTINUATION_LIMIT: usize =
    RECOVERY_SAFE_LIMIT - MAX_PARALLELISM * TERMINAL_PER_LEASE - PAUSE_HEADROOM;
const NORMAL_SNAPSHOT_LIMIT: usize = RECOVERY_CONTINUATION_LIMIT - CONTINUATION_HEADROOM;

struct SizeBudget {
    remaining: usize,
    exceeded: bool,
}
impl io::Write for SizeBudget {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > self.remaining {
            self.exceeded = true;
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.remaining -= buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SnapshotFormat {
    DurableExecutionV1,
    #[serde(rename = "r1")]
    RecoveredBaseV1,
}

#[derive(Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RunnerSnapshot {
    format: SnapshotFormat,
    execution: Execution,
}

impl RunnerSnapshot {
    fn new(execution: Execution) -> Self {
        Self {
            format: SnapshotFormat::DurableExecutionV1,
            execution,
        }
    }
    fn check_normal_budget(&self) -> Result<()> {
        self.check_budget(NORMAL_SNAPSHOT_LIMIT)
    }
    fn check_terminal_budget(&self) -> Result<()> {
        // Do not let a large completion or a queued stop consume the reserve
        // for the remaining active attempts; pause itself is protection.
        let reserved = self.execution.running_count() * TERMINAL_PER_LEASE
            + if self.execution.paused() {
                0
            } else {
                PAUSE_HEADROOM
            };
        self.check_budget(RECOVERY_SAFE_LIMIT - reserved)
    }
    fn check_budget(&self, limit: usize) -> Result<()> {
        self.execution.next_command_id()?;
        let mut budget = SizeBudget {
            remaining: limit,
            exceeded: false,
        };
        let encoded = serde_json::to_writer(&mut budget, self);
        if budget.exceeded {
            return Err(StoreError::SnapshotTooLarge.into());
        }
        encoded.map_err(StoreError::Json)?;
        Ok(())
    }
    /// Pure projection of the deterministic Recover command; callers never
    /// receive the live base of a durably recovered marker.
    fn recovered_execution(&self) -> Result<Execution> {
        let req = Request {
            scope: self.execution.scope().clone(),
            id: self.execution.next_command_id()?,
            command: Command::Recover,
        };
        let Transition::Applied { next, receipt } = self.execution.stage(req)? else {
            return Err(RunnerError::InvalidInitialState);
        };
        if !receipt.claims.is_empty() {
            return Err(RunnerError::InvalidInitialState);
        }
        Ok(*next)
    }
}

#[derive(Debug)]
pub enum RunnerError {
    Store(StoreError),
    Execution(ExecutionError),
    AlreadyExists,
    NotFound,
    WrongScope,
    InvalidInitialState,
    Fenced,
    RecoveryReserved,
    MigrationRequired,
}

impl From<StoreError> for RunnerError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<ExecutionError> for RunnerError {
    fn from(error: ExecutionError) -> Self {
        Self::Execution(error)
    }
}

impl fmt::Display for RunnerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // Keep local database/serde details out of user-facing errors.
            Self::Store(StoreError::StaleSnapshot) => {
                f.write_str("执行快照已由另一实例更新，请重新打开并恢复。")
            }
            Self::Store(StoreError::SnapshotTooLarge) => {
                f.write_str("执行快照超出本地存储大小限制，指令未保存。")
            }
            Self::Store(_) => f.write_str("无法读取或保存本地执行快照。"),
            Self::Execution(error) => error.fmt(f),
            Self::AlreadyExists => f.write_str("该存储中已有执行快照，不能覆盖。"),
            Self::NotFound => f.write_str("此存储中没有执行快照。"),
            Self::WrongScope => f.write_str("快照不属于预期的项目和目标。"),
            Self::InvalidInitialState => {
                f.write_str("新执行器必须由未开始且没有历史指令的目标初始化。")
            }
            Self::Fenced => f.write_str("该执行器的写入权已失效，必须重新打开并恢复。"),
            Self::RecoveryReserved => f.write_str("恢复仅由执行器启动流程提交。"),
            Self::MigrationRequired => f.write_str("已安全恢复历史，但快照没有继续执行所需空间或指令编号；当前仅供核对，需迁移至容量充足的独立存储。"),
        }
    }
}

impl Error for RunnerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Store(error) => Some(error),
            Self::Execution(error) => Some(error),
            _ => None,
        }
    }
}

type Result<T> = std::result::Result<T, RunnerError>;

/// Owns the Store and the last successfully committed execution. None of the
/// public APIs exposes mutable Store/Execution access. One runner instance
/// serializes all commands via `&mut self`; separate Stores are protected by
/// the persisted revision compare-and-swap on every accepted new command.
pub struct DurableRunner {
    store: Store,
    snapshot: RunnerSnapshot,
    revision: Revision,
    fenced: bool,
    migration_required: bool,
    continuation_available: bool,
}

impl DurableRunner {
    /// Create a brand-new local execution only when the dedicated Store has
    /// no snapshot. Existing Workspace, unknown-version, or malformed data
    /// fails decoding without being overwritten. CAS also protects creation
    /// racing another Store instance.
    pub fn create(mut store: Store, initial: Execution) -> Result<Self> {
        initial.validate()?;
        if initial.status() != RunStatus::NotStarted || initial.last_command_id() != 0 {
            return Err(RunnerError::InvalidInitialState);
        }
        let current = store.load_versioned::<RunnerSnapshot>()?;
        if current.value.is_some() {
            return Err(RunnerError::AlreadyExists);
        }
        let snapshot = RunnerSnapshot::new(initial);
        snapshot.check_normal_budget()?;
        let revision = store.save_at(current.revision, &snapshot)?;
        Ok(Self {
            store,
            snapshot,
            revision,
            fenced: false,
            migration_required: false,
            continuation_available: false,
        })
    }

    /// Reopen the expected scoped execution and durably stop in-flight jobs.
    /// Never returns a usable runner unless recovery has committed. It does
    /// not resume, retry or claim any task, even when the old state was active.
    /// Another competing writer may cause this step to fail with StaleSnapshot;
    /// there is no hidden retry or automatic takeover.
    pub fn recover(mut store: Store, expected_scope: &Scope) -> Result<Self> {
        let current = store.load_versioned::<RunnerSnapshot>()?;
        let mut previous = current.value.ok_or(RunnerError::NotFound)?;
        if previous.execution.scope() != expected_scope {
            return Err(RunnerError::WrongScope);
        }
        let snapshot = RunnerSnapshot::new(previous.recovered_execution()?);
        let revision = match previous.format {
            SnapshotFormat::DurableExecutionV1 => {
                match store.save_at(current.revision, &snapshot) {
                    Ok(revision) => revision,
                    // Pre-reservation V1 stores may already be full. The shorter
                    // tag preserves every original input and historical record;
                    // the lossless projection is the logical persisted recovery.
                    // Oversize failed before BEGIN, so CAS still fences rivals.
                    Err(StoreError::SnapshotTooLarge) => {
                        previous.format = SnapshotFormat::RecoveredBaseV1;
                        store.save_at(current.revision, &previous)?
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            // Do not duplicate the original recovery or release the base's
            // lease. Saving the identical marker acquires a new CAS token.
            SnapshotFormat::RecoveredBaseV1 => store.save_at(current.revision, &previous)?,
        };
        // Preserve inspectable legacy recovery, without advertising a runner
        // with no progress reserve (or exhausted sequence) as editable.
        let migration_required = match snapshot.check_budget(RECOVERY_CONTINUATION_LIMIT) {
            Ok(()) => false,
            Err(
                RunnerError::Store(StoreError::SnapshotTooLarge)
                | RunnerError::Execution(ExecutionError::CommandIdExhausted),
            ) => true,
            Err(error) => return Err(error),
        };
        Ok(Self {
            store,
            snapshot,
            revision,
            fenced: false,
            migration_required,
            continuation_available: !migration_required,
        })
    }

    /// Last successfully committed local state. If fenced, this is only a
    /// historical snapshot; callers must obtain a fresh recovered instance
    /// to see authoritative current state and accept further work.
    pub fn execution(&self) -> &Execution {
        &self.snapshot.execution
    }
    /// Inspectable and replayable, but no new commands without migration.
    pub fn migration_required(&self) -> bool {
        self.migration_required
    }
    pub fn is_fenced(&self) -> bool {
        self.fenced
    }

    pub fn next_command_id(&self) -> Result<u64> {
        if self.fenced {
            return Err(RunnerError::Fenced);
        }
        Ok(self.snapshot.execution.next_command_id()?)
    }

    /// Apply a scoped fake-executor command, never dispatching anything here.
    /// Returning Applied means the receipt's state and command/event ID were
    /// durably committed, and ONLY this new receipt contains claim leases.
    /// Returning Replay acknowledges only the exact retained current
    /// revision and never returns repeated claims or writes. Rejecting a
    /// command leaves the last committed state unchanged.
    ///
    /// Recovery is reserved for the startup boundary. Do not use this API
    /// without additional host authorization/concurrency checks for real work.
    pub fn apply(&mut self, request: Request) -> Result<Disposition> {
        if self.fenced {
            return Err(RunnerError::Fenced);
        }
        if matches!(&request.command, Command::Recover) {
            return Err(RunnerError::RecoveryReserved);
        }
        let protective = matches!(
            &request.command,
            Command::Pause | Command::Stop { .. } | Command::Complete { .. }
        );
        match self.snapshot.execution.stage(request)? {
            Transition::Replay { command_id } => {
                if let Err(error) = self.store.check_current_at(self.revision) {
                    self.fenced = true;
                    return Err(RunnerError::Store(error));
                }
                Ok(Disposition::Replay { command_id })
            }
            Transition::Applied { next, receipt } => {
                if self.migration_required {
                    self.store
                        .check_current_at(self.revision)
                        .map_err(|error| {
                            self.fenced = true;
                            RunnerError::Store(error)
                        })?;
                    return Err(RunnerError::MigrationRequired);
                }
                let candidate = RunnerSnapshot::new(*next);
                if protective {
                    candidate.check_terminal_budget()?;
                } else if self.continuation_available {
                    candidate.check_budget(RECOVERY_CONTINUATION_LIMIT)?;
                } else {
                    candidate.check_normal_budget()?;
                }
                match self.store.save_at(self.revision, &candidate) {
                    Ok(revision) => {
                        if !receipt.claims.is_empty() {
                            // The reopened attempt's one continuation wave is
                            // now committed. Other ordinary growth uses the
                            // fresh cap; minimum completion/stop remains
                            // independently protected for these new leases.
                            self.continuation_available = false;
                        }
                        self.snapshot = candidate;
                        self.revision = revision;
                        Ok(Disposition::Applied(receipt))
                    }
                    Err(error) => {
                        // Store's bounded serialization/encoding failures
                        // occur before BEGIN IMMEDIATE; the current state is
                        // still safely usable. For stale revision, SQL/IO or
                        // other failures, don't assume the durable outcome:
                        // fence this instance and require recovery.
                        if !matches!(&error, StoreError::SnapshotTooLarge | StoreError::Json(_)) {
                            self.fenced = true;
                        }
                        Err(RunnerError::Store(error))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        execution::{Completion, EventKind, Receipt, ScopedLease},
        scheduler::{Job, Lease, MAX_OUTPUT_UNITS, Phase, ScheduleError, Step},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicUsize, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    static TEMP_ID: AtomicUsize = AtomicUsize::new(0);

    /// Only creates/removes this test's new uniquely named directory.
    struct TempDb(PathBuf);
    impl TempDb {
        fn new() -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let count = TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "aw-rust-fake-runner-{}-{nanos}-{count}",
                std::process::id()
            ));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> PathBuf {
            self.0.join("fake-execution.sqlite")
        }
        fn open(&self) -> Store {
            Store::open(self.path()).unwrap()
        }
    }
    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scope() -> Scope {
        Scope {
            project_id: "synthetic-project".into(),
            goal_id: "synthetic-goal".into(),
        }
    }
    fn execution() -> Execution {
        Execution::new(
            scope(),
            vec![
                Job::new(1, Step::Work, vec![]),
                Job::new(2, Step::Work, vec![]),
                Job::new(3, Step::Review, vec![1, 2]),
                Job::new(4, Step::Summary, vec![3]),
            ],
            2,
        )
        .unwrap()
    }
    fn request(id: u64, command: Command) -> Request {
        Request {
            scope: scope(),
            id,
            command,
        }
    }
    fn command(runner: &mut DurableRunner, command: Command) -> Receipt {
        let id = runner.next_command_id().unwrap();
        let Disposition::Applied(receipt) = runner.apply(request(id, command)).unwrap() else {
            panic!("expected newly committed command")
        };
        receipt
    }
    fn claim(runner: &mut DurableRunner, slots: usize) -> Vec<ScopedLease> {
        command(
            runner,
            Command::ClaimReady {
                available_slots: slots,
            },
        )
        .claims
    }
    fn success(lease: ScopedLease) -> Command {
        Command::Complete {
            lease,
            completion: Completion::Success {
                output: "synthetic execution result".into(),
            },
        }
    }
    fn disk_state(path: impl AsRef<Path>) -> Execution {
        let disk = Store::open(path)
            .unwrap()
            .load_versioned::<RunnerSnapshot>()
            .unwrap()
            .value
            .unwrap();
        match disk.format {
            SnapshotFormat::DurableExecutionV1 => disk.execution,
            SnapshotFormat::RecoveredBaseV1 => disk.recovered_execution().unwrap(),
        }
    }

    #[test]
    fn commit_before_receipt_and_explicit_dependency_progress() {
        let db = TempDb::new();
        let mut runner = DurableRunner::create(db.open(), execution()).unwrap();
        assert_eq!(disk_state(db.path()), *runner.execution());
        assert_eq!(runner.execution().status(), RunStatus::NotStarted);
        let start = command(&mut runner, Command::Start);
        assert!(start.claims.is_empty());
        assert_eq!(disk_state(db.path()), *runner.execution());
        let leases = claim(&mut runner, 2);
        assert_eq!(
            leases.iter().map(|l| l.lease.id).collect::<Vec<_>>(),
            vec![1, 2]
        );
        let committed = disk_state(db.path());
        assert_eq!(committed, *runner.execution());
        assert_eq!(committed.running_count(), 2);
        assert_eq!(
            committed.events().back().unwrap().kind,
            EventKind::Claimed {
                leases: vec![leases[0].lease, leases[1].lease]
            }
        );
        command(&mut runner, success(leases[1].clone()));
        assert!(claim(&mut runner, 2).is_empty()); // review still waits on 1
        command(&mut runner, success(leases[0].clone()));
        let review = claim(&mut runner, 2);
        assert_eq!(review[0].lease.id, 3);
        command(&mut runner, success(review[0].clone()));
        let summary = claim(&mut runner, 2);
        assert_eq!(summary[0].lease.id, 4);
        command(&mut runner, success(summary[0].clone()));
        assert_eq!(disk_state(db.path()).status(), RunStatus::Finished);
    }

    #[test]
    fn repeats_do_not_save_or_reemit_claims_and_conflicting_payload_is_rejected() {
        let db = TempDb::new();
        let mut runner = DurableRunner::create(db.open(), execution()).unwrap();
        command(&mut runner, Command::Start);
        let leases = claim(&mut runner, 1);
        assert_eq!(leases.len(), 1);
        let before = disk_state(db.path());
        // Direct observer holds the current CAS revision. If a replay performs
        // a redundant write, this observer's identical test write would fail.
        let mut observer = db.open();
        let observed = observer.load_versioned::<RunnerSnapshot>().unwrap();
        let revision = runner.revision;
        assert_eq!(
            runner
                .apply(request(2, Command::ClaimReady { available_slots: 1 }))
                .unwrap(),
            Disposition::Replay { command_id: 2 }
        );
        assert!(matches!(
            runner.apply(request(2, Command::ClaimReady { available_slots: 2 })),
            Err(RunnerError::Execution(ExecutionError::ConflictingCommand(
                2
            )))
        ));
        assert_eq!(disk_state(db.path()), before);
        assert_eq!(runner.revision, revision);
        observer
            .save_at(observed.revision, observed.value.as_ref().unwrap())
            .unwrap();
        // The observer's test-only write made the old runner stale. It must
        // return no fresh receipt and stay at the old committed state.
        assert!(matches!(
            runner.apply(request(3, Command::ClaimReady { available_slots: 1 })),
            Err(RunnerError::Store(StoreError::StaleSnapshot))
        ));
        assert!(runner.is_fenced());
        assert_eq!(runner.execution(), &before);
        assert!(matches!(runner.next_command_id(), Err(RunnerError::Fenced)));
        assert!(matches!(
            runner.apply(request(2, Command::ClaimReady { available_slots: 1 })),
            Err(RunnerError::Fenced)
        ));
    }

    #[test]
    fn restart_commits_recovery_before_returning_and_requires_explicit_retry_resume() {
        let db = TempDb::new();
        let mut runner = DurableRunner::create(db.open(), execution()).unwrap();
        command(&mut runner, Command::Start);
        let lease = claim(&mut runner, 1)[0].clone();
        drop(runner);
        let mut recovered = DurableRunner::recover(db.open(), &scope()).unwrap();
        let committed = disk_state(db.path());
        assert_eq!(recovered.execution(), &committed);
        assert_eq!(committed.last_command_id(), 3);
        assert_eq!(committed.status(), RunStatus::Paused);
        assert_eq!(committed.jobs()[0].state, Phase::Stopped);
        assert_eq!(committed.jobs()[1].state, Phase::Queued);
        assert_eq!(committed.running_count(), 0);
        assert_eq!(
            committed.events().back().unwrap().kind,
            EventKind::Recovered {
                stopped: vec![1],
                paused: true
            }
        );
        assert_eq!(
            recovered
                .apply(request(2, Command::ClaimReady { available_slots: 1 }))
                .unwrap(),
            Disposition::Replay { command_id: 2 }
        );
        assert!(matches!(
            recovered.apply(request(4, Command::ClaimReady { available_slots: 2 })),
            Err(RunnerError::Execution(ExecutionError::InvalidTransition(
                "claim_ready"
            )))
        ));
        assert!(matches!(
            recovered.apply(request(4, success(lease.clone()))),
            Err(RunnerError::Execution(ExecutionError::Scheduler(
                ScheduleError::StaleLease(_)
            )))
        ));
        command(&mut recovered, Command::Retry { job_id: 1 });
        command(&mut recovered, Command::Resume);
        let leases = claim(&mut recovered, 2);
        assert_eq!(
            leases.iter().map(|l| l.lease).collect::<Vec<_>>(),
            vec![Lease { id: 1, attempt: 2 }, Lease { id: 2, attempt: 1 }]
        );
        assert!(matches!(
            recovered.apply(request(7, success(lease))),
            Err(RunnerError::Execution(ExecutionError::Scheduler(
                ScheduleError::StaleLease(_)
            )))
        ));
        assert_eq!(disk_state(db.path()), *recovered.execution());
    }

    #[test]
    fn competing_recovery_fences_old_store_and_no_uncommitted_claim_is_returned() {
        let db = TempDb::new();
        let mut old = DurableRunner::create(db.open(), execution()).unwrap();
        command(&mut old, Command::Start);
        let before = old.execution().clone();
        // Takes a fresh CAS revision and pauses the queued execution.
        let mut new = DurableRunner::recover(db.open(), &scope()).unwrap();
        assert_eq!(new.execution().status(), RunStatus::Paused);
        command(&mut new, Command::Resume);
        let committed = claim(&mut new, 1);
        assert_eq!(committed.len(), 1);
        let authoritative = disk_state(db.path());
        assert!(matches!(
            old.apply(request(2, Command::ClaimReady { available_slots: 2 })),
            Err(RunnerError::Store(StoreError::StaleSnapshot))
        ));
        // The stale runner's stage would have leased 1 and 2, but candidate
        // state and its leases were discarded, never returned to the caller.
        assert_eq!(old.execution(), &before);
        assert_eq!(old.execution().running_count(), 0);
        assert!(old.is_fenced());
        assert_eq!(disk_state(db.path()), authoritative);
        assert_eq!(new.execution().running_count(), 1);
    }

    #[test]
    fn old_worker_completion_conflicts_after_another_instance_recovers() {
        let db = TempDb::new();
        let mut old = DurableRunner::create(db.open(), execution()).unwrap();
        command(&mut old, Command::Start);
        let old_lease = claim(&mut old, 1)[0].clone();
        let mut current = DurableRunner::recover(db.open(), &scope()).unwrap();
        command(&mut current, Command::Retry { job_id: 1 });
        command(&mut current, Command::Resume);
        let new_lease = claim(&mut current, 1)[0].clone();
        assert_eq!(new_lease.lease.attempt, 2);
        assert!(matches!(
            old.apply(request(3, success(old_lease.clone()))),
            Err(RunnerError::Store(StoreError::StaleSnapshot))
        ));
        let id = current.next_command_id().unwrap();
        assert!(matches!(
            current.apply(request(id, success(old_lease))),
            Err(RunnerError::Execution(ExecutionError::Scheduler(
                ScheduleError::StaleLease(_)
            )))
        ));
        command(&mut current, success(new_lease));
        assert_eq!(disk_state(db.path()).jobs()[0].attempt, 2);
        assert_eq!(disk_state(db.path()).jobs()[0].state, Phase::Done);
    }

    #[test]
    fn pause_stop_retry_and_resume_persist_without_reissuing_old_attempt() {
        let db = TempDb::new();
        let mut runner = DurableRunner::create(db.open(), execution()).unwrap();
        command(&mut runner, Command::Start);
        let stale = claim(&mut runner, 1)[0].clone();
        command(&mut runner, Command::Pause);
        command(
            &mut runner,
            Command::Stop {
                job_id: 1,
                reason: "synthetic cancellation".into(),
            },
        );
        command(&mut runner, Command::Retry { job_id: 1 });
        assert_eq!(disk_state(db.path()).status(), RunStatus::Paused);
        let id = runner.next_command_id().unwrap();
        assert!(matches!(
            runner.apply(request(id, success(stale.clone()))),
            Err(RunnerError::Execution(ExecutionError::Scheduler(
                ScheduleError::StaleLease(_)
            )))
        ));
        command(&mut runner, Command::Resume);
        let current = claim(&mut runner, 1)[0].clone();
        assert_eq!(current.lease.attempt, 2);
        assert_eq!(current.lease.id, stale.lease.id);
        command(&mut runner, success(current));
        assert_eq!(disk_state(db.path()).jobs()[0].state, Phase::Done);
    }

    #[test]
    fn same_store_second_logical_writer_does_not_refresh_old_runner() {
        for req in [
            request(1, Command::Start),
            request(2, Command::ClaimReady { available_slots: 2 }),
        ] {
            let mut runner = DurableRunner::create(Store::memory().unwrap(), execution()).unwrap();
            command(&mut runner, Command::Start);
            let old_revision = runner.revision;
            let old_state = runner.execution().clone();
            let second = runner.store.load_versioned::<RunnerSnapshot>().unwrap();
            let Transition::Applied { next, receipt } = second
                .value
                .unwrap()
                .execution
                .stage(request(2, Command::ClaimReady { available_slots: 1 }))
                .unwrap()
            else {
                panic!("expected claim");
            };
            assert_eq!(receipt.claims.len(), 1);
            let newer = RunnerSnapshot::new(*next);
            let newer_rev = runner.store.save_at(second.revision, &newer).unwrap();
            assert_eq!(
                runner
                    .store
                    .load_versioned::<RunnerSnapshot>()
                    .unwrap()
                    .revision,
                newer_rev
            );
            assert!(matches!(
                runner.apply(req),
                Err(RunnerError::Store(StoreError::StaleSnapshot))
            ));
            assert!(runner.is_fenced());
            assert_eq!(runner.revision, old_revision);
            assert_eq!(runner.execution(), &old_state);
            runner.store.check_current_at(newer_rev).unwrap();
            assert_eq!(
                runner
                    .store
                    .load_versioned::<RunnerSnapshot>()
                    .unwrap()
                    .value,
                Some(newer)
            );
        }
    }

    fn claim_fixture_at(target_bytes: usize) -> Execution {
        fn initial(padding: usize) -> Execution {
            let mut job = Job::new(u32::MAX, Step::Work, vec![]);
            job.input = "x".repeat(padding);
            Execution::new(scope(), vec![job], 1).unwrap()
        }
        let mut probe = initial(0);
        probe.apply(request(1, Command::Start)).unwrap();
        probe
            .apply(request(2, Command::ClaimReady { available_slots: 1 }))
            .unwrap();
        let base = serde_json::to_vec(&RunnerSnapshot::new(probe))
            .unwrap()
            .len();
        initial(target_bytes - base)
    }

    #[test]
    fn full_legacy_claim_reopens_safely_without_history_loss() {
        let db = TempDb::new();
        let mut previous = claim_fixture_at(MAX_SNAPSHOT_BYTES);
        previous.apply(request(1, Command::Start)).unwrap();
        let req = request(2, Command::ClaimReady { available_slots: 1 });
        let Disposition::Applied(claimed) = previous.apply(req.clone()).unwrap() else {
            panic!("claim")
        };
        let lease = claimed.claims[0].clone();
        let mut store = db.open();
        let legacy = RunnerSnapshot::new(previous);
        assert_eq!(
            serde_json::to_vec(&legacy).unwrap().len(),
            MAX_SNAPSHOT_BYTES
        );
        let rev = store.load_versioned::<RunnerSnapshot>().unwrap().revision;
        store.save_at(rev, &legacy).unwrap();
        drop((store, legacy));
        let mut first = DurableRunner::recover(db.open(), &scope()).unwrap();
        assert_eq!(first.execution().status(), RunStatus::Paused);
        assert!(first.migration_required());
        let revision = first.revision;
        let retry = request(
            first.next_command_id().unwrap(),
            Command::Retry { job_id: u32::MAX },
        );
        assert!(matches!(
            first.apply(retry),
            Err(RunnerError::MigrationRequired)
        ));
        assert_eq!(first.revision, revision);
        assert_eq!(first.execution().running_count(), 0);
        let job = &first.execution().jobs()[0];
        assert_eq!((job.state, job.attempt), (Phase::Stopped, 1));
        assert!(!job.error.is_empty());
        assert_eq!(
            first.execution().events().back().unwrap().kind,
            EventKind::Recovered {
                stopped: vec![u32::MAX],
                paused: true
            }
        );
        let marker = db
            .open()
            .load_versioned::<RunnerSnapshot>()
            .unwrap()
            .value
            .unwrap();
        assert_eq!(marker.format, SnapshotFormat::RecoveredBaseV1);
        assert_eq!(&marker.recovered_execution().unwrap(), first.execution());
        assert_eq!(
            first.apply(req.clone()).unwrap(),
            Disposition::Replay { command_id: 2 }
        );
        let second = DurableRunner::recover(db.open(), &scope()).unwrap();
        assert_eq!(first.execution(), second.execution());
        assert!(matches!(
            first.apply(req.clone()),
            Err(RunnerError::Store(StoreError::StaleSnapshot))
        ));
        drop((first, second, marker));
        let mut third = DurableRunner::recover(db.open(), &scope()).unwrap();
        assert_eq!(third.execution().jobs()[0].state, Phase::Stopped);
        let id = third.next_command_id().unwrap();
        assert!(matches!(
            third.apply(request(id, success(lease))),
            Err(RunnerError::Execution(ExecutionError::Scheduler(
                ScheduleError::StaleLease(_)
            )))
        ));
        assert_eq!(
            third.apply(req).unwrap(),
            Disposition::Replay { command_id: 2 }
        );
    }

    #[test]
    fn normal_claim_boundary_and_repeated_reopen() {
        for n in [0, 1] {
            let db = TempDb::new();
            let mut r =
                DurableRunner::create(db.open(), claim_fixture_at(NORMAL_SNAPSHOT_LIMIT + n))
                    .unwrap();
            command(&mut r, Command::Start);
            let before = r.revision;
            let req = request(2, Command::ClaimReady { available_slots: 1 });
            if n == 1 {
                assert!(matches!(
                    r.apply(req),
                    Err(RunnerError::Store(StoreError::SnapshotTooLarge))
                ));
                assert!(!r.is_fenced());
                assert_eq!(r.revision, before);
                assert_eq!(r.next_command_id().unwrap(), 2);
                assert_eq!(r.execution().jobs()[0].attempt, 0);
            } else {
                let Disposition::Applied(receipt) = r.apply(req).unwrap() else {
                    panic!("claim")
                };
                assert_eq!(receipt.claims.len(), 1);
                assert_eq!(
                    serde_json::to_vec(&r.snapshot).unwrap().len(),
                    NORMAL_SNAPSHOT_LIMIT
                );
            }
            drop(r);
            for i in 0..2 {
                let recovered = DurableRunner::recover(db.open(), &scope()).unwrap();
                assert_eq!(recovered.execution().status(), RunStatus::Paused);
                assert_eq!(recovered.execution().running_count(), 0);
                assert_eq!(recovered.execution().last_command_id(), (3 - n + i) as u64);
                assert_eq!(
                    recovered.execution().jobs()[0].state,
                    if n == 0 {
                        Phase::Stopped
                    } else {
                        Phase::Queued
                    }
                );
                let disk = db
                    .open()
                    .load_versioned::<RunnerSnapshot>()
                    .unwrap()
                    .value
                    .unwrap();
                assert_eq!(disk.format, SnapshotFormat::DurableExecutionV1);
                assert_eq!(&disk.execution, recovered.execution());
            }
        }
    }

    #[test]
    fn exact_fresh_admission_limit_recovers_retries_and_completes() {
        let db = TempDb::new();
        let mut r =
            DurableRunner::create(db.open(), claim_fixture_at(NORMAL_SNAPSHOT_LIMIT)).unwrap();
        command(&mut r, Command::Start);
        let old = claim(&mut r, 1).pop().unwrap();
        assert_eq!(
            serde_json::to_vec(&r.snapshot).unwrap().len(),
            NORMAL_SNAPSHOT_LIMIT
        );
        drop(r);
        let mut r = DurableRunner::recover(db.open(), &scope()).unwrap();
        assert_eq!(r.execution().status(), RunStatus::Paused);
        assert!(
            !r.migration_required(),
            "freshly admitted maximum claim must remain continuable after one recovery"
        );
        assert!(
            matches!(
                r.snapshot.check_normal_budget(),
                Err(RunnerError::Store(StoreError::SnapshotTooLarge))
            ),
            "this test must actually require the continuation region"
        );

        command(&mut r, Command::Retry { job_id: u32::MAX });
        command(&mut r, Command::Resume);
        let lease = claim(&mut r, 1).pop().unwrap();
        assert_eq!(lease.lease.attempt, old.lease.attempt + 1);
        command(
            &mut r,
            Command::Complete {
                lease,
                completion: Completion::Success {
                    output: "ok".into(),
                },
            },
        );
        assert_eq!(r.execution().status(), RunStatus::Finished);
        drop(r);
        let r = DurableRunner::recover(db.open(), &scope()).unwrap();
        assert_eq!(r.execution().jobs()[0].attempt, 2);
        assert_eq!(r.execution().jobs()[0].output, "ok");
        assert_eq!(r.execution().running_count(), 0);
    }

    #[test]
    fn near_limit_recovery_can_retry_then_finish_small_result() {
        let db = TempDb::new();
        let mut r =
            DurableRunner::create(db.open(), claim_fixture_at(NORMAL_SNAPSHOT_LIMIT - 4096))
                .unwrap();
        command(&mut r, Command::Start);
        let old = claim(&mut r, 1).pop().unwrap();
        drop(r);
        let mut r = DurableRunner::recover(db.open(), &scope()).unwrap();
        assert!(!r.migration_required());
        assert_eq!(r.execution().running_count(), 0);
        command(&mut r, Command::Retry { job_id: u32::MAX });
        command(&mut r, Command::Resume);
        let lease = claim(&mut r, 1).pop().unwrap();
        assert_eq!(lease.lease.attempt, old.lease.attempt + 1);
        command(
            &mut r,
            Command::Complete {
                lease,
                completion: Completion::Success {
                    output: "ok".into(),
                },
            },
        );
        assert_eq!(r.execution().status(), RunStatus::Finished);
    }

    #[test]
    fn maximum_admitted_wave_leaves_room_to_pause_and_stop_all_live_leases() {
        fn jobs(padding: usize) -> Execution {
            let mut jobs: Vec<_> = (0..MAX_PARALLELISM)
                .map(|i| Job::new(u32::MAX - i as u32, Step::Work, vec![]))
                .collect();
            jobs[0].input = "x".repeat(padding);
            Execution::new(scope(), jobs, MAX_PARALLELISM).unwrap()
        }
        let mut probe = jobs(0);
        probe.apply(request(1, Command::Start)).unwrap();
        probe
            .apply(request(
                2,
                Command::ClaimReady {
                    available_slots: MAX_PARALLELISM,
                },
            ))
            .unwrap();
        let base = serde_json::to_vec(&RunnerSnapshot::new(probe))
            .unwrap()
            .len();
        let mut r =
            DurableRunner::create(Store::memory().unwrap(), jobs(NORMAL_SNAPSHOT_LIMIT - base))
                .unwrap();
        command(&mut r, Command::Start);
        let leases = claim(&mut r, MAX_PARALLELISM);
        assert_eq!(leases.len(), MAX_PARALLELISM);
        command(&mut r, Command::Pause);
        for l in leases {
            command(
                &mut r,
                Command::Stop {
                    job_id: l.lease.id,
                    reason: "stopped".into(),
                },
            );
        }
        assert_eq!(r.execution().running_count(), 0);
        assert!(
            r.execution()
                .jobs()
                .iter()
                .all(|j| j.state == Phase::Stopped)
        );
    }

    #[test]
    fn accepted_maximum_claim_can_commit_a_minimal_completion() {
        let db = TempDb::new();
        let mut r =
            DurableRunner::create(db.open(), claim_fixture_at(NORMAL_SNAPSHOT_LIMIT)).unwrap();
        command(&mut r, Command::Start);
        let lease = claim(&mut r, 1).pop().unwrap();
        command(
            &mut r,
            Command::Complete {
                lease,
                completion: Completion::Success {
                    output: "ok".into(),
                },
            },
        );
        assert_eq!(r.execution().status(), RunStatus::Finished);
        drop(r);
        let reopened = DurableRunner::recover(db.open(), &scope()).unwrap();
        assert_eq!(reopened.execution().running_count(), 0);
        assert_eq!(reopened.execution().jobs()[0].output, "ok");
    }

    #[test]
    fn recovery_reserve_bounds_real_wire_records_across_both_log_rollovers() {
        let jobs = (0..MAX_PARALLELISM)
            .map(|n| Job::new(u32::MAX - n as u32, Step::Work, vec![]))
            .collect();
        let mut state = Execution::new(scope(), jobs, MAX_PARALLELISM).unwrap();
        state.apply(request(1, Command::Start)).unwrap();
        state
            .apply(request(
                2,
                Command::ClaimReady {
                    available_slots: MAX_PARALLELISM,
                },
            ))
            .unwrap();
        let original = serde_json::to_vec(&state).unwrap().len();
        let before_jobs: Vec<_> = state
            .jobs()
            .iter()
            .map(|j| serde_json::to_vec(j).unwrap().len())
            .collect();
        for n in 0..=MAX_EVENTS + 2 {
            state
                .apply(request(state.next_command_id().unwrap(), Command::Recover))
                .unwrap();
            if n == 0 {
                assert!(state.jobs().iter().all(|j| j.state == Phase::Stopped));
                for (j, before) in state.jobs().iter().zip(&before_jobs) {
                    assert!(serde_json::to_vec(j).unwrap().len() + 11 <= before + 128);
                }
            } else if n == 1 {
                let wire = serde_json::to_value(&state).unwrap();
                let mut cmd = wire["commands"].as_array().unwrap().last().unwrap().clone();
                cmd["id"] = u64::MAX.into();
                assert!(serde_json::to_vec(&cmd).unwrap().len() < 64);
                let mut event = wire["events"].as_array().unwrap().last().unwrap().clone();
                event["id"] = u64::MAX.into();
                event["kind"]["paused"] = false.into();
                assert!(serde_json::to_vec(&event).unwrap().len() < 96);
            }
            assert!(serde_json::to_vec(&state).unwrap().len() <= original + RECOVERY_HEADROOM);
        }
        assert_eq!(state.events().len(), MAX_EVENTS);
        assert!(state.events().iter().all(|event| matches!(&event.kind,
            EventKind::Recovered { stopped, paused: true } if stopped.is_empty())));
    }

    #[test]
    fn oversized_save_does_not_publish_or_consume_command_and_can_be_retried() {
        let mut job = Job::new(1, Step::Work, vec![]);
        // A large, harmless synthetic input leaves room to create, start and
        // claim, but not enough for a full result plus its exact replay record.
        job.input = "a".repeat(NORMAL_SNAPSHOT_LIMIT - 4096);
        let initial = Execution::new(scope(), vec![job], 1).unwrap();
        let mut r = DurableRunner::create(Store::memory().unwrap(), initial).unwrap();
        command(&mut r, Command::Start);
        let lease = claim(&mut r, 1)[0].clone();
        let id = r.next_command_id().unwrap();
        let result = Command::Complete {
            lease: lease.clone(),
            completion: Completion::Success {
                output: "b".repeat(MAX_OUTPUT_UNITS),
            },
        };
        assert!(matches!(
            r.apply(request(id, result)),
            Err(RunnerError::Store(StoreError::SnapshotTooLarge))
        ));
        assert!(!r.is_fenced());
        assert_eq!(r.next_command_id().unwrap(), id);
        assert_eq!(r.execution().running_count(), 1);
        assert_eq!(r.execution().jobs()[0].state, Phase::Running);
        assert!(r.execution().jobs()[0].output.is_empty());
        let committed = r.store.load_versioned::<RunnerSnapshot>().unwrap();
        assert_eq!(committed.revision, r.revision);
        assert_eq!(committed.value.unwrap().execution, *r.execution());
        command(&mut r, success(lease));
        assert_eq!(r.execution().status(), RunStatus::Finished);
    }

    #[test]
    fn actual_sql_save_failure_fences_and_discards_prepared_claim() {
        let db = TempDb::new();
        let mut runner = DurableRunner::create(db.open(), execution()).unwrap();
        command(&mut runner, Command::Start);
        let before = runner.execution().clone();
        // Deliberately inject a write failure in this new, disposable test DB
        // after Store checked its schema. Never run this against a real DB.
        let fault = rusqlite::Connection::open_with_flags(
            db.path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        fault.execute_batch("CREATE TRIGGER injected_failure BEFORE UPDATE ON workbench_snapshot BEGIN SELECT RAISE(ABORT,'synthetic write failure'); END;").unwrap();
        assert!(matches!(
            runner.apply(request(2, Command::ClaimReady { available_slots: 2 })),
            Err(RunnerError::Store(StoreError::Sql(_)))
        ));
        assert!(runner.is_fenced());
        assert_eq!(runner.execution(), &before);
        assert_eq!(runner.execution().running_count(), 0);
        fault
            .execute_batch("DROP TRIGGER injected_failure;")
            .unwrap();
        drop(fault);
        assert_eq!(disk_state(db.path()), before);
        let recovered = DurableRunner::recover(db.open(), &scope()).unwrap();
        assert_eq!(recovered.execution().status(), RunStatus::Paused);
        assert_eq!(recovered.execution().running_count(), 0);
        assert_eq!(recovered.execution().last_command_id(), 2);
    }

    #[test]
    fn refusing_other_snapshot_types_existing_creation_wrong_scope_and_direct_recover() {
        let db = TempDb::new();
        let empty = db.open();
        assert!(matches!(
            DurableRunner::recover(empty, &scope()),
            Err(RunnerError::NotFound)
        ));
        let mut runner = DurableRunner::create(db.open(), execution()).unwrap();
        assert!(matches!(
            DurableRunner::create(db.open(), execution()),
            Err(RunnerError::AlreadyExists)
        ));
        let foreign = Scope {
            project_id: "another-project".into(),
            goal_id: "synthetic-goal".into(),
        };
        assert!(matches!(
            DurableRunner::recover(db.open(), &foreign),
            Err(RunnerError::WrongScope)
        ));
        assert_eq!(disk_state(db.path()).last_command_id(), 0);
        assert!(matches!(
            runner.apply(request(1, Command::Recover)),
            Err(RunnerError::RecoveryReserved)
        ));
        assert_eq!(runner.execution().last_command_id(), 0);

        let mut unrelated = Store::memory().unwrap();
        let sample = serde_json::json!({"workspaces":[],"revision":1});
        unrelated.save(&sample).unwrap();
        assert!(matches!(
            DurableRunner::create(unrelated, execution()),
            Err(RunnerError::Store(StoreError::Json(_)))
        ));

        let mut active = execution();
        active.apply(request(1, Command::Start)).unwrap();
        assert!(matches!(
            DurableRunner::create(Store::memory().unwrap(), active),
            Err(RunnerError::InvalidInitialState)
        ));
    }

    #[test]
    fn empty_unstarted_goal_stays_idle_after_recovery() {
        let db = TempDb::new();
        let runner = DurableRunner::create(db.open(), execution()).unwrap();
        drop(runner);
        let mut restored = DurableRunner::recover(db.open(), &scope()).unwrap();
        assert_eq!(restored.execution().status(), RunStatus::NotStarted);
        assert_eq!(restored.execution().last_command_id(), 1);
        assert_eq!(disk_state(db.path()), *restored.execution());
        command(&mut restored, Command::Start);
        assert_eq!(restored.execution().running_count(), 0);
        assert_eq!(restored.execution().last_command_id(), 2);
    }
}
