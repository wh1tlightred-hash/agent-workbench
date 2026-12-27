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
use std::{
    collections::{BTreeMap, VecDeque},
    error::Error,
    fmt,
};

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

// This witness validates the bounded semantic history, not cryptographic
// authenticity. Full histories replay exactly from pristine states; a
// truncated suffix is checked backward using possible predecessor phases.
const QUEUED: u8 = 1;
const RUNNING: u8 = 2;
const DONE: u8 = 4;
const FAILED: u8 = 8;
const STOPPED: u8 = 16;
const FALSE: u8 = 1;
const TRUE: u8 = 2;
const INTERRUPTED: &str = "上次执行中断，确认后可以重试。";

fn phase_bit(p: Phase) -> u8 {
    match p {
        Phase::Queued => QUEUED,
        Phase::Running => RUNNING,
        Phase::Done => DONE,
        Phase::Failed => FAILED,
        Phase::Stopped => STOPPED,
    }
}
/// Match scheduler::complete's actual compact result, including trimmed
/// success text and its fail-closed treatment of empty output.
fn completion_projection(c: &Completion) -> (Phase, &str, &str) {
    match c {
        Completion::Success { output } if !output.trim().is_empty() => {
            (Phase::Done, output.trim(), "")
        }
        Completion::Success { .. } => (Phase::Failed, "", "返回内容为空或超过 64000 字。"),
        Completion::Failure { error } => (Phase::Failed, "", error),
    }
}
fn witness(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(ExecutionError::InvalidSnapshot)
    }
}
fn narrow(value: &mut u8, allowed: u8) -> Result<()> {
    *value &= allowed;
    witness(*value != 0)
}
#[derive(Clone, Copy)]
struct HistoricalJob {
    phases: u8,
    attempt: u32,
}
/// A bounded set of possible total RUNNING counts at one historical
/// boundary. Per-job masks alone can pick different occupying jobs at two
/// consecutive events. Carry this count across the actual transitions so an
/// empty claim, pause, resume or retry cannot invent a released slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RunningWitness(u16);
impl RunningWitness {
    fn any(capacity: usize) -> Self {
        // scheduler::MAX_PARALLELISM is 8; all counts fit in nine bits.
        debug_assert!(capacity <= scheduler::MAX_PARALLELISM);
        Self((1u16 << (capacity + 1)) - 1)
    }
    fn exact(count: usize) -> Self {
        debug_assert!(count <= scheduler::MAX_PARALLELISM);
        Self(1u16 << count)
    }
    fn intersect(&mut self, other: Self) -> Result<()> {
        self.0 &= other.0;
        witness(self.0 != 0)
    }
    fn restrict(&mut self, min: usize, max: usize) -> Result<()> {
        witness(min <= max && min <= scheduler::MAX_PARALLELISM)?;
        let max = max.min(scheduler::MAX_PARALLELISM);
        let mut bits = 0;
        for n in min..=max {
            bits |= 1u16 << n;
        }
        self.intersect(Self(bits))
    }
    fn min(self) -> usize {
        debug_assert!(self.0 != 0);
        self.0.trailing_zeros() as usize
    }
    fn max(self) -> usize {
        debug_assert!(self.0 != 0);
        u16::BITS as usize - 1 - self.0.leading_zeros() as usize
    }
    /// Translate surviving counts by actual event deltas. Stop may release
    /// one running slot or stop a queued job, so it has two candidates.
    fn translate(&mut self, deltas: &[isize], capacity: usize) -> Result<()> {
        let mut bits = 0;
        for n in 0..=capacity {
            if self.0 & (1u16 << n) == 0 {
                continue;
            }
            for &delta in deltas {
                if let Some(next) = n.checked_add_signed(delta).filter(|&v| v <= capacity) {
                    bits |= 1u16 << next;
                }
            }
        }
        self.0 = bits;
        witness(bits != 0)
    }
}

struct HistoryGraph {
    indexes: BTreeMap<JobId, usize>,
    depends: Vec<Vec<usize>>,
    order: Vec<usize>,
}
impl HistoryGraph {
    fn new(jobs: &[Job]) -> Self {
        let indexes: BTreeMap<_, _> = jobs.iter().enumerate().map(|(i, j)| (j.id, i)).collect();
        let depends = jobs
            .iter()
            .map(|j| j.depends.iter().map(|id| indexes[id]).collect())
            .collect();
        let mut order: Vec<_> = (0..jobs.len()).collect();
        order.sort_unstable_by_key(|&i| (jobs[i].step != scheduler::Step::Chat, jobs[i].id));
        Self {
            indexes,
            depends,
            order,
        }
    }
    fn index(&self, id: JobId) -> usize {
        self.indexes[&id]
    }
    fn dependencies_done(&self, state: &[HistoricalJob], i: usize) -> bool {
        self.depends[i].iter().all(|&d| state[d].phases == DONE)
    }
    fn require_dependencies(&self, state: &mut [HistoricalJob], i: usize) -> Result<()> {
        for &d in &self.depends[i] {
            narrow(&mut state[d].phases, DONE)?;
        }
        Ok(())
    }
    /// At every witnessed point, known running/done jobs require complete
    /// prerequisites; queued/failed/stopped ambiguity is handled conservatively.
    fn consistent(&self, state: &mut [HistoricalJob], capacity: usize) -> Result<()> {
        // Repeat only while bits are removed (bounded by 5 phases/job).
        loop {
            let before: u32 = state.iter().map(|j| j.phases.count_ones()).sum();
            for i in 0..state.len() {
                if state[i].attempt == 0 {
                    narrow(&mut state[i].phases, QUEUED | STOPPED)?;
                }
                if state[i].attempt == u32::MAX {
                    // Retry refuses exhausted stopped/failed jobs. A claim
                    // can reach MAX only in a running/terminal phase.
                    narrow(&mut state[i].phases, !QUEUED)?;
                }
                if self.depends[i].iter().any(|&d| state[d].phases & DONE == 0) {
                    narrow(&mut state[i].phases, !(RUNNING | DONE))?;
                }
                if state[i].phases & !(RUNNING | DONE) == 0 {
                    self.require_dependencies(state, i)?;
                }
            }
            let definite_running = state.iter().filter(|j| j.phases == RUNNING).count();
            witness(definite_running <= capacity)?;
            if definite_running == capacity {
                for job in state.iter_mut().filter(|j| j.phases != RUNNING) {
                    narrow(&mut job.phases, !RUNNING)?;
                }
            }
            if before == state.iter().map(|j| j.phases.count_ones()).sum::<u32>() {
                return Ok(());
            }
        }
    }

