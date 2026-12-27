//! Isolated, serializable fake-executor orchestration state machine.
//!
//! No jobs are executed here: no provider calls, processes, files, persistence,
//! clocks, network, or authorization changes. The eventual host must serialize
//! commands by scope, check its permissions and global project concurrency,
//! persist `Transition::Applied.next` transactionally before publishing or
//! dispatching its receipt, and dispatch ONLY newly committed claim receipts.
//! On restart submit a fresh Recover command before allowing further claims;
//! interrupted work is stopped, never implicitly retried. An unacknowledged
//! claim must not be redispatched merely because the same command ID reappears.
//!
//! Command IDs are positive, monotonically consecutive integers per scope.
//! Exact payloads in the retained window make conflicting reuse detectable
//! without a lossy hash. Older IDs are refused (never applied again). The log
//! retains bounded fake output/error strings: do not pass secrets to it.

use crate::scheduler::{self, Job, JobId, Lease, Phase, ScheduleError};
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, error::Error, fmt};

pub const MAX_JOBS: usize = 512;
pub const MAX_COMMANDS: usize = 64;
pub const MAX_EVENTS: usize = 256;
pub const MAX_REASON_UNITS: usize = 2_000;
const MAX_SCOPE_BYTES: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Scope {
    pub project_id: String,
    pub goal_id: String,
}

impl Scope {
    fn validate(&self) -> Result<()> {
        for id in [&self.project_id, &self.goal_id] {
            if id.is_empty()
                || id.len() > MAX_SCOPE_BYTES
                || id.trim() != id
                || id.chars().any(char::is_control)
            {
                return Err(ExecutionError::InvalidScope);
            }
        }
        Ok(())
    }
}

