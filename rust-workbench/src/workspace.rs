//! Local demo state. The legacy project database is never opened by this workspace.
use crate::scheduler::{self, Job, Phase, Step};
use crate::store::{Store, StoreError};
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub kind: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    pub id: u32,
    pub goal_id: u32,
    pub title: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workspace {
    pub goals: Vec<Goal>,
    pub team: Vec<Member>,
    pub events: Vec<Event>,
    pub approvals: Vec<Approval>,
    #[serde(default)]
    pub team_config: Option<team::Team>,
    #[serde(default)]
    pub team_version: u32,
    #[serde(default)]
    pub schedule: milestones::Schedule,
    next_id: u32,
    next_seq: u64,
}
impl Default for Workspace {
    fn default() -> Self {
        let config = default_team();
        Self {
            goals: vec![],
            team: team_projection(&config),
            events: vec![],
            approvals: vec![],
            team_config: Some(config),
            team_version: 0,
            schedule: milestones::Schedule::default(),
            next_id: 1,
            next_seq: 1,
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

impl Workspace {
    fn event(&mut self, kind: &str, message: String) -> Result<(), String> {
        if self.events.len() >= MAX_EVENTS {
            return Err("Demo event limit reached; create a new workspace.".into());
        }
        let seq = self.next_seq;
        self.next_seq = seq.checked_add(1).ok_or("event sequence exhausted")?;
        self.events.push(Event {
            seq,
            kind: kind.into(),
            message,
        });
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
    /// Fixed synthetic output, no provider invocation or external effect.
    pub fn run_demo(&mut self, goal_id: u32) -> Result<(), String> {
        let idx = self
            .goals
            .iter()
            .position(|g| g.id == goal_id)
            .ok_or("目标不存在")?;
        if self.goals[idx].status != "queued" {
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
            if mode == "leader" && goal.status == "done" {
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

pub fn load_workspace(store: &Store) -> Result<Workspace, StoreError> {
    let mut value = store.load::<Workspace>()?.unwrap_or_default();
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
    if value.goals.len() > MAX_GOALS
        || value.events.len() > MAX_EVENTS
        || ids.len() != value.goals.len()
        || ids.contains(&0)
        || value.next_id <= ids.iter().copied().max().unwrap_or(0)
        || value.next_seq <= value.events.last().map(|e| e.seq).unwrap_or(0)
        || value.events.iter().any(|e| e.seq == 0)
        || !value.events.windows(2).all(|p| p[0].seq < p[1].seq)
        || approvals.len() != value.approvals.len()
        || value.approvals.iter().any(|a| {
            a.id != a.goal_id
                || !ids.contains(&a.goal_id)
                || !matches!(a.status.as_str(), "pending" | "approved" | "denied")
        })
        || value.goals.iter().any(|g| {
            scheduler::validate_dag(&g.jobs).is_err()
                || g.jobs.is_empty()
                || validate_title(&g.title).is_err()
                || g.title.trim() != g.title
                || g.team_snapshot
                    .as_ref()
                    .is_some_and(|t| validate_offline_team(t).is_err())
                || !valid_goal_template(g)
                || !matches!(g.status.as_str(), "queued" | "done")
                || (g.status == "done"
                    && (!g.jobs.iter().all(|j| j.state == Phase::Done)
                        || !approvals.contains(&g.id)))
                || (g.status == "queued"
                    && (!g.jobs.iter().all(|j| j.state == Phase::Queued)
                        || approvals.contains(&g.id)))
        })
    {
        return Err(StoreError::InvalidSchema);
    }
    Ok(value)
}

/// Commit first; if serialization or persistence fail, in-memory state is unchanged.
pub fn transact<T>(
    store: &mut Store,
    state: &mut Workspace,
    action: impl FnOnce(&mut Workspace) -> Result<T, String>,
) -> Result<T, String> {
    let mut next = state.clone();
    let result = action(&mut next)?;
    store.save(&next).map_err(|e| match e {
        StoreError::StaleSnapshot => {
            "另一实例已更新工作区，请重启此预览以重新加载；当前操作未保存".to_owned()
        }
        _ => "本地存储失败，操作未保存".to_owned(),
    })?;
    *state = next;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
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
