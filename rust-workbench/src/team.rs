//! Pure configuration and planning rules for a single team snapshot.
//!
//! A valid plan is not a provider grant. Authorize each job again just before
//! dispatch, including all derived sources. This module never calls a model.
use crate::policy::Provider;
use crate::scheduler::{Job, MAX_PARALLELISM, Step, validate_dag};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fmt};

pub const CAPACITY: usize = 64;
const MAX_PLAN_BYTES: usize = 1_200_000;

#[derive(Serialize, Deserialize)]
#[serde(remote = "Provider", rename_all = "camelCase")]
enum ProviderWire {
    Demo,
    Codex,
    Claude,
    Api,
    WorkBuddy,
    DeepSeekHarness,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub name: String,
    pub role: Option<String>,
    pub prompt: String,
    #[serde(with = "ProviderWire")]
    pub provider: Provider,
    pub model: String,
    pub read_brief: bool,
    pub reviewer: String,
    #[serde(default)]
    pub group: String,
}
impl Member {
    pub fn focus(&self) -> &str {
        self.role
            .as_deref()
            .filter(|r| !r.trim().is_empty())
            .unwrap_or("自主分析")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Team {
    pub name: String,
    pub lead: String,
    pub members: Vec<Member>,
    #[serde(default = "default_parallelism")]
    pub parallelism: usize,
}
fn default_parallelism() -> usize {
    2
}

/// Preserve legacy null/empty/named-group distinctions explicitly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchMode {
    Leader,
    All,
    Group(String),
}
impl DispatchMode {
    pub fn from_legacy(group: Option<&str>) -> Self {
        match group {
            None => Self::Leader,
            Some("") => Self::All,
            Some(g) => Self::Group(g.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub owner: String,
    pub title: String,
    pub instruction: String,
    /// One-based references to earlier *assignments*, not compiled job IDs.
    pub depends: Vec<usize>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub tasks: Vec<Assignment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanningError {
    TeamName,
    TeamSize,
    Concurrency,
    MemberName,
    DuplicateMember,
    GroupName,
    UnknownLead,
    UnknownReviewer,
    SelfReview,
    RoleOrPrompt,
    Model,
    UnknownGroup,
    Goal,
    InvalidJson,
    PlanSize,
    UnknownOwner,
    Title,
    Instruction,
    Dependency,
    JobId,
    InvalidGraph,
    BriefPermission,
}
impl fmt::Display for PlanningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid team or plan: {self:?}")
    }
}
impl std::error::Error for PlanningError {}
type Result<T> = std::result::Result<T, PlanningError>;

// Legacy string limits are measured in UTF-16 code units, not UTF-8 bytes.
fn bounded(s: &str, max: usize) -> bool {
    s.encode_utf16().take(max + 1).count() <= max
}
fn required(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && bounded(s, max)
}

impl Plan {
    /// Accept an ordinary JSON object or a single fenced JSON block.
    pub fn parse(raw: &str) -> Result<Self> {
        if raw.len() > MAX_PLAN_BYTES {
            return Err(PlanningError::PlanSize);
        }
        let s = raw.trim();
        let json = if let Some(head) = s.strip_prefix("```") {
            let (lang, rest) = head.split_once('\n').ok_or(PlanningError::InvalidJson)?;
            if !lang.trim().is_empty() && !lang.trim().eq_ignore_ascii_case("json") {
                return Err(PlanningError::InvalidJson);
            }
            rest.strip_suffix("```")
                .ok_or(PlanningError::InvalidJson)?
                .trim()
        } else {
            s
        };
        let plan: Self = serde_json::from_str(json).map_err(|_| PlanningError::InvalidJson)?;
        if !(1..=CAPACITY).contains(&plan.tasks.len()) {
            return Err(PlanningError::PlanSize);
        }
        Ok(plan)
    }
}
impl Team {
    /// Member/reviewer lookup is deliberately exact; duplicate detection is case-insensitive.
    pub fn get(&self, name: &str) -> Option<&Member> {
        self.members.iter().find(|m| m.name == name)
    }
    pub fn validate(&self) -> Result<()> {
        if !required(&self.name, 40) {
            return Err(PlanningError::TeamName);
        }
        if !(1..=CAPACITY).contains(&self.members.len()) {
            return Err(PlanningError::TeamSize);
        }
        if !(1..=MAX_PARALLELISM).contains(&self.parallelism) {
            return Err(PlanningError::Concurrency);
        }
        let mut names = BTreeSet::new();
        for m in &self.members {
            if !required(&m.name, 20)
                || m.name
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || c == '@')
            {
                return Err(PlanningError::MemberName);
            }
            // Uppercasing conservatively treats Unicode case expansions as collisions;
            // display spelling and all owner/reviewer references remain unchanged.
            if !names.insert(m.name.to_uppercase()) {
                return Err(PlanningError::DuplicateMember);
            }
            if !bounded(&m.group, 24)
                || m.group.trim() != m.group
                || m.group.chars().any(char::is_control)
            {
                return Err(PlanningError::GroupName);
            }
            if !bounded(m.role.as_deref().unwrap_or(""), 100) || !bounded(&m.prompt, 3000) {
                return Err(PlanningError::RoleOrPrompt);
            }
            if !bounded(&m.model, 150)
                || m.model.starts_with('-')
                || m.model.chars().any(char::is_control)
                || (m.provider == Provider::Api && m.model.trim().is_empty())
            {
                return Err(PlanningError::Model);
            }
        }
        if self.get(&self.lead).is_none() {
            return Err(PlanningError::UnknownLead);
        }
        for m in &self.members {
            if !m.reviewer.is_empty() {
                if m.reviewer == m.name {
                    return Err(PlanningError::SelfReview);
                }
                if self.get(&m.reviewer).is_none() {
                    return Err(PlanningError::UnknownReviewer);
                }
            }
        }
        Ok(())
    }
    fn workers(&self, mode: &DispatchMode) -> Result<Vec<&Member>> {
        match mode {
            DispatchMode::Leader | DispatchMode::All => Ok(self.members.iter().collect()),
            DispatchMode::Group(g) => {
                if g.is_empty() {
                    return Err(PlanningError::UnknownGroup);
                }
                let people: Vec<_> = self.members.iter().filter(|m| &m.group == g).collect();
                if people.is_empty() {
                    Err(PlanningError::UnknownGroup)
                } else {
                    Ok(people)
                }
            }
        }
    }
    /// Preliminary check for a nonempty restricted source snapshot. This is not a
    /// replacement for the per-job policy check (which also covers derived data).
    pub fn validate_brief_recipients(&self, mode: &DispatchMode, has_brief: bool) -> Result<()> {
        self.validate()?;
        let workers = self.workers(mode)?;
        if !has_brief {
            return Ok(());
        }
        let lead = self.get(&self.lead).ok_or(PlanningError::UnknownLead)?;
        let mut may_receive = lead.read_brief;
        for m in workers {
            may_receive |= m.read_brief;
            if !m.reviewer.is_empty() {
                let reviewer = self
                    .get(&m.reviewer)
                    .ok_or(PlanningError::UnknownReviewer)?;
                may_receive |= reviewer.read_brief;
                if m.read_brief && !reviewer.read_brief {
                    return Err(PlanningError::BriefPermission);
                }
            }
        }
        if may_receive && !lead.read_brief {
            return Err(PlanningError::BriefPermission);
        }
        Ok(())
    }
    /// Leader mode creates one planning job. All/group bypass the planner, create
    /// one work item per selected member, insert requested reviews and a summary.
    pub fn dispatch(&self, mode: &DispatchMode, goal: &str) -> Result<Vec<Job>> {
        self.validate()?;
        let goal = goal.trim();
        if !required(goal, 1000) {
            return Err(PlanningError::Goal);
        }
        if mode == &DispatchMode::Leader {
            return Ok(vec![make_job(
                1,
                Step::Plan,
                &self.lead,
                "拆解目标与分配任务",
                goal,
                vec![],
            )]);
        }
        let tasks = self
            .workers(mode)?
            .into_iter()
            .map(|m| Assignment {
                owner: m.name.clone(),
                title: m.focus().to_owned(),
                instruction: format!(
                    "请按「{}」要求独立完成目标，写出你的分析、依据和建议。",
                    m.focus()
                ),
                depends: vec![],
            })
            .collect();
        self.expand_plan(&Plan { tasks }, 1)
    }
    /// Constructs a fresh graph; invalid assignments never partially mutate a queue.
    /// Set first_id to 1 for a new graph or last_job_id+1 after the finished planner.
    pub fn expand_plan(&self, plan: &Plan, first_id: u32) -> Result<Vec<Job>> {
        self.validate()?;
        if first_id == 0 {
            return Err(PlanningError::JobId);
        }
        if !(1..=CAPACITY).contains(&plan.tasks.len()) {
            return Err(PlanningError::PlanSize);
        }
        let mut jobs = Vec::with_capacity(plan.tasks.len() * 2 + 1);
        let mut finals = Vec::with_capacity(plan.tasks.len());
        for (index, a) in plan.tasks.iter().enumerate() {
            let owner = self.get(&a.owner).ok_or(PlanningError::UnknownOwner)?;
            if !required(&a.title, 120) {
                return Err(PlanningError::Title);
            }
            if !required(&a.instruction, 4000) {
                return Err(PlanningError::Instruction);
            }
            if a.depends.len() > CAPACITY {
                return Err(PlanningError::Dependency);
            }
            let mut seen = BTreeSet::new();
            let mut deps = Vec::new();
            for &d in &a.depends {
                if d == 0 || d > index {
                    return Err(PlanningError::Dependency);
                }
                if seen.insert(d) {
                    deps.push(finals[d - 1]);
                }
            }
            let id = first_id
                .checked_add(jobs.len() as u32)
                .ok_or(PlanningError::JobId)?;
            jobs.push(make_job(
                id,
                Step::Work,
                &owner.name,
                &a.title,
                &a.instruction,
                deps,
            ));
            let end = if owner.reviewer.is_empty() {
                id
            } else {
                let review_id = id.checked_add(1).ok_or(PlanningError::JobId)?;
                jobs.push(make_job(
                    review_id,
                    Step::Review,
                    &owner.reviewer,
                    &format!("复核 · {}", a.title),
                    "对照验收标准核查上游成果，给出修正后的完整结果及待确认问题。",
                    vec![id],
                ));
                review_id
            };
            finals.push(end);
        }
        let id = first_id
            .checked_add(jobs.len() as u32)
            .ok_or(PlanningError::JobId)?;
        jobs.push(make_job(
            id,
            Step::Summary,
            &self.lead,
            "汇总交付成果",
            "结合成员交付物，按验收条件汇总最终成果。列明依据、缺项和下一步。",
            finals,
        ));
        validate_dag(&jobs).map_err(|_| PlanningError::InvalidGraph)?;
        Ok(jobs)
    }
}
fn make_job(id: u32, step: Step, owner: &str, title: &str, input: &str, depends: Vec<u32>) -> Job {
    let mut job = Job::new(id, step, depends);
    job.owner = owner.into();
    job.title = title.into();
    job.input = input.into();
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    fn member(name: &str) -> Member {
        Member {
            name: name.into(),
            role: None,
            prompt: String::new(),
            provider: Provider::Demo,
            model: String::new(),
            read_brief: false,
            reviewer: String::new(),
            group: String::new(),
        }
    }
    fn team() -> Team {
        let mut a = member("研究员");
        a.group = "调研".into();
        a.reviewer = "负责人".into();
        Team {
            name: "项目".into(),
            lead: "负责人".into(),
            members: vec![member("负责人"), a, member("编辑")],
            parallelism: 2,
        }
    }
    fn task(owner: &str, ds: &[usize]) -> Assignment {
        Assignment {
            owner: owner.into(),
            title: "工作".into(),
            instruction: "产出一个结果".into(),
            depends: ds.into(),
        }
    }
    #[test]
    fn legacy_defaults_and_wire() {
        let t:Team=serde_json::from_str(r#"{"name":"项目","lead":"A","members":[{"name":"A","role":null,"prompt":"","provider":"deepSeekHarness","model":"","readBrief":false,"reviewer":""}]}"#).unwrap();
        t.validate().unwrap();
        assert_eq!(t.parallelism, 2);
        assert_eq!(t.members[0].group, "");
        assert_eq!(t.members[0].focus(), "自主分析");
        assert!(
            serde_json::to_string(&t)
                .unwrap()
                .contains("deepSeekHarness")
        );
    }
    #[test]
    fn legacy_three_dispatch_modes() {
        let t = team();
        let a = t
            .dispatch(&DispatchMode::from_legacy(None), "任务")
            .unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].step, Step::Plan);
        let a = t
            .dispatch(&DispatchMode::from_legacy(Some("")), "任务")
            .unwrap();
        assert_eq!(a.iter().filter(|j| j.step == Step::Work).count(), 3);
        let a = t
            .dispatch(&DispatchMode::from_legacy(Some("调研")), "任务")
            .unwrap();
        assert_eq!(a.len(), 3);
        assert_eq!(a[0].owner, "研究员");
        assert_eq!(a[1].owner, "负责人");
        assert_eq!(a[2].owner, "负责人");
        assert_eq!(
            t.dispatch(&DispatchMode::Group("X".into()), "任务"),
            Err(PlanningError::UnknownGroup)
        );
    }
    #[test]
    fn reviewed_outputs_are_dependency_and_summary_targets() {
        let t = team();
        let js = t
            .expand_plan(
                &Plan {
                    tasks: vec![task("研究员", &[]), task("编辑", &[1, 1])],
                },
                2,
            )
            .unwrap();
        assert_eq!(
            js.iter().map(|j| j.id).collect::<Vec<_>>(),
            vec![2, 3, 4, 5]
        );
        assert_eq!(js[1].depends, vec![2]);
        assert_eq!(js[2].depends, vec![3]);
        assert_eq!(js[3].depends, vec![3, 4]);
    }
    #[test]
    fn malformed_plans_fail_atomically() {
        let t = team();
        for deps in [[0], [1], [2]] {
            assert_eq!(
                t.expand_plan(
                    &Plan {
                        tasks: vec![task("编辑", &deps)]
                    },
                    1
                ),
                Err(PlanningError::Dependency)
            );
        }
        assert_eq!(
            t.expand_plan(
                &Plan {
                    tasks: vec![task("编辑", &[]), task("外人", &[])]
                },
                1
            ),
            Err(PlanningError::UnknownOwner)
        );
        assert_eq!(
            t.expand_plan(
                &Plan {
                    tasks: vec![task("编辑", &[])]
                },
                u32::MAX
            ),
            Err(PlanningError::JobId)
        );
        assert!(Plan::parse("{\"tasks\":[]}").is_err());
        assert!(Plan::parse("{\"tasks\":[null]}").is_err());
        assert!(
            Plan::parse("{\"tasks\":[{\"owner\":\"a\",\"title\":\"a\",\"instruction\":\"i\"}]}")
                .is_err()
        );
        assert!(
            Plan::parse(&format!(
                "```json\n{}\n```",
                serde_json::to_string(&Plan {
                    tasks: vec![task("编辑", &[])]
                })
                .unwrap()
            ))
            .is_ok()
        );
    }
    #[test]
    fn validates_member_and_provider_boundaries() {
        let mut t = team();
        t.members[1].reviewer = t.members[1].name.clone();
        assert_eq!(t.validate(), Err(PlanningError::SelfReview));
        let mut t = team();
        t.members[1].provider = Provider::Api;
        assert_eq!(t.validate(), Err(PlanningError::Model));
        t.members[1].model = "-arg".into();
        assert_eq!(t.validate(), Err(PlanningError::Model));
        t.members[1].model = "valid-model".into();
        assert!(t.validate().is_ok());
        let mut t = team();
        t.members.push(member("a"));
        t.members.push(member("A"));
        assert_eq!(t.validate(), Err(PlanningError::DuplicateMember));
        let mut t = team();
        t.members[1].group = " G ".into();
        assert_eq!(t.validate(), Err(PlanningError::GroupName));
        let mut t = team();
        t.members[2].name = "👩".repeat(11);
        assert_eq!(t.validate(), Err(PlanningError::MemberName));
    }
    #[test]
    fn full_team_at_capacity() {
        let mut t = Team {
            name: "大团队".into(),
            lead: "成员01".into(),
            parallelism: 8,
            members: (1..=64).map(|i| member(&format!("成员{i:02}"))).collect(),
        };
        let js = t.dispatch(&DispatchMode::All, "目标").unwrap();
        assert_eq!(js.len(), 65);
        assert_eq!(js.last().unwrap().depends.len(), 64);
        t.parallelism = 9;
        assert_eq!(t.validate(), Err(PlanningError::Concurrency));
        t.parallelism = 2;
        t.members.push(member("65"));
        assert_eq!(t.validate(), Err(PlanningError::TeamSize));
    }
    #[test]
    fn sensitive_outputs_require_reviewer_and_lead() {
        let mut t = team();
        t.members[1].read_brief = true;
        assert_eq!(
            t.validate_brief_recipients(&DispatchMode::All, true),
            Err(PlanningError::BriefPermission)
        );
        assert!(
            t.validate_brief_recipients(&DispatchMode::All, false)
                .is_ok()
        );
        t.members[0].read_brief = true;
        assert!(
            t.validate_brief_recipients(&DispatchMode::All, true)
                .is_ok()
        );
    }
}