/// A scheduler lease is numeric and only unique within a goal. Its scope
/// must accompany every callback, including where job IDs repeat across goals.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScopedLease {
    pub scope: Scope,
    pub lease: Lease,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Completion {
    Success { output: String },
    Failure { error: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Command {
    Start,
    /// Host allocates the remaining project-wide slots, not its total limit.
    /// The runner independently enforces the configured per-goal total cap.
    ClaimReady {
        available_slots: usize,
    },
    Complete {
        lease: ScopedLease,
        completion: Completion,
    },
    Pause,
    Resume,
    Stop {
        job_id: JobId,
        reason: String,
    },
    Retry {
        job_id: JobId,
    },
    Recover,
}

impl Command {
    fn validate(&self, scope: &Scope) -> Result<()> {
        match self {
            Self::ClaimReady { available_slots }
                if *available_slots > scheduler::MAX_PARALLELISM =>
            {
                Err(ExecutionError::InvalidCapacity)
            }
            Self::Complete { lease, completion } => {
                if lease.scope != *scope {
                    return Err(ExecutionError::WrongScope);
                }
                if lease.lease.id == 0 || lease.lease.attempt == 0 {
                    return Err(ExecutionError::InvalidLease);
                }
                match completion {
                    Completion::Success { output } => {
                        if output.encode_utf16().count() > scheduler::MAX_OUTPUT_UNITS {
                            return Err(ExecutionError::PayloadTooLarge);
                        }
                    }
                    Completion::Failure { error } => check_reason(error)?,
                }
                Ok(())
            }
            Self::Stop { reason, .. } => check_reason(reason),
            _ => Ok(()),
        }
    }
}

fn check_reason(text: &str) -> Result<()> {
    if text.encode_utf16().count() > MAX_REASON_UNITS {
        Err(ExecutionError::PayloadTooLarge)
    } else if text.trim().is_empty() {
        Err(ExecutionError::EmptyReason)
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub scope: Scope,
    pub id: u64,
    pub command: Command,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum EventKind {
    Started,
    Claimed { leases: Vec<Lease> },
    Completed { lease: Lease, state: Phase },
    Paused,
    Resumed,
    Stopped { job_id: JobId },
    Retried { job_id: JobId },
    Recovered { stopped: Vec<JobId>, paused: bool },
}

impl EventKind {
    fn matches(&self, command: &Command) -> bool {
        match (self, command) {
            (Self::Started, Command::Start)
            | (Self::Paused, Command::Pause)
            | (Self::Resumed, Command::Resume)
            | (Self::Recovered { .. }, Command::Recover) => true,
            (Self::Claimed { leases }, Command::ClaimReady { available_slots }) => {
                leases.len() <= *available_slots
            }
            (
                Self::Completed { lease, state },
                Command::Complete {
                    lease: expected, ..
                },
            ) => *lease == expected.lease && matches!(state, Phase::Done | Phase::Failed),
            (
                Self::Stopped { job_id },
                Command::Stop {
                    job_id: expected, ..
                },
            )
            | (Self::Retried { job_id }, Command::Retry { job_id: expected }) => job_id == expected,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Event {
    /// One event per accepted command; the ID is monotonically ordered.
    pub id: u64,
    pub kind: EventKind,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CommandRecord {
    id: u64,
    command: Command,
}

/// Receipt of a newly committed command. `claims` is never emitted on replay.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Receipt {
    pub event: Event,
    pub claims: Vec<ScopedLease>,
}

/// The only return of a replay is its ID, not original live work to dispatch.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Disposition {
    Applied(Receipt),
    Replay { command_id: u64 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Transition {
    Applied {
        next: Box<Execution>,
        receipt: Receipt,
    },
    Replay {
        command_id: u64,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunStatus {
    NotStarted,
    Active,
    Paused,
    Blocked,
    Finished,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExecutionError {
    InvalidScope,
    WrongScope,
    InvalidCapacity,
    InvalidLease,
    InvalidJobs,
    InvalidSnapshot,
    PayloadTooLarge,
    EmptyReason,
    InvalidCommandId,
    OutOfOrder { expected: u64, got: u64 },
    ExpiredCommand(u64),
    ConflictingCommand(u64),
    CommandIdExhausted,
    InvalidTransition(&'static str),
    Scheduler(ScheduleError),
}

impl From<ScheduleError> for ExecutionError {
    fn from(error: ScheduleError) -> Self {
        Self::Scheduler(error)
    }
}

impl fmt::Display for ExecutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidScope => f.write_str("执行范围无效。"),
            Self::WrongScope => f.write_str("指令或回调不属于当前项目和目标。"),
            Self::InvalidCapacity => f.write_str("并发限制无效。"),
            Self::InvalidLease => f.write_str("执行租约无效。"),
            Self::InvalidJobs => f.write_str("任务数量或初始状态无效。"),
            Self::InvalidSnapshot => f.write_str("已保存的执行状态无效。"),
            Self::PayloadTooLarge => f.write_str("指令内容超出大小上限。"),
            Self::EmptyReason => f.write_str("请填写停止或失败原因。"),
            Self::InvalidCommandId => f.write_str("指令编号必须为正整数。"),
            Self::OutOfOrder { expected, got } => {
                write!(f, "指令编号不连续，预期 {expected}，实际 {got}。")
            }
            Self::ExpiredCommand(id) => write!(f, "指令 {id} 已超出重放窗口；不能重新执行。"),
            Self::ConflictingCommand(id) => write!(f, "指令 {id} 已用于不同内容。"),
            Self::CommandIdExhausted => f.write_str("指令编号已耗尽。"),
            Self::InvalidTransition(action) => write!(f, "当前状态不允许此操作：{action}。"),
            Self::Scheduler(error) => error.fmt(f),
        }
    }
}
impl Error for ExecutionError {}
type Result<T> = std::result::Result<T, ExecutionError>;

/// Persistent state of one scoped run. Fields are intentionally private;
/// deserializing a persisted input validates it before returning the state.
/// The host owns commit ordering and the restart recovery command.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Execution {
    scope: Scope,
    jobs: Vec<Job>,
    capacity: usize,
    started: bool,
    paused: bool,
    last_command_id: u64,
    commands: VecDeque<CommandRecord>,
    events: VecDeque<Event>,
}

// Do not expose a deserialization path that skips validation.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Snapshot {
    scope: Scope,
    jobs: Vec<Job>,
    capacity: usize,
    started: bool,
    paused: bool,
    last_command_id: u64,
    commands: VecDeque<CommandRecord>,
    events: VecDeque<Event>,
}

impl<'de> Deserialize<'de> for Execution {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let snap = Snapshot::deserialize(deserializer)?;
        let state = Self {
            scope: snap.scope,
            jobs: snap.jobs,
            capacity: snap.capacity,
            started: snap.started,
            paused: snap.paused,
            last_command_id: snap.last_command_id,
            commands: snap.commands,
            events: snap.events,
        };
        state.validate().map_err(serde::de::Error::custom)?;
        Ok(state)
    }
}

fn is_pristine(job: &Job) -> bool {
    job.state == Phase::Queued && job.attempt == 0 && job.output.is_empty() && job.error.is_empty()
}

impl Execution {
    pub fn new(scope: Scope, jobs: Vec<Job>, capacity: usize) -> Result<Self> {
        scope.validate()?;
        if !(1..=scheduler::MAX_PARALLELISM).contains(&capacity) {
            return Err(ExecutionError::InvalidCapacity);
        }
        if jobs.is_empty() || jobs.len() > MAX_JOBS || jobs.iter().any(|job| !is_pristine(job)) {
            return Err(ExecutionError::InvalidJobs);
        }
        scheduler::validate_dag(&jobs)?;
        let state = Self {
            scope,
            jobs,
            capacity,
            started: false,
            paused: false,
            last_command_id: 0,
            commands: VecDeque::new(),
            events: VecDeque::new(),
        };
        state.validate()?;
        Ok(state)
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    pub fn jobs(&self) -> &[Job] {
        &self.jobs
    }
    pub fn capacity(&self) -> usize {
        self.capacity
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn last_command_id(&self) -> u64 {
        self.last_command_id
    }
    pub fn events(&self) -> &VecDeque<Event> {
        &self.events
    }
    pub fn next_command_id(&self) -> Result<u64> {
        self.last_command_id
            .checked_add(1)
            .ok_or(ExecutionError::CommandIdExhausted)
    }
    pub fn running_count(&self) -> usize {
        self.jobs
            .iter()
            .filter(|job| job.state == Phase::Running)
            .count()
    }

    pub fn status(&self) -> RunStatus {
        if !self.started {
            RunStatus::NotStarted
        } else if self.jobs.iter().all(|job| job.state == Phase::Done) {
            RunStatus::Finished
        } else if self.paused {
            RunStatus::Paused
        } else if self.running_count() > 0
            || scheduler::ready_jobs(&self.jobs, false, self.capacity)
                .is_ok_and(|ids| !ids.is_empty())
        {
            RunStatus::Active
        } else {
            RunStatus::Blocked
        }
    }

    /// Reject corrupt persisted states before any dispatch. The storage layer
    /// must also enforce its own input-size and integrity/isolation boundaries.
    pub fn validate(&self) -> Result<()> {
        self.scope.validate()?;
        if !(1..=scheduler::MAX_PARALLELISM).contains(&self.capacity) {
            return Err(ExecutionError::InvalidCapacity);
        }
        if self.jobs.is_empty()
            || self.jobs.len() > MAX_JOBS
            || self.running_count() > self.capacity
        {
            return Err(ExecutionError::InvalidJobs);
        }
        // Includes full graph and completed/running dependency validation.
        scheduler::ready_jobs(&self.jobs, true, self.capacity)?;
        if !self.started && (self.paused || self.jobs.iter().any(|job| !is_pristine(job))) {
            return Err(ExecutionError::InvalidSnapshot);
        }
        for job in &self.jobs {
            let empty = job.output.is_empty() && job.error.is_empty();
            let good = match job.state {
                Phase::Queued => empty,
                Phase::Running => job.attempt > 0 && empty,
                Phase::Done => {
                    job.attempt > 0
                        && !job.output.trim().is_empty()
                        && job.error.is_empty()
                        && job.output.encode_utf16().count() <= scheduler::MAX_OUTPUT_UNITS
                }
                Phase::Failed => {
                    job.attempt > 0 && job.output.is_empty() && check_reason(&job.error).is_ok()
                }
                Phase::Stopped => job.output.is_empty() && check_reason(&job.error).is_ok(),
            };
            if !good {
                return Err(ExecutionError::InvalidSnapshot);
            }
        }
        // Exact retained contiguous tails, including after the log bound.
        let command_count = self.last_command_id.min(MAX_COMMANDS as u64) as usize;
        let event_count = self.last_command_id.min(MAX_EVENTS as u64) as usize;
        if self.commands.len() != command_count || self.events.len() != event_count {
            return Err(ExecutionError::InvalidSnapshot);
        }
        for (i, record) in self.commands.iter().enumerate() {
            if record.id != self.last_command_id - command_count as u64 + 1 + i as u64 {
                return Err(ExecutionError::InvalidSnapshot);
            }
            record.command.validate(&self.scope)?;
            let event_index = event_count - command_count + i;
            if !self.events[event_index].kind.matches(&record.command) {
                return Err(ExecutionError::InvalidSnapshot);
            }
        }
        // No event can refer to a nonexistent job or to an unwitnessed future attempt.
        for (i, event) in self.events.iter().enumerate() {
            if event.id != self.last_command_id - event_count as u64 + 1 + i as u64 {
                return Err(ExecutionError::InvalidSnapshot);
            }
            let valid_id = |id: JobId| self.jobs.iter().any(|job| job.id == id);
            let valid_lease = |lease: &Lease| {
                lease.attempt > 0
                    && self
                        .jobs
                        .iter()
                        .any(|job| job.id == lease.id && lease.attempt <= job.attempt)
            };
            let valid = match &event.kind {
                EventKind::Claimed { leases } => {
                    leases.len() <= self.capacity
                        && leases.iter().all(valid_lease)
                        && leases
                            .iter()
                            .enumerate()
                            .all(|(i, l)| !leases[..i].iter().any(|earlier| earlier.id == l.id))
                }
                EventKind::Completed { lease, state } => {
                    valid_lease(lease) && matches!(state, Phase::Done | Phase::Failed)
                }
                EventKind::Stopped { job_id } | EventKind::Retried { job_id } => valid_id(*job_id),
                EventKind::Recovered { stopped, .. } => {
                    stopped.len() <= self.capacity
                        && stopped.iter().all(|id| valid_id(*id))
                        && stopped
                            .iter()
                            .enumerate()
                            .all(|(i, id)| !stopped[..i].contains(id))
                }
                _ => true,
            };
            if !valid {
                return Err(ExecutionError::InvalidSnapshot);
            }
        }
        if !self.started && self.events.iter().any(|event| !matches!(&event.kind, EventKind::Recovered { stopped, paused: false } if stopped.is_empty())) {
            return Err(ExecutionError::InvalidSnapshot);
        }
        if self.last_command_id <= MAX_EVENTS as u64 {
            // In a full event history, Start must have occurred exactly once if
            // the state has started; only Recover is permitted before Start.
            let mut seen_start = false;
            for event in &self.events {
                if matches!(event.kind, EventKind::Started) && !seen_start {
                    seen_start = true;
                } else if matches!(event.kind, EventKind::Started)
                    || (!seen_start && !matches!(event.kind, EventKind::Recovered { .. }))
                {
                    return Err(ExecutionError::InvalidSnapshot);
                }
            }
            if seen_start != self.started {
                return Err(ExecutionError::InvalidSnapshot);
            }
        }
        Ok(())
    }

    /// Prepare the new state without modifying the current committed state.
    /// Replays don't produce a next state or another live claim receipt.
    pub fn stage(&self, request: Request) -> Result<Transition> {
        self.validate()?;
        if request.scope != self.scope {
            return Err(ExecutionError::WrongScope);
        }
        if request.id == 0 {
            return Err(ExecutionError::InvalidCommandId);
        }
        if request.id <= self.last_command_id {
            if let Some(previous) = self.commands.iter().find(|record| record.id == request.id) {
                if previous.command == request.command {
                    return Ok(Transition::Replay {
                        command_id: request.id,
                    });
                }
                return Err(ExecutionError::ConflictingCommand(request.id));
            }
            return Err(ExecutionError::ExpiredCommand(request.id));
        }
        request.command.validate(&self.scope)?;
        let expected = self.next_command_id()?;
        if request.id != expected {
            return Err(ExecutionError::OutOfOrder {
                expected,
                got: request.id,
            });
        }
        let mut next = self.clone();
        let kind = next.execute(&request.command)?;
        let claims = match &kind {
            EventKind::Claimed { leases } => leases
                .iter()
                .map(|&lease| ScopedLease {
                    scope: self.scope.clone(),
                    lease,
                })
                .collect(),
            _ => Vec::new(),
        };
        let event = Event {
            id: request.id,
            kind,
        };
        next.last_command_id = request.id;
        next.commands.push_back(CommandRecord {
            id: request.id,
            command: request.command,
        });
        if next.commands.len() > MAX_COMMANDS {
            next.commands.pop_front();
        }
        next.events.push_back(event.clone());
        if next.events.len() > MAX_EVENTS {
            next.events.pop_front();
        }
        next.validate()?;
        Ok(Transition::Applied {
            next: Box::new(next),
            receipt: Receipt { event, claims },
        })
    }

    /// In-memory convenience for fake tests. For durable hosting use stage,
    /// commit the returned next state first, and only then publish its receipt.
    pub fn apply(&mut self, request: Request) -> Result<Disposition> {
        match self.stage(request)? {
            Transition::Replay { command_id } => Ok(Disposition::Replay { command_id }),
            Transition::Applied { next, receipt } => {
                *self = *next;
                Ok(Disposition::Applied(receipt))
            }
        }
    }

    fn execute(&mut self, command: &Command) -> Result<EventKind> {
        if !self.started && !matches!(command, Command::Start | Command::Recover) {
            return Err(ExecutionError::InvalidTransition("not_started"));
        }
        let finished = self.jobs.iter().all(|job| job.state == Phase::Done);
        match command {
            Command::Start => {
                if self.started {
                    return Err(ExecutionError::InvalidTransition("start"));
                }
                self.started = true;
                Ok(EventKind::Started)
            }
            Command::ClaimReady { available_slots } => {
                if self.paused || finished {
                    return Err(ExecutionError::InvalidTransition("claim_ready"));
                }
                let ids = scheduler::ready_jobs(&self.jobs, false, self.capacity)?;
                let mut leases = Vec::new();
                for id in ids.into_iter().take(*available_slots) {
                    leases.push(scheduler::start(&mut self.jobs, id)?);
                }
                Ok(EventKind::Claimed { leases })
            }
            Command::Complete { lease, completion } => {
                let result = match completion {
                    Completion::Success { output } => Ok(output.clone()),
                    Completion::Failure { error } => Err(error.clone()),
                };
                scheduler::complete(&mut self.jobs, lease.lease, result)?;
                let state = self
                    .jobs
                    .iter()
                    .find(|job| job.id == lease.lease.id)
                    .ok_or(ExecutionError::InvalidSnapshot)?
                    .state;
                Ok(EventKind::Completed {
                    lease: lease.lease,
                    state,
                })
            }
            Command::Pause => {
                if self.paused || finished {
                    return Err(ExecutionError::InvalidTransition("pause"));
                }
                self.paused = true;
                Ok(EventKind::Paused)
            }
            Command::Resume => {
                if !self.paused || finished {
                    return Err(ExecutionError::InvalidTransition("resume"));
                }
                self.paused = false;
                Ok(EventKind::Resumed)
            }
            Command::Stop { job_id, reason } => {
                scheduler::stop(&mut self.jobs, *job_id, reason.clone())?;
                Ok(EventKind::Stopped { job_id: *job_id })
            }
            Command::Retry { job_id } => {
                scheduler::retry(&mut self.jobs, *job_id)?;
                Ok(EventKind::Retried { job_id: *job_id })
            }
            Command::Recover => {
                let mut stopped = Vec::new();
                // An unstarted goal remains unstarted after recovery.
                if self.started {
                    stopped.extend(
                        self.jobs
                            .iter()
                            .filter(|job| job.state == Phase::Running)
                            .map(|job| job.id),
                    );
                    stopped.sort_unstable();
                    if scheduler::recover_interrupted(&mut self.jobs)? {
                        self.paused = true;
                    }
                }
                Ok(EventKind::Recovered {
                    stopped,
                    paused: self.paused,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::Step;

    fn scope() -> Scope {
        Scope {
            project_id: "p1".into(),
            goal_id: "g1".into(),
        }
    }
    fn runner(capacity: usize) -> Execution {
        Execution::new(
            scope(),
            vec![
                Job::new(1, Step::Work, vec![]),
                Job::new(2, Step::Work, vec![]),
                Job::new(3, Step::Work, vec![]),
                Job::new(4, Step::Review, vec![1, 2, 3]),
                Job::new(5, Step::Summary, vec![4]),
            ],
            capacity,
        )
        .unwrap()
    }
    fn req(id: u64, command: Command) -> Request {
        Request {
            scope: scope(),
            id,
            command,
        }
    }
    fn run(state: &mut Execution, command: Command) -> Receipt {
        let id = state.next_command_id().unwrap();
        let Disposition::Applied(result) = state.apply(req(id, command)).unwrap() else {
            panic!("new command did not apply")
        };
        assert_eq!(result.event.id, id);
        result
    }
    fn claim(state: &mut Execution, slots: usize) -> Vec<ScopedLease> {
        run(
            state,
            Command::ClaimReady {
                available_slots: slots,
            },
        )
        .claims
    }
    fn ok(lease: ScopedLease) -> Command {
        Command::Complete {
            lease,
            completion: Completion::Success {
                output: "synthetic result".into(),
            },
        }
    }
    fn reject(state: &mut Execution, request: Request, expected: ExecutionError) {
        let before = serde_json::to_vec(state).unwrap();
        assert_eq!(state.apply(request), Err(expected));
        assert_eq!(serde_json::to_vec(state).unwrap(), before);
    }

    #[test]
    fn constructor_checks_scope_limits_pristine_state_and_dag() {
        assert!(Execution::new(scope(), vec![], 2).is_err());
        assert_eq!(
            Execution::new(scope(), vec![Job::new(1, Step::Work, vec![])], 0),
            Err(ExecutionError::InvalidCapacity)
        );
        assert_eq!(
            Execution::new(scope(), vec![Job::new(1, Step::Work, vec![])], 9),
            Err(ExecutionError::InvalidCapacity)
        );
        let mut bad = scope();
        bad.project_id = " ".into();
        assert_eq!(
            Execution::new(bad, vec![Job::new(1, Step::Work, vec![])], 2),
            Err(ExecutionError::InvalidScope)
        );
        let mut job = Job::new(1, Step::Work, vec![]);
        job.attempt = 1;
        assert_eq!(
            Execution::new(scope(), vec![job], 2),
            Err(ExecutionError::InvalidJobs)
        );
        assert_eq!(
            Execution::new(
                scope(),
                vec![
                    Job::new(1, Step::Work, vec![2]),
                    Job::new(2, Step::Work, vec![1])
                ],
                2
            ),
            Err(ExecutionError::Scheduler(ScheduleError::Cycle))
        );
    }

    #[test]
    fn stage_is_side_effect_free_until_host_commits() {
        let state = runner(2);
        let original = state.clone();
        let Transition::Applied { next, receipt } = state.stage(req(1, Command::Start)).unwrap()
        else {
            panic!("not applied")
        };
        assert_eq!(state, original);
        assert_eq!(state.status(), RunStatus::NotStarted);
        assert_eq!(next.status(), RunStatus::Active);
        assert_eq!(receipt.event.kind, EventKind::Started);
        assert!(receipt.claims.is_empty());
        let Transition::Applied {
            next: claimed,
            receipt,
        } = next
            .stage(req(2, Command::ClaimReady { available_slots: 2 }))
            .unwrap()
        else {
            panic!("not applied")
        };
        assert_eq!(next.running_count(), 0);
        assert_eq!(claimed.running_count(), 2);
        assert_eq!(receipt.claims.len(), 2);
        assert!(receipt.claims.iter().all(|lease| lease.scope == scope()));
        assert_eq!(
            claimed.stage(req(2, Command::ClaimReady { available_slots: 2 })),
            Ok(Transition::Replay { command_id: 2 })
        );
    }

    #[test]
    fn deterministic_waves_respect_dependencies_and_both_caps() {
        let mut s = runner(2);
        run(&mut s, Command::Start);
        let first = claim(&mut s, 1);
        assert_eq!(
            first.iter().map(|l| l.lease.id).collect::<Vec<_>>(),
            vec![1]
        );
        let second = claim(&mut s, 2);
        assert_eq!(
            second.iter().map(|l| l.lease.id).collect::<Vec<_>>(),
            vec![2]
        );
        assert!(claim(&mut s, 8).is_empty());
        assert_eq!(s.running_count(), 2);
        run(&mut s, ok(second[0].clone()));
        assert!(claim(&mut s, 0).is_empty());
        let third = claim(&mut s, 2);
        assert_eq!(third[0].lease.id, 3);
        run(&mut s, ok(third[0].clone()));
        assert!(claim(&mut s, 2).is_empty()); // still waiting for 1
        run(&mut s, ok(first[0].clone()));
        let review = claim(&mut s, 2);
        assert_eq!(review[0].lease.id, 4);
        run(&mut s, ok(review[0].clone()));
        let summary = claim(&mut s, 2);
        assert_eq!(summary[0].lease.id, 5);
        run(&mut s, ok(summary[0].clone()));
        assert_eq!(s.status(), RunStatus::Finished);
        assert!(
            s.jobs()
                .iter()
                .all(|j| j.state == Phase::Done && j.attempt == 1)
        );
        let next = s.next_command_id().unwrap();
        reject(
            &mut s,
            req(next, Command::ClaimReady { available_slots: 2 }),
            ExecutionError::InvalidTransition("claim_ready"),
        );
    }

    #[test]
    fn repeated_commands_are_noop_conflicting_and_out_of_order_rejected() {
        let mut s = runner(2);
        reject(
            &mut s,
            req(0, Command::Start),
            ExecutionError::InvalidCommandId,
        );
        reject(
            &mut s,
            req(2, Command::Start),
            ExecutionError::OutOfOrder {
                expected: 1,
                got: 2,
            },
        );
        run(&mut s, Command::Start);
        let after = s.clone();
        assert_eq!(
            s.apply(req(1, Command::Start)),
            Ok(Disposition::Replay { command_id: 1 })
        );
        assert_eq!(s, after);
        reject(
            &mut s,
            req(1, Command::Pause),
            ExecutionError::ConflictingCommand(1),
        );
        let original = claim(&mut s, 2);
        let before = s.clone();
        assert_eq!(
            s.apply(req(2, Command::ClaimReady { available_slots: 2 })),
            Ok(Disposition::Replay { command_id: 2 })
        );
        assert_eq!(s, before);
        reject(
            &mut s,
            req(2, Command::ClaimReady { available_slots: 1 }),
            ExecutionError::ConflictingCommand(2),
        );
        let done = ok(original[0].clone());
        run(&mut s, done.clone());
        assert_eq!(
            s.apply(req(3, done)),
            Ok(Disposition::Replay { command_id: 3 })
        );
        let conflict = Command::Complete {
            lease: original[0].clone(),
            completion: Completion::Success {
                output: "changed".into(),
            },
        };
        reject(
            &mut s,
            req(3, conflict),
            ExecutionError::ConflictingCommand(3),
        );
        reject(
            &mut s,
            req(4, ok(original[0].clone())),
            ExecutionError::Scheduler(ScheduleError::StaleLease(original[0].lease)),
        );
    }

    #[test]
    fn scopes_prevent_cross_goal_and_project_completion_even_with_same_lease() {
        let mut s = runner(1);
        run(&mut s, Command::Start);
        let own = claim(&mut s, 1)[0].clone();
        for other in [
            Scope {
                project_id: "p2".into(),
                goal_id: "g1".into(),
            },
            Scope {
                project_id: "p1".into(),
                goal_id: "g2".into(),
            },
        ] {
            let foreign = ScopedLease {
                scope: other.clone(),
                lease: own.lease,
            };
            reject(&mut s, req(3, ok(foreign)), ExecutionError::WrongScope);
            reject(
                &mut s,
                Request {
                    scope: other,
                    id: 3,
                    command: Command::Pause,
                },
                ExecutionError::WrongScope,
            );
        }
        run(&mut s, ok(own));
        assert_eq!(s.jobs()[0].state, Phase::Done);
    }

    #[test]
    fn pause_blocks_claims_but_accepts_current_completions() {
        let mut s = runner(2);
        run(&mut s, Command::Start);
        let leases = claim(&mut s, 2);
        run(&mut s, Command::Pause);
        assert_eq!(s.status(), RunStatus::Paused);
        assert_eq!(s.running_count(), 2);
        reject(
            &mut s,
            req(4, Command::ClaimReady { available_slots: 2 }),
            ExecutionError::InvalidTransition("claim_ready"),
        );
        run(&mut s, ok(leases[0].clone()));
        assert_eq!(s.status(), RunStatus::Paused);
        assert_eq!(s.running_count(), 1);
        run(&mut s, Command::Resume);
        let more = claim(&mut s, 2);
        assert_eq!(more.len(), 1);
        assert_eq!(more[0].lease.id, 3);
        assert_eq!(s.running_count(), 2);
    }

    #[test]
    fn stopped_or_failed_jobs_require_explicit_retry_and_reject_stale_callbacks() {
        let mut s = runner(1);
        run(&mut s, Command::Start);
        let first = claim(&mut s, 1)[0].clone();
        run(
            &mut s,
            Command::Stop {
                job_id: 1,
                reason: "canceled".into(),
            },
        );
        reject(
            &mut s,
            req(4, ok(first.clone())),
            ExecutionError::Scheduler(ScheduleError::StaleLease(first.lease)),
        );
        run(&mut s, Command::Retry { job_id: 1 });
        let second = claim(&mut s, 1)[0].clone();
        assert_eq!(second.lease, Lease { id: 1, attempt: 2 });
        reject(
            &mut s,
            req(6, ok(first.clone())),
            ExecutionError::Scheduler(ScheduleError::StaleLease(first.lease)),
        );
        run(
            &mut s,
            Command::Complete {
                lease: second.clone(),
                completion: Completion::Failure {
                    error: "synthetic failure".into(),
                },
            },
        );
        assert_eq!(s.jobs()[0].state, Phase::Failed);
        run(&mut s, Command::Retry { job_id: 1 });
        let third = claim(&mut s, 1)[0].clone();
        assert_eq!(third.lease.attempt, 3);
        reject(
            &mut s,
            req(9, ok(second.clone())),
            ExecutionError::Scheduler(ScheduleError::StaleLease(second.lease)),
        );
        run(&mut s, ok(third));
        assert_eq!(s.jobs()[0].state, Phase::Done);
        assert_eq!(s.jobs()[0].attempt, 3);
        assert_eq!(s.jobs()[0].output, "synthetic result");
    }

    #[test]
    fn restart_roundtrip_and_recovery_never_duplicate_claims() {
        let mut s = runner(2);
        run(&mut s, Command::Start);
        let leases = claim(&mut s, 2);
        let json = serde_json::to_string(&s).unwrap();
        let mut restored: Execution = serde_json::from_str(&json).unwrap();
        assert_eq!(s, restored);
        let recovery = run(&mut restored, Command::Recover);
        assert_eq!(
            recovery.event.kind,
            EventKind::Recovered {
                stopped: vec![1, 2],
                paused: true
            }
        );
        assert!(recovery.claims.is_empty());
        assert_eq!(restored.status(), RunStatus::Paused);
        assert_eq!(
            restored.jobs().iter().map(|j| j.state).collect::<Vec<_>>(),
            vec![
                Phase::Stopped,
                Phase::Stopped,
                Phase::Queued,
                Phase::Queued,
                Phase::Queued
            ]
        );
        assert_eq!(restored.running_count(), 0);
        assert_eq!(
            restored.apply(req(2, Command::ClaimReady { available_slots: 2 })),
            Ok(Disposition::Replay { command_id: 2 })
        );
        reject(
            &mut restored,
            req(4, ok(leases[0].clone())),
            ExecutionError::Scheduler(ScheduleError::StaleLease(leases[0].lease)),
        );
        reject(
            &mut restored,
            req(4, Command::ClaimReady { available_slots: 2 }),
            ExecutionError::InvalidTransition("claim_ready"),
        );
        run(&mut restored, Command::Retry { job_id: 1 });
        run(&mut restored, Command::Resume);
        let restarted = claim(&mut restored, 2);
        assert_eq!(
            restarted.iter().map(|l| l.lease).collect::<Vec<_>>(),
            vec![Lease { id: 1, attempt: 2 }, Lease { id: 3, attempt: 1 }]
        );
        assert_eq!(restored.jobs()[1].state, Phase::Stopped); // not implicitly retried
        assert_eq!(
            restored.apply(req(3, Command::Recover)),
            Ok(Disposition::Replay { command_id: 3 })
        );
        assert_eq!(restored.running_count(), 2);
    }

    #[test]
    fn recovering_an_unstarted_goal_keeps_it_idle() {
        let mut s = runner(2);
        let event = run(&mut s, Command::Recover);
        assert_eq!(
            event.event.kind,
            EventKind::Recovered {
                stopped: vec![],
                paused: false
            }
        );
        assert_eq!(s.status(), RunStatus::NotStarted);
        assert!(!s.paused());
        reject(
            &mut s,
            req(2, Command::ClaimReady { available_slots: 2 }),
            ExecutionError::InvalidTransition("not_started"),
        );
        run(&mut s, Command::Start);
        assert_eq!(s.running_count(), 0);
    }

    #[test]
    fn bounded_windows_never_reapply_evicted_command_ids() {
        let mut s = runner(1);
        let rounds = MAX_EVENTS + 5;
        for _ in 0..rounds {
            run(&mut s, Command::Recover);
        }
        assert_eq!(s.commands.len(), MAX_COMMANDS);
        assert_eq!(s.events().len(), MAX_EVENTS);
        assert_eq!(s.last_command_id(), rounds as u64);
        assert_eq!(
            s.events().front().unwrap().id,
            (rounds - MAX_EVENTS + 1) as u64
        );
        let retained = (rounds - MAX_COMMANDS + 1) as u64;
        assert_eq!(
            s.apply(req(retained, Command::Recover)),
            Ok(Disposition::Replay {
                command_id: retained
            })
        );
        reject(
            &mut s,
            req(retained, Command::Start),
            ExecutionError::ConflictingCommand(retained),
        );
        reject(
            &mut s,
            req(retained - 1, Command::Recover),
            ExecutionError::ExpiredCommand(retained - 1),
        );
        reject(
            &mut s,
            req(1, Command::Start),
            ExecutionError::ExpiredCommand(1),
        );
        assert_eq!(
            serde_json::from_str::<Execution>(&serde_json::to_string(&s).unwrap()).unwrap(),
            s
        );
        run(&mut s, Command::Start);
        assert_eq!(s.status(), RunStatus::Active);
    }

    #[test]
    fn tampered_snapshot_is_rejected_at_deserialization() {
        let mut s = runner(1);
        run(&mut s, Command::Start);
        claim(&mut s, 1);
        let value = serde_json::to_value(&s).unwrap();
        for (key, invalid) in [
            ("capacity", serde_json::json!(0)),
            ("lastCommandId", serde_json::json!(100)),
            ("paused", serde_json::json!("yes")),
            ("commands", serde_json::json!([])),
            ("events", serde_json::json!([])),
            ("scope", serde_json::json!({"projectId":"","goalId":"g"})),
        ] {
            let mut modified = value.clone();
            modified[key] = invalid;
            assert!(
                serde_json::from_value::<Execution>(modified).is_err(),
                "{key}"
            );
        }
        let mut altered = value.clone();
        altered["jobs"][0]["attempt"] = serde_json::json!(0);
        assert!(serde_json::from_value::<Execution>(altered).is_err());
        let mut altered = value.clone();
        altered["events"][1]["kind"]["leases"][0]["id"] = serde_json::json!(999);
        assert!(serde_json::from_value::<Execution>(altered).is_err());
        let mut altered = value.clone();
        altered["commands"][1]["command"]["kind"] = serde_json::json!("pause");
        assert!(serde_json::from_value::<Execution>(altered).is_err());
    }

    #[test]
    fn invalid_operations_do_not_consume_command_id_and_payload_is_bounded() {
        let mut s = runner(1);
        reject(
            &mut s,
            req(1, Command::Pause),
            ExecutionError::InvalidTransition("not_started"),
        );
        run(&mut s, Command::Start);
        reject(
            &mut s,
            req(2, Command::Start),
            ExecutionError::InvalidTransition("start"),
        );
        reject(
            &mut s,
            req(2, Command::Resume),
            ExecutionError::InvalidTransition("resume"),
        );
        reject(
            &mut s,
            req(2, Command::ClaimReady { available_slots: 9 }),
            ExecutionError::InvalidCapacity,
        );
        reject(
            &mut s,
            req(
                2,
                Command::Stop {
                    job_id: 1,
                    reason: " ".into(),
                },
            ),
            ExecutionError::EmptyReason,
        );
        let lease = claim(&mut s, 1)[0].clone();
        reject(
            &mut s,
            req(
                3,
                Command::Complete {
                    lease: lease.clone(),
                    completion: Completion::Success {
                        output: "x".repeat(scheduler::MAX_OUTPUT_UNITS + 1),
                    },
                },
            ),
            ExecutionError::PayloadTooLarge,
        );
        run(
            &mut s,
            Command::Complete {
                lease,
                completion: Completion::Success { output: " ".into() },
            },
        );
        assert_eq!(s.jobs()[0].state, Phase::Failed);
        assert!(!s.jobs()[0].error.is_empty());
    }

    #[test]
    fn atomic_wave_does_not_partially_lease_if_later_start_fails() {
        let mut s = runner(2);
        run(&mut s, Command::Start);
        // This can't arise in ordinary tests without billions of retries;
        // simulate attempt exhaustion in the second selected job.
        s.jobs[1].attempt = u32::MAX;
        reject(
            &mut s,
            req(2, Command::ClaimReady { available_slots: 2 }),
            ExecutionError::Scheduler(ScheduleError::AttemptOverflow(2)),
        );
        assert_eq!(s.running_count(), 0);
        assert_eq!(s.jobs()[0].attempt, 0);
    }
}
