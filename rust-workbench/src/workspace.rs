//! Local demo state. The legacy project database is never opened by this workspace.
use crate::execution::{
    self, Command, Completion, EventKind, Execution, ExecutionError, RunStatus, ScopedLease,
    Transition,
};
use crate::scheduler::{self, Job, Phase, Step};
use crate::service::RequestLedger;
use crate::store::{MAX_SNAPSHOT_BYTES, Revision, Store, StoreError};
use crate::{milestones, policy::Provider, team};
use serde::{Deserialize, Serialize};

const MAX_GOALS: usize = 500;
const MAX_EVENTS: usize = 12_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub id: u32,
    pub name: String,
    pub role: String,
    pub provider: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    pub id: u32,
    pub title: String,
    pub status: String,
    pub jobs: Vec<Job>,
    #[serde(default)]
    pub team_snapshot: Option<team::Team>,
    #[serde(default)]
    pub dispatch_mode: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub execution: Option<Execution>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub id: u32,
    pub goal_id: u32,
    pub title: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub goals: Vec<Goal>,
    pub team: Vec<Member>,
    pub events: Vec<Event>,
    #[serde(default)]
    pub events_discarded: u64,
    pub approvals: Vec<Approval>,
    #[serde(default)]
    pub team_config: Option<team::Team>,
    #[serde(default)]
    pub team_version: u32,
    #[serde(default)]
    pub schedule: milestones::Schedule,
    #[serde(default, skip_serializing_if = "RequestLedger::is_empty")]
    pub(crate) request_ledger: RequestLedger,
    next_id: u32,
    next_seq: u64,
    #[serde(skip)]
    store_revision: Revision,
}
impl Default for Workspace {
    fn default() -> Self {
        let config = default_team();
        Self {
            goals: vec![],
            team: team_projection(&config),
            events: vec![],
            events_discarded: 0,
            approvals: vec![],
            team_config: Some(config),
            team_version: 0,
            schedule: milestones::Schedule::default(),
            request_ledger: RequestLedger::default(),
            next_id: 1,
            next_seq: 1,
            store_revision: Revision::default(),
        }
    }
}

/// Explicit UI projection excludes commit metadata.
#[derive(Serialize)]
pub(crate) struct PublicWorkspace<'a> {
    goals: &'a [Goal],
    team: &'a [Member],
    events: &'a [Event],
    events_discarded: u64,
    approvals: &'a [Approval],
    team_config: &'a Option<team::Team>,
    team_version: u32,
    schedule: &'a milestones::Schedule,
    next_id: u32,
    next_seq: u64,
}
impl Workspace {
    pub(crate) fn public_view(&self) -> PublicWorkspace<'_> {
        PublicWorkspace {
            goals: &self.goals,
            team: &self.team,
            events: &self.events,
            events_discarded: self.events_discarded,
            approvals: &self.approvals,
            team_config: &self.team_config,
            team_version: self.team_version,
            schedule: &self.schedule,
            next_id: self.next_id,
            next_seq: self.next_seq,
        }
    }
}

fn default_team() -> team::Team {
    team::Team {
        name: "交付小组".into(),
        lead: "林岚".into(),
        parallelism: 2,
        members: [
            ("林岚", "项目负责人", "", ""),
            ("陈屿", "方案设计", "执行组", ""),
            ("苏禾", "风险分析", "执行组", "林岚"),
        ]
        .into_iter()
        .map(|(name, role, group, reviewer)| team::Member {
            name: name.into(),
            role: Some(role.into()),
            prompt: String::new(),
            provider: Provider::Demo,
            model: String::new(),
            read_brief: false,
            reviewer: reviewer.into(),
            group: group.into(),
        })
        .collect(),
    }
}

fn validate_offline_team(config: &team::Team) -> Result<(), String> {
    config.validate().map_err(|e| e.to_string())?;
    if config.members.iter().any(|m| m.provider != Provider::Demo) {
        return Err("离线预览只允许 Demo 提供者".into());
    }
    Ok(())
}
fn team_projection(config: &team::Team) -> Vec<Member> {
    config
        .members
        .iter()
        .enumerate()
        .map(|(i, m)| Member {
            id: i as u32 + 1,
            name: m.name.clone(),
            role: m.focus().into(),
            provider: "demo".into(),
        })
        .collect()
}
fn legacy_team(projection: &[Member]) -> Result<team::Team, String> {
    // v0.4 alpha contained only the projection and no group or reviewer metadata.
    let default = default_team();
    if projection == team_projection(&default) {
        return Ok(default);
    }
    if projection.is_empty()
        || projection
            .iter()
            .enumerate()
            .any(|(i, m)| m.id != i as u32 + 1 || m.provider != "demo")
    {
        return Err("旧版团队记录无效".into());
    }
    let config = team::Team {
        name: "离线项目".into(),
        lead: projection[0].name.clone(),
        parallelism: 2,
        members: projection
            .iter()
            .map(|m| team::Member {
                name: m.name.clone(),
                role: Some(m.role.clone()),
                prompt: String::new(),
                provider: Provider::Demo,
                model: String::new(),
                read_brief: false,
                reviewer: String::new(),
                group: String::new(),
            })
            .collect(),
    };
    validate_offline_team(&config)?;
    Ok(config)
}
fn parse_mode(mode: &str, group: Option<&str>) -> Result<team::DispatchMode, String> {
    match (mode, group) {
        ("leader", None) => Ok(team::DispatchMode::Leader),
        ("all", None) => Ok(team::DispatchMode::All),
        ("group", Some(g)) if !g.is_empty() => Ok(team::DispatchMode::Group(g.to_owned())),
        _ => Err("派工模式必须是 leader/all/group，只有 group 需要小组名称".into()),
    }
}
fn validate_title(raw: &str) -> Result<(), String> {
    if raw.trim().is_empty() || raw.chars().count() > 160 || raw.chars().any(char::is_control) {
        return Err("目标名称需要 1–160 个字符且不含控制字符".into());
    }
    Ok(())
}
fn demo_plan(team: &team::Team) -> team::Plan {
    team::Plan {
        tasks: team
            .members
            .iter()
            .map(|m| team::Assignment {
                owner: m.name.clone(),
                title: m.focus().into(),
                instruction: "演示计划：明确交付范围、验收标准和需要核对的风险。".into(),
                depends: vec![],
            })
            .collect(),
    }
}
fn job(id: u32, step: Step, title: &str, depends: Vec<u32>) -> Job {
    let mut j = Job::new(id, step, depends);
    j.title = title.into();
    j
}

