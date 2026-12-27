//! Scoped context assembly for the text-only core. No I/O or provider calls.
//! All registrations, selections and grants are produced by the trusted coordinator,
//! never by a model. Persist the exact source versions and output lineage with each
//! attempt, including explicit chat recipient/purpose. A built payload is not a permission token: re-check live policy just
//! before sending it. Label user-provided goal/input sensitivity explicitly; this
//! module cannot classify prose, recover forgotten lineage, or revoke data sent.
use crate::materials::{Fingerprint, MaterialFormat, MaterialPreview};
use crate::policy::{Sensitivity, SourceKind, SourceMetadata, SourceVersion};
use crate::scheduler::Step;
use ring::digest::{self, SHA256};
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

fn step_name(step: Step) -> &'static str {
    match step {
        Step::Plan => "plan",
        Step::Work => "work",
        Step::Review => "review",
        Step::Summary => "summary",
        Step::Chat => "chat",
        Step::Revision => "revision",
    }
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
    ChatQuestion {
        member: String,
        input: GoalInput,
    },
    Material {
        document: Option<[u8; 32]>,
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
#[derive(Clone, Eq, PartialEq)]
enum SourceBinding {
    Goal,
    ChatQuestion(String),
    Material,
    Output(String, Step),
}
impl Content {
    fn binding(&self) -> SourceBinding {
        match self {
            Self::Goal(_) => SourceBinding::Goal,
            Self::ChatQuestion { member, .. } => SourceBinding::ChatQuestion(member.clone()),
            Self::Material { .. } => SourceBinding::Material,
            Self::Output { member, step, .. } => SourceBinding::Output(member.clone(), *step),
        }
    }
}
struct Snapshot {
    meta: SourceMetadata,
    content: Content,
    // Exact material versions inherited through every dependency, whether or not
    // an intermediate output explicitly cites them.
    materials: BTreeSet<SourceVersion>,
    chat_owners: BTreeSet<String>,
}
struct FrozenSnapshot {
    data: Snapshot,
    digest: [u8; 32],
}
/// Opaque source registration from an immutable catalog, not freeform metadata.
pub struct CatalogSource {
    identity: Arc<()>,
    project: String,
    metadata: SourceMetadata,
    digest: [u8; 32],
}
impl CatalogSource {
    pub fn project_id(&self) -> &str {
        &self.project
    }
    pub fn metadata(&self) -> &SourceMetadata {
        &self.metadata
    }
    pub fn content_sha256(&self) -> &[u8; 32] {
        &self.digest
    }
    pub(crate) fn same_issuer(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.identity, &other.identity)
    }
}
impl fmt::Debug for CatalogSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CatalogSource([REDACTED])")
    }
}
/// Exact immutable payload; only the catalog can issue it. This is not a grant.
pub struct VerifiedContext {
    identity: Arc<()>,
    project: String,
    goal: String,
    task: String,
    member: String,
    step: Step,
    attempt: u32,
    keys: Vec<SourceVersion>,
    proofs: BTreeMap<SourceVersion, [u8; 32]>,
    material_versions: BTreeSet<SourceVersion>,
    wire: String,
    body_digest: [u8; 32],
    binding_digest: [u8; 32],
}
impl VerifiedContext {
    pub fn project_id(&self) -> &str {
        &self.project
    }
    pub fn goal_id(&self) -> &str {
        &self.goal
    }
    pub fn task_id(&self) -> &str {
        &self.task
    }
    pub fn member_id(&self) -> &str {
        &self.member
    }
    pub fn step(&self) -> Step {
        self.step
    }
    pub fn attempt(&self) -> u32 {
        self.attempt
    }
    pub fn source_versions(&self) -> &[SourceVersion] {
        &self.keys
    }
    pub fn payload(&self) -> &str {
        &self.wire
    }
    pub fn body_sha256(&self) -> &[u8; 32] {
        &self.body_digest
    }
    pub fn binding_sha256(&self) -> &[u8; 32] {
        &self.binding_digest
    }
    pub fn material_versions(&self) -> &BTreeSet<SourceVersion> {
        &self.material_versions
    }
    pub(crate) fn matches_registration(&self, r: &CatalogSource) -> bool {
        Arc::ptr_eq(&self.identity, &r.identity)
            && self.project == r.project
            && self.goal == r.metadata.goal_id
            && self.proofs.get(&r.metadata.key) == Some(&r.digest)
    }
}
impl fmt::Debug for VerifiedContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VerifiedContext([REDACTED])")
    }
}
#[derive(Clone, Copy, Eq, PartialEq)]
struct DocumentRevision {
    digest: [u8; 32],
    format: MaterialFormat,
    sensitivity: Sensitivity,
}
pub struct ContextCatalog {
    project: String,
    goal: String,
    identity: Arc<()>,
    sources: BTreeMap<SourceVersion, FrozenSnapshot>,
    bindings: BTreeMap<String, SourceBinding>,
    documents: BTreeMap<(String, String), DocumentRevision>,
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
            bindings: BTreeMap::new(),
            documents: BTreeMap::new(),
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
    fn insert(&mut self, snapshot: Snapshot) -> Result<SourceMetadata> {
        let meta = snapshot.meta.clone();
        let binding = snapshot.content.binding();
        if self
            .bindings
            .get(&meta.key.id)
            .is_some_and(|original| original != &binding)
        {
            return Err(ContextError::AmbiguousVersion);
        }
        let digest = self.fingerprint_source(&snapshot)?;
        self.bindings.entry(meta.key.id.clone()).or_insert(binding);
        self.sources.insert(
            meta.key.clone(),
            FrozenSnapshot {
                data: snapshot,
                digest,
            },
        );
        Ok(meta)
    }
    fn lookup(&self, key: &SourceVersion) -> Result<&Snapshot> {
        self.sources
            .get(key)
            .map(|entry| &entry.data)
            .ok_or(ContextError::MissingSource)
    }
    fn fingerprint_source(&self, snap: &Snapshot) -> Result<[u8; 32]> {
        let mut h = Fingerprint::new(b"awb/catalog-source/v1");
        h.text(&self.project);
        h.text(&self.goal);
        h.key(&snap.meta.key);
        h.text(match snap.meta.sensitivity {
            Sensitivity::Public => "public",
            Sensitivity::ProjectPrivate => "project_private",
            Sensitivity::Restricted => "restricted",
            Sensitivity::Secret => "secret",
        });
        match &snap.content {
            Content::Goal(input) | Content::ChatQuestion { input, .. } => {
                if let Content::ChatQuestion { member, .. } = &snap.content {
                    h.text("chat_question");
                    h.text(member);
                } else {
                    h.text("common_goal");
                }
                h.text(&input.goal);
                h.text(&input.acceptance);
                h.text(&input.request);
            }
            Content::Material {
                document,
                citation,
                place,
                text,
            } => {
                h.text("material");
                h.field(document.as_ref().map_or(&[][..], |d| &d[..]));
                h.field(&citation.to_be_bytes());
                h.text(place);
                h.text(text);
            }
            Content::Output {
                member,
                step,
                sequence,
                title,
                text,
            } => {
                h.text("output");
                h.text(member);
                h.text(step_name(*step));
                h.field(&sequence.to_be_bytes());
                h.text(title);
                h.text(text);
            }
        }
        for parent in &snap.meta.derived_from {
            h.key(parent);
            h.field(
                &self
                    .sources
                    .get(parent)
                    .ok_or(ContextError::MissingSource)?
                    .digest,
            );
        }
        Ok(h.finish())
    }
    pub fn source_registration(&self, key: &SourceVersion) -> Result<CatalogSource> {
        let s = self.sources.get(key).ok_or(ContextError::MissingSource)?;
        Ok(CatalogSource {
            identity: self.identity.clone(),
            project: self.project.clone(),
            metadata: s.data.meta.clone(),
            digest: s.digest,
        })
    }
    /// Explicit common, non-chat input. Never import an unknown audience as common.
    pub fn register_common_goal_input(
        &mut self,
        key: SourceVersion,
        input: GoalInput,
        sensitivity: Sensitivity,
    ) -> Result<SourceMetadata> {
        self.register_input(key, input, sensitivity, None)
    }
    /// Questions must identify their recipient and are accepted only for Chat.
    pub fn register_chat_input(
        &mut self,
        key: SourceVersion,
        member: &str,
        input: GoalInput,
        sensitivity: Sensitivity,
    ) -> Result<SourceMetadata> {
        if !valid_id(member) {
            return Err(ContextError::InvalidId);
        }
        self.register_input(key, input, sensitivity, Some(member))
    }
    fn register_input(
        &mut self,
        key: SourceVersion,
        input: GoalInput,
        sensitivity: Sensitivity,
        member: Option<&str>,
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
        let (content, chat_owners) = match member {
            Some(member) => (
                Content::ChatQuestion {
                    member: member.into(),
                    input,
                },
                BTreeSet::from([member.into()]),
            ),
            None => (Content::Goal(input), BTreeSet::new()),
        };
        self.insert(Snapshot {
            meta: SourceMetadata {
                key,
                goal_id: self.goal.clone(),
                kind: SourceKind::GoalInput,
                sensitivity,
                bytes,
                derived_from: vec![],
            },
            content,
            materials: BTreeSet::new(),
            chat_owners,
        })
    }
    /// Select one immutable record from a parsed complete document.
    pub fn register_material_record(
        &mut self,
        preview: &MaterialPreview,
        number: usize,
        citation: u32,
    ) -> Result<SourceMetadata> {
        if preview.project_id() != self.project || preview.goal_id() != self.goal {
            return Err(ContextError::WrongScope);
        }
        let record = number
            .checked_sub(1)
            .and_then(|i| preview.records().get(i))
            .ok_or(ContextError::MissingSource)?;
        let key = record.source_version();
        self.check_insert(&key)?;
        let doc_key = (preview.file_id().to_owned(), preview.revision().to_owned());
        let doc = DocumentRevision {
            digest: *preview.document_sha256(),
            format: preview.format(),
            sensitivity: preview.sensitivity(),
        };
        if self.documents.get(&doc_key).is_some_and(|old| old != &doc) {
            return Err(ContextError::AmbiguousVersion);
        }
        let meta = self.insert_material(
            key,
            citation,
            &record.place(),
            record.raw(),
            preview.sensitivity(),
            Some(doc.digest),
        )?;
        self.documents.entry(doc_key).or_insert(doc);
        Ok(meta)
    }
    #[cfg(test)]
    fn register_material(
        &mut self,
        key: SourceVersion,
        citation: u32,
        place: &str,
        text: &str,
        sensitivity: Sensitivity,
    ) -> Result<SourceMetadata> {
        self.insert_material(key, citation, place, text, sensitivity, None)
    }
    fn insert_material(
        &mut self,
        key: SourceVersion,
        citation: u32,
        place: &str,
        text: &str,
        sensitivity: Sensitivity,
        document: Option<[u8; 32]>,
    ) -> Result<SourceMetadata> {
        self.check_insert(&key)?;
        if citation == 0
            || place.trim().is_empty()
            || text.trim().is_empty()
            || !valid_text(place, 1000)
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
        let id = key.id.clone();
        let materials = BTreeSet::from([key.clone()]);
        let meta = self.insert(Snapshot {
            meta: SourceMetadata {
                key,
                goal_id: self.goal.clone(),
                kind: SourceKind::MaterialSnapshot,
                sensitivity,
                bytes,
                derived_from: vec![],
            },
            content: Content::Material {
                document,
                citation,
                place: place.into(),
                text: text.into(),
            },
            materials,
            chat_owners: BTreeSet::new(),
        })?;
        self.citations.insert(citation, id);
        Ok(meta)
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
        let input = match (&self.lookup(&request.input)?.content, request.step) {
            (Content::Goal(_), Step::Chat) => return Err(ContextError::ChatScope),
            (Content::Goal(input), _) => input,
            (Content::ChatQuestion { member, input }, Step::Chat)
                if member == &request.member_id =>
            {
                input
            }
            (Content::ChatQuestion { .. }, _) => return Err(ContextError::ChatScope),
            _ => return Err(ContextError::WrongKind),
        };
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

        let mut references = Vec::new();
        for key in &request.materials {
            let Content::Material {
                citation,
                place,
                text,
                ..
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
    /// Freeze the approved body with explicit task and attempt identity.
    pub fn prepare_attempt(
        &self,
        request: &ContextRequest,
        access: &ContextAccess,
        task_id: &str,
        attempt: u32,
    ) -> Result<VerifiedContext> {
        if !valid_id(task_id) || attempt == 0 {
            return Err(ContextError::InvalidId);
        }
        let built = self.build(request, access)?;
        let wire = built.to_json()?;
        let body_digest: [u8; 32] = digest::digest(&SHA256, wire.as_bytes())
            .as_ref()
            .try_into()
            .expect("SHA-256 is 32 bytes");
        let mut seal = Fingerprint::new(b"awb/verified-attempt/v1");
        for v in [
            &self.project,
            &self.goal,
            task_id,
            &built.member,
            step_name(built.step),
        ] {
            seal.text(v);
        }
        seal.field(&attempt.to_be_bytes());
        seal.field(&body_digest);
        let mut proofs = BTreeMap::new();
        for key in &built.sources {
            let fp = self
                .sources
                .get(key)
                .ok_or(ContextError::MissingSource)?
                .digest;
            seal.key(key);
            seal.field(&fp);
            proofs.insert(key.clone(), fp);
        }
        Ok(VerifiedContext {
            identity: self.identity.clone(),
            project: self.project.clone(),
            goal: self.goal.clone(),
            task: task_id.into(),
            member: built.member,
            step: built.step,
            attempt,
            keys: built.sources,
            proofs,
            material_versions: built.material_versions,
            wire,
            body_digest,
            binding_digest: seal.finish(),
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
        self.insert(Snapshot {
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
        })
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
        for (key, entry) in &self.sources {
            let snapshot = &entry.data;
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
        c.register_common_goal_input(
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
    fn parsed_material_is_immutable_scoped_and_exact_body_is_pinned_to_attempt() {
        use crate::materials::{MaterialInput, parse};
        let preview = |goal: &'static str, bytes: &'static [u8]| {
            parse(MaterialInput {
                project_id: "project",
                goal_id: goal,
                file_id: "file",
                revision: "v1",
                filename: "notes.txt",
                sensitivity: Sensitivity::ProjectPrivate,
                bytes,
            })
            .unwrap()
        };
        let chosen = preview("goal", b"documented source");
        let rival = preview("other", b"misdirected bytes");
        let replaced = preview("goal", b"substituted bytes");
        let mut c = catalog();
        assert_eq!(
            c.register_material_record(&rival, 1, 1),
            Err(ContextError::WrongScope)
        );
        assert_eq!(
            c.register_material_record(&chosen, 0, 1),
            Err(ContextError::MissingSource)
        );
        let meta = c.register_material_record(&chosen, 1, 1).unwrap();
        let splice = preview("goal", b"documented source\nadded without new revision");
        assert_eq!(
            c.register_material_record(&splice, 2, 2),
            Err(ContextError::AmbiguousVersion)
        );
        assert_eq!(
            c.register_material_record(&replaced, 1, 1),
            Err(ContextError::DuplicateSource)
        );
        let mut r = request("worker", Step::Work, &[], &[]);
        r.materials.push(meta.key.clone());
        let mut a = access("worker", &[]);
        a.allowed_materials.insert(meta.key.clone());
        let x = c.prepare_attempt(&r, &a, "task", 1).unwrap();
        let y = c.prepare_attempt(&r, &a, "task", 2).unwrap();
        assert_eq!(x.body_sha256(), y.body_sha256());
        assert_ne!(x.binding_sha256(), y.binding_sha256());
        assert_eq!(
            x.body_sha256().as_slice(),
            digest::digest(&SHA256, x.payload().as_bytes()).as_ref()
        );
        assert_eq!(x.payload(), c.build(&r, &a).unwrap().to_json().unwrap());
        assert!(x.payload().contains("documented source") && !x.payload().contains("substituted"));
        assert!(!format!("{x:?}").contains("documented"));
        assert!(matches!(
            c.prepare_attempt(&r, &a, "task", 0),
            Err(ContextError::InvalidId)
        ));
        assert!(matches!(
            c.prepare_attempt(&r, &a, "../task", 1),
            Err(ContextError::InvalidId)
        ));
        let source = c.source_registration(&meta.key).unwrap();
        assert!(x.matches_registration(&source));
        let mut other = catalog();
        other.register_material_record(&replaced, 1, 1).unwrap();
        let rival = other.source_registration(&meta.key).unwrap();
        assert_eq!(source.metadata(), rival.metadata());
        assert_ne!(source.content_sha256(), rival.content_sha256());
        assert!(!x.matches_registration(&rival));
        assert!(
            !other
                .prepare_attempt(&r, &a, "task", 1)
                .unwrap()
                .matches_registration(&source)
        );
    }
    #[test]
    fn unseen_output_suffix_still_changes_the_bound_source_fingerprint() {
        fn prepare(tail: &str) -> VerifiedContext {
            let mut c = catalog();
            let a = access("worker", &[]);
            let mut r = request("worker", Step::Work, &[], &[]);
            let base = c.build(&r, &a).unwrap();
            let full = format!("{}{tail}", "x".repeat(UPSTREAM_BUDGET + 50));
            c.register_derived(key("reply"), &base, 1, "draft", &full, Sensitivity::Public)
                .unwrap();
            r.upstream.push(key("reply"));
            c.prepare_attempt(&r, &a, "task", 1).unwrap()
        }
        let a = prepare("TAIL_a");
        let b = prepare("TAIL_b");
        assert!(!a.payload().contains("TAIL_"));
        assert_eq!(a.payload(), b.payload());
        assert_eq!(a.body_sha256(), b.body_sha256());
        assert_ne!(a.binding_sha256(), b.binding_sha256());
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
    fn question(c: &mut ContextCatalog, id: &str, member: &str) -> SourceVersion {
        let k = key(id);
        c.register_chat_input(
            k.clone(),
            member,
            GoalInput {
                goal: "goal".into(),
                acceptance: "".into(),
                request: "private addressed question".into(),
            },
            Sensitivity::ProjectPrivate,
        )
        .unwrap();
        k
    }
    fn chat_request(member: &str, input: SourceVersion, upstream: &[&str]) -> ContextRequest {
        let mut r = request(member, Step::Chat, &[], upstream);
        r.input = input;
        r
    }
    #[test]
    fn raw_targeted_chat_cannot_use_an_unscoped_input() {
        let mut c = catalog();
        let a = access("worker", &[]);
        assert!(matches!(
            c.build(&request("worker", Step::Chat, &[], &[]), &a),
            Err(ContextError::ChatScope)
        ));
        let k = question(&mut c, "question", "worker");
        let q = chat_request("worker", k.clone(), &[]);
        let built = c.build(&q, &a).unwrap();
        c.register_derived(
            key("answer"),
            &built,
            1,
            "answer",
            "reply",
            Sensitivity::Public,
        )
        .unwrap();
        assert!(matches!(
            c.build(
                &chat_request("other", k.clone(), &[]),
                &access("other", &[])
            ),
            Err(ContextError::ChatScope)
        ));
        for step in [
            Step::Plan,
            Step::Work,
            Step::Review,
            Step::Summary,
            Step::Revision,
        ] {
            let mut r = request("worker", step, &[], &[]);
            r.input = k.clone();
            assert!(matches!(c.build(&r, &a), Err(ContextError::ChatScope)));
            assert!(
                c.build(&request("worker", step, &[], &["answer"]), &a)
                    .is_err()
            );
        }
    }
    #[test]
    fn targeted_question_is_bound_to_member_purpose_and_version() {
        let mut c = catalog();
        let k = question(&mut c, "question", "worker");
        let mut v = k.clone();
        v.version = "v2".into();
        let input = GoalInput {
            goal: "goal".into(),
            acceptance: "".into(),
            request: "another question".into(),
        };
        assert_eq!(
            c.register_common_goal_input(v.clone(), input.clone(), Sensitivity::Public),
            Err(ContextError::AmbiguousVersion)
        );
        assert_eq!(
            c.register_chat_input(v.clone(), "other", input.clone(), Sensitivity::Public),
            Err(ContextError::AmbiguousVersion)
        );
        assert_eq!(
            c.register_material(v.clone(), 1, "loc", "text", Sensitivity::Public),
            Err(ContextError::AmbiguousVersion)
        );
        c.register_chat_input(v.clone(), "worker", input, Sensitivity::Public)
            .unwrap();
        let a = access("worker", &[]);
        let first = c.build(&chat_request("worker", k, &[]), &a).unwrap();
        c.register_derived(
            key("reply"),
            &first,
            1,
            "reply",
            "text",
            Sensitivity::Public,
        )
        .unwrap();
        let next = c.build(&chat_request("worker", v, &["reply"]), &a).unwrap();
        c.register_derived(key("next"), &next, 2, "next", "text", Sensitivity::Public)
            .unwrap();
        let other = question(&mut c, "other-q", "other");
        assert!(matches!(
            c.build(
                &chat_request("other", other, &["next"]),
                &access("other", &[])
            ),
            Err(ContextError::ChatScope)
        ));
        let work = c
            .build(&request("worker", Step::Work, &[], &[]), &a)
            .unwrap();
        let mut reclassified = key("next");
        reclassified.version = "v2".into();
        assert_eq!(
            c.register_derived(reclassified, &work, 3, "work", "text", Sensitivity::Public),
            Err(ContextError::AmbiguousVersion)
        );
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
        let worker_q = question(&mut c, "worker-q", "worker");
        for n in 2..9 {
            let chat = c
                .build(&chat_request("worker", worker_q.clone(), &[]), &a)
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
        let other_q = question(&mut c, "other-q", "other");
        let chat = c
            .build(&chat_request("other", other_q, &[]), &other)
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
            c.build(&chat_request("worker", worker_q, &["other-chat"]), &a),
            Err(ContextError::ChatScope)
        ));
        assert!(matches!(
            c.build(&request("other", Step::Summary, &[], &["chat8"]), &other),
            Err(ContextError::ChatScope)
        ));
    }
}
