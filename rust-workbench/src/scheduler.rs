//! Deterministic, side-effect-free scheduling and attempt-scoped transitions.
//!
//! The host owns serialization, provider authorization, concurrency locking,
//! persistence and external calls. Under that lock, calculate ready work,
//! authorize each selected job, issue its lease, and persist all changes
//! successfully *before* dispatching it. A completion must carry the exact
//! lease and be scoped to the same project/goal. In particular, the numeric
//! lease never authorizes an external call or a different goal's work.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;

pub type JobId = u32;

/// Matches the legacy team's permitted concurrent workload.
pub const MAX_PARALLELISM: usize = 8;
/// Legacy C# output size is measured in UTF-16 code units.
pub const MAX_OUTPUT_UNITS: usize = 64_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Plan,
    #[default]
    Work,
    Review,
    Summary,
    Chat,
    Revision,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Queued,
    Running,
    Done,
    Failed,
    Stopped,
}

/// An immutable task description plus its mutable execution state.
/// IDs are positive and unique *within a goal*; dependencies refer to
/// other jobs in that same goal. The graph need not be stored in order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: JobId,
    pub step: Step,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub input: String,
    #[serde(default)]
    pub depends: Vec<JobId>,
    #[serde(default)]
    pub state: Phase,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub replaces: JobId,
    #[serde(default)]
    pub feedback: String,
}

impl Job {
    pub fn new(id: JobId, step: Step, depends: Vec<JobId>) -> Self {
        Self {
            id,
            step,
            title: String::new(),
            owner: String::new(),
            input: String::new(),
            depends,
            state: Phase::Queued,
            attempt: 0,
            output: String::new(),
            error: String::new(),
            replaces: 0,
            feedback: String::new(),
        }
    }
}

/// Token scoped to a single goal. Attempt increases on each dispatch, so
/// delayed callbacks from canceled attempts cannot overwrite later work.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lease {
    pub id: JobId,
    pub attempt: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ScheduleError {
    InvalidJobId,
    DuplicateJobId(JobId),
    UnknownJob(JobId),
    MissingDependency {
        id: JobId,
        depends_on: JobId,
    },
    DuplicateDependency {
        id: JobId,
        depends_on: JobId,
    },
    SelfDependency(JobId),
    Cycle,
    UnsatisfiedDependency {
        id: JobId,
        depends_on: JobId,
    },
    InvalidParallelism(usize),
    InvalidGoalId,
    DuplicateGoalId(String),
    InvalidTransition {
        id: JobId,
        state: Phase,
        action: &'static str,
    },
    StaleLease(Lease),
    AttemptOverflow(JobId),
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use ScheduleError::*;
        match self {
            InvalidJobId => write!(f, "任务编号必须为正整数。"),
            DuplicateJobId(id) => write!(f, "任务编号 {id} 重复。"),
            UnknownJob(id) => write!(f, "找不到任务 {id}。"),
            MissingDependency { id, depends_on } => write!(f, "任务 {id} 缺少依赖 {depends_on}。"),
            DuplicateDependency { id, depends_on } => {
                write!(f, "任务 {id} 重复依赖 {depends_on}。")
            }
            SelfDependency(id) => write!(f, "任务 {id} 不能依赖自身。"),
            Cycle => write!(f, "任务依赖存在循环。"),
            UnsatisfiedDependency { id, depends_on } => {
                write!(f, "任务 {id} 的依赖 {depends_on} 尚未完成。")
            }
            InvalidParallelism(limit) => write!(f, "并发上限 {limit} 超过 {MAX_PARALLELISM}。"),
            InvalidGoalId => write!(f, "目标编号无效。"),
            DuplicateGoalId(_) => write!(f, "目标编号重复。"),
            InvalidTransition { id, state, action } => {
                write!(f, "任务 {id} 现处于 {state:?}，不能执行 {action}。")
            }
            StaleLease(Lease { id, attempt }) => {
                write!(f, "任务 {id} 的第 {attempt} 次执行租约已失效。")
            }
            AttemptOverflow(id) => write!(f, "任务 {id} 执行次数超出范围。"),
        }
    }
}

impl Error for ScheduleError {}

type Result<T> = std::result::Result<T, ScheduleError>;

fn index(jobs: &[Job]) -> Result<BTreeMap<JobId, &Job>> {
    let mut found = BTreeMap::new();
    for job in jobs {
        if job.id == 0 {
            return Err(ScheduleError::InvalidJobId);
        }
        if found.insert(job.id, job).is_some() {
            return Err(ScheduleError::DuplicateJobId(job.id));
        }
    }
    Ok(found)
}