const PREVIEW_PROJECT: &str = "local-preview";
const STOP_REASON: &str = "用户已停止本项。";
fn execution_scope(goal_id: u32) -> execution::Scope {
    execution::Scope {
        project_id: PREVIEW_PROJECT.into(),
        goal_id: goal_id.to_string(),
    }
}
fn execution_status(e: &Execution) -> &'static str {
    match e.status() {
        RunStatus::NotStarted => "queued",
        RunStatus::Active => "running",
        RunStatus::Paused => "paused",
        RunStatus::Blocked => "blocked",
        RunStatus::Finished => "done",
    }
}
fn goal_capacity(goal: &Goal) -> usize {
    goal.team_snapshot.as_ref().map_or(2, |t| t.parallelism)
}
fn expand_demo_plan(t: &team::Team) -> Result<Vec<Job>, String> {
    let mut expanded = t.expand_plan(&demo_plan(t), 2).map_err(|e| e.to_string())?;
    for job in &mut expanded {
        if job.depends.is_empty() {
            job.depends.push(1);
        }
    }
    Ok(expanded)
}
fn synthetic_output(goal: &Goal, job_id: u32) -> Result<String, String> {
    let j = goal
        .jobs
        .iter()
        .find(|j| j.id == job_id)
        .ok_or("任务不存在")?;
    if goal.dispatch_mode.is_none() {
        return Ok(match j.id {
            1 => "演示：明确验收条件，拆为方案和风险分析。",
            2 => "演示：定义范围、实施步骤、验收清单。",
            3 => "演示：检查依赖、授权和数据缺口。",
            4 => "演示：方案与风险报告已交叉核对，仍需人工验收。",
            _ => "演示：合并前序结果，等待用户验收。没有真实模型参与。",
        }
        .to_owned());
    }
    match j.step {
        Step::Plan => serde_json::to_string(&demo_plan(
            goal.team_snapshot.as_ref().ok_or("目标缺少团队快照")?,
        ))
        .map_err(|e| e.to_string()),
        Step::Work => Ok(format!(
            "离线演示（{}）：梳理任务范围与验收步骤，标记仍需核实的风险。",
            j.owner
        )),
        Step::Review => Ok(format!(
            "离线演示（{}）：核对任务成果；等待人工验证。",
            j.owner
        )),
        Step::Summary => Ok(format!(
            "离线演示（{}）：汇总前置任务和复核结果；没有真实模型参与。",
            j.owner
        )),
        _ => Err("离线团队任务步骤不受支持".into()),
    }
}
fn execution_error(error: ExecutionError) -> String {
    use scheduler::ScheduleError;
    match &error {
        ExecutionError::OutOfOrder { .. }
        | ExecutionError::ExpiredCommand(_)
        | ExecutionError::ConflictingCommand(_)
        | ExecutionError::CommandIdExhausted
        | ExecutionError::InvalidTransition(_)
        | ExecutionError::Scheduler(
            ScheduleError::StaleLease(_)
            | ScheduleError::InvalidTransition { .. }
            | ScheduleError::UnsatisfiedDependency { .. }
            | ScheduleError::AttemptOverflow(_),
        ) => format!("Execution: Conflict，{error}"),
        _ => error.to_string(),
    }
}
impl Workspace {
    fn event(&mut self, kind: &str, message: String) -> Result<(), String> {
        self.append_events(vec![(kind, message)])
    }
    fn append_events(&mut self, batch: Vec<(&str, String)>) -> Result<(), String> {
        let n = batch.len();
        if n > MAX_EVENTS || self.events.len() > MAX_EVENTS {
            return Err("Workspace event batch is invalid.".into());
        }
        let end = self
            .next_seq
            .checked_add(n as u64)
            .ok_or("event sequence exhausted")?;
        let overflow = (self.events.len() + n).saturating_sub(MAX_EVENTS);
        let discarded = self
            .events_discarded
            .checked_add(overflow as u64)
            .ok_or("event counter exhausted")?;
        self.events.drain(..overflow);
        self.events_discarded = discarded;
        for (i, (kind, message)) in batch.into_iter().enumerate() {
            self.events.push(Event {
                seq: self.next_seq + i as u64,
                kind: kind.into(),
                message,
            });
        }
        self.next_seq = end;
        Ok(())
    }
    fn effective_team(&self) -> Result<team::Team, String> {
        match &self.team_config {
            Some(t) => {
                validate_offline_team(t)?;
                if team_projection(t) != self.team {
                    return Err("团队配置与显示数据不一致".into());
                }
                Ok(t.clone())
            }
            None => legacy_team(&self.team),
        }
    }
    /// Update the current configuration. Existing goals keep their immutable snapshots.
    pub fn configure_team(&mut self, config: team::Team) -> Result<(), String> {
        self.configure_team_at(config, self.team_version)
    }
    pub fn configure_team_at(
        &mut self,
        config: team::Team,
        expected_version: u32,
    ) -> Result<(), String> {
        if expected_version != self.team_version {
            return Err("Team: StaleVersion，请重新读取并核对团队配置".into());
        }
        validate_offline_team(&config)?;
        let next_version = self
            .team_version
            .checked_add(1)
            .ok_or("team version exhausted")?;
        self.event(
            "team.configured",
            format!(
                "团队配置已更新（{} 名成员，并发上限 {}）",
                config.members.len(),
                config.parallelism
            ),
        )?;
        self.team = team_projection(&config);
        self.team_config = Some(config);
        self.team_version = next_version;
        Ok(())
    }
    fn insert_goal(
        &mut self,
        title: &str,
        jobs: Vec<Job>,
        team_snapshot: Option<team::Team>,
        dispatch_mode: Option<String>,
        group: Option<String>,
    ) -> Result<u32, String> {
        if self.goals.len() >= MAX_GOALS {
            return Err("目标数达到本地预览版上限".into());
        }
        scheduler::validate_dag(&jobs).map_err(|e| e.to_string())?;
        let id = self.next_id;
        let next_id = id.checked_add(1).ok_or("goal ID exhausted")?;
        self.event("goal.created", format!("目标 #{id} 已创建"))?;
        self.next_id = next_id;
        self.goals.push(Goal {
            id,
            title: title.into(),
            status: "queued".into(),
            jobs,
            team_snapshot,
            dispatch_mode,
            group,
            execution: None,
        });
        Ok(id)
    }
    /// Preserve the v0.4 alpha no-mode demo fixture and its five jobs.
    pub fn add_goal(&mut self, raw: &str) -> Result<u32, String> {
        let title = raw.trim();
        validate_title(title)?;
        let jobs = vec![
            job(1, Step::Plan, "拆解目标", vec![]),
            job(2, Step::Work, "方案设计", vec![1]),
            job(3, Step::Work, "风险分析", vec![1]),
            job(4, Step::Review, "交叉复核", vec![2, 3]),
            job(5, Step::Summary, "负责人汇总", vec![4]),
        ];
        let config = self.effective_team()?;
        self.insert_goal(title, jobs, Some(config), None, None)
    }
    pub fn add_goal_with_mode(
        &mut self,
        raw: &str,
        mode: &str,
        group: Option<&str>,
    ) -> Result<u32, String> {
        let title = raw.trim();
        validate_title(title)?;
        let mode_value = parse_mode(mode, group)?;
        let config = self.effective_team()?;
        let jobs = config
            .dispatch(&mode_value, title)
            .map_err(|e| e.to_string())?;
        self.insert_goal(
            title,
            jobs,
            Some(config),
            Some(mode.into()),
            group.map(str::to_owned),
        )
    }
    /// Manual edits only; imported material cannot forge provenance.
    pub fn edit_milestone(
        &mut self,
        expected_version: u32,
        edit: milestones::Edit<'_>,
        at_ms: i64,
    ) -> Result<(), String> {
        match &edit {
            milestones::Edit::Import(_) => return Err("离线预览暂不允许导入计划".into()),
            milestones::Edit::Upsert(m) if m.source_job != 0 || m.source_row != 0 => {
                return Err("手工计划不可提供导入来源".into());
            }
            _ => {}
        }
        let ids = self
            .goals
            .iter()
            .map(|g| g.id.to_string())
            .collect::<Vec<_>>();
        let next = self
            .schedule
            .apply(expected_version, edit, &ids, at_ms)
            .map_err(|e| e.to_string())?;
        self.event(
            "schedule.edited",
            format!("项目计划更新至版本 {}", next.version),
        )?;
        self.schedule = next;
        Ok(())
    }
    fn running_jobs(&self) -> usize {
        self.goals
            .iter()
            .map(|g| g.jobs.iter().filter(|j| j.state == Phase::Running).count())
            .sum()
    }
    fn free_project_slots(&self) -> Result<usize, String> {
        Ok(self
            .effective_team()?
            .parallelism
            .saturating_sub(self.running_jobs()))
    }
    /// All external commands use the transport-neutral transaction boundary.
    pub fn execution_command(
        &mut self,
        goal_id: u32,
        command_id: u64,
        action: &str,
        job_id: Option<u32>,
        attempt: Option<u32>,
    ) -> Result<(), String> {
        let idx = self
            .goals
            .iter()
            .position(|g| g.id == goal_id)
            .ok_or("目标不存在")?;
        let original = &self.goals[idx];
        let created;
        let e = if let Some(e) = original.execution.as_ref() {
            e
        } else {
            if action != "start" || original.status != "queued" {
                return Err("Execution: Conflict，目标尚未启动或已结束".into());
            }
            let mut jobs = original.jobs.clone();
            if original.dispatch_mode.as_deref() == Some("leader") {
                jobs.extend(expand_demo_plan(
                    original.team_snapshot.as_ref().ok_or("目标缺少团队快照")?,
                )?);
            }
            created = Execution::new(execution_scope(goal_id), jobs, goal_capacity(original))
                .map_err(execution_error)?;
            &created
        };
        let command = match (action, job_id, attempt) {
            ("start", None, None) => Command::Start,
            ("claim", None, None) => {
                let slots = match e.recorded_command(command_id) {
                    Some(Command::ClaimReady { available_slots }) => *available_slots,
                    _ => self.free_project_slots()?,
                };
                Command::ClaimReady {
                    available_slots: slots,
                }
            }
            ("finish", Some(id), Some(n)) => Command::Complete {
                lease: ScopedLease {
                    scope: execution_scope(goal_id),
                    lease: scheduler::Lease { id, attempt: n },
                },
                completion: Completion::Success {
                    output: synthetic_output(original, id)?,
                },
            },
            ("pause", None, None) => Command::Pause,
            ("resume", None, None) => Command::Resume,
            ("stop", Some(id), None) => Command::Stop {
                job_id: id,
                reason: STOP_REASON.into(),
            },
            ("retry", Some(id), None) => Command::Retry { job_id: id },
            _ => return Err("Invalid execution request".into()),
        };
        let request = execution::Request {
            scope: execution_scope(goal_id),
            id: command_id,
            command,
        };
        match e.stage(request).map_err(execution_error)? {
            Transition::Replay { .. } => Ok(()),
            Transition::Applied { next, receipt } => {
                self.publish_execution(idx, *next, receipt.event.kind)
            }
        }
    }
    fn publish_execution(
        &mut self,
        idx: usize,
        next: Execution,
        kind: EventKind,
    ) -> Result<(), String> {
        let goal_id = self.goals[idx].id;
        let was_done = self.goals[idx].status == "done";
        let done = next.status() == RunStatus::Finished;
        let mut batch = Vec::new();
        match kind {
            EventKind::Started => {
                batch.push(("goal.started", format!("目标 #{goal_id} 开始分步执行")))
            }
            EventKind::Claimed { leases } => {
                for lease in leases {
                    batch.push((
                        "job.started",
                        format!("目标 #{goal_id} / 任务 #{} 已分派", lease.id),
                    ));
                }
            }
            EventKind::Completed { lease, .. } => batch.push((
                "job.completed",
                format!("目标 #{goal_id} / 任务 #{} 完成", lease.id),
            )),
            EventKind::Paused => batch.push(("goal.paused", format!("目标 #{goal_id} 已暂停领取"))),
            EventKind::Resumed => {
                batch.push(("goal.resumed", format!("目标 #{goal_id} 已恢复领取")))
            }
            EventKind::Stopped { job_id } => batch.push((
                "job.stopped",
                format!("目标 #{goal_id} / 任务 #{job_id} 已停止"),
            )),
            EventKind::Retried { job_id } => batch.push((
                "job.retried",
                format!("目标 #{goal_id} / 任务 #{job_id} 已重新入队"),
            )),
            EventKind::Recovered { stopped, .. } => batch.push((
                "goal.recovered",
                format!(
                    "目标 #{goal_id} 已恢复并暂停，停止 {} 项中断任务",
                    stopped.len()
                ),
            )),
        }
        if done && !was_done {
            if self.approvals.iter().any(|a| a.goal_id == goal_id) {
                return Err("重复验收".into());
            }
            batch.push((
                "approval.requested",
                format!("目标 #{goal_id} 等待人工验收"),
            ));
        }
        self.append_events(batch)?;
        self.goals[idx].status = execution_status(&next).into();
        self.goals[idx].jobs = next.jobs().to_vec();
        self.goals[idx].execution = Some(next);
        if done && !was_done {
            self.approvals.push(Approval {
                id: goal_id,
                goal_id,
                title: format!("验收目标 #{goal_id} 的演示成果"),
                status: "pending".into(),
            });
        }
        Ok(())
    }
    /// Fixed synthetic output, no provider invocation or external effect.
    pub fn run_demo(&mut self, goal_id: u32) -> Result<(), String> {
        let idx = self
            .goals
            .iter()
            .position(|g| g.id == goal_id)
            .ok_or("目标不存在")?;
        if self.goals[idx].status != "queued" || self.goals[idx].execution.is_some() {
            return Err("该目标已经运行或无法运行".into());
        }
        let configured = self.goals[idx].dispatch_mode.is_some();
        let snapshot = self.goals[idx].team_snapshot.clone();
        let parallelism = if configured {
            let config = snapshot.as_ref().ok_or("目标缺少团队快照")?;
            validate_offline_team(config)?;
            config.parallelism
        } else {
            2
        };
        let parallelism = parallelism.min(self.free_project_slots()?);
        if parallelism == 0 {
            return Err("Execution: Conflict，并发容量已用完".into());
        }
        let pending_plan = if self.goals[idx].dispatch_mode.as_deref() == Some("leader") {
            let config = snapshot.as_ref().ok_or("目标缺少团队快照")?;
            let plan = demo_plan(config);
            let mut expanded = config.expand_plan(&plan, 2).map_err(|e| e.to_string())?;
            for j in &mut expanded {
                if j.depends.is_empty() {
                    j.depends.push(1);
                }
            }
            Some((
                serde_json::to_string(&plan).map_err(|e| e.to_string())?,
                expanded,
            ))
        } else {
            None
        };
        let mut pending_plan = pending_plan;
        self.goals[idx].status = "running".into();
        self.event("goal.started", format!("目标 #{goal_id} 开始本地演示"))?;
        loop {
            let ready = scheduler::ready_jobs(&self.goals[idx].jobs, false, parallelism)
                .map_err(|e| e.to_string())?;
            if ready.is_empty() {
                break;
            }
            let mut leases = vec![];
            for id in ready {
                let lease =
                    scheduler::start(&mut self.goals[idx].jobs, id).map_err(|e| e.to_string())?;
                self.event(
                    "job.started",
                    format!("目标 #{goal_id} / 任务 #{id} 已分派"),
                )?;
                leases.push((id, lease));
            }
            for (id, lease) in leases {
                let output = if !configured {
                    match id {
                        1 => "演示：明确验收条件，拆为方案和风险分析。",
                        2 => "演示：定义范围、实施步骤、验收清单。",
                        3 => "演示：检查依赖、授权和数据缺口。",
                        4 => "演示：方案与风险报告已交叉核对，仍需人工验收。",
                        _ => "演示：合并前序结果，等待用户验收。没有真实模型参与。",
                    }
                    .to_owned()
                } else {
                    let j = self.goals[idx]
                        .jobs
                        .iter()
                        .find(|j| j.id == id)
                        .ok_or("任务不存在")?;
                    match j.step {
                        Step::Plan => pending_plan.as_ref().ok_or("演示计划不存在")?.0.clone(),
                        Step::Work => format!(
                            "离线演示（{}）：梳理任务范围与验收步骤，标记仍需核实的风险。",
                            j.owner
                        ),
                        Step::Review => {
                            format!("离线演示（{}）：核对任务成果；等待人工验证。", j.owner)
                        }
                        Step::Summary => format!(
                            "离线演示（{}）：汇总前置任务和复核结果；没有真实模型参与。",
                            j.owner
                        ),
                        _ => return Err("离线团队任务步骤不受支持".into()),
                    }
                };
                scheduler::complete(&mut self.goals[idx].jobs, lease, Ok(output))
                    .map_err(|e| e.to_string())?;
                self.event(
                    "job.completed",
                    format!("目标 #{goal_id} / 任务 #{id} 完成"),
                )?;
                if id == 1 {
                    if let Some((_, expanded)) = pending_plan.take() {
                        self.goals[idx].jobs.extend(expanded);
                        scheduler::validate_dag(&self.goals[idx].jobs)
                            .map_err(|e| e.to_string())?;
                        self.event("goal.planned", format!("目标 #{goal_id} 已生成任务图"))?;
                    }
                }
            }
        }
        if !self.goals[idx].jobs.iter().all(|j| j.state == Phase::Done) {
            return Err("任务依赖无法完成".into());
        }
        self.goals[idx].status = "done".into();
        self.approvals.push(Approval {
            id: goal_id,
            goal_id,
            title: format!("验收目标 #{goal_id} 的演示成果"),
            status: "pending".into(),
        });
        self.event(
            "approval.requested",
            format!("目标 #{goal_id} 等待人工验收"),
        )?;
        Ok(())
    }
    /// A review of demo output only; this cannot authorize external tools.
    pub fn decide(&mut self, id: u32, decision: &str) -> Result<(), String> {
        let approval = self
            .approvals
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or("验收请求不存在")?;
        if approval.status != "pending" {
            return Err("已处理的验收不可重复提交".into());
        }
        approval.status = match decision {
            "approve" => "approved",
            "deny" => "denied",
            _ => return Err("未知验收决定".into()),
        }
        .into();
        let status = approval.status.clone();
        self.event("approval.decided", format!("验收 #{id}：{status}"))?;
        Ok(())
    }
}

