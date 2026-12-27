//! Scoped context assembly for the text-only core. No I/O or provider calls.
//! All registrations, selections and grants are produced by the trusted coordinator,
//! never by a model. Persist the exact source versions and output lineage with each
//! attempt. A built payload is not a permission token: re-check live policy just
//! before sending it. Label user-provided goal/input sensitivity explicitly; this
//! module cannot classify prose, recover forgotten lineage, or revoke data sent.
use crate::policy::{Sensitivity, SourceKind, SourceMetadata, SourceVersion};
use crate::scheduler::Step;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

pub const UPSTREAM_BUDGET: usize = 30_000;
pub const MATERIAL_BUDGET: usize = 12_000;
pub const EXCERPT_MARKER: &str = "\n[节选，完整内容见原任务]";
const MAX_SOURCES: usize = 4_096;
const MAX_INPUT_SOURCES: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContextError {
    InvalidId,
    WrongScope,
    InvalidInput,
    DuplicateSource,
    MissingSource,
    WrongKind,
    SourceDenied,
    ChatScope,
    AmbiguousVersion,
    BudgetExceeded,
    CatalogFull,
    StaleContext,
}
impl fmt::Display for ContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never echo a material, question, output or other input in an error.
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ContextError {}
type Result<T> = std::result::Result<T, ContextError>;

pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Longest scalar-boundary prefix fitting the UTF-16 code-unit budget.
fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut len = 0;
    for (offset, scalar) in text.char_indices() {
        len += scalar.len_utf16();
        if len > units {
            return &text[..offset];
        }
    }
    text
}

/// Stable shortest-first water filling, retaining original display order. Budget
/// covers rendered delivery strings (labels and markers included), not JSON wire
/// overhead. An impossible marker allocation fails closed instead of silently
/// dropping an entire dependency or slicing an invalid UTF-8 sequence.
pub fn budget_deliveries(items: &[String], budget: usize) -> Result<Vec<String>> {
    let mut lengths: Vec<_> = items.iter().map(|s| utf16_len(s)).collect();
    let mut order: Vec<_> = (0..items.len()).collect();
    order.sort_unstable_by_key(|&i| (lengths[i], i));
    let mut result = vec![String::new(); items.len()];
    let marker = utf16_len(EXCERPT_MARKER);
    let mut remaining = budget;
    let mut count = items.len();
    for i in order {
        let limit = remaining / count;
        count -= 1;
        if lengths[i] <= limit {
            result[i] = items[i].clone();
        } else {
            if limit < marker {
                return Err(ContextError::BudgetExceeded);
            }
            result[i] = format!(
                "{}{EXCERPT_MARKER}",
                utf16_prefix(&items[i], limit - marker)
            );
            lengths[i] = utf16_len(&result[i]);
        }
        remaining -= lengths[i];
    }
    Ok(result)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}
fn valid_key(key: &SourceVersion) -> bool {
    valid_id(&key.id) && valid_id(&key.version)
}
fn valid_text(text: &str, max: usize) -> bool {
    utf16_len(text) <= max
        && !text
            .chars()
            .any(|c| c.is_control() && c != '\r' && c != '\n' && c != '\t')
}