/// Validate every reference and detect cycles without recursion (Kahn's
/// algorithm). Returns a deterministic topological order, ascending ID when
/// multiple zero-indegree jobs are available.
pub fn topological_order(jobs: &[Job]) -> Result<Vec<JobId>> {
    let map = index(jobs)?;
    let mut indegree: BTreeMap<JobId, usize> = BTreeMap::new();
    let mut successors: BTreeMap<JobId, Vec<JobId>> = BTreeMap::new();
    for (&id, job) in &map {
        let mut deps = BTreeSet::new();
        for &depends_on in &job.depends {
            if depends_on == id {
                return Err(ScheduleError::SelfDependency(id));
            }
            if !map.contains_key(&depends_on) {
                return Err(ScheduleError::MissingDependency { id, depends_on });
            }
            if !deps.insert(depends_on) {
                return Err(ScheduleError::DuplicateDependency { id, depends_on });
            }
            successors.entry(depends_on).or_default().push(id);
        }
        indegree.insert(id, deps.len());
    }
    let mut available: BTreeSet<JobId> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(&id, _)| id)
        .collect();
    let mut order = Vec::with_capacity(jobs.len());
    while let Some(id) = available.pop_first() {
        order.push(id);
        if let Some(children) = successors.get(&id) {
            for child in children {
                // Constructed above, so child always has a nonzero indegree.
                let count = indegree.get_mut(child).expect("indegree exists");
                *count -= 1;
                if *count == 0 {
                    available.insert(*child);
                }
            }
        }
    }
    if order.len() != jobs.len() {
        Err(ScheduleError::Cycle)
    } else {
        Ok(order)
    }
}

/// Validates the structure; an empty graph represents a goal not yet planned.
pub fn validate_dag(jobs: &[Job]) -> Result<()> {
    topological_order(jobs).map(|_| ())
}

/// The scheduler must not dispatch from corrupt state (e.g. a job marked
/// completed or running while its prerequisite has not completed).
fn checked_index(jobs: &[Job]) -> Result<BTreeMap<JobId, &Job>> {
    validate_dag(jobs)?;
    let map = index(jobs)?;
    for job in map.values() {
        if matches!(job.state, Phase::Running | Phase::Done) {
            require_dependencies(job, &map)?;
        }
    }
    Ok(map)
}

fn require_dependencies(job: &Job, map: &BTreeMap<JobId, &Job>) -> Result<()> {
    for &depends_on in &job.depends {
        // Safe only after whole DAG validation.
        if map[&depends_on].state != Phase::Done {
            return Err(ScheduleError::UnsatisfiedDependency {
                id: job.id,
                depends_on,
            });
        }
    }
    Ok(())
}

/// Ready jobs in legacy priority order: chat requests first within the goal;
/// all other queues use ascending ID. Failed/stopped jobs and all their
/// unfinished descendants remain blocked until the user explicitly retries.
fn ready_ids(map: &BTreeMap<JobId, &Job>) -> Vec<JobId> {
    let mut ready: Vec<_> = map
        .values()
        .filter(|job| job.state == Phase::Queued && require_dependencies(job, map).is_ok())
        .map(|job| (job.step != Step::Chat, job.id))
        .collect();
    ready.sort_unstable();
    ready.into_iter().map(|(_, id)| id).collect()
}

fn check_limit(limit: usize) -> Result<()> {
    if limit > MAX_PARALLELISM {
        Err(ScheduleError::InvalidParallelism(limit))
    } else {
        Ok(())
    }
}

/// Computes the next batch for a single goal without mutating it. The limit
/// is a *total* running cap, not the number of new starts. Pausing prevents
/// dispatch but does not stop an in-flight run. Reducing the concurrency cap
/// below the count already running simply yields no new work.
pub fn ready_jobs(jobs: &[Job], paused: bool, limit: usize) -> Result<Vec<JobId>> {
    check_limit(limit)?;
    let map = checked_index(jobs)?;
    let running = map
        .values()
        .filter(|job| job.state == Phase::Running)
        .count();
    if paused {
        return Ok(vec![]);
    }
    Ok(ready_ids(&map)
        .into_iter()
        .take(limit.saturating_sub(running))
        .collect())
}