fn valid_goal_template(goal: &Goal) -> bool {
    let template = match goal.dispatch_mode.as_deref() {
        None => {
            if goal.group.is_some() {
                return false;
            }
            // Older alpha snapshots contain no mode nor team snapshot.
            vec![
                job(1, Step::Plan, "拆解目标", vec![]),
                job(2, Step::Work, "方案设计", vec![1]),
                job(3, Step::Work, "风险分析", vec![1]),
                job(4, Step::Review, "交叉复核", vec![2, 3]),
                job(5, Step::Summary, "负责人汇总", vec![4]),
            ]
        }
        Some(mode) => {
            let Some(config) = goal.team_snapshot.as_ref() else {
                return false;
            };
            let Ok(mode_value) = parse_mode(mode, goal.group.as_deref()) else {
                return false;
            };
            let Ok(mut template) = config.dispatch(&mode_value, &goal.title) else {
                return false;
            };
            if mode == "leader" && (goal.status == "done" || goal.execution.is_some()) {
                let Ok(mut expanded) = config.expand_plan(&demo_plan(config), 2) else {
                    return false;
                };
                for j in &mut expanded {
                    if j.depends.is_empty() {
                        j.depends.push(1);
                    }
                }
                template.extend(expanded);
            }
            template
        }
    };
    goal.jobs.len() == template.len()
        && goal.jobs.iter().zip(template).all(|(a, b)| {
            a.id == b.id
                && a.step == b.step
                && a.owner == b.owner
                && a.title == b.title
                && a.input == b.input
                && a.depends == b.depends
                && a.replaces == b.replaces
                && a.feedback == b.feedback
        })
}

