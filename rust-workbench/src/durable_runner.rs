//! Transactional, local hosting of one fake-executor Execution.
//!
//! A dedicated Store (one typed snapshot per project/goal) is supplied by
//! the caller; this module does not discover/open default workspaces and does
//! not call providers. Create initializes an empty Store only. Reopening an
//! existing runner first validates the expected scope and commits a fresh
//! recovery command, before any caller can access executable state.
//!
//! New command receipts are returned only AFTER the Store's revision CAS and
//! durable transaction succeed. Failed or uncertain commits never return
//! claims. An old writer is fenced upon detecting a stale/uncertain write.
//! Exact replays acknowledge the command ID without re-emitting work.
//!
//! This is a local transition durability boundary, NOT exactly-once external
//! execution. A real host still needs exclusive dispatch ownership (or
//! fencing at the dispatch point), actual cancellation/waiting for providers,
//! project-wide resource accounting, and authorization before external effects.
//! In particular, a receipt already committed elsewhere cannot be recalled
//! by a subsequent recovery. No real providers or secrets belong here.

use crate::{
    execution::{
        Command, Disposition, Execution, ExecutionError, Request, RunStatus, Scope, Transition,
    },
    store::{Store, StoreError},
};
use serde::{Deserialize, Serialize};
use std::{error::Error, fmt};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SnapshotFormat {
    DurableExecutionV1,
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
    fenced: bool,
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
        if store.load::<RunnerSnapshot>()?.is_some() {
            return Err(RunnerError::AlreadyExists);
        }
        let snapshot = RunnerSnapshot::new(initial);
        store.save(&snapshot)?;
        Ok(Self {
            store,
            snapshot,
            fenced: false,
        })
    }

    /// Reopen the expected scoped execution and durably stop in-flight jobs.
    /// Never returns a usable runner unless recovery has committed. It does
    /// not resume, retry or claim any task, even when the old state was active.
    /// Another competing writer may cause this step to fail with StaleSnapshot;
    /// there is no hidden retry or automatic takeover.
    pub fn recover(mut store: Store, expected_scope: &Scope) -> Result<Self> {
        let previous = store
            .load::<RunnerSnapshot>()?
            .ok_or(RunnerError::NotFound)?;
        if previous.execution.scope() != expected_scope {
            return Err(RunnerError::WrongScope);
        }
        let request = Request {
            scope: expected_scope.clone(),
            id: previous.execution.next_command_id()?,
            command: Command::Recover,
        };
        // A fresh monotonically increasing ID cannot be a replay; recover
        // cannot return claims. Fail closed if these invariants ever change.
        let Transition::Applied { next, receipt } = previous.execution.stage(request)? else {
            return Err(RunnerError::InvalidInitialState);
        };
        if !receipt.claims.is_empty() {
            return Err(RunnerError::InvalidInitialState);
        }
        let snapshot = RunnerSnapshot::new(*next);
        store.save(&snapshot)?;
        Ok(Self {
            store,
            snapshot,
            fenced: false,
        })
    }

    /// Last successfully committed local state. If fenced, this is only a
    /// historical snapshot; callers must obtain a fresh recovered instance
    /// to see authoritative current state and accept further work.
    pub fn execution(&self) -> &Execution {
        &self.snapshot.execution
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
    /// Returning Replay means the local command was already accepted, with
    /// no write and no repeated claims. Rejecting a command leaves the last
    /// successfully committed state unchanged.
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
        match self.snapshot.execution.stage(request)? {
            Transition::Replay { command_id } => Ok(Disposition::Replay { command_id }),
            Transition::Applied { next, receipt } => {
                let candidate = RunnerSnapshot::new(*next);
                match self.store.save(&candidate) {
                    Ok(()) => {
                        self.snapshot = candidate;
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
        store::MAX_SNAPSHOT_BYTES,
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
        Store::open(path)
            .unwrap()
            .load::<RunnerSnapshot>()
            .unwrap()
            .unwrap()
            .execution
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
        let observed = observer.load::<RunnerSnapshot>().unwrap().unwrap();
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
        observer.save(&observed).unwrap();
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
    fn oversized_save_does_not_publish_or_consume_command_and_can_be_retried() {
        let mut job = Job::new(1, Step::Work, vec![]);
        // A large, harmless synthetic input leaves room to create, start and
        // claim, but not enough for a full result plus its exact replay record.
        job.input = "a".repeat(MAX_SNAPSHOT_BYTES - 50_000);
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
        let committed = r.store.load::<RunnerSnapshot>().unwrap().unwrap();
        assert_eq!(committed.execution, *r.execution());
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