/// The host passes goals in its intended priority order (typically newest
/// first, matching the previous workbench). Paused goals still occupy slots
/// for their in-flight work. Duplicate job IDs *across* goals are allowed.
#[derive(Clone, Copy, Debug)]
pub struct GoalQueue<'a> {
    pub goal_id: &'a str,
    pub jobs: &'a [Job],
    pub paused: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadyJob {
    pub goal_id: String,
    pub id: JobId,
}

/// Selects a batch under one global *project-wide* cap across every goal.
/// All goal graphs are checked, including those paused, before any work is
/// returned; an invalid graph cannot lead to partial dispatch.
pub fn ready_project(goals: &[GoalQueue<'_>], limit: usize) -> Result<Vec<ReadyJob>> {
    check_limit(limit)?;
    let mut occupied = 0usize;
    let mut seen = BTreeSet::new();
    let mut ready_by_goal = Vec::with_capacity(goals.len());
    for goal in goals {
        if goal.goal_id.is_empty()
            || goal.goal_id.trim() != goal.goal_id
            || goal.goal_id.chars().any(char::is_control)
        {
            return Err(ScheduleError::InvalidGoalId);
        }
        if !seen.insert(goal.goal_id) {
            return Err(ScheduleError::DuplicateGoalId(goal.goal_id.to_owned()));
        }
        let map = checked_index(goal.jobs)?;
        occupied = occupied.saturating_add(
            map.values()
                .filter(|job| job.state == Phase::Running)
                .count(),
        );
        if !goal.paused {
            ready_by_goal.push((goal.goal_id, ready_ids(&map)));
        }
    }
    let mut remaining = limit.saturating_sub(occupied);
    let mut ready = vec![];
    for (goal_id, ids) in ready_by_goal {
        for id in ids.into_iter().take(remaining) {
            ready.push(ReadyJob {
                goal_id: goal_id.to_owned(),
                id,
            });
            remaining -= 1;
        }
        if remaining == 0 {
            break;
        }
    }
    Ok(ready)
}

fn job_mut(jobs: &mut [Job], id: JobId) -> Result<&mut Job> {
    jobs.iter_mut()
        .find(|j| j.id == id)
        .ok_or(ScheduleError::UnknownJob(id))
}

fn transition_error(job: &Job, action: &'static str) -> ScheduleError {
    ScheduleError::InvalidTransition {
        id: job.id,
        state: job.state,
        action,
    }
}

/// Lease a ready job. The host must enforce the paused/parallelism conditions
/// from ready_jobs/ready_project and provider permissions under the same lock.
pub fn start(jobs: &mut [Job], id: JobId) -> Result<Lease> {
    let map = checked_index(jobs)?;
    let selected = map.get(&id).ok_or(ScheduleError::UnknownJob(id))?;
    if selected.state != Phase::Queued {
        return Err(transition_error(selected, "start"));
    }
    require_dependencies(selected, &map)?;
    let attempt = selected
        .attempt
        .checked_add(1)
        .ok_or(ScheduleError::AttemptOverflow(id))?;
    let job = job_mut(jobs, id)?;
    job.attempt = attempt;
    job.state = Phase::Running;
    job.error.clear();
    job.output.clear();
    Ok(Lease { id, attempt })
}

/// Finalize only the currently running attempt. Stale or duplicate callback
/// leases fail without modifying any job. Invalid success payloads become
/// failed jobs: no dependent may consume an empty or oversized result.
pub fn complete(
    jobs: &mut [Job],
    lease: Lease,
    result: std::result::Result<String, String>,
) -> Result<()> {
    checked_index(jobs)?;
    let job = job_mut(jobs, lease.id)?;
    if lease.attempt == 0 || job.state != Phase::Running || job.attempt != lease.attempt {
        return Err(ScheduleError::StaleLease(lease));
    }
    match result {
        Ok(output)
            if !output.trim().is_empty() && output.encode_utf16().count() <= MAX_OUTPUT_UNITS =>
        {
            job.state = Phase::Done;
            job.output = output.trim().to_owned();
            job.error.clear();
        }
        result => {
            job.state = Phase::Failed;
            job.output.clear();
            job.error = match result {
                Err(message) if !message.trim().is_empty() => message,
                Err(_) => "调用失败，请检查连接、工具版本和返回格式。".to_owned(),
                Ok(_) => "返回内容为空或超过 64000 字。".to_owned(),
            };
        }
    }
    Ok(())
}

/// Explicit cancellation of queued or running jobs. The host must also abort
/// the actual in-flight call where possible; any late callback is rejected.
pub fn stop(jobs: &mut [Job], id: JobId, reason: impl Into<String>) -> Result<()> {
    checked_index(jobs)?;
    let job = job_mut(jobs, id)?;
    if !matches!(job.state, Phase::Queued | Phase::Running) {
        return Err(transition_error(job, "stop"));
    }
    job.state = Phase::Stopped;
    job.error = reason.into();
    job.output.clear();
    Ok(())
}

/// Explicit requeue, only of failed/stopped jobs; the next lease increments
/// the attempt count. Successful jobs are immutable: rework must append jobs.
pub fn retry(jobs: &mut [Job], id: JobId) -> Result<()> {
    checked_index(jobs)?;
    let job = job_mut(jobs, id)?;
    if !matches!(job.state, Phase::Failed | Phase::Stopped) {
        return Err(transition_error(job, "retry"));
    }
    if job.attempt == u32::MAX {
        return Err(ScheduleError::AttemptOverflow(id));
    }
    job.state = Phase::Queued;
    job.error.clear();
    job.output.clear();
    Ok(())
}

/// Stop interrupted runs on startup without retrying or losing queued work.
/// Returns whether the host should pause the goal for user confirmation.
/// The caller persists this change and the goal's paused flag atomically.
pub fn recover_interrupted(jobs: &mut [Job]) -> Result<bool> {
    checked_index(jobs)?;
    let must_pause = jobs
        .iter()
        .any(|job| matches!(job.state, Phase::Queued | Phase::Running));
    for job in jobs {
        if job.state == Phase::Running {
            job.state = Phase::Stopped;
            job.error = "上次执行中断，确认后可以重试。".to_owned();
            job.output.clear();
        }
    }
    Ok(must_pause)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: JobId, depends: &[JobId]) -> Job {
        Job::new(id, Step::Work, depends.to_vec())
    }

    fn finish(jobs: &mut [Job], id: JobId) -> Lease {
        let lease = start(jobs, id).unwrap();
        complete(jobs, lease, Ok(format!("output #{id}"))).unwrap();
        lease
    }

    #[test]
    fn validates_arbitrary_order_diamond_and_reports_all_invalid_shapes() {
        let jobs = vec![job(4, &[2, 3]), job(2, &[1]), job(3, &[1]), job(1, &[])];
        assert_eq!(topological_order(&jobs), Ok(vec![1, 2, 3, 4]));
        assert_eq!(validate_dag(&[]), Ok(()));
        assert_eq!(
            validate_dag(&[job(0, &[])]),
            Err(ScheduleError::InvalidJobId)
        );
        assert_eq!(
            validate_dag(&[job(1, &[]), job(1, &[])]),
            Err(ScheduleError::DuplicateJobId(1))
        );
        assert_eq!(
            validate_dag(&[job(3, &[4])]),
            Err(ScheduleError::MissingDependency {
                id: 3,
                depends_on: 4
            })
        );
        assert_eq!(
            validate_dag(&[job(3, &[3])]),
            Err(ScheduleError::SelfDependency(3))
        );
        assert_eq!(
            validate_dag(&[job(9, &[1, 1]), job(1, &[])]),
            Err(ScheduleError::DuplicateDependency {
                id: 9,
                depends_on: 1
            })
        );
        assert_eq!(
            validate_dag(&[job(1, &[2]), job(2, &[1]), job(3, &[])]),
            Err(ScheduleError::Cycle)
        );
    }

    #[test]
    fn wide_and_deep_graphs_are_iterative() {
        let jobs: Vec<_> = (1..=4_000)
            .map(|id| {
                if id == 1 {
                    job(id, &[])
                } else {
                    job(id, &[id - 1])
                }
            })
            .collect();
        // Explicitly check boundaries and all nodes without recursive descent.
        let order = topological_order(&jobs).unwrap();
        assert_eq!(order.len(), 4_000);
        assert_eq!(order.first(), Some(&1));
        assert_eq!(order.last(), Some(&4_000));
    }

    #[test]
    fn deterministic_and_bounded_ready_selection() {
        let mut jobs = vec![
            job(11, &[2]),
            job(6, &[]),
            job(3, &[]),
            job(2, &[]),
            Job::new(10, Step::Chat, vec![]),
        ];
        assert_eq!(ready_jobs(&jobs, false, 3), Ok(vec![10, 2, 3]));
        assert_eq!(ready_jobs(&jobs, true, 3), Ok(vec![]));
        let lease = start(&mut jobs, 10).unwrap();
        assert_eq!(ready_jobs(&jobs, false, 3), Ok(vec![2, 3]));
        assert_eq!(ready_jobs(&jobs, false, 1), Ok(vec![]));
        assert_eq!(ready_jobs(&jobs, false, 0), Ok(vec![]));
        assert_eq!(
            ready_jobs(&jobs, false, 9),
            Err(ScheduleError::InvalidParallelism(9))
        );
        finish(&mut jobs, 2);
        assert_eq!(ready_jobs(&jobs, false, 3), Ok(vec![3, 6]));
        complete(&mut jobs, lease, Ok("chat".into())).unwrap();
        assert_eq!(ready_jobs(&jobs, false, 3), Ok(vec![3, 6, 11]));
    }

    #[test]
    fn review_and_summary_wait_for_all_parents() {
        let mut jobs = vec![
            job(1, &[]),
            Job::new(2, Step::Review, vec![1]),
            job(3, &[]),
            Job::new(4, Step::Summary, vec![2, 3]),
        ];
        assert_eq!(ready_jobs(&jobs, false, 4), Ok(vec![1, 3]));
        finish(&mut jobs, 3);
        assert_eq!(ready_jobs(&jobs, false, 4), Ok(vec![1]));
        finish(&mut jobs, 1);
        assert_eq!(ready_jobs(&jobs, false, 4), Ok(vec![2]));
        finish(&mut jobs, 2);
        assert_eq!(ready_jobs(&jobs, false, 4), Ok(vec![4]));
        finish(&mut jobs, 4);
        assert_eq!(ready_jobs(&jobs, false, 4), Ok(vec![]));
    }

    #[test]
    fn project_uses_one_cap_even_when_goals_paused_and_local_ids_repeat() {
        let mut paused = vec![job(1, &[]), job(2, &[])];
        let queued = vec![job(1, &[]), Job::new(2, Step::Chat, vec![])];
        start(&mut paused, 1).unwrap();
        let goals = [
            GoalQueue {
                goal_id: "new",
                jobs: &queued,
                paused: false,
            },
            GoalQueue {
                goal_id: "old",
                jobs: &paused,
                paused: true,
            },
        ];
        assert_eq!(
            ready_project(&goals, 2),
            Ok(vec![ReadyJob {
                goal_id: "new".into(),
                id: 2
            }])
        );
        assert_eq!(ready_project(&goals, 1), Ok(vec![]));
        assert!(matches!(
            ready_project(&[goals[0], goals[0]], 2),
            Err(ScheduleError::DuplicateGoalId(_))
        ));
        let invalid = vec![job(99, &[42])];
        assert!(
            ready_project(
                &[
                    goals[0],
                    GoalQueue {
                        goal_id: "invalid",
                        jobs: &invalid,
                        paused: true
                    }
                ],
                2
            )
            .is_err()
        );
    }

    #[test]
    fn blocked_dependency_retry_and_terminal_immutability() {
        let mut jobs = vec![job(1, &[]), job(2, &[1])];
        let snapshot = jobs.clone();
        assert_eq!(
            start(&mut jobs, 2),
            Err(ScheduleError::UnsatisfiedDependency {
                id: 2,
                depends_on: 1
            })
        );
        assert_eq!(jobs, snapshot);
        let lease = start(&mut jobs, 1).unwrap();
        complete(&mut jobs, lease, Err("provider failed".into())).unwrap();
        assert_eq!(jobs[0].state, Phase::Failed);
        assert_eq!(ready_jobs(&jobs, false, 2), Ok(vec![]));
        retry(&mut jobs, 1).unwrap();
        let current = finish(&mut jobs, 1);
        assert_eq!(current.attempt, 2);
        assert_eq!(ready_jobs(&jobs, false, 2), Ok(vec![2]));
        let snapshot = jobs.clone();
        assert!(retry(&mut jobs, 1).is_err());
        assert!(stop(&mut jobs, 1, "bad").is_err());
        assert!(start(&mut jobs, 1).is_err());
        assert!(complete(&mut jobs, current, Ok("duplicate".into())).is_err());
        assert_eq!(jobs, snapshot);
    }

    #[test]
    fn stale_canceled_callback_cannot_overwrite_retried_job() {
        let mut jobs = vec![job(1, &[])];
        let lease = start(&mut jobs, 1).unwrap();
        stop(&mut jobs, 1, "cancel").unwrap();
        assert_eq!(
            complete(&mut jobs, lease, Ok("late".into())),
            Err(ScheduleError::StaleLease(lease))
        );
        retry(&mut jobs, 1).unwrap();
        let next_lease = start(&mut jobs, 1).unwrap();
        assert_eq!(next_lease.attempt, 2);
        assert!(complete(&mut jobs, lease, Err("late".into())).is_err());
        assert_eq!(jobs[0].state, Phase::Running);
        complete(&mut jobs, next_lease, Ok(" current ".into())).unwrap();
        assert!(complete(&mut jobs, lease, Ok("late".into())).is_err());
        assert_eq!(jobs[0].output, "current");
        assert!(jobs[0].error.is_empty());
    }

    #[test]
    fn stop_queued_and_resume_keeps_attempts_explicit() {
        let mut jobs = vec![job(1, &[]), job(2, &[])];
        stop(&mut jobs, 1, "cancel before dispatch").unwrap();
        assert_eq!(jobs[0].attempt, 0);
        assert_eq!(ready_jobs(&jobs, false, 2), Ok(vec![2]));
        retry(&mut jobs, 1).unwrap();
        assert_eq!(start(&mut jobs, 1).unwrap().attempt, 1);
        assert!(retry(&mut jobs, 1).is_err());
    }

    #[test]
    fn recovery_preserves_completed_and_queued_work() {
        let mut jobs = vec![job(1, &[]), job(2, &[1]), job(3, &[2])];
        finish(&mut jobs, 1);
        let lease = start(&mut jobs, 2).unwrap();
        assert_eq!(recover_interrupted(&mut jobs), Ok(true));
        assert_eq!(
            jobs.iter().map(|job| job.state).collect::<Vec<_>>(),
            vec![Phase::Done, Phase::Stopped, Phase::Queued]
        );
        assert_eq!(jobs[1].attempt, 1);
        assert!(complete(&mut jobs, lease, Ok("late".into())).is_err());
        assert_eq!(ready_jobs(&jobs, true, 2), Ok(vec![]));
        retry(&mut jobs, 2).unwrap();
        assert_eq!(ready_jobs(&jobs, false, 2), Ok(vec![2]));
        finish(&mut jobs, 2);
        finish(&mut jobs, 3);
        assert_eq!(recover_interrupted(&mut jobs), Ok(false));
    }

    #[test]
    fn rejects_corrupt_persisted_state_and_attempt_overflow_without_mutation() {
        let mut jobs = vec![job(1, &[]), job(2, &[1])];
        jobs[1].state = Phase::Done;
        assert!(ready_jobs(&jobs, false, 3).is_err());
        assert!(start(&mut jobs, 1).is_err());
        assert!(recover_interrupted(&mut jobs).is_err());
        jobs[1].state = Phase::Queued;
        jobs[0].attempt = u32::MAX;
        let snapshot = jobs.clone();
        assert_eq!(start(&mut jobs, 1), Err(ScheduleError::AttemptOverflow(1)));
        assert_eq!(jobs, snapshot);
    }

    #[test]
    fn rejects_empty_or_overlong_outputs_with_no_dependency_progress() {
        let mut jobs = vec![job(1, &[]), job(2, &[1])];
        for payload in ["   ".into(), "😀".repeat(MAX_OUTPUT_UNITS / 2 + 1)] {
            let lease = start(&mut jobs, 1).unwrap();
            complete(&mut jobs, lease, Ok(payload)).unwrap();
            assert_eq!(jobs[0].state, Phase::Failed);
            assert!(jobs[0].output.is_empty());
            assert_eq!(ready_jobs(&jobs, false, 2), Ok(vec![]));
            retry(&mut jobs, 1).unwrap();
        }
        let lease = start(&mut jobs, 1).unwrap();
        complete(&mut jobs, lease, Ok("😀".repeat(MAX_OUTPUT_UNITS / 2))).unwrap();
        assert_eq!(jobs[0].state, Phase::Done);
    }

    #[test]
    fn legacy_wire_fields_and_roundtrip() {
        let text = r#"{"id":7,"step":"chat","title":"测试","depends":[],"state":"queued"}"#;
        let job: Job = serde_json::from_str(text).unwrap();
        assert_eq!(job.step, Step::Chat);
        assert_eq!(job.attempt, 0);
        assert_eq!(job.title, "测试");
        let roundtrip: Job = serde_json::from_str(&serde_json::to_string(&job).unwrap()).unwrap();
        assert_eq!(roundtrip, job);
    }
}
