//! Transport-neutral mutation boundary for the offline preview. The caller
//! must authenticate the user, enforce origin/IPC restrictions, stream input
//! with a size cap before allocation, and hold the project's writer lock.
//! These functions do not listen on ports, open files, use credentials, or
//! accept commands. A successful mutation has been persisted by transact.
use crate::{
    milestones::{Edit, Milestone},
    store::Store,
    team::Team,
    workspace::{Workspace, transact},
};
use serde::{Deserialize, de::DeserializeOwned};
use std::fmt;

pub const MAX_BODY: usize = 32 * 1024;
pub const MAX_TEAM_BODY: usize = 1536 * 1024;

/// The only supported mutations; no plugin, generic command or code execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationRoute {
    GoalCreate,
    DemoRun,
    Approval,
    TeamConfigure,
    MilestoneEdit,
}
impl MutationRoute {
    /// Existing HTTP path adapter. Native hosts can select the enum directly.
    /// Matching is exact: there is no prefix, normalization, or decoding.
    pub fn from_path(path: &str) -> Option<Self> {
        Some(match path {
            "/api/goals" => Self::GoalCreate,
            "/api/demo/run" => Self::DemoRun,
            "/api/approvals" => Self::Approval,
            "/api/team" => Self::TeamConfigure,
            "/api/milestones" => Self::MilestoneEdit,
            _ => return None,
        })
    }
    pub const fn max_body(self) -> usize {
        match self {
            Self::TeamConfigure => MAX_TEAM_BODY,
            _ => MAX_BODY,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    Invalid(String),
    Conflict(String),
    BodyTooLarge,
}
impl ServiceError {
    pub const fn status_code(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Conflict(_) => 409,
            Self::BodyTooLarge => 413,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(e) | Self::Conflict(e) => e,
            Self::BodyTooLarge => "Request body too large",
        }
    }
    fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
    // workspace::transact currently exposes String errors. Constrain this
    // legacy classifier to the fixed conflict codes used by that API.
    fn from_workspace(message: String) -> Self {
        if message.starts_with("另一实例已更新")
            || message.starts_with("Team: StaleVersion")
            || message == "Schedule: StaleVersion"
        {
            Self::Conflict(message)
        } else {
            Self::Invalid(message)
        }
    }
}
impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for ServiceError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewGoal {
    title: String,
    mode: Option<String>,
    group: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunDemo {
    goal_id: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    id: u32,
    decision: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamRequest {
    team: Team,
    expected_version: Option<u32>,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum MilestoneRequest {
    Upsert {
        expected_version: u32,
        item: Milestone,
    },
    Remove {
        expected_version: u32,
        id: u32,
    },
}
fn decode<T: DeserializeOwned>(body: &[u8], message: &str) -> Result<T, ServiceError> {
    // Deliberately don't echo raw JSON or parser errors with excerpts.
    serde_json::from_slice(body).map_err(|_| ServiceError::invalid(message))
}

/// Apply exactly one bounded JSON mutation, with the same semantic checks
/// for HTTP and future local native IPC. No change survives malformed input,
/// failed validation, stale revision, or a failed storage commit. `now_ms`
/// comes from a trusted host clock; it is used only for milestone audit history.
pub fn apply_json(
    store: &mut Store,
    state: &mut Workspace,
    route: MutationRoute,
    body: &[u8],
    now_ms: i64,
) -> Result<(), ServiceError> {
    if body.len() > route.max_body() {
        return Err(ServiceError::BodyTooLarge);
    }
    let result = match route {
        MutationRoute::GoalCreate => {
            let v: NewGoal = decode(body, "Invalid goal request")?;
            transact(store, state, |s| {
                match (v.mode.as_deref(), v.group.as_deref()) {
                    (None, None) => s.add_goal(&v.title).map(|_| ()),
                    (Some(mode), group) => s.add_goal_with_mode(&v.title, mode, group).map(|_| ()),
                    _ => Err("group requires dispatch mode".into()),
                }
            })
        }
        MutationRoute::DemoRun => {
            let v: RunDemo = decode(body, "Invalid demo request")?;
            transact(store, state, |s| s.run_demo(v.goal_id))
        }
        MutationRoute::Approval => {
            let v: Decision = decode(body, "Invalid approval request")?;
            transact(store, state, |s| s.decide(v.id, &v.decision))
        }
        MutationRoute::TeamConfigure => {
            let v: TeamRequest = decode(body, "Invalid team request")?;
            transact(store, state, |s| {
                s.configure_team_at(v.team, v.expected_version.unwrap_or(s.team_version))
            })
        }
        MutationRoute::MilestoneEdit => {
            let v: MilestoneRequest = decode(body, "Invalid milestone request")?;
            if now_ms < 0 {
                return Err(ServiceError::invalid("系统时间无效"));
            }
            transact(store, state, |s| match v {
                MilestoneRequest::Upsert {
                    expected_version,
                    item,
                } => {
                    if item.source_job != 0 || item.source_row != 0 || item.recheck {
                        return Err("不能伪造里程碑来源或复核标记".into());
                    }
                    s.edit_milestone(expected_version, Edit::Upsert(&item), now_ms)
                }
                MilestoneRequest::Remove {
                    expected_version,
                    id,
                } => s.edit_milestone(expected_version, Edit::Remove(id), now_ms),
            })
        }
    };
    result.map_err(ServiceError::from_workspace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{scheduler::Phase, workspace::load_workspace};
    use serde_json::{Value, json};

    fn apply(
        store: &mut Store,
        state: &mut Workspace,
        route: MutationRoute,
        value: Value,
    ) -> Result<(), ServiceError> {
        apply_json(
            store,
            state,
            route,
            &serde_json::to_vec(&value).unwrap(),
            42,
        )
    }
    fn snap(state: &Workspace) -> Value {
        serde_json::to_value(state).unwrap()
    }

    #[test]
    fn fixed_route_allowlist_and_per_route_limit() {
        for (path, expected) in [
            ("/api/goals", MutationRoute::GoalCreate),
            ("/api/demo/run", MutationRoute::DemoRun),
            ("/api/approvals", MutationRoute::Approval),
            ("/api/team", MutationRoute::TeamConfigure),
            ("/api/milestones", MutationRoute::MilestoneEdit),
        ] {
            assert_eq!(MutationRoute::from_path(path), Some(expected));
        }
        for path in [
            "/api/state",
            "/api/team/",
            "/api/team?x=1",
            "/api/exec",
            "/api/%74eam",
            "/api/../api/goals",
        ] {
            assert_eq!(MutationRoute::from_path(path), None);
        }
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        for route in [
            MutationRoute::GoalCreate,
            MutationRoute::DemoRun,
            MutationRoute::Approval,
            MutationRoute::TeamConfigure,
            MutationRoute::MilestoneEdit,
        ] {
            let cap = route.max_body();
            assert_eq!(
                cap,
                if route == MutationRoute::TeamConfigure {
                    1536 * 1024
                } else {
                    32 * 1024
                }
            );
            let payload = vec![b' '; cap + 1];
            let before = snap(&w);
            assert_eq!(
                apply_json(&mut st, &mut w, route, &payload, 0),
                Err(ServiceError::BodyTooLarge)
            );
            assert_eq!(snap(&w), before);
        }
        // At the cap, malformed JSON is still a 400, not a size violation.
        let payload = vec![b' '; MAX_BODY];
        assert_eq!(
            apply_json(&mut st, &mut w, MutationRoute::GoalCreate, &payload, 0)
                .unwrap_err()
                .status_code(),
            400
        );
    }

    #[test]
    fn goal_approval_and_persistence_parity() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        apply(
            &mut st,
            &mut w,
            MutationRoute::GoalCreate,
            json!({"title":"旧目标"}),
        )
        .unwrap();
        assert_eq!(w.goals[0].jobs.len(), 5);
        assert!(w.goals[0].dispatch_mode.is_none());
        apply(
            &mut st,
            &mut w,
            MutationRoute::GoalCreate,
            json!({"title":"负责人任务","mode":"leader"}),
        )
        .unwrap();
        assert_eq!(w.goals[1].jobs.len(), 1);
        apply(
            &mut st,
            &mut w,
            MutationRoute::DemoRun,
            json!({"goal_id":2}),
        )
        .unwrap();
        assert!(w.goals[1].jobs.iter().all(|j| j.state == Phase::Done));
        assert_eq!(w.approvals[0].goal_id, 2);
        apply(
            &mut st,
            &mut w,
            MutationRoute::Approval,
            json!({"id":2,"decision":"approve"}),
        )
        .unwrap();
        assert_eq!(w.approvals[0].status, "approved");
        assert_eq!(snap(&load_workspace(&st).unwrap()), snap(&w));
        let before = snap(&w);
        assert_eq!(
            apply(
                &mut st,
                &mut w,
                MutationRoute::Approval,
                json!({"id":2,"decision":"deny"})
            )
            .unwrap_err()
            .status_code(),
            400
        );
        assert_eq!(snap(&w), before);
    }

    #[test]
    fn typed_invalid_requests_rollback_and_do_not_echo_input() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        for (route, v) in [
            (
                MutationRoute::GoalCreate,
                json!({"title":"example","group":"x"}),
            ),
            (
                MutationRoute::GoalCreate,
                json!({"title":"example","unknown":"SECRET EXCERPT"}),
            ),
            (
                MutationRoute::GoalCreate,
                json!({"title":"example","mode":"bad"}),
            ),
            (MutationRoute::DemoRun, json!({"goal_id":-1})),
            (
                MutationRoute::Approval,
                json!({"id":1,"decision":"arbitrary command"}),
            ),
            (MutationRoute::TeamConfigure, json!({"team":null})),
            (
                MutationRoute::MilestoneEdit,
                json!({"action":"import","expected_version":0}),
            ),
        ] {
            let before = snap(&w);
            let err = apply(&mut st, &mut w, route, v).unwrap_err();
            assert_eq!(err.status_code(), 400);
            assert!(!err.message().contains("SECRET EXCERPT"));
            assert_eq!(snap(&w), before);
        }
    }

    #[test]
    fn optional_team_version_and_milestone_conflicts() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        let new_team = w.team_config.clone().unwrap();
        apply(
            &mut st,
            &mut w,
            MutationRoute::TeamConfigure,
            json!({"team":new_team,"expected_version":0}),
        )
        .unwrap();
        assert_eq!(w.team_version, 1);
        let before = snap(&w);
        let conflict = apply(
            &mut st,
            &mut w,
            MutationRoute::TeamConfigure,
            json!({"team":new_team,"expected_version":0}),
        )
        .unwrap_err();
        assert_eq!(conflict.status_code(), 409);
        assert_eq!(snap(&w), before);
        apply(
            &mut st,
            &mut w,
            MutationRoute::TeamConfigure,
            json!({"team":new_team}),
        )
        .unwrap();
        assert_eq!(w.team_version, 2);
        apply(
            &mut st,
            &mut w,
            MutationRoute::MilestoneEdit,
            json!({"action":"upsert","expected_version":0,"item":{"name":"检查"}}),
        )
        .unwrap();
        assert_eq!(w.schedule.history.last().unwrap().at_ms, 42);
        let old = snap(&w);
        let err = apply(
            &mut st,
            &mut w,
            MutationRoute::MilestoneEdit,
            json!({"action":"remove","expected_version":0,"id":1}),
        )
        .unwrap_err();
        assert_eq!(err.status_code(), 409);
        for item in [
            json!({"name":"伪造","sourceJob":1}),
            json!({"name":"伪造","sourceRow":1}),
            json!({"name":"伪造","recheck":true}),
        ] {
            let err = apply(
                &mut st,
                &mut w,
                MutationRoute::MilestoneEdit,
                json!({"action":"upsert","expected_version":1,"item":item}),
            )
            .unwrap_err();
            assert_eq!(err.status_code(), 400);
        }
        assert_eq!(snap(&w), old);
        assert_eq!(snap(&load_workspace(&st).unwrap()), old);
    }
    #[test]
    fn invalid_clock_is_rejected_before_mutation() {
        let mut st = Store::memory().unwrap();
        let mut w = Workspace::default();
        let before = snap(&w);
        let body = serde_json::to_vec(
            &json!({"action":"upsert","expected_version":0,"item":{"name":"检查"}}),
        )
        .unwrap();
        assert_eq!(
            apply_json(&mut st, &mut w, MutationRoute::MilestoneEdit, &body, -1)
                .unwrap_err()
                .status_code(),
            400
        );
        assert_eq!(snap(&w), before);
    }
}