    /// Propagate count and per-job phase constraints until neither shrinks.
    /// This cannot fabricate a count when multiple stopped predecessors are
    /// ambiguous. At most 5 bits/job plus 9 count bits are removed.
    fn constrain_running(
        &self,
        state: &mut [HistoricalJob],
        occupied: &mut RunningWitness,
        capacity: usize,
    ) -> Result<()> {
        loop {
            let before: u32 = state.iter().map(|j| j.phases.count_ones()).sum();
            let counts_before = *occupied;
            self.consistent(state, capacity)?;
            let definite = state.iter().filter(|j| j.phases == RUNNING).count();
            let possible = state.iter().filter(|j| j.phases & RUNNING != 0).count();
            occupied.restrict(definite, possible.min(capacity))?;
            if occupied.max() == definite {
                for job in state.iter_mut().filter(|j| j.phases != RUNNING) {
                    narrow(&mut job.phases, !RUNNING)?;
                }
            }
            if occupied.min() == possible {
                for job in state.iter_mut().filter(|j| j.phases & RUNNING != 0) {
                    narrow(&mut job.phases, RUNNING)?;
                }
            }
            if before == state.iter().map(|j| j.phases.count_ones()).sum::<u32>()
                && counts_before == *occupied
            {
                return Ok(());
            }
        }
    }

    /// Constrain one valid pre-claim witness. Treat QUEUED|RUNNING as a
    /// possible occupied slot, never as a definite free slot. Conversely a
    /// full definite wave rules out all other possible running jobs.
    /// The deterministic ready prefix matters independently of the cap.
    fn constrain_claim(
        &self,
        state: &mut [HistoricalJob],
        leases: &[Lease],
        offered_slots: Option<usize>,
        capacity: usize,
        occupied: &mut RunningWitness,
    ) -> Result<()> {
        let selected: Vec<_> = leases.iter().map(|l| self.index(l.id)).collect();
        let max_pre_running = capacity
            .checked_sub(selected.len())
            .ok_or(ExecutionError::InvalidSnapshot)?;
        witness(offered_slots.is_none_or(|slots| selected.len() <= slots))?;
        occupied.restrict(0, max_pre_running)?;
        for &idx in &selected {
            narrow(&mut state[idx].phases, QUEUED)?;
            self.require_dependencies(state, idx)?;
        }
        loop {
            let before: u32 = state.iter().map(|j| j.phases.count_ones()).sum();
            let counts_before = *occupied;
            self.constrain_running(state, occupied, capacity)?;
            let mut next = selected.iter().copied().peekable();
            let mut omitted_ready = false;
            let mut after_prefix = Vec::new();
            for idx in self.order.iter().copied() {
                if next.peek() == Some(&idx) {
                    next.next();
                } else if next.peek().is_some() {
                    // An omitted higher-priority job cannot be ready if a
                    // lower-priority one was selected.
                    if self.dependencies_done(state, idx) {
                        narrow(&mut state[idx].phases, !QUEUED)?;
                    }
                } else {
                    after_prefix.push(idx);
                    if state[idx].phases == QUEUED && self.dependencies_done(state, idx) {
                        omitted_ready = true;
                    }
                }
            }
            witness(next.next().is_none())?;
            // Host offering more slots while a known-ready job is omitted
            // proves that the local cap was exactly full after this claim.
            // Keep the proof as a count even if no one job can be singled out.
            if offered_slots.is_some_and(|slots| slots > selected.len()) {
                if omitted_ready {
                    occupied.intersect(RunningWitness::exact(max_pre_running))?;
                } else if occupied.max() < max_pre_running {
                    for idx in after_prefix {
                        if self.dependencies_done(state, idx) {
                            narrow(&mut state[idx].phases, !QUEUED)?;
                        }
                    }
                }
            }
            self.constrain_running(state, occupied, capacity)?;
            if before == state.iter().map(|j| j.phases.count_ones()).sum::<u32>()
                && counts_before == *occupied
            {
                return Ok(());
            }
        }
    }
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
    pub(crate) fn recorded_command(&self, id: u64) -> Option<&Command> {
        self.commands
            .iter()
            .find(|record| record.id == id)
            .map(|record| &record.command)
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
        let graph = HistoryGraph::new(&self.jobs);
        if self.last_command_id <= MAX_EVENTS as u64 {
            self.validate_full_history(&graph)
        } else {
            self.validate_retained_tail(&graph)
        }
    }

