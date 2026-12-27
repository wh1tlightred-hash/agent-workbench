//! Pure project milestone planner ported from Workbench.Core/Schedule.cs.
//! No disk, network, providers or clock access. The host supplies valid project
//! goal IDs, latest completed deliverable ID, and an audit timestamp. Import
//! receives *already parsed* action rows, not arbitrary document bytes.
//! This is a new preview representation, not an importer for old Schedule JSON.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

pub const CAPACITY: usize = 500;
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MilestoneState {
    #[default]
    Todo,
    Active,
    Blocked,
    Done,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Milestone {
    pub id: u32,
    pub name: String,
    pub owner: String,
    pub due: String,
    pub state: MilestoneState,
    pub evidence: String,
    pub blocker: String,
    pub depends: Vec<u32>,
    pub goal_id: String,
    pub source_job: u32,
    pub source_row: u32,
    pub recheck: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub id: u32,
    pub description: String,
    pub at_ms: i64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub version: u32,
    pub next_id: u32,
    pub items: Vec<Milestone>,
    pub history: Vec<Change>,
}
impl Default for Schedule {
    fn default() -> Self {
        Self {
            version: 0,
            next_id: 1,
            items: vec![],
            history: vec![],
        }
    }
}
/// Input rows are numbered from one. The host translates untrusted text like
/// "#1,#2" to row numbers, rejecting unparseable dependencies before calling.
#[derive(Debug, Default, Clone)]
pub struct ImportRow {
    pub name: String,
    pub owner: String,
    pub due: String,
    pub state: MilestoneState,
    pub evidence: String,
    pub depends_on_rows: Vec<u32>,
}
pub struct ImportBatch<'a> {
    pub goal_id: &'a str,
    pub job_id: u32,
    /// Supplied by the host from the actual latest completed deliverable.
    pub latest_completed_job_id: Option<u32>,
    pub rows: &'a [ImportRow],
    pub selected: &'a [u32],
}
pub enum Edit<'a> {
    Upsert(&'a Milestone),
    Remove(u32),
    Import(ImportBatch<'a>),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanError {
    StaleVersion,
    Capacity,
    InvalidId,
    MissingItem,
    Referenced,
    BadField,
    BadDate,
    MissingEvidence,
    MissingBlocker,
    InvalidDependency,
    Cycle,
    UnfinishedDependency,
    DependencyDueLater,
    UnknownGoal,
    InvalidSource,
    StaleDeliverable,
    InvalidSelection,
    CounterOverflow,
    CorruptHistory,
}
impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Schedule: {:?}", self)
    }
}
impl std::error::Error for PlanError {}