#[derive(Clone, Serialize)]
pub struct GoalInput {
    pub goal: String,
    pub acceptance: String,
    pub request: String,
}
enum Content {
    Goal(GoalInput),
    Material {
        citation: u32,
        place: String,
        text: String,
    },
    Output {
        member: String,
        step: Step,
        sequence: u64,
        title: String,
        text: String,
    },
}
struct Snapshot {
    meta: SourceMetadata,
    content: Content,
    // Exact material versions inherited through every dependency, whether or not
    // an intermediate output explicitly cites them.
    materials: BTreeSet<SourceVersion>,
    chat_owners: BTreeSet<String>,
}
pub struct ContextCatalog {
    project: String,
    goal: String,
    identity: Arc<()>,
    sources: BTreeMap<SourceVersion, Snapshot>,
    citations: BTreeMap<u32, String>,
}
/// Grant represents current, coordinator-owned scope at context-build time.
/// Material access is version-specific, not merely a read flag. A revoked
/// version cannot be sent indirectly through rework, history or derived outputs.
pub struct ContextAccess {
    pub project_id: String,
    pub goal_id: String,
    pub member_id: String,
    pub max_sensitivity: Sensitivity,
    pub allowed_materials: BTreeSet<SourceVersion>,
}
pub struct ContextRequest {
    pub project_id: String,
    pub goal_id: String,
    pub member_id: String,
    pub step: Step,
    pub input: SourceVersion,
    /// Explicit selected snapshots only; never enumerate the workspace.
    pub materials: Vec<SourceVersion>,
    /// Scheduler-validated completed dependency versions; includes replacements
    /// for rework. For a Chat call use recent_chat() to obtain the history.
    pub upstream: Vec<SourceVersion>,
}
#[derive(Serialize)]
struct WireInput {
    #[serde(flatten)]
    input: GoalInput,
    references: String,
    deliveries: Vec<String>,
}
pub struct BuiltContext {
    identity: Arc<()>,
    member: String,
    step: Step,
    sources: Vec<SourceVersion>,
    sensitivity: Sensitivity,
    material_versions: BTreeSet<SourceVersion>,
    chat_owners: BTreeSet<String>,
    wire: WireInput,
    source_bytes: u64,
}
impl BuiltContext {
    pub fn references(&self) -> &str {
        &self.wire.references
    }
    pub fn deliveries(&self) -> &[String] {
        &self.wire.deliveries
    }
    /// Includes goal input first, then selected materials and the full dependency
    /// version keys. Must match the source set passed into the policy gate.
    pub fn source_versions(&self) -> &[SourceVersion] {
        &self.sources
    }
    pub fn sensitivity(&self) -> Sensitivity {
        self.sensitivity
    }
    pub fn source_bytes(&self) -> u64 {
        self.source_bytes
    }
    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string(&self.wire).map_err(|_| ContextError::InvalidInput)
    }
    /// Conservative minimum for the policy estimate; don't use only the excerpt
    /// byte count, because policy reserves against full registered source bytes.
    pub fn minimum_estimate_bytes(&self) -> Result<u64> {
        Ok(self.source_bytes.max(self.to_json()?.len() as u64))
    }
}