    fn retained_command(&self, event_index: usize) -> Option<&Command> {
        event_index
            .checked_sub(self.events.len() - self.commands.len())
            .and_then(|i| self.commands.get(i))
            .map(|r| &r.command)
    }

    fn validate_full_history(&self, graph: &HistoryGraph) -> Result<()> {
        let mut history = vec![
            HistoricalJob {
                phases: QUEUED,
                attempt: 0
            };
            self.jobs.len()
        ];
        let mut known_output: Vec<Option<&str>> = vec![Some(""); self.jobs.len()];
        let mut known_error = known_output.clone();
        let (mut started, mut paused) = (false, false);
        for (i, event) in self.events.iter().enumerate() {
            let command = self.retained_command(i);
            let finished = history.iter().all(|j| j.phases == DONE);
            witness(
                started || matches!(event.kind, EventKind::Started | EventKind::Recovered { .. }),
            )?;
            match &event.kind {
                EventKind::Started => {
                    witness(!started)?;
                    started = true;
                }
                EventKind::Claimed { leases } => {
                    witness(!paused && !finished)?;
                    let running = history.iter().filter(|j| j.phases == RUNNING).count();
                    let ready: Vec<_> = graph
                        .order
                        .iter()
                        .copied()
                        .filter(|&idx| {
                            history[idx].phases == QUEUED && graph.dependencies_done(&history, idx)
                        })
                        .take(self.capacity.saturating_sub(running))
                        .collect();
                    witness(leases.len() <= ready.len())?;
                    if let Some(Command::ClaimReady { available_slots }) = command {
                        witness(leases.len() == ready.len().min(*available_slots))?;
                    }
                    for (&idx, lease) in ready.iter().zip(leases) {
                        let job = &mut history[idx];
                        witness(
                            self.jobs[idx].id == lease.id
                                && job.attempt.checked_add(1) == Some(lease.attempt),
                        )?;
                        *job = HistoricalJob {
                            phases: RUNNING,
                            attempt: lease.attempt,
                        };
                        known_output[idx] = Some("");
                        known_error[idx] = Some("");
                    }
                }
                EventKind::Completed { lease, state } => {
                    let idx = graph.index(lease.id);
                    let job = &mut history[idx];
                    witness(job.phases == RUNNING && job.attempt == lease.attempt)?;
                    job.phases = phase_bit(*state);
                    match command {
                        Some(Command::Complete { completion, .. }) => {
                            let (expected, output, error) = completion_projection(completion);
                            witness(*state == expected)?;
                            known_output[idx] = Some(output);
                            known_error[idx] = Some(error);
                        }
                        _ => {
                            known_output[idx] = if *state == Phase::Done {
                                None
                            } else {
                                Some("")
                            };
                            known_error[idx] = if *state == Phase::Failed {
                                None
                            } else {
                                Some("")
                            };
                        }
                    }
                }
                EventKind::Paused => {
                    witness(!paused && !finished)?;
                    paused = true;
                }
                EventKind::Resumed => {
                    witness(paused && !finished)?;
                    paused = false;
                }
                EventKind::Stopped { job_id } => {
                    let idx = graph.index(*job_id);
                    witness(matches!(history[idx].phases, QUEUED | RUNNING))?;
                    history[idx].phases = STOPPED;
                    known_output[idx] = Some("");
                    known_error[idx] = match command {
                        Some(Command::Stop { reason, .. }) => Some(reason),
                        _ => None,
                    };
                }
                EventKind::Retried { job_id } => {
                    let idx = graph.index(*job_id);
                    witness(
                        matches!(history[idx].phases, FAILED | STOPPED)
                            && history[idx].attempt < u32::MAX,
                    )?;
                    history[idx].phases = QUEUED;
                    known_output[idx] = Some("");
                    known_error[idx] = Some("");
                }
                EventKind::Recovered {
                    stopped,
                    paused: after,
                } => {
                    let mut expected: Vec<_> = history
                        .iter()
                        .enumerate()
                        .filter(|(_, j)| j.phases == RUNNING)
                        .map(|(idx, _)| self.jobs[idx].id)
                        .collect();
                    expected.sort_unstable();
                    witness(&expected == stopped)?;
                    paused |=
                        started && history.iter().any(|j| matches!(j.phases, QUEUED | RUNNING));
                    witness(paused == *after)?;
                    for id in stopped {
                        let idx = graph.index(*id);
                        history[idx].phases = STOPPED;
                        known_output[idx] = Some("");
                        known_error[idx] = Some(INTERRUPTED);
                    }
                }
            }
        }
        witness(self.started == started && self.paused == paused)?;
        for (idx, job) in self.jobs.iter().enumerate() {
            witness(
                history[idx].attempt == job.attempt && history[idx].phases == phase_bit(job.state),
            )?;
            witness(
                known_output[idx].is_none_or(|v| v == job.output)
                    && known_error[idx].is_none_or(|v| v == job.error),
            )?;
        }
        Ok(())
    }