fn fits(s: &str, limit: usize) -> bool {
    s.encode_utf16().take(limit + 1).count() <= limit
}
fn days(y: u32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    }
}
/// Source import recognizes full year/month/day only; "6月3日" stays unknown.
fn date(raw: &str) -> Option<String> {
    let val = raw.trim();
    if val.len() > 24 {
        return None;
    }
    let raw_parts: Vec<&str> = if let Some((y, md)) = val.split_once('年') {
        let (m, d) = md.split_once('月')?;
        vec![y, m, d.strip_suffix('日')?]
    } else if val.contains('/') {
        val.split('/').collect()
    } else {
        val.split('-').collect()
    };
    if raw_parts.len() != 3
        || raw_parts[0].len() != 4
        || raw_parts
            .iter()
            .skip(1)
            .any(|s| s.is_empty() || s.len() > 2)
        || raw_parts
            .iter()
            .any(|s| !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let y = raw_parts[0].parse::<u32>().ok()?;
    let m = raw_parts[1].parse::<u32>().ok()?;
    let d = raw_parts[2].parse::<u32>().ok()?;
    if y == 0 || d == 0 || d > days(y, m) {
        return None;
    }
    Some(format!("{y:04}-{m:02}-{d:02}"))
}
fn valid_goal(goal: &str, goals: &[String]) -> bool {
    goal.is_empty() || goals.iter().any(|g| g == goal)
}

impl Schedule {
    /// Verify scalar, identity, DAG and completion invariants. An already-done,
    /// flagged descendant may remain done until reviewed; its own confirmation
    /// must satisfy evidence and dependency checks again.
    pub fn validate(&self) -> Result<(), PlanError> {
        if self.items.len() > CAPACITY {
            return Err(PlanError::Capacity);
        }
        if self.history.len() > CAPACITY
            || self
                .history
                .iter()
                .any(|e| e.id == 0 || !fits(&e.description, 600))
        {
            return Err(PlanError::CorruptHistory);
        }
        let map: BTreeMap<_, _> = self.items.iter().map(|m| (m.id, m)).collect();
        if self.next_id == 0
            || map.len() != self.items.len()
            || map.contains_key(&0)
            || map.keys().next_back().is_some_and(|id| *id >= self.next_id)
        {
            return Err(PlanError::InvalidId);
        }
        let mut parents: BTreeMap<u32, usize> = BTreeMap::new();
        let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut sources = BTreeSet::new();
        for m in &self.items {
            if m.name.trim().is_empty()
                || !fits(&m.name, 200)
                || !fits(&m.owner, 100)
                || !fits(&m.evidence, 2000)
                || !fits(&m.blocker, 500)
                || !fits(&m.goal_id, 128)
            {
                return Err(PlanError::BadField);
            }
            if !m.due.is_empty() && date(&m.due).as_deref() != Some(m.due.as_str()) {
                return Err(PlanError::BadDate);
            }
            if m.state == MilestoneState::Blocked && m.blocker.trim().is_empty() {
                return Err(PlanError::MissingBlocker);
            }
            if (m.source_job == 0) != (m.source_row == 0)
                || m.source_job > 0
                    && (m.goal_id.is_empty()
                        || m.source_row as usize > CAPACITY
                        || !sources.insert((&m.goal_id, m.source_job, m.source_row)))
            {
                return Err(PlanError::InvalidSource);
            }
            if m.depends.len() > CAPACITY {
                return Err(PlanError::InvalidDependency);
            }
            let mut deps = BTreeSet::new();
            for id in &m.depends {
                let d = map.get(id).ok_or(PlanError::InvalidDependency)?;
                if !deps.insert(*id) {
                    return Err(PlanError::InvalidDependency);
                }
                children.entry(*id).or_default().push(m.id);
                if m.state == MilestoneState::Done && !m.recheck {
                    if d.state != MilestoneState::Done || d.recheck {
                        return Err(PlanError::UnfinishedDependency);
                    }
                    if !m.due.is_empty() && d.due > m.due {
                        return Err(PlanError::DependencyDueLater);
                    }
                }
            }
            if m.state == MilestoneState::Done
                && !m.recheck
                && matches!(m.evidence.trim(), "" | "待确认" | "无" | "-")
            {
                return Err(PlanError::MissingEvidence);
            }
            parents.insert(m.id, m.depends.len());
        }
        let mut q: VecDeque<_> = parents
            .iter()
            .filter_map(|(&i, &n)| (n == 0).then_some(i))
            .collect();
        let mut seen = 0;
        while let Some(id) = q.pop_front() {
            seen += 1;
            for child in children.get(&id).into_iter().flatten() {
                let n = parents.get_mut(child).ok_or(PlanError::InvalidDependency)?;
                *n -= 1;
                if *n == 0 {
                    q.push_back(*child);
                }
            }
        }
        if seen != self.items.len() {
            return Err(PlanError::Cycle);
        }
        Ok(())
    }
    fn alloc(&mut self) -> Result<u32, PlanError> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or(PlanError::CounterOverflow)?;
        Ok(id)
    }
    fn log(&mut self, id: u32, description: String, at_ms: i64) {
        self.history.push(Change {
            id,
            description,
            at_ms,
        });
        if self.history.len() > CAPACITY {
            let drop = self.history.len() - CAPACITY;
            self.history.drain(..drop);
        }
    }
    fn mark_children(&mut self, id: u32) -> usize {
        let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for m in &self.items {
            for d in &m.depends {
                children.entry(*d).or_default().push(m.id);
            }
        }
        let mut q = VecDeque::from([id]);
        let mut affected = BTreeSet::new();
        while let Some(id) = q.pop_front() {
            for child in children.get(&id).into_iter().flatten() {
                if affected.insert(*child) {
                    q.push_back(*child);
                }
            }
        }
        for m in &mut self.items {
            if affected.contains(&m.id) {
                m.recheck = true;
            }
        }
        affected.len()
    }
    /// Returns a new version on success; never mutates self or partially imports.
    pub fn apply(
        &self,
        expected_version: u32,
        edit: Edit<'_>,
        valid_goal_ids: &[String],
        at_ms: i64,
    ) -> Result<Self, PlanError> {
        if self.version != expected_version {
            return Err(PlanError::StaleVersion);
        }
        self.validate()?;
        let mut next = self.clone();
        match edit {
            Edit::Remove(id) => {
                let i = next
                    .items
                    .iter()
                    .position(|m| m.id == id)
                    .ok_or(PlanError::MissingItem)?;
                if next.items.iter().any(|m| m.depends.contains(&id)) {
                    return Err(PlanError::Referenced);
                }
                let old = next.items.remove(i);
                next.log(id, format!("移除「{}」", old.name), at_ms);
            }
            Edit::Upsert(m) => {
                if m.depends.len() > CAPACITY {
                    return Err(PlanError::InvalidDependency);
                }
                let mut item = m.clone();
                item.name = item.name.trim().into();
                item.owner = item.owner.trim().into();
                item.evidence = item.evidence.trim().into();
                item.blocker = if item.state == MilestoneState::Blocked {
                    item.blocker.trim().into()
                } else {
                    String::new()
                };
                item.depends.sort_unstable();
                item.depends.dedup();
                item.recheck = false;
                if item.id == 0 {
                    if next.items.len() >= CAPACITY {
                        return Err(PlanError::Capacity);
                    }
                    item.id = next.alloc()?;
                    item.source_job = 0;
                    item.source_row = 0;
                    if !valid_goal(&item.goal_id, valid_goal_ids) {
                        return Err(PlanError::UnknownGoal);
                    }
                    next.log(item.id, format!("新建「{}」", item.name), at_ms);
                    next.items.push(item);
                } else {
                    let i = next
                        .items
                        .iter()
                        .position(|m| m.id == item.id)
                        .ok_or(PlanError::MissingItem)?;
                    let old = &next.items[i];
                    item.source_job = old.source_job;
                    item.source_row = old.source_row;
                    if old.source_job > 0 {
                        item.goal_id = old.goal_id.clone();
                    }
                    if !valid_goal(&item.goal_id, valid_goal_ids) {
                        return Err(PlanError::UnknownGoal);
                    }
                    let mut old_deps = old.depends.clone();
                    old_deps.sort_unstable();
                    let moved = old.due != item.due
                        || old_deps != item.depends
                        || old.state == MilestoneState::Done && item.state != MilestoneState::Done;
                    let msg = if old.due != item.due {
                        format!("改期 {} → {}", old.due, item.due)
                    } else if old.recheck {
                        "已复核排期".into()
                    } else {
                        "更新事项".into()
                    };
                    let id = item.id;
                    let name = item.name.clone();
                    next.items[i] = item;
                    let affected = if moved { next.mark_children(id) } else { 0 };
                    next.log(id, format!("「{name}」{msg} · 影响 {affected} 项"), at_ms);
                }
            }
            Edit::Import(batch) => {
                if batch.goal_id.is_empty() || !valid_goal(batch.goal_id, valid_goal_ids) {
                    return Err(PlanError::UnknownGoal);
                }
                if batch.job_id == 0 || Some(batch.job_id) != batch.latest_completed_job_id {
                    return Err(PlanError::StaleDeliverable);
                }
                if batch.selected.is_empty()
                    || batch.rows.len() > CAPACITY
                    || batch.selected.len() > CAPACITY
                {
                    return Err(PlanError::InvalidSelection);
                }
                if next.items.len() + batch.selected.len() > CAPACITY {
                    return Err(PlanError::Capacity);
                }
                let mut keys: BTreeMap<u32, u32> = next
                    .items
                    .iter()
                    .filter(|m| m.goal_id == batch.goal_id && m.source_job == batch.job_id)
                    .map(|m| (m.source_row, m.id))
                    .collect();
                for row in batch.selected {
                    if *row == 0 || *row as usize > batch.rows.len() || keys.contains_key(row) {
                        return Err(PlanError::InvalidSelection);
                    }
                    keys.insert(*row, next.alloc()?);
                }
                for &row in batch.selected {
                    let r = &batch.rows[row as usize - 1];
                    if r.depends_on_rows.len() > CAPACITY {
                        return Err(PlanError::InvalidDependency);
                    }
                    let mut deps = Vec::new();
                    for d in &r.depends_on_rows {
                        deps.push(*keys.get(d).ok_or(PlanError::InvalidSelection)?);
                    }
                    deps.sort_unstable();
                    deps.dedup();
                    // Imported "done" is unverified, never an accepted completion.
                    let state = if r.state == MilestoneState::Done {
                        MilestoneState::Todo
                    } else {
                        r.state
                    };
                    let m = Milestone {
                        id: keys[&row],
                        name: r.name.trim().into(),
                        owner: if r.owner.trim() == "待确认" {
                            String::new()
                        } else {
                            r.owner.trim().into()
                        },
                        due: date(&r.due).unwrap_or_default(),
                        state,
                        evidence: r.evidence.trim().into(),
                        blocker: if state == MilestoneState::Blocked {
                            "请核实阻塞原因".into()
                        } else {
                            String::new()
                        },
                        depends: deps,
                        goal_id: batch.goal_id.into(),
                        source_job: batch.job_id,
                        source_row: row,
                        recheck: false,
                    };
                    next.log(
                        m.id,
                        format!("从成果 #{} 第 {row} 行导入「{}」", batch.job_id, m.name),
                        at_ms,
                    );
                    next.items.push(m);
                }
            }
        }
        next.version = next
            .version
            .checked_add(1)
            .ok_or(PlanError::CounterOverflow)?;
        next.validate()?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn m(name: &str) -> Milestone {
        Milestone {
            name: name.into(),
            ..Milestone::default()
        }
    }
    fn save(s: &Schedule, m: &Milestone) -> Result<Schedule, PlanError> {
        s.apply(s.version, Edit::Upsert(m), &[], 1)
    }
    fn add(s: &Schedule, name: &str, deps: &[u32]) -> Schedule {
        let mut a = m(name);
        a.depends = deps.to_vec();
        save(s, &a).unwrap()
    }
    #[test]
    fn atomic_stale_cycle_missing_and_delete() {
        let s = add(&add(&Schedule::default(), "first", &[]), "second", &[1]);
        let mut a = s.items[0].clone();
        a.depends = vec![2];
        assert_eq!(save(&s, &a), Err(PlanError::Cycle));
        a.depends = vec![999];
        assert_eq!(save(&s, &a), Err(PlanError::InvalidDependency));
        assert_eq!(
            s.apply(0, Edit::Remove(2), &[], 1),
            Err(PlanError::StaleVersion)
        );
        assert_eq!(
            s.apply(2, Edit::Remove(1), &[], 1),
            Err(PlanError::Referenced)
        );
        assert_eq!((s.next_id, s.history.len(), s.version), (3, 2, 2));
        let deleted = s.apply(2, Edit::Remove(2), &[], 2).unwrap();
        assert_eq!(deleted.items.len(), 1);
        assert_eq!(add(&deleted, "new", &[]).items[1].id, 3);
    }
    #[test]
    fn evidence_dependencies_order_and_transitive_recheck() {
        let s = add(
            &add(&add(&Schedule::default(), "A", &[]), "B", &[1]),
            "C",
            &[2],
        );
        let mut a = s.items[0].clone();
        a.state = MilestoneState::Done;
        assert_eq!(save(&s, &a), Err(PlanError::MissingEvidence));
        let mut b = s.items[1].clone();
        b.state = MilestoneState::Done;
        b.evidence = "review".into();
        assert_eq!(save(&s, &b), Err(PlanError::UnfinishedDependency));
        a.evidence = "pass".into();
        a.due = "2027-06-10".into();
        let s = save(&s, &a).unwrap();
        assert_eq!(
            s.items.iter().map(|x| x.recheck).collect::<Vec<_>>(),
            [false, true, true]
        );
        b.due = "2027-06-09".into();
        assert_eq!(save(&s, &b), Err(PlanError::DependencyDueLater));
        b.due = "2027-06-10".into();
        let s = save(&s, &b).unwrap();
        assert!(!s.items[1].recheck);
        assert!(s.items[2].recheck);
        let mut c = s.items[2].clone();
        c.state = MilestoneState::Done;
        c.evidence = "ok".into();
        let s = save(&s, &c).unwrap();
        a.state = MilestoneState::Active;
        let s = save(&s, &a).unwrap();
        assert!(s.items[1].recheck && s.items[2].recheck);
        assert_eq!(s.items[2].state, MilestoneState::Done);
    }
    #[test]
    fn boundaries_dates_source_forgery() {
        let mut a = m("a");
        a.source_job = 42;
        a.source_row = 4;
        a.recheck = true;
        let s = save(&Schedule::default(), &a).unwrap();
        assert_eq!((s.items[0].source_job, s.items[0].recheck), (0, false));
        a.goal_id = "foreign".into();
        assert_eq!(save(&s, &a), Err(PlanError::UnknownGoal));
        a.goal_id.clear();
        a.due = "2027-02-29".into();
        assert_eq!(save(&s, &a), Err(PlanError::BadDate));
        a.due = "2028-02-29".into();
        a.state = MilestoneState::Blocked;
        assert_eq!(save(&s, &a), Err(PlanError::MissingBlocker));
        a.blocker = "missing evidence".into();
        assert!(save(&s, &a).is_ok());
        a.name = "🌱".repeat(101);
        assert_eq!(save(&s, &a), Err(PlanError::BadField));
        assert_eq!(date("1900-02-29"), None);
        assert_eq!(date("2000/2/29").as_deref(), Some("2000-02-29"));
    }
    #[test]
    fn import_all_or_nothing_versions_and_immutable_sources() {
        let goals = vec!["g".to_string()];
        let s = Schedule::default();
        let rows = [
            ImportRow {
                name: "开工".into(),
                due: "2027年6月2日".into(),
                state: MilestoneState::Done,
                ..Default::default()
            },
            ImportRow {
                name: "验收".into(),
                owner: "待确认".into(),
                due: "6月3日".into(),
                depends_on_rows: vec![1],
                ..Default::default()
            },
        ];
        let import = |s: &Schedule, selected: &[u32], latest| {
            s.apply(
                s.version,
                Edit::Import(ImportBatch {
                    goal_id: "g",
                    job_id: 7,
                    latest_completed_job_id: latest,
                    rows: &rows,
                    selected,
                }),
                &goals,
                43,
            )
        };
        assert_eq!(import(&s, &[2], Some(7)), Err(PlanError::InvalidSelection));
        assert_eq!(
            import(&s, &[1, 1], Some(7)),
            Err(PlanError::InvalidSelection)
        );
        assert_eq!(import(&s, &[1], Some(8)), Err(PlanError::StaleDeliverable));
        assert!(s.items.is_empty());
        let s = import(&s, &[2, 1], Some(7)).unwrap();
        assert_eq!(s.items[0].depends, vec![2]);
        assert_eq!(s.items[0].due, "");
        assert_eq!(s.items[0].owner, "");
        assert_eq!(s.items[1].due, "2027-06-02");
        assert_eq!(s.items[1].state, MilestoneState::Todo);
        assert_eq!(import(&s, &[1], Some(7)), Err(PlanError::InvalidSelection));
        let mut m = s.items[0].clone();
        m.source_job = 8;
        m.source_row = 4;
        m.goal_id = "fake".into();
        let s = s.apply(s.version, Edit::Upsert(&m), &goals, 44).unwrap();
        let m = &s.items[0];
        assert_eq!(
            (m.goal_id.as_str(), m.source_job, m.source_row),
            ("g", 7, 2)
        );
        assert_eq!(
            serde_json::from_str::<Schedule>(&serde_json::to_string(&s).unwrap()).unwrap(),
            s
        );
    }
    #[test]
    fn invalid_state_and_overflow_rejected() {
        let mut s = add(&Schedule::default(), "a", &[]);
        s.next_id = 1;
        assert_eq!(s.validate(), Err(PlanError::InvalidId));
        s.next_id = u32::MAX;
        assert_eq!(save(&s, &m("b")), Err(PlanError::CounterOverflow));
        s.next_id = 2;
        s.version = u32::MAX;
        assert_eq!(
            s.apply(u32::MAX, Edit::Remove(1), &[], 0),
            Err(PlanError::CounterOverflow)
        );
    }
    #[test]
    fn capacity_and_history_rotation_are_independent() {
        let mut s = Schedule::default();
        for id in 1..=CAPACITY as u32 {
            s.items.push(Milestone { id, ..m("test") });
            s.history.push(Change {
                id,
                description: "init".into(),
                at_ms: 0,
            });
        }
        s.next_id = CAPACITY as u32 + 1;
        assert_eq!(save(&s, &m("another")), Err(PlanError::Capacity));
        let s = s.apply(0, Edit::Remove(1), &[], 1).unwrap();
        assert_eq!(s.history.len(), CAPACITY);
        assert_eq!(s.history[0].id, 2);
        assert_eq!(s.history.last().unwrap().id, 1);
        let s = add(&s, "replacement", &[]);
        assert_eq!(s.items.len(), CAPACITY);
        assert_eq!(s.items.last().unwrap().id, (CAPACITY + 1) as u32);
    }
    #[test]
    fn dependency_change_marks_only_descendants_in_any_storage_order() {
        let mut s = add(
            &add(
                &add(&add(&Schedule::default(), "a", &[]), "b", &[]),
                "c",
                &[1],
            ),
            "d",
            &[3],
        );
        s.items.reverse();
        let mut c = s.items.iter().find(|x| x.id == 3).unwrap().clone();
        c.depends = vec![2, 2];
        let s = save(&s, &c).unwrap();
        assert_eq!(
            s.items
                .iter()
                .filter(|m| m.recheck)
                .map(|m| m.id)
                .collect::<Vec<_>>(),
            [4]
        );
        assert_eq!(s.items.iter().find(|m| m.id == 3).unwrap().depends, [2]);
    }
}