impl ContextCatalog {
    pub fn new(project_id: &str, goal_id: &str) -> Result<Self> {
        if !valid_id(project_id) || !valid_id(goal_id) {
            return Err(ContextError::InvalidId);
        }
        Ok(Self {
            project: project_id.into(),
            goal: goal_id.into(),
            identity: Arc::new(()),
            sources: BTreeMap::new(),
            citations: BTreeMap::new(),
        })
    }
    fn check_insert(&self, key: &SourceVersion) -> Result<()> {
        if !valid_key(key) {
            return Err(ContextError::InvalidId);
        }
        if self.sources.contains_key(key) {
            return Err(ContextError::DuplicateSource);
        }
        if self.sources.len() >= MAX_SOURCES {
            return Err(ContextError::CatalogFull);
        }
        Ok(())
    }
    fn insert(&mut self, snapshot: Snapshot) -> SourceMetadata {
        let meta = snapshot.meta.clone();
        self.sources.insert(meta.key.clone(), snapshot);
        meta
    }
    fn lookup(&self, key: &SourceVersion) -> Result<&Snapshot> {
        self.sources.get(key).ok_or(ContextError::MissingSource)
    }
    /// Add one immutable goal/instruction envelope (including each new chat or
    /// feedback request). Its classification is independent of material grants.
    pub fn register_goal_input(
        &mut self,
        key: SourceVersion,
        input: GoalInput,
        sensitivity: Sensitivity,
    ) -> Result<SourceMetadata> {
        self.check_insert(&key)?;
        if input.goal.trim().is_empty()
            || input.request.trim().is_empty()
            || !valid_text(&input.goal, 1_000)
            || !valid_text(&input.acceptance, 2_000)
            || !valid_text(&input.request, 24_000)
        {
            return Err(ContextError::InvalidInput);
        }
        let bytes = serde_json::to_vec(&input)
            .map_err(|_| ContextError::InvalidInput)?
            .len() as u64;
        Ok(self.insert(Snapshot {
            meta: SourceMetadata {
                key,
                goal_id: self.goal.clone(),
                kind: SourceKind::GoalInput,
                sensitivity,
                bytes,
                derived_from: vec![],
            },
            content: Content::Goal(input),
            materials: BTreeSet::new(),
            chat_owners: BTreeSet::new(),
        }))
    }
    /// Register only an explicitly selected snapshot. Stable citation numbers
    /// are bound to the source ID for this goal and may not be reused for another
    /// source ID. Updating a clip must create a new version, never edit in place.
    pub fn register_material(
        &mut self,
        key: SourceVersion,
        citation: u32,
        place: &str,
        text: &str,
        sensitivity: Sensitivity,
    ) -> Result<SourceMetadata> {
        self.check_insert(&key)?;
        if citation == 0
            || place.trim().is_empty()
            || text.trim().is_empty()
            || !valid_text(place, 1_000)
            || place.chars().any(char::is_control)
            || !valid_text(text, MATERIAL_BUDGET)
        {
            return Err(ContextError::InvalidInput);
        }
        if self
            .citations
            .get(&citation)
            .is_some_and(|id| id != &key.id)
            || self
                .citations
                .iter()
                .any(|(n, id)| *n != citation && id == &key.id)
        {
            return Err(ContextError::AmbiguousVersion);
        }
        let bytes = format!("[S{citation}] {place}\n{text}").len() as u64;
        self.citations.insert(citation, key.id.clone());
        let materials = BTreeSet::from([key.clone()]);
        Ok(self.insert(Snapshot {
            meta: SourceMetadata {
                key,
                goal_id: self.goal.clone(),
                kind: SourceKind::MaterialSnapshot,
                sensitivity,
                bytes,
                derived_from: vec![],
            },
            content: Content::Material {
                citation,
                place: place.into(),
                text: text.into(),
            },
            materials,
            chat_owners: BTreeSet::new(),
        }))
    }
    fn check_scope(
        &self,
        project: &str,
        goal: &str,
        member: &str,
        access: &ContextAccess,
    ) -> Result<()> {
        if project != self.project
            || goal != self.goal
            || project != access.project_id
            || goal != access.goal_id
            || member != access.member_id
        {
            return Err(ContextError::WrongScope);
        }
        if !valid_id(member) {
            return Err(ContextError::InvalidId);
        }
        Ok(())
    }
    fn authorize(
        &self,
        snapshot: &Snapshot,
        member: &str,
        step: Step,
        access: &ContextAccess,
    ) -> Result<()> {
        if snapshot.meta.sensitivity == Sensitivity::Secret
            || snapshot.meta.sensitivity > access.max_sensitivity
            || !snapshot.materials.is_subset(&access.allowed_materials)
            || (step == Step::Plan && !snapshot.materials.is_empty())
        {
            return Err(ContextError::SourceDenied);
        }
        if !snapshot.chat_owners.is_empty()
            && (step != Step::Chat || snapshot.chat_owners.iter().any(|owner| owner != member))
        {
            return Err(ContextError::ChatScope);
        }
        if step == Step::Chat {
            if let Content::Output { member: owner, .. } = &snapshot.content {
                if owner != member {
                    return Err(ContextError::ChatScope);
                }
            }
        }
        Ok(())
    }
    pub fn build(&self, request: &ContextRequest, access: &ContextAccess) -> Result<BuiltContext> {
        self.check_scope(
            &request.project_id,
            &request.goal_id,
            &request.member_id,
            access,
        )?;
        if request
            .materials
            .len()
            .saturating_add(request.upstream.len())
            >= MAX_INPUT_SOURCES
        {
            return Err(ContextError::BudgetExceeded);
        }
        if request.step == Step::Plan
            && (!request.materials.is_empty() || !request.upstream.is_empty())
        {
            return Err(ContextError::SourceDenied);
        }
        let sources: Vec<_> = std::iter::once(&request.input)
            .chain(&request.materials)
            .chain(&request.upstream)
            .cloned()
            .collect();
        let mut seen = BTreeSet::new();
        let mut sensitivity = Sensitivity::Public;
        let mut material_versions = BTreeSet::new();
        let mut chat_owners = BTreeSet::new();
        let mut source_bytes = 0u64;
        for key in &sources {
            if !seen.insert(key) {
                return Err(ContextError::DuplicateSource);
            }
            let snapshot = self.lookup(key)?;
            self.authorize(snapshot, &request.member_id, request.step, access)?;
            sensitivity = sensitivity.max(snapshot.meta.sensitivity);
            material_versions.extend(snapshot.materials.iter().cloned());
            chat_owners.extend(snapshot.chat_owners.iter().cloned());
            source_bytes = source_bytes
                .checked_add(snapshot.meta.bytes)
                .ok_or(ContextError::BudgetExceeded)?;
        }
        // A goal-local citation can refer to only one version during a request.
        // Reject conflicting inherited versions as well as direct duplicates.
        let mut material_ids = BTreeSet::new();
        if material_versions
            .iter()
            .any(|key| !material_ids.insert(&key.id))
        {
            return Err(ContextError::AmbiguousVersion);
        }
        let Content::Goal(input) = &self.lookup(&request.input)?.content else {
            return Err(ContextError::WrongKind);
        };
        let mut references = Vec::new();
        for key in &request.materials {
            let Content::Material {
                citation,
                place,
                text,
            } = &self.lookup(key)?.content
            else {
                return Err(ContextError::WrongKind);
            };
            references.push(format!("[S{citation}] {place}\n{text}"));
        }
        let references = references.join("\n\n");
        if utf16_len(&references) > MATERIAL_BUDGET {
            return Err(ContextError::BudgetExceeded);
        }
        let mut deliveries = Vec::new();
        for key in &request.upstream {
            let Content::Output {
                member,
                sequence,
                title,
                text,
                ..
            } = &self.lookup(key)?.content
            else {
                return Err(ContextError::WrongKind);
            };
            let label = format!("#{sequence} {title}（{member}）\n");
            deliveries.push(format!("{label}{text}"));
        }
        let deliveries = budget_deliveries(&deliveries, UPSTREAM_BUDGET)?;
        Ok(BuiltContext {
            identity: self.identity.clone(),
            member: request.member_id.clone(),
            step: request.step,
            sources,
            sensitivity,
            material_versions,
            chat_owners,
            wire: WireInput {
                input: input.clone(),
                references,
                deliveries,
            },
            source_bytes,
        })
    }
    /// A new version can only inherit a context actually built in this catalog.
    /// The trusted caller must use the attempt's precise input, not a freshly
    /// constructed smaller context. Cancellation/lease checking remains external.
    pub fn register_derived(
        &mut self,
        key: SourceVersion,
        from: &BuiltContext,
        sequence: u64,
        title: &str,
        output: &str,
        sensitivity: Sensitivity,
    ) -> Result<SourceMetadata> {
        self.check_insert(&key)?;
        if !Arc::ptr_eq(&self.identity, &from.identity) {
            return Err(ContextError::StaleContext);
        }
        if sequence == 0
            || title.trim().is_empty()
            || output.trim().is_empty()
            || !valid_text(title, 3_000)
            || !valid_text(output, 64_000)
        {
            return Err(ContextError::InvalidInput);
        }
        let kind = if from.step == Step::Chat {
            SourceKind::ChatHistory
        } else {
            SourceKind::UpstreamOutput
        };
        let mut chat_owners = from.chat_owners.clone();
        if kind == SourceKind::ChatHistory {
            chat_owners.insert(from.member.clone());
        }
        let bytes = format!("#{sequence} {title}（{}）\n{output}", from.member).len() as u64;
        Ok(self.insert(Snapshot {
            meta: SourceMetadata {
                key,
                goal_id: self.goal.clone(),
                kind,
                sensitivity: sensitivity.max(from.sensitivity),
                bytes,
                derived_from: from.sources.clone(),
            },
            content: Content::Output {
                member: from.member.clone(),
                step: from.step,
                sequence,
                title: title.into(),
                text: output.into(),
            },
            materials: from.material_versions.clone(),
            chat_owners,
        }))
    }
    /// Scope chat context to this exact goal and member. Select one latest work
    /// result and up to five latest chat replies; never cross member or project.
    /// Only find versions registered as completed by the trusted coordinator.
    /// If selected history has since become unauthorized, fail closed rather than
    /// letting a derived/older copy silently bypass the removal.
    pub fn recent_chat(&self, access: &ContextAccess) -> Result<Vec<SourceVersion>> {
        self.check_scope(
            &access.project_id,
            &access.goal_id,
            &access.member_id,
            access,
        )?;
        let mut work = Vec::new();
        let mut chat = Vec::new();
        for (key, snapshot) in &self.sources {
            let Content::Output {
                member,
                step,
                sequence,
                ..
            } = &snapshot.content
            else {
                continue;
            };
            if member != &access.member_id || *step == Step::Plan {
                continue;
            }
            let item = (*sequence, key);
            if snapshot.meta.kind == SourceKind::ChatHistory {
                chat.push(item);
            } else {
                work.push(item);
            }
        }
        work.sort_unstable();
        chat.sort_unstable();
        if work.windows(2).any(|p| p[0].0 == p[1].0) || chat.windows(2).any(|p| p[0].0 == p[1].0) {
            // The caller must resolve competing completed versions explicitly.
            return Err(ContextError::AmbiguousVersion);
        }
        let selected: Vec<_> = work
            .into_iter()
            .rev()
            .take(1)
            .chain(chat.into_iter().rev().take(5))
            .collect();
        let mut selected = selected;
        selected.sort_unstable();
        let mut result = Vec::with_capacity(selected.len());
        for (_, key) in selected {
            self.authorize(self.lookup(key)?, &access.member_id, Step::Chat, access)?;
            result.push(key.clone());
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(id: &str) -> SourceVersion {
        SourceVersion {
            id: id.into(),
            version: "v1".into(),
        }
    }
    fn catalog() -> ContextCatalog {
        let mut c = ContextCatalog::new("project", "goal").unwrap();
        c.register_goal_input(
            key("input"),
            GoalInput {
                goal: "目标".into(),
                acceptance: "合格".into(),
                request: "完成任务".into(),
            },
            Sensitivity::ProjectPrivate,
        )
        .unwrap();
        c
    }
    fn access(member: &str, allowed: &[&str]) -> ContextAccess {
        ContextAccess {
            project_id: "project".into(),
            goal_id: "goal".into(),
            member_id: member.into(),
            max_sensitivity: Sensitivity::Restricted,
            allowed_materials: allowed.iter().map(|x| key(x)).collect(),
        }
    }
    fn request(member: &str, step: Step, materials: &[&str], upstream: &[&str]) -> ContextRequest {
        ContextRequest {
            project_id: "project".into(),
            goal_id: "goal".into(),
            member_id: member.into(),
            step,
            input: key("input"),
            materials: materials.iter().map(|x| key(x)).collect(),
            upstream: upstream.iter().map(|x| key(x)).collect(),
        }
    }
    #[test]
    fn deterministic_budget_preserves_short_and_unicode() {
        let entries = vec![
            "😀".repeat(20_000),
            "短答".to_owned(),
            "中".repeat(31_000),
            "same".into(),
        ];
        let actual = budget_deliveries(&entries, UPSTREAM_BUDGET).unwrap();
        assert_eq!(actual[1], "短答");
        assert_eq!(actual[3], "same");
        assert!(actual[0].ends_with(EXCERPT_MARKER) && actual[2].ends_with(EXCERPT_MARKER));
        assert!(actual.iter().map(|s| utf16_len(s)).sum::<usize>() <= UPSTREAM_BUDGET);
        assert_eq!(
            actual,
            budget_deliveries(&entries, UPSTREAM_BUDGET).unwrap()
        );
        assert_eq!(utf16_prefix("a😀z", 2), "a");
        assert_eq!(utf16_prefix("a😀z", 3), "a😀");
        assert_eq!(budget_deliveries(&[], 0).unwrap(), Vec::<String>::new());
        assert_eq!(
            budget_deliveries(&["abcdefghijkl".into()], 1),
            Err(ContextError::BudgetExceeded)
        );
    }
    #[test]
    fn scoped_materials_and_transitive_taint() {
        let mut c = catalog();
        c.register_material(
            key("source"),
            1,
            "例文 · 第1行",
            "受限材料😀",
            Sensitivity::Restricted,
        )
        .unwrap();
        let a = access("worker", &["source"]);
        let built = c
            .build(&request("worker", Step::Work, &["source"], &[]), &a)
            .unwrap();
        assert!(built.references().contains("[S1]"));
        let meta = c
            .register_derived(
                key("work"),
                &built,
                1,
                "初稿",
                "模型没有逐字引用",
                Sensitivity::Public,
            )
            .unwrap();
        assert_eq!(meta.sensitivity, Sensitivity::Restricted);
        assert_eq!(meta.derived_from, vec![key("input"), key("source")]);
        for step in [Step::Review, Step::Summary, Step::Revision] {
            assert!(matches!(
                c.build(
                    &request("reviewer", step, &[], &["work"]),
                    &access("reviewer", &[])
                ),
                Err(ContextError::SourceDenied)
            ));
        }
        let reviewer = access("reviewer", &["source"]);
        let review = c
            .build(
                &request("reviewer", Step::Review, &[], &["work"]),
                &reviewer,
            )
            .unwrap();
        c.register_derived(
            key("review"),
            &review,
            2,
            "复核",
            "看起来公开",
            Sensitivity::Public,
        )
        .unwrap();
        assert!(matches!(
            c.build(
                &request("lead", Step::Summary, &[], &["review"]),
                &access("lead", &[])
            ),
            Err(ContextError::SourceDenied)
        ));
        assert!(
            c.build(
                &request("lead", Step::Summary, &[], &["review"]),
                &access("lead", &["source"])
            )
            .is_ok()
        );
    }
    #[test]
    fn stable_versions_and_wrong_scopes() {
        let mut c = catalog();
        c.register_material(key("source"), 1, "例文", "原文", Sensitivity::Public)
            .unwrap();
        assert!(matches!(
            c.register_material(key("source"), 1, "例文", "篡改", Sensitivity::Public),
            Err(ContextError::DuplicateSource)
        ));
        assert!(matches!(
            c.register_material(key("other"), 1, "例文", "新片段", Sensitivity::Public),
            Err(ContextError::AmbiguousVersion)
        ));
        let v2 = SourceVersion {
            id: "source".into(),
            version: "v2".into(),
        };
        c.register_material(v2.clone(), 1, "例文", "更新版", Sensitivity::Public)
            .unwrap();
        let mut r = request("worker", Step::Work, &["source"], &[]);
        let mut a = access("worker", &["source"]);
        let frozen = c.build(&r, &a).unwrap();
        assert!(frozen.references().contains("原文"));
        assert!(!frozen.references().contains("更新版"));
        r.materials.push(v2.clone());
        a.allowed_materials.insert(v2);
        assert!(matches!(
            c.build(&r, &a),
            Err(ContextError::AmbiguousVersion)
        ));
        r.project_id = "other".into();
        assert!(matches!(c.build(&r, &a), Err(ContextError::WrongScope)));
        let mut other = catalog();
        assert!(matches!(
            other.register_derived(
                key("foreign"),
                &frozen,
                1,
                "标题",
                "回答",
                Sensitivity::Public
            ),
            Err(ContextError::StaleContext)
        ));
    }
    #[test]
    fn rejects_bad_inputs_and_plan_materials() {
        let mut c = catalog();
        c.register_material(key("private"), 1, "文档", "私密内容", Sensitivity::Secret)
            .unwrap();
        let a = access("worker", &["private"]);
        assert!(matches!(
            c.build(&request("worker", Step::Work, &["private"], &[]), &a),
            Err(ContextError::SourceDenied)
        ));
        assert!(matches!(
            c.build(&request("worker", Step::Plan, &["private"], &[]), &a),
            Err(ContextError::SourceDenied)
        ));
        assert!(matches!(
            c.build(&request("worker", Step::Work, &[], &["absent"]), &a),
            Err(ContextError::MissingSource)
        ));
        assert!(matches!(
            c.build(&request("worker", Step::Work, &["input"], &[]), &a),
            Err(ContextError::DuplicateSource)
        ));
        assert!(matches!(
            c.register_material(key("../x"), 3, "x", "y", Sensitivity::Public),
            Err(ContextError::InvalidId)
        ));
        let built = c
            .build(&request("worker", Step::Work, &[], &[]), &a)
            .unwrap();
        assert!(built.minimum_estimate_bytes().unwrap() >= built.source_bytes());
        assert!(built.to_json().unwrap().contains("目标"));
    }
    #[test]
    fn chat_memory_is_member_scoped_and_limited() {
        let mut c = catalog();
        let a = access("worker", &[]);
        let work = c
            .build(&request("worker", Step::Work, &[], &[]), &a)
            .unwrap();
        c.register_derived(
            key("work"),
            &work,
            1,
            "资料",
            "最近交付",
            Sensitivity::Public,
        )
        .unwrap();
        for n in 2..9 {
            let chat = c
                .build(&request("worker", Step::Chat, &[], &[]), &a)
                .unwrap();
            c.register_derived(
                key(&format!("chat{n}")),
                &chat,
                n,
                "提问",
                "回答",
                Sensitivity::Public,
            )
            .unwrap();
        }
        let other = access("other", &[]);
        let chat = c
            .build(&request("other", Step::Chat, &[], &[]), &other)
            .unwrap();
        c.register_derived(
            key("other-chat"),
            &chat,
            9,
            "别人的提问",
            "答案",
            Sensitivity::Public,
        )
        .unwrap();
        assert_eq!(
            c.recent_chat(&a).unwrap(),
            ["work", "chat4", "chat5", "chat6", "chat7", "chat8"].map(key)
        );
        assert!(matches!(
            c.build(&request("worker", Step::Chat, &[], &["other-chat"]), &a),
            Err(ContextError::ChatScope)
        ));
        assert!(matches!(
            c.build(&request("other", Step::Summary, &[], &["chat8"]), &other),
            Err(ContextError::ChatScope)
        ));
    }
}