    fn validate_retained_tail(&self, graph: &HistoryGraph) -> Result<()> {
        let mut history: Vec<_> = self
            .jobs
            .iter()
            .map(|j| HistoricalJob {
                phases: phase_bit(j.state),
                attempt: j.attempt,
            })
            .collect();
        let mut current_payload = vec![true; history.len()];
        let mut started = self.started;
        let mut paused = if self.paused { TRUE } else { FALSE };
        let mut occupied = RunningWitness::exact(self.running_count());
        let mut count_boundaries = vec![RunningWitness::any(self.capacity); self.events.len() + 1];
        count_boundaries[self.events.len()] = occupied;
        for (i, event) in self.events.iter().enumerate().rev() {
            graph.constrain_running(&mut history, &mut occupied, self.capacity)?;
            count_boundaries[i + 1].intersect(occupied)?;
            let after_event = occupied;
            let command = self.retained_command(i);
            witness(started || matches!(event.kind, EventKind::Recovered { .. }))?;
            match &event.kind {
                EventKind::Started => {
                    witness(started)?;
                    started = false;
                    occupied.intersect(RunningWitness::exact(0))?;
                    narrow(&mut paused, FALSE)?;
                    for j in &mut history {
                        witness(j.attempt == 0)?;
                        narrow(&mut j.phases, QUEUED)?;
                    }
                }
                EventKind::Claimed { leases } => {
                    narrow(&mut paused, FALSE)?;
                    witness(history.iter().any(|j| j.phases != DONE))?;
                    for lease in leases {
                        let idx = graph.index(lease.id);
                        witness(history[idx].attempt == lease.attempt)?;
                        narrow(&mut history[idx].phases, RUNNING)?;
                        graph.require_dependencies(&mut history, idx)?;
                        history[idx].phases = QUEUED;
                        history[idx].attempt = history[idx]
                            .attempt
                            .checked_sub(1)
                            .ok_or(ExecutionError::InvalidSnapshot)?;
                        current_payload[idx] = false;
                    }
                    let offered = match command {
                        Some(Command::ClaimReady { available_slots }) => Some(*available_slots),
                        _ => None,
                    };
                    occupied.translate(&[-(leases.len() as isize)], self.capacity)?;
                    graph.constrain_claim(
                        &mut history,
                        leases,
                        offered,
                        self.capacity,
                        &mut occupied,
                    )?;
                }
                EventKind::Completed { lease, state } => {
                    let idx = graph.index(lease.id);
                    witness(history[idx].attempt == lease.attempt)?;
                    narrow(&mut history[idx].phases, phase_bit(*state))?;
                    if let Some(Command::Complete { completion, .. }) = command {
                        let (expected, output, error) = completion_projection(completion);
                        witness(*state == expected)?;
                        if current_payload[idx] {
                            witness(
                                self.jobs[idx].output == output && self.jobs[idx].error == error,
                            )?;
                        }
                    }
                    history[idx].phases = RUNNING;
                    occupied.translate(&[1], self.capacity)?;
                    graph.require_dependencies(&mut history, idx)?;
                    current_payload[idx] = false;
                }
                EventKind::Paused => {
                    witness(history.iter().any(|j| j.phases != DONE))?;
                    narrow(&mut paused, TRUE)?;
                    paused = FALSE;
                }
                EventKind::Resumed => {
                    witness(history.iter().any(|j| j.phases != DONE))?;
                    narrow(&mut paused, FALSE)?;
                    paused = TRUE;
                }
                EventKind::Stopped { job_id } => {
                    let idx = graph.index(*job_id);
                    narrow(&mut history[idx].phases, STOPPED)?;
                    if current_payload[idx] {
                        if let Some(Command::Stop { reason, .. }) = command {
                            witness(&self.jobs[idx].error == reason)?;
                        }
                    }
                    history[idx].phases = if history[idx].attempt == 0 {
                        QUEUED
                    } else {
                        QUEUED | RUNNING
                    };
                    let deltas: &[isize] = if history[idx].attempt == 0 {
                        &[0]
                    } else if history[idx].attempt == u32::MAX {
                        &[1]
                    } else {
                        &[0, 1]
                    };
                    occupied.translate(deltas, self.capacity)?;
                    current_payload[idx] = false;
                }
                EventKind::Retried { job_id } => {
                    let idx = graph.index(*job_id);
                    narrow(&mut history[idx].phases, QUEUED)?;
                    witness(history[idx].attempt < u32::MAX)?;
                    history[idx].phases = if history[idx].attempt == 0 {
                        STOPPED
                    } else {
                        STOPPED | FAILED
                    };
                    current_payload[idx] = false;
                }
                EventKind::Recovered {
                    stopped,
                    paused: after,
                } => {
                    narrow(&mut paused, if *after { TRUE } else { FALSE })?;
                    occupied.intersect(RunningWitness::exact(0))?;
                    occupied = RunningWitness::exact(stopped.len());
                    witness(stopped.windows(2).all(|pair| pair[0] < pair[1]))?;
                    if !started {
                        witness(stopped.is_empty() && !*after)?;
                        for j in &mut history {
                            witness(j.attempt == 0)?;
                            narrow(&mut j.phases, QUEUED)?;
                        }
                    } else {
                        // No job may be running immediately after recovery.
                        for j in &mut history {
                            narrow(&mut j.phases, !RUNNING)?;
                        }
                        for id in stopped {
                            witness(*after)?;
                            let idx = graph.index(*id);
                            narrow(&mut history[idx].phases, STOPPED)?;
                            if current_payload[idx] {
                                witness(self.jobs[idx].error == INTERRUPTED)?;
                            }
                            history[idx].phases = RUNNING;
                            current_payload[idx] = false;
                        }
                        if !*after {
                            // If recovery didn't pause, no queued/interrupted
                            // jobs could have existed and it was not paused.
                            for j in &mut history {
                                narrow(&mut j.phases, !(QUEUED | RUNNING))?;
                            }
                            paused = FALSE;
                        } else if history.iter().any(|j| j.phases & (QUEUED | RUNNING) != 0) {
                            paused = TRUE | FALSE;
                        } else {
                            paused = TRUE;
                        }
                    }
                }
            }
            graph.constrain_running(&mut history, &mut occupied, self.capacity)?;
            if let EventKind::Stopped { job_id } = &event.kind {
                // If dependency/count propagation fixes the stopped
                // job's prior phase, retain the exact corresponding delta.
                let mut refined = after_event;
                let deltas: &[isize] = match history[graph.index(*job_id)].phases {
                    QUEUED => &[0],
                    RUNNING => &[1],
                    _ => &[0, 1],
                };
                refined.translate(deltas, self.capacity)?;
                occupied.intersect(refined)?;
                graph.constrain_running(&mut history, &mut occupied, self.capacity)?;
            }
            count_boundaries[i] = occupied;
        }
        // The unknown prefix must have enough commands to account for the
        // surviving attempts. It cannot fabricate future work or a start.
        let prefix = self.last_command_id - self.events.len() as u64;
        if !started {
            narrow(&mut paused, FALSE)?;
            for j in &mut history {
                witness(j.attempt == 0)?;
                narrow(&mut j.phases, QUEUED)?;
            }
        } else {
            witness(prefix > 0)?;
            witness(history.iter().all(|j| u64::from(j.attempt) <= prefix))?;
            let total: u128 = history.iter().map(|j| u128::from(j.attempt)).sum();
            witness(total <= u128::from(prefix) * self.capacity as u128)?;
        }
        // Reverse analysis is deliberately conservative where an action can
        // have two predecessors. Replaying the bounded suffix forwards
        // propagates exact phases from earlier retained claims/retries to
        // later capacity checks, ruling out impossible correlated waves.
        self.validate_tail_forward(graph, history, started, paused, occupied, &count_boundaries)
    }