fn valid_goal_record(goal: &Goal, approval_count: usize) -> bool {
    if scheduler::validate_dag(&goal.jobs).is_err()
        || goal.jobs.is_empty()
        || validate_title(&goal.title).is_err()
        || goal.title.trim() != goal.title
        || goal
            .team_snapshot
            .as_ref()
            .is_some_and(|t| validate_offline_team(t).is_err())
        || !valid_goal_template(goal)
        || approval_count > 1
    {
        return false;
    }
    if let Some(e) = &goal.execution {
        if e.validate().is_err()
            || e.scope() != &execution_scope(goal.id)
            || e.jobs() != goal.jobs.as_slice()
            || e.capacity() != goal_capacity(goal)
            || e.status() == RunStatus::NotStarted
            || execution_status(e) != goal.status
            || (goal.status == "done") != (approval_count == 1)
        {
            return false;
        }
        return goal.jobs.iter().all(|j| match j.state {
            Phase::Done => synthetic_output(goal, j.id).is_ok_and(|out| out == j.output),
            Phase::Stopped => matches!(
                j.error.as_str(),
                STOP_REASON | "上次执行中断，确认后可以重试。"
            ),
            Phase::Failed => false,
            Phase::Queued | Phase::Running => true,
        });
    }
    match goal.status.as_str() {
        "queued" => {
            goal.jobs.iter().all(|j| {
                j.state == Phase::Queued
                    && j.attempt == 0
                    && j.output.is_empty()
                    && j.error.is_empty()
            }) && approval_count == 0
        }
        "done" => {
            goal.jobs.iter().all(|j| {
                j.state == Phase::Done
                    && j.attempt >= 1
                    && j.error.is_empty()
                    && synthetic_output(goal, j.id).is_ok_and(|out| out == j.output)
            }) && approval_count == 1
        }
        _ => false,
    }
}
pub fn load_workspace(store: &Store) -> Result<Workspace, StoreError> {
    let loaded = store.load_versioned::<Workspace>()?;
    let mut value = loaded.value.unwrap_or_default();
    value.store_revision = loaded.revision;
    if value.team_config.is_none() {
        value.team_config = Some(legacy_team(&value.team).map_err(|_| StoreError::InvalidSchema)?);
    }
    if value.effective_team().is_err()
        || value.schedule.validate().is_err()
        || value.schedule.items.iter().any(|m| {
            m.source_job != 0
                || m.source_row != 0
                || (!m.goal_id.is_empty()
                    && !value.goals.iter().any(|g| g.id.to_string() == m.goal_id))
        })
    {
        return Err(StoreError::InvalidSchema);
    }
    let ids: std::collections::HashSet<u32> = value.goals.iter().map(|g| g.id).collect();
    let approvals: std::collections::HashSet<u32> = value.approvals.iter().map(|a| a.id).collect();
    if !value.request_ledger.valid(&ids)
        || value.goals.len() > MAX_GOALS
        || value.events.len() > MAX_EVENTS
        || ids.len() != value.goals.len()
        || ids.contains(&0)
        || value.next_id <= ids.iter().copied().max().unwrap_or(0)
        || value
            .events_discarded
            .checked_add(value.events.len() as u64)
            .and_then(|n| n.checked_add(1))
            != Some(value.next_seq)
        || (value.events_discarded > 0 && value.events.len() != MAX_EVENTS)
        || value
            .events
            .iter()
            .enumerate()
            .any(|(i, e)| value.events_discarded.checked_add(i as u64 + 1) != Some(e.seq))
        || approvals.len() != value.approvals.len()
        || value.approvals.iter().any(|a| {
            a.id != a.goal_id
                || !ids.contains(&a.goal_id)
                || !matches!(a.status.as_str(), "pending" | "approved" | "denied")
        })
        || value
            .goals
            .iter()
            .any(|g| !valid_goal_record(g, usize::from(approvals.contains(&g.id))))
    {
        return Err(StoreError::InvalidSchema);
    }
    Ok(value)
}
pub fn load_workspace_recover(store: &mut Store) -> Result<Workspace, StoreError> {
    let mut value = load_workspace(store)?;
    if recover_in_memory(&mut value)? {
        value.store_revision = store.save_at(value.store_revision, &value)?;
    }
    Ok(value)
}
fn needs_recovery(e: &Execution) -> bool {
    e.running_count() != 0 || (!e.paused() && e.jobs().iter().any(|j| j.state == Phase::Queued))
}
fn recover_in_memory(value: &mut Workspace) -> Result<bool, StoreError> {
    let mut changed = false;
    for idx in 0..value.goals.len() {
        let Some(e) = value.goals[idx]
            .execution
            .as_ref()
            .filter(|e| needs_recovery(e))
        else {
            continue;
        };
        let request = execution::Request {
            scope: execution_scope(value.goals[idx].id),
            id: e.next_command_id().map_err(|_| StoreError::InvalidSchema)?,
            command: Command::Recover,
        };
        let Transition::Applied { next, receipt } =
            e.stage(request).map_err(|_| StoreError::InvalidSchema)?
        else {
            return Err(StoreError::InvalidSchema);
        };
        if !receipt.claims.is_empty() {
            return Err(StoreError::InvalidSchema);
        }
        value
            .publish_execution(idx, *next, receipt.event.kind)
            .map_err(|_| StoreError::InvalidSchema)?;
        changed = true;
    }
    Ok(changed)
}
#[derive(Default)]
struct BoundedSize {
    bytes: usize,
    exceeded: bool,
}
impl std::io::Write for BoundedSize {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.len() > MAX_SNAPSHOT_BYTES - self.bytes {
            self.exceeded = true;
            return Err(std::io::Error::other("snapshot size limit"));
        }
        self.bytes += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn bounded_snapshot_size(value: &Workspace) -> Result<usize, StoreError> {
    let mut counter = BoundedSize::default();
    let encoded = serde_json::to_writer(&mut counter, value);
    if counter.exceeded {
        Err(StoreError::SnapshotTooLarge)
    } else {
        encoded?;
        Ok(counter.bytes)
    }
}
// A pending approval consumes at most one decision event, one new client
// watermark and one receipt, even at u32/u64 boundaries. Budget conservatively:
// new event+status+sequence <= 160 bytes, client+receipt (fixed hex IDs/hash,
// no arbitrary text) <= 384 bytes, plus 96 for separators/enclosing metadata.
// No credit is taken for event or receipt ejection from their retained tails.
// This is a byte bound, separate from the explicit client-count limit.
const APPROVAL_DECISION_HEADROOM: usize = 640;

fn pending_approval_count(value: &Workspace) -> usize {
    value
        .approvals
        .iter()
        .filter(|a| a.status == "pending")
        .count()
}
fn reserved_snapshot_size(candidate: &Workspace) -> Result<usize, StoreError> {
    let raw = bounded_snapshot_size(candidate)?;
    let recover_size = if candidate
        .goals
        .iter()
        .any(|g| g.execution.as_ref().is_some_and(needs_recovery))
    {
        let mut probe = candidate.clone();
        recover_in_memory(&mut probe)?;
        bounded_snapshot_size(&probe)?
    } else {
        raw
    };
    raw.max(recover_size)
        .checked_add(pending_approval_count(candidate).saturating_mul(APPROVAL_DECISION_HEADROOM))
        .ok_or(StoreError::SnapshotTooLarge)
}
fn ensure_recoverable(previous: &Workspace, candidate: &Workspace) -> Result<(), StoreError> {
    if pending_approval_count(candidate) == 0
        && !candidate
            .goals
            .iter()
            .any(|g| g.execution.as_ref().is_some_and(needs_recovery))
    {
        return Ok(());
    }
    let reserved = reserved_snapshot_size(candidate)?;
    if reserved <= MAX_SNAPSHOT_BYTES {
        return Ok(());
    }
    // A legacy snapshot admitted before this invariant may already be too
    // full to reserve its decisions. Preserve safe progress whenever an
    // existing decision reduces—not increases—the unpaid reserve deficit.
    // Never admit new pending approvals or give credit for missing recovery.
    if pending_approval_count(candidate) < pending_approval_count(previous)
        && reserved_snapshot_size(previous).is_ok_and(|old| reserved <= old)
        && candidate
            .approvals
            .iter()
            .filter(|a| a.status == "pending")
            .all(|a| {
                previous
                    .approvals
                    .iter()
                    .any(|p| p.id == a.id && p.status == "pending")
            })
    {
        return Ok(());
    }
    Err(StoreError::SnapshotTooLarge)
}
fn store_message(error: StoreError) -> String {
    match error {
        StoreError::StaleSnapshot => {
            "另一实例已更新工作区，请重启此预览以重新加载；当前操作未保存".into()
        }
        StoreError::SnapshotTooLarge => {
            "当前工作区或其启动恢复及待验收决策记录将超过本地快照上限，操作未保存。".into()
        }
        _ => "本地存储失败，操作未保存".into(),
    }
}
pub(crate) fn confirm_current(store: &Store, state: &Workspace) -> Result<(), StoreError> {
    store.check_current_at(state.store_revision)
}

/// Keep business rejection separate from an uncertain storage outcome.
/// Store ownership is required across the read, candidate mutation and CAS.
pub(crate) enum TransactionError {
    Domain(String),
    Store(StoreError),
}
pub(crate) fn transact_checked<T>(
    store: &mut Store,
    state: &mut Workspace,
    action: impl FnOnce(&mut Workspace) -> Result<T, String>,
) -> Result<T, TransactionError> {
    confirm_current(store, state).map_err(TransactionError::Store)?;
    let mut next = state.clone();
    let result = match action(&mut next) {
        Ok(result) => result,
        Err(message) => {
            // Do not describe a stale in-memory transition as definite.
            confirm_current(store, state).map_err(TransactionError::Store)?;
            return Err(TransactionError::Domain(message));
        }
    };
    if next == *state {
        confirm_current(store, state).map_err(TransactionError::Store)?;
        return Ok(result);
    }
    ensure_recoverable(state, &next).map_err(TransactionError::Store)?;
    next.store_revision = store
        .save_at(state.store_revision, &next)
        .map_err(TransactionError::Store)?;
    *state = next;
    Ok(result)
}

pub fn transact<T>(
    store: &mut Store,
    state: &mut Workspace,
    action: impl FnOnce(&mut Workspace) -> Result<T, String>,
) -> Result<T, String> {
    transact_checked(store, state, action).map_err(|e| match e {
        TransactionError::Domain(message) => message,
        TransactionError::Store(error) => store_message(error),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn issue(w: &mut Workspace, id: u32, action: &str, job: Option<u32>, attempt: Option<u32>) {
        let command = w
            .goals
            .iter()
            .find(|g| g.id == id)
            .unwrap()
            .execution
            .as_ref()
            .map_or(1, |e| e.next_command_id().unwrap());
        w.execution_command(id, command, action, job, attempt)
            .unwrap();
    }
    #[test]
    fn new_commit_reserves_exact_headroom_for_multi_goal_recovery() {
        let mut store = Store::memory().unwrap();
        let mut w = Workspace::default();
        let a = w.add_goal("active").unwrap();
        let b = w.add_goal("another").unwrap();
        issue(&mut w, a, "start", None, None);
        issue(&mut w, b, "start", None, None);
        issue(&mut w, a, "claim", None, None);
        issue(&mut w, b, "claim", None, None);
        w.store_revision = store.save_at(w.store_revision, &w).unwrap();
        let revision = w.store_revision;
        let mut probe = w.clone();
        assert!(recover_in_memory(&mut probe).unwrap());
        let recovered_len = bounded_snapshot_size(&probe).unwrap();
        let initial_len = bounded_snapshot_size(&w).unwrap();
        assert!(recovered_len > initial_len + 1);
        let pad = MAX_SNAPSHOT_BYTES - recovered_len;
        assert!(
            transact(&mut store, &mut w, |s| {
                s.events[0].message.push_str(&"x".repeat(pad + 1));
                assert!(bounded_snapshot_size(s).unwrap() < MAX_SNAPSHOT_BYTES);
                Ok(())
            })
            .unwrap_err()
            .contains("快照上限")
        );
        assert_eq!(w.store_revision, revision);
        assert_eq!(
            bounded_snapshot_size(&load_workspace(&store).unwrap()).unwrap(),
            initial_len
        );
        transact(&mut store, &mut w, |s| {
            s.events[0].message.push_str(&"x".repeat(pad));
            Ok(())
        })
        .unwrap();
        drop(w);
        drop(probe);
        let recovered = load_workspace_recover(&mut store).unwrap();
        assert_eq!(
            bounded_snapshot_size(&recovered).unwrap(),
            MAX_SNAPSHOT_BYTES
        );
        assert!(
            recovered
                .goals
                .iter()
                .all(|g| g.jobs.iter().all(|j| j.state != Phase::Running))
        );
        let revision = recovered.store_revision;
        drop(recovered);
        assert_eq!(
            load_workspace_recover(&mut store).unwrap().store_revision,
            revision
        );
    }
    #[test]
    fn pending_decisions_and_durable_receipts_fit_at_admitted_byte_boundary() {
        use crate::service::{
            MutationRoute, ReceiptStatus, apply_json_idempotent, lookup_receipt_current,
        };
        let mut store = Store::memory().unwrap();
        let mut w = Workspace::default();
        let a = w.add_goal("approval one").unwrap();
        let b = w.add_goal("approval two").unwrap();
        w.run_demo(a).unwrap();
        w.run_demo(b).unwrap();
        let size = bounded_snapshot_size(&w).unwrap();
        let target = MAX_SNAPSHOT_BYTES - 2 * APPROVAL_DECISION_HEADROOM;
        w.events[0].message.push_str(&"x".repeat(target - size));
        assert_eq!(reserved_snapshot_size(&w).unwrap(), MAX_SNAPSHOT_BYTES);
        w.store_revision = store.save_at(w.store_revision, &w).unwrap();
        let rev = w.store_revision;
        assert!(matches!(
            transact_checked(&mut store, &mut w, |next| {
                next.events[0].message.push('x');
                Ok(())
            }),
            Err(TransactionError::Store(StoreError::SnapshotTooLarge))
        ));
        assert_eq!(w.store_revision, rev);
        for (n, (id, decision)) in [(a, "approve"), (b, "deny")].into_iter().enumerate() {
            let client = format!("{:032x}", n + 1);
            let body =
                serde_json::to_vec(&serde_json::json!({"id":id,"decision":decision})).unwrap();
            let before = bounded_snapshot_size(&w).unwrap();
            apply_json_idempotent(
                &mut store,
                &mut w,
                MutationRoute::Approval,
                &body,
                0,
                &client,
                u64::MAX,
            )
            .unwrap();
            assert!(
                bounded_snapshot_size(&w).unwrap().saturating_sub(before)
                    <= APPROVAL_DECISION_HEADROOM
            );
            assert!(matches!(
                lookup_receipt_current(&store, &w, &client, u64::MAX).unwrap(),
                ReceiptStatus::Applied { .. }
            ));
        }
        let loaded = load_workspace_recover(&mut store).unwrap();
        assert_eq!(
            loaded
                .approvals
                .iter()
                .map(|a| a.status.as_str())
                .collect::<Vec<_>>(),
            vec!["approved", "denied"]
        );
        assert_eq!(pending_approval_count(&loaded), 0);
    }
    #[test]
    fn legacy_pending_approval_can_progress_without_worsening_reserve_deficit() {
        use crate::service::{MutationRoute, apply_json_idempotent};
        let mut store = Store::memory().unwrap();
        let mut w = Workspace::default();
        let a = w.add_goal("one").unwrap();
        let b = w.add_goal("two").unwrap();
        w.run_demo(a).unwrap();
        w.run_demo(b).unwrap();
        let bytes = bounded_snapshot_size(&w).unwrap();
        w.events[0]
            .message
            .push_str(&"x".repeat(MAX_SNAPSHOT_BYTES - 900 - bytes));
        assert!(reserved_snapshot_size(&w).unwrap() > MAX_SNAPSHOT_BYTES);
        w.store_revision = store.save_at(w.store_revision, &w).unwrap();
        let body = serde_json::to_vec(&serde_json::json!({"id":a,"decision":"approve"})).unwrap();
        apply_json_idempotent(
            &mut store,
            &mut w,
            MutationRoute::Approval,
            &body,
            0,
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            u64::MAX,
        )
        .unwrap();
        assert_eq!(pending_approval_count(&w), 1);
        let body = serde_json::to_vec(&serde_json::json!({"id":b,"decision":"deny"})).unwrap();
        apply_json_idempotent(
            &mut store,
            &mut w,
            MutationRoute::Approval,
            &body,
            0,
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            u64::MAX,
        )
        .unwrap();
        assert_eq!(
            pending_approval_count(&load_workspace_recover(&mut store).unwrap()),
            0
        );
    }
    #[test]
    fn project_capacity_and_old_claim_replay() {
        let mut w = Workspace::default();
        let a = w.add_goal_with_mode("A", "all", None).unwrap();
        let b = w.add_goal_with_mode("B", "all", None).unwrap();
        issue(&mut w, a, "start", None, None);
        issue(&mut w, b, "start", None, None);
        issue(&mut w, a, "claim", None, None);
        issue(&mut w, b, "claim", None, None);
        assert_eq!(w.running_jobs(), 2);
        assert_eq!(w.goals[1].execution.as_ref().unwrap().running_count(), 0);
        let id = w.goals[0]
            .jobs
            .iter()
            .find(|j| j.state == Phase::Running)
            .unwrap()
            .id;
        issue(&mut w, a, "finish", Some(id), Some(1));
        assert_eq!(w.running_jobs(), 1);
        let before = w.clone();
        w.execution_command(b, 2, "claim", None, None).unwrap();
        assert_eq!(w, before);
        issue(&mut w, b, "claim", None, None);
        assert_eq!(w.running_jobs(), 2);
    }
    #[test]
    fn incremental_leader_plan_closes_and_preserves_approval_uniqueness() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        let id = transact(&mut st, &mut w, |s| {
            s.add_goal_with_mode("leader", "leader", None)
        })
        .unwrap();
        transact(&mut st, &mut w, |s| {
            s.execution_command(id, 1, "start", None, None)
        })
        .unwrap();
        while w.goals[0].status != "done" {
            issue(&mut w, id, "claim", None, None);
            let running: Vec<_> = w.goals[0]
                .jobs
                .iter()
                .filter(|j| j.state == Phase::Running)
                .map(|j| (j.id, j.attempt))
                .collect();
            assert!(!running.is_empty());
            for (j, a) in running {
                issue(&mut w, id, "finish", Some(j), Some(a));
            }
        }
        assert_eq!(w.approvals.len(), 1);
        assert!(valid_goal_record(&w.goals[0], 1));
        let goal = w.goals[0].clone();
        assert!(w.run_demo(id).is_err());
        assert_eq!(w.goals[0], goal);
    }
    #[test]
    fn event_rollover_remains_contiguous() {
        let mut w = Workspace::default();
        for i in 0..MAX_EVENTS + 3 {
            w.event("test", i.to_string()).unwrap();
        }
        assert_eq!(w.events.len(), MAX_EVENTS);
        assert_eq!(w.events_discarded, 3);
        assert_eq!(w.events[0].seq, 4);
        assert_eq!(w.next_seq as usize, MAX_EVENTS + 4);
    }
    #[test]
    fn stale_team_edit_is_rejected() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        let old = w.team_config.clone().unwrap();
        let mut changed = old.clone();
        changed.name = "new team".into();
        transact(&mut st, &mut w, |w| w.configure_team_at(changed, 0)).unwrap();
        assert_eq!(w.team_version, 1);
        assert!(transact(&mut st, &mut w, |w| w.configure_team_at(old, 0)).is_err());
        assert_eq!(
            load_workspace(&st).unwrap().team_config.unwrap().name,
            "new team"
        );
    }
    #[test]
    fn demo_closed_loop_and_persistence() {
        let mut store = Store::memory().unwrap();
        let mut w = Workspace::default();
        let id = transact(&mut store, &mut w, |w| w.add_goal("测试目标")).unwrap();
        transact(&mut store, &mut w, |w| w.run_demo(id)).unwrap();
        assert!(w.goals[0].jobs.iter().all(|j| j.state == Phase::Done));
        assert_eq!(w.approvals[0].status, "pending");
        transact(&mut store, &mut w, |w| w.decide(id, "approve")).unwrap();
        let loaded = load_workspace(&store).unwrap();
        assert_eq!(loaded.approvals[0].status, "approved");
        assert!(loaded.events.windows(2).all(|p| p[0].seq < p[1].seq));
    }
    #[test]
    fn immutable_team_and_modes_roundtrip() {
        let mut store = Store::memory().unwrap();
        let mut w = Workspace::default();
        let mut config = w.team_config.clone().unwrap();
        config.parallelism = 1;
        transact(&mut store, &mut w, |w| w.configure_team(config.clone())).unwrap();
        let g = transact(&mut store, &mut w, |w| {
            w.add_goal_with_mode("分组", "group", Some("执行组"))
        })
        .unwrap();
        let a = transact(&mut store, &mut w, |w| {
            w.add_goal_with_mode("全员", "all", None)
        })
        .unwrap();
        let l = transact(&mut store, &mut w, |w| {
            w.add_goal_with_mode("负责人", "leader", None)
        })
        .unwrap();
        assert_eq!(
            w.goals[0]
                .jobs
                .iter()
                .filter(|j| j.step == Step::Work)
                .count(),
            2
        );
        assert_eq!(
            w.goals[0]
                .jobs
                .iter()
                .filter(|j| j.step == Step::Review)
                .map(|j| j.owner.as_str())
                .collect::<Vec<_>>(),
            vec!["林岚"]
        );
        assert_eq!(
            w.goals[1]
                .jobs
                .iter()
                .filter(|j| j.step == Step::Work)
                .count(),
            3
        );
        assert_eq!(w.goals[2].jobs.len(), 1);
        assert_eq!(w.goals[2].jobs[0].step, Step::Plan);
        let mut replacement = config.clone();
        replacement.members.truncate(1);
        replacement.parallelism = 8;
        transact(&mut store, &mut w, |w| w.configure_team(replacement)).unwrap();
        for id in [g, a, l] {
            transact(&mut store, &mut w, |w| w.run_demo(id)).unwrap();
        }
        assert_eq!(w.goals[2].jobs.len(), 6);
        assert_eq!(w.goals[2].jobs[1].depends, vec![1]);
        assert_eq!(w.goals[2].team_snapshot.as_ref().unwrap(), &config);
        assert!(
            w.goals
                .iter()
                .all(|g| g.jobs.iter().all(|j| j.state == Phase::Done))
        );
        assert_eq!(
            load_workspace(&store).unwrap().goals[2]
                .team_snapshot
                .as_ref()
                .unwrap(),
            &config
        );
    }
    #[test]
    fn invalid_external_provider_group_or_mode_do_not_commit() {
        let mut store = Store::memory().unwrap();
        let mut w = Workspace::default();
        let before = serde_json::to_string(&w).unwrap();
        let mut config = w.team_config.clone().unwrap();
        config.members[0].provider = Provider::Api;
        config.members[0].model = "real-model".into();
        assert!(transact(&mut store, &mut w, |w| w.configure_team(config)).is_err());
        for (mode, g) in [
            ("group", None),
            ("group", Some("不存在")),
            ("all", Some("执行组")),
            ("unknown", None),
        ] {
            assert!(
                transact(&mut store, &mut w, |w| w
                    .add_goal_with_mode("目标", mode, g))
                .is_err()
            );
        }
        assert_eq!(before, serde_json::to_string(&w).unwrap());
    }
    #[test]
    fn old_alpha_hydrates_but_corrupt_configuration_fails() {
        let mut store = Store::memory().unwrap();
        let mut w = Workspace::default();
        w.add_goal("旧目标").unwrap();
        let mut value = serde_json::to_value(&w).unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.remove("team_config");
        obj.remove("schedule");
        let goal = obj.get_mut("goals").unwrap().as_array_mut().unwrap()[0]
            .as_object_mut()
            .unwrap();
        goal.remove("team_snapshot");
        goal.remove("dispatch_mode");
        goal.remove("group");
        store.save(&value).unwrap();
        let loaded = load_workspace(&store).unwrap();
        assert!(loaded.team_config.is_some());
        assert_eq!(loaded.goals[0].jobs.len(), 5);
        assert!(loaded.goals[0].team_snapshot.is_none());
        let mut corrupted = loaded.clone();
        corrupted.team_config.as_mut().unwrap().members[0].name = "different".into();
        store.save(&corrupted).unwrap();
        assert!(load_workspace(&store).is_err());
    }
    #[test]
    fn milestone_edits_validate_versions_refs_and_source() {
        let mut store = Store::memory().unwrap();
        let mut w = Workspace::default();
        let id = transact(&mut store, &mut w, |w| w.add_goal("里程碑项目")).unwrap();
        let m = milestones::Milestone {
            name: "执行".into(),
            goal_id: id.to_string(),
            due: "2027-01-01".into(),
            ..Default::default()
        };
        transact(&mut store, &mut w, |w| {
            w.edit_milestone(0, milestones::Edit::Upsert(&m), 0)
        })
        .unwrap();
        let before = serde_json::to_string(&w).unwrap();
        assert!(
            transact(&mut store, &mut w, |w| w.edit_milestone(
                0,
                milestones::Edit::Remove(1),
                1
            ))
            .is_err()
        );
        let forged = milestones::Milestone {
            source_job: 4,
            source_row: 1,
            ..m.clone()
        };
        assert!(
            transact(&mut store, &mut w, |w| w.edit_milestone(
                1,
                milestones::Edit::Upsert(&forged),
                1
            ))
            .is_err()
        );
        let bad = milestones::Milestone {
            goal_id: "999".into(),
            ..m.clone()
        };
        assert!(
            transact(&mut store, &mut w, |w| w.edit_milestone(
                1,
                milestones::Edit::Upsert(&bad),
                1
            ))
            .is_err()
        );
        assert_eq!(before, serde_json::to_string(&w).unwrap());
        let loaded = load_workspace(&store).unwrap();
        assert_eq!(loaded.schedule.version, 1);
        let mut bad = loaded;
        bad.schedule.items[0].goal_id = "999".into();
        store.save(&bad).unwrap();
        assert!(load_workspace(&store).is_err());
    }
    #[test]
    fn rejects_invalid_persisted_counters() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        w.add_goal("goal").unwrap();
        w.next_id = 1;
        st.save(&w).unwrap();
        assert!(load_workspace(&st).is_err());
    }
    #[test]
    fn repeated_or_invalid_action_keeps_state() {
        let mut store = Store::memory().unwrap();
        let mut w = Workspace::default();
        assert!(transact(&mut store, &mut w, |w| w.add_goal(" ")).is_err());
        assert!(w.goals.is_empty());
        let id = transact(&mut store, &mut w, |w| w.add_goal("x")).unwrap();
        transact(&mut store, &mut w, |w| w.run_demo(id)).unwrap();
        let before = serde_json::to_string(&w).unwrap();
        assert!(transact(&mut store, &mut w, |w| w.run_demo(id)).is_err());
        assert!(transact(&mut store, &mut w, |w| w.decide(id, "garbage")).is_err());
        assert_eq!(before, serde_json::to_string(&w).unwrap());
    }
}
