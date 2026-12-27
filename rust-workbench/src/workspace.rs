//! Local demo state. The legacy project database is never opened by this workspace.
use crate::scheduler::{self, Job, Phase, Step};
use crate::store::{Store, StoreError};
use serde::{Deserialize, Serialize};

const MAX_GOALS: usize = 500;
const MAX_EVENTS: usize = 12_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    next_id: u32,
    next_seq: u64,
}
impl Default for Workspace {
    fn default() -> Self {
        Self {
            goals: vec![],
            team: [
                ("林岚", "项目负责人"),
                ("陈屿", "方案设计"),
                ("苏禾", "风险分析"),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (name, role))| Member {
                id: i as u32 + 1,
                name: name.into(),
                role: role.into(),
                provider: "demo".into(),
            })
            .collect(),
            events: vec![],
            approvals: vec![],
            next_id: 1,
            next_seq: 1,
        }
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
    pub fn add_goal(&mut self, raw: &str) -> Result<u32, String> {
        let title = raw.trim();
        if title.is_empty() || title.chars().count() > 160 || title.chars().any(char::is_control) {
            return Err("目标名称需要 1–160 个字符且不含控制字符".into());
        }
        if self.goals.len() >= MAX_GOALS {
            return Err("目标数达到本地预览版上限".into());
        }
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or("goal ID exhausted")?;
        let jobs = vec![
            job(1, Step::Plan, "拆解目标", vec![]),
            job(2, Step::Work, "方案设计", vec![1]),
            job(3, Step::Work, "风险分析", vec![1]),
            job(4, Step::Review, "交叉复核", vec![2, 3]),
            job(5, Step::Summary, "负责人汇总", vec![4]),
        ];
        scheduler::validate_dag(&jobs).map_err(|e| e.to_string())?;
        self.goals.push(Goal {
            id,
            title: title.into(),
            status: "queued".into(),
            jobs,
        });
        self.event("goal.created", format!("目标 #{id} 已创建"))?;
        Ok(id)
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
        self.goals[idx].status = "running".into();
        self.event("goal.started", format!("目标 #{goal_id} 开始本地演示"))?;
        loop {
            let ready = scheduler::ready_jobs(&self.goals[idx].jobs, false, 2)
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
                let output = match id {
                    1 => "演示：明确验收条件，拆为方案和风险分析。",
                    2 => "演示：定义范围、实施步骤、验收清单。",
                    3 => "演示：检查依赖、授权和数据缺口。",
                    4 => "演示：方案与风险报告已交叉核对，仍需人工验收。",
                    _ => "演示：合并前序结果，等待用户验收。没有真实模型参与。",
                }
                .to_owned();
                scheduler::complete(&mut self.goals[idx].jobs, lease, Ok(output))
                    .map_err(|e| e.to_string())?;
                self.event(
                    "job.completed",
                    format!("目标 #{goal_id} / 任务 #{id} 完成"),
                )?;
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

pub fn load_workspace(store: &Store) -> Result<Workspace, StoreError> {
    let value = store.load::<Workspace>()?.unwrap_or_default();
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