    fn validate_tail_forward(
        &self,
        graph: &HistoryGraph,
        mut history: Vec<HistoricalJob>,
        mut started: bool,
        mut paused: u8,
        mut occupied: RunningWitness,
        count_boundaries: &[RunningWitness],
    ) -> Result<()> {
        for (i, event) in self.events.iter().enumerate() {
            occupied.intersect(count_boundaries[i])?;
            graph.constrain_running(&mut history, &mut occupied, self.capacity)?;
            witness(
                started || matches!(event.kind, EventKind::Started | EventKind::Recovered { .. }),
            )?;
            match &event.kind {
                EventKind::Started => {
                    witness(!started)?;
                    occupied.intersect(RunningWitness::exact(0))?;
                    narrow(&mut paused, FALSE)?;
                    for job in &mut history {
                        witness(job.attempt == 0)?;
                        narrow(&mut job.phases, QUEUED)?;
                    }
                    started = true;
                }
                EventKind::Claimed { leases } => {
                    narrow(&mut paused, FALSE)?;
                    witness(history.iter().any(|j| j.phases != DONE))?;
                    let offered = match self.retained_command(i) {
                        Some(Command::ClaimReady { available_slots }) => Some(*available_slots),
                        _ => None,
                    };
                    graph.constrain_claim(
                        &mut history,
                        leases,
                        offered,
                        self.capacity,
                        &mut occupied,
                    )?;
                    for lease in leases {
                        let job = &mut history[graph.index(lease.id)];
                        witness(job.attempt.checked_add(1) == Some(lease.attempt))?;
                        job.attempt = lease.attempt;
                        job.phases = RUNNING;
                    }
                    occupied.translate(&[leases.len() as isize], self.capacity)?;
                }
                EventKind::Completed { lease, state } => {
                    let idx = graph.index(lease.id);
                    witness(history[idx].attempt == lease.attempt)?;
                    narrow(&mut history[idx].phases, RUNNING)?;
                    graph.require_dependencies(&mut history, idx)?;
                    graph.constrain_running(&mut history, &mut occupied, self.capacity)?;
                    history[idx].phases = phase_bit(*state);
                    occupied.translate(&[-1], self.capacity)?;
                }
                EventKind::Stopped { job_id } => {
                    let idx = graph.index(*job_id);
                    narrow(&mut history[idx].phases, QUEUED | RUNNING)?;
                    graph.constrain_running(&mut history, &mut occupied, self.capacity)?;
                    let deltas: &[isize] = match history[idx].phases {
                        QUEUED => &[0],
                        RUNNING => &[-1],
                        _ => &[0, -1],
                    };
                    occupied.translate(deltas, self.capacity)?;
                    history[idx].phases = STOPPED;
                }
                EventKind::Retried { job_id } => {
                    let job = &mut history[graph.index(*job_id)];
                    witness(job.attempt < u32::MAX)?;
                    narrow(&mut job.phases, STOPPED | FAILED)?;
                    job.phases = QUEUED;
                }
                EventKind::Paused => {
                    witness(history.iter().any(|j| j.phases != DONE))?;
                    narrow(&mut paused, FALSE)?;
                    paused = TRUE;
                }
                EventKind::Resumed => {
                    witness(history.iter().any(|j| j.phases != DONE))?;
                    narrow(&mut paused, TRUE)?;
                    paused = FALSE;
                }
                EventKind::Recovered {
                    stopped,
                    paused: after,
                } => {
                    occupied.intersect(RunningWitness::exact(stopped.len()))?;
                    if !started {
                        witness(stopped.is_empty() && !*after)?;
                        narrow(&mut paused, FALSE)?;
                        for j in &mut history {
                            witness(j.attempt == 0)?;
                            narrow(&mut j.phases, QUEUED)?;
                        }
                    } else {
                        // The stopped list is exhaustive, not a sample of
                        // running jobs. Preserve queued/other possibilities.
                        for (idx, job) in history.iter_mut().enumerate() {
                            let stopped_here = stopped.binary_search(&self.jobs[idx].id).is_ok();
                            narrow(
                                &mut job.phases,
                                if stopped_here { RUNNING } else { !RUNNING },
                            )?;
                        }
                        graph.constrain_running(&mut history, &mut occupied, self.capacity)?;
                        if *after {
                            if paused & TRUE == 0 {
                                let mut candidates = history
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, j)| j.phases & (QUEUED | RUNNING) != 0)
                                    .map(|(idx, _)| idx);
                                let first =
                                    candidates.next().ok_or(ExecutionError::InvalidSnapshot)?;
                                if candidates.next().is_none() {
                                    narrow(&mut history[first].phases, QUEUED | RUNNING)?;
                                }
                            }
                        } else {
                            narrow(&mut paused, FALSE)?;
                            for j in &mut history {
                                narrow(&mut j.phases, !(QUEUED | RUNNING))?;
                            }
                        }
                        for id in stopped {
                            history[graph.index(*id)].phases = STOPPED;
                        }
                        paused = if *after { TRUE } else { FALSE };
                    }
                    occupied = RunningWitness::exact(0);
                }
            }
            occupied.intersect(count_boundaries[i + 1])?;
            graph.constrain_running(&mut history, &mut occupied, self.capacity)?;
        }
        witness(started == self.started)?;
        narrow(&mut paused, if self.paused { TRUE } else { FALSE })?;
        for (idx, job) in self.jobs.iter().enumerate() {
            witness(history[idx].attempt == job.attempt)?;
            narrow(&mut history[idx].phases, phase_bit(job.state))?;
        }
        occupied.intersect(RunningWitness::exact(self.running_count()))?;
        graph.constrain_running(&mut history, &mut occupied, self.capacity)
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
    fn full_history_rejects_forged_attempts_claim_prefix_and_payload() {
        let mut state = Execution::new(
            scope(),
            vec![
                Job::new(1, Step::Work, vec![]),
                Job::new(2, Step::Work, vec![]),
            ],
            2,
        )
        .unwrap();
        state.apply(req(1, Command::Start)).unwrap();
        let Disposition::Applied(r) = state
            .apply(req(2, Command::ClaimReady { available_slots: 1 }))
            .unwrap()
        else {
            panic!("claim")
        };
        let saved = serde_json::to_value(&state).unwrap();
        let mut forged = saved.clone();
        forged["jobs"][0]["attempt"] = 2.into();
        assert!(serde_json::from_value::<Execution>(forged).is_err());
        let mut forged = saved;
        forged["events"][1]["kind"]["leases"][0]["id"] = 2.into();
        forged["jobs"][0]["state"] = "queued".into();
        forged["jobs"][0]["attempt"] = 0.into();
        forged["jobs"][1]["state"] = "running".into();
        forged["jobs"][1]["attempt"] = 1.into();
        assert!(serde_json::from_value::<Execution>(forged).is_err());
        state
            .apply(req(
                3,
                Command::Complete {
                    lease: r.claims[0].clone(),
                    completion: Completion::Success {
                        output: "observed".into(),
                    },
                },
            ))
            .unwrap();
        let mut forged = serde_json::to_value(&state).unwrap();
        forged["jobs"][0]["output"] = "forged".into();
        assert!(serde_json::from_value::<Execution>(forged).is_err());
    }

    // Review P1: the first truncation occurs just after a stop, whose
    // reverse predecessor can be queued OR running. Only one target slot
    // was free at event 256 even though the project offered two slots.
    fn rolling_stop_boundary() -> Execution {
        let mut state = Execution::new(
            scope(),
            (1..=4).map(|id| Job::new(id, Step::Work, vec![])).collect(),
            2,
        )
        .unwrap();
        run(&mut state, Command::Start);
        for _ in 2..=253 {
            assert!(claim(&mut state, 0).is_empty());
        }
        let first = claim(&mut state, 2);
        assert_eq!(
            first.iter().map(|l| l.lease.id).collect::<Vec<_>>(),
            vec![1, 2]
        );
        run(&mut state, ok(first[0].clone()));
        let next = claim(&mut state, 2);
        assert_eq!(next.iter().map(|l| l.lease.id).collect::<Vec<_>>(), vec![3]);
        assert_eq!(state.last_command_id(), MAX_EVENTS as u64);
        state
    }

    #[test]
    fn first_rolling_stop_does_not_invent_capacity_for_prior_claim() {
        let mut state = rolling_stop_boundary();
        let receipt = run(
            &mut state,
            Command::Stop {
                job_id: 2,
                reason: "review reproduction".into(),
            },
        );
        assert_eq!(receipt.event.id, MAX_EVENTS as u64 + 1);
        assert_eq!(state.jobs()[1].state, Phase::Stopped);
        assert_eq!(state.jobs()[2].state, Phase::Running);
        assert_eq!(state.jobs()[3].state, Phase::Queued);
        assert_eq!(
            serde_json::from_value::<Execution>(serde_json::to_value(&state).unwrap()).unwrap(),
            state
        );
        let old = ScopedLease {
            scope: scope(),
            lease: Lease { id: 2, attempt: 1 },
        };
        run(&mut state, Command::Recover);
        assert_eq!(state.running_count(), 0);
        assert_eq!(state.status(), RunStatus::Paused);
        reject(
            &mut state,
            req(MAX_EVENTS as u64 + 3, ok(old)),
            ExecutionError::Scheduler(ScheduleError::StaleLease(Lease { id: 2, attempt: 1 })),
        );
    }

    #[test]
    fn rolling_stop_rejects_forged_underclaim_and_overclaim() {
        let mut state = rolling_stop_boundary();
        run(
            &mut state,
            Command::Stop {
                job_id: 2,
                reason: "stopped".into(),
            },
        );
        let saved = serde_json::to_value(&state).unwrap();
        let mut missing = saved.clone();
        let claim_event = missing["events"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|event| event["id"] == serde_json::json!(256))
            .unwrap();
        claim_event["kind"]["leases"] = serde_json::json!([]);
        missing["jobs"][2]["state"] = "queued".into();
        missing["jobs"][2]["attempt"] = 0.into();
        assert!(serde_json::from_value::<Execution>(missing).is_err());

        let mut extra = saved;
        let claim_event = extra["events"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|event| event["id"] == serde_json::json!(256))
            .unwrap();
        claim_event["kind"]["leases"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"id":4,"attempt":1}));
        extra["jobs"][3]["state"] = "running".into();
        extra["jobs"][3]["attempt"] = 1.into();
        // Final running count is two after stopping 2, but the forged
        // earlier claim would have had three active jobs at target cap two.
        assert!(serde_json::from_value::<Execution>(extra).is_err());
    }

    #[test]
    fn forward_tail_rejects_correlated_capacity_overflow_hidden_by_two_later_stops() {
        let mut state = Execution::new(
            scope(),
            (1..=5).map(|id| Job::new(id, Step::Work, vec![])).collect(),
            3,
        )
        .unwrap();
        run(&mut state, Command::Start);
        for _ in 2..=253 {
            assert!(claim(&mut state, 0).is_empty());
        }
        let first = claim(&mut state, 3);
        run(&mut state, ok(first[0].clone()));
        let next = claim(&mut state, 3);
        assert_eq!(next.iter().map(|l| l.lease.id).collect::<Vec<_>>(), vec![4]);
        for id in [2, 3] {
            run(
                &mut state,
                Command::Stop {
                    job_id: id,
                    reason: "synthetic".into(),
                },
            );
        }
        let mut forged = serde_json::to_value(&state).unwrap();
        let claim_event = forged["events"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|event| event["id"] == serde_json::json!(256))
            .unwrap();
        claim_event["kind"]["leases"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"id":5,"attempt":1}));
        forged["jobs"][4]["state"] = "running".into();
        forged["jobs"][4]["attempt"] = 1.into();
        // The earlier actual claim proves both incumbents were running;
        // reverse-only uncertain-occupancy masks don't correlate them.
        assert!(serde_json::from_value::<Execution>(forged).is_err());
    }

    #[test]
    fn truncated_adjacent_claims_cannot_invent_a_released_slot() {
        let mut state = Execution::new(
            scope(),
            (1..=4).map(|id| Job::new(id, Step::Work, vec![])).collect(),
            2,
        )
        .unwrap();
        run(&mut state, Command::Start);
        assert_eq!(
            claim(&mut state, 2)
                .iter()
                .map(|l| l.lease.id)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        for (stopped, next) in [(1, 3), (2, 4)] {
            run(
                &mut state,
                Command::Stop {
                    job_id: stopped,
                    reason: "synthetic".into(),
                },
            );
            assert_eq!(
                claim(&mut state, 1)
                    .iter()
                    .map(|l| l.lease.id)
                    .collect::<Vec<_>>(),
                vec![next]
            );
        }
        run(
            &mut state,
            Command::Stop {
                job_id: 3,
                reason: "synthetic".into(),
            },
        );
        for id in 1..=3 {
            run(&mut state, Command::Retry { job_id: id });
        }
        assert_eq!(state.last_command_id(), 10);
        for _ in 11..=262 {
            assert!(claim(&mut state, 0).is_empty());
        }
        let next = claim(&mut state, 1);
        assert_eq!(next[0].lease, Lease { id: 1, attempt: 2 });
        for id in 2..=4 {
            run(
                &mut state,
                Command::Stop {
                    job_id: id,
                    reason: "synthetic".into(),
                },
            );
        }
        assert_eq!(state.last_command_id(), 266);
        let saved = serde_json::to_value(&state).unwrap();
        assert_eq!(
            serde_json::from_value::<Execution>(saved.clone()).unwrap(),
            state
        );
        // Only alter the host's offered slot count. Event262 is still empty
        // despite an eligible job1. It now needs two existing occupied
        // slots. The immediate claim263 needs a slot free.
        let mut forged = saved;
        let record = forged["commands"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|record| record["id"] == serde_json::json!(262))
            .unwrap();
        record["command"]["availableSlots"] = 1.into();
        assert!(serde_json::from_value::<Execution>(forged).is_err());
    }

    #[test]
    fn retained_tail_accepts_mixed_real_waves_with_ambiguous_stop_predecessors() {
        for cap in [1, 2, 4, 8] {
            let mut state = Execution::new(
                scope(),
                (1..=12)
                    .map(|id| {
                        Job::new(
                            id,
                            if id % 5 == 0 { Step::Chat } else { Step::Work },
                            vec![],
                        )
                    })
                    .collect(),
                cap,
            )
            .unwrap();
            run(&mut state, Command::Start);
            let mut seed = 17u32;
            for _ in 0..400 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let jobs = state.jobs();
                let running: Vec<_> = jobs
                    .iter()
                    .filter(|j| j.state == Phase::Running)
                    .map(|j| Lease {
                        id: j.id,
                        attempt: j.attempt,
                    })
                    .collect();
                let queued: Vec<_> = jobs
                    .iter()
                    .filter(|j| j.state == Phase::Queued)
                    .map(|j| j.id)
                    .collect();
                let stopped: Vec<_> = jobs
                    .iter()
                    .filter(|j| matches!(j.state, Phase::Stopped | Phase::Failed))
                    .map(|j| j.id)
                    .collect();
                let chosen = match seed % 7 {
                    0 if !running.is_empty() => Command::Stop {
                        job_id: running[0].id,
                        reason: "synthetic stop".into(),
                    },
                    1 if !queued.is_empty() => Command::Stop {
                        job_id: queued[0],
                        reason: "synthetic stop queued".into(),
                    },
                    2 if !stopped.is_empty() => Command::Retry { job_id: stopped[0] },
                    3 if !running.is_empty() => Command::Complete {
                        lease: ScopedLease {
                            scope: scope(),
                            lease: running[0],
                        },
                        completion: Completion::Failure {
                            error: "synthetic".into(),
                        },
                    },
                    4 => Command::Recover,
                    5 if !state.paused() => Command::Pause,
                    _ if state.paused() => Command::Resume,
                    _ => Command::ClaimReady {
                        available_slots: (seed as usize % scheduler::MAX_PARALLELISM) + 1,
                    },
                };
                run(&mut state, chosen);
                let restored =
                    serde_json::from_value::<Execution>(serde_json::to_value(&state).unwrap())
                        .unwrap();
                assert_eq!(restored, state);
            }
        }
    }

    #[test]
    fn retained_real_retry_and_recovery_cycles_roundtrip() {
        let mut state = Execution::new(scope(), vec![Job::new(1, Step::Work, vec![])], 1).unwrap();
        run(&mut state, Command::Start);
        for n in 0..(MAX_EVENTS / 3 + 6) {
            let lease = claim(&mut state, 1).remove(0);
            if n % 3 == 0 {
                run(&mut state, Command::Recover);
                assert!(state.paused());
                run(&mut state, Command::Retry { job_id: 1 });
                run(&mut state, Command::Resume);
            } else if n % 3 == 1 {
                run(
                    &mut state,
                    Command::Complete {
                        lease,
                        completion: Completion::Failure {
                            error: "synthetic".into(),
                        },
                    },
                );
                run(&mut state, Command::Retry { job_id: 1 });
            } else {
                run(
                    &mut state,
                    Command::Stop {
                        job_id: 1,
                        reason: "synthetic".into(),
                    },
                );
                run(&mut state, Command::Retry { job_id: 1 });
            }
            let restored =
                serde_json::from_value::<Execution>(serde_json::to_value(&state).unwrap()).unwrap();
            assert_eq!(restored, state);
        }
        assert!(state.last_command_id() > MAX_EVENTS as u64);
        let lease = claim(&mut state, 1).remove(0);
        run(
            &mut state,
            Command::Complete {
                lease,
                completion: Completion::Success {
                    output: "  final result  ".into(),
                },
            },
        );
        assert_eq!(state.jobs()[0].output, "final result");
    }

    #[test]
    fn retained_suffix_rejects_claim_attempt_inflation_and_forged_recovery() {
        let mut state = Execution::new(scope(), vec![Job::new(1, Step::Work, vec![])], 1).unwrap();
        for id in 1..=MAX_EVENTS as u64 + 1 {
            state.apply(req(id, Command::Recover)).unwrap();
        }
        let id = state.next_command_id().unwrap();
        state.apply(req(id, Command::Start)).unwrap();
        state
            .apply(req(id + 1, Command::ClaimReady { available_slots: 1 }))
            .unwrap();
        state.apply(req(id + 2, Command::Recover)).unwrap();
        assert!(serde_json::from_value::<Execution>(serde_json::to_value(&state).unwrap()).is_ok());
        let mut forged = serde_json::to_value(&state).unwrap();
        forged["jobs"][0]["attempt"] = 2.into();
        assert!(serde_json::from_value::<Execution>(forged).is_err());
        let mut forged = serde_json::to_value(&state).unwrap();
        forged["jobs"][0]["error"] = "fabricated".into();
        assert!(serde_json::from_value::<Execution>(forged).is_err());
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
    fn corrupt_attempt_overflow_is_rejected_before_any_wave_leases() {
        let mut s = runner(2);
        run(&mut s, Command::Start);
        // This can't arise in ordinary tests without billions of retries;
        // simulate attempt exhaustion in the second selected job.
        s.jobs[1].attempt = u32::MAX;
        reject(
            &mut s,
            req(2, Command::ClaimReady { available_slots: 2 }),
            ExecutionError::InvalidSnapshot,
        );
        assert_eq!(s.running_count(), 0);
        assert_eq!(s.jobs()[0].attempt, 0);
    }
}
