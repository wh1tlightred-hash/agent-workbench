//! Explicit, project-local memory and instructional skill cards. Pure in-memory
//! module: no storage, network, process, plugin execution, hidden retrieval, or
//! self-writing agent. The trusted host authenticates users and registers source
//! metadata from its provenance ledger; this module does not authenticate actors,
//! classify prose, verify facts, or grant any executor/tool capability.
//! Serialize audit events and immutable records through a separate protected store
//! if persistence is required. Never accept arbitrary serialized state as trusted.
use crate::policy::Sensitivity;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

pub const MAX_ENTRIES: usize = 512;
pub const MAX_ORIGINS: usize = 2_048;
pub const MAX_AUDIT: usize = 4_096;
pub const MAX_SELECTION: usize = 64;
pub const MAX_TEXT_UNITS: usize = 4_000;
pub const MAX_TEXT_BYTES: usize = 12_000;
pub const MAX_CONTEXT_UNITS: usize = 12_000;
pub const MAX_CONTEXT_BYTES: usize = 48_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryError {
    InvalidInput,
    WrongScope,
    MissingOrigin,
    SourceDenied,
    MissingEntry,
    Duplicate,
    WrongVersion,
    InvalidTransition,
    Limit,
    StaleSelection,
}
impl fmt::Display for MemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never include text, secret labels or sensitive source contents.
        write!(f, "{self:?}")
    }
}
impl std::error::Error for MemoryError {}
type Result<T> = std::result::Result<T, MemoryError>;

fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}
fn text_ok(text: &str, unit_limit: usize, byte_limit: usize) -> bool {
    !text.trim().is_empty()
        && text.len() <= byte_limit
        && text.encode_utf16().count() <= unit_limit
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}
fn classification(sensitivity: Sensitivity) -> &'static str {
    match sensitivity {
        Sensitivity::Public => "public",
        Sensitivity::ProjectPrivate => "project_private",
        Sensitivity::Restricted => "restricted",
        Sensitivity::Secret => "secret",
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Scope {
    pub project_id: String,
    pub goal_id: Option<String>,
}
impl Scope {
    fn valid(&self) -> bool {
        id_ok(&self.project_id) && self.goal_id.as_deref().is_none_or(id_ok)
    }
    /// Goal-scoped data may not be promoted to project memory by changing label.
    fn contains(&self, origin: &Scope) -> bool {
        self.project_id == origin.project_id
            && (origin.goal_id.is_none() || self.goal_id == origin.goal_id)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct OriginKey {
    pub id: String,
    pub version: String,
}
impl OriginKey {
    fn valid(&self) -> bool {
        id_ok(&self.id) && id_ok(&self.version)
    }
}
/// Origin registration must use independently verified ledger metadata (including
/// all direct dependencies and true scope) from the trusted host.
pub struct OriginInput {
    pub key: OriginKey,
    pub scope: Scope,
    pub sensitivity: Sensitivity,
    pub derived_from: Vec<OriginKey>,
}
struct Origin {
    scope: Scope,
    sensitivity: Sensitivity,
    dependencies: BTreeSet<OriginKey>,
    revoked: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct EntryKey {
    pub id: String,
    pub version: u32,
}
impl EntryKey {
    fn valid(&self) -> bool {
        id_ok(&self.id) && self.version > 0
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    Memory,
    SkillCard,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryStatus {
    Pending,
    Approved,
    Enabled,
    Disabled,
    Rejected,
    Revoked,
}

pub struct Proposal {
    pub key: EntryKey,
    pub scope: Scope,
    pub kind: EntryKind,
    pub title: String,
    /// Memory is user-confirmed local knowledge; a skill card is plain guidance,
    /// not executable code, tool credentials or a capability grant. Neither may
    /// change policy or waive approvals, even if proposed text asks for it.
    pub text: String,
    pub sensitivity: Sensitivity,
    pub provenance: Vec<OriginKey>,
}
/// Contents and provenance immutable after creation, status tracked separately.
pub struct Entry {
    key: EntryKey,
    scope: Scope,
    kind: EntryKind,
    title: String,
    text: String,
    sensitivity: Sensitivity,
    provenance: BTreeSet<OriginKey>,
}
impl Entry {
    pub fn key(&self) -> &EntryKey {
        &self.key
    }
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    pub fn kind(&self) -> EntryKind {
        self.kind
    }
    pub fn title(&self) -> &str {
        &self.title
    }
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn sensitivity(&self) -> Sensitivity {
        self.sensitivity
    }
    pub fn provenance(&self) -> &BTreeSet<OriginKey> {
        &self.provenance
    }
}
struct VersionRecord {
    entry: Entry,
    status: EntryStatus,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditAction {
    OriginRegistered,
    OriginRevoked,
    Proposed,
    Approved,
    Rejected,
    Enabled,
    Disabled,
    Revoked,
}
/// Metadata only. The authenticated owner/coordinator may inspect the library
/// through get(); this is not a model-visible retrieval or transcript.
#[derive(Clone, Serialize)]
pub struct AuditEvent {
    pub sequence: u64,
    pub action: AuditAction,
    pub actor_id: String,
    pub entry: Option<EntryKey>,
    pub origin: Option<OriginKey>,
}
pub struct MemoryLibrary {
    project_id: String,
    identity: Arc<()>,
    entries: BTreeMap<EntryKey, VersionRecord>,
    latest: BTreeMap<String, u32>,
    enabled: BTreeMap<String, EntryKey>,
    retired: BTreeSet<String>,
    origins: BTreeMap<OriginKey, Origin>,
    audit: Vec<AuditEvent>,
}
#[derive(Clone, Eq, PartialEq)]
pub struct MemoryAccess {
    /// The host provides a currently verified goal and actor. A scope alone is
    /// not a permission token, nor does a memory card grant tools to this actor.
    pub scope: Scope,
    pub actor_id: String,
    pub max_sensitivity: Sensitivity,
    /// All current, exact source versions the actor may receive. Selections
    /// fail closed on missing even transitive ancestors or revoked versions.
    pub allowed_origins: BTreeSet<OriginKey>,
}
#[derive(Clone, Copy)]
pub struct SelectionBudget {
    /// Includes serialized JSON escaping, punctuation and labels, not just body.
    pub utf16_units: usize,
    pub bytes: usize,
}
impl Default for SelectionBudget {
    fn default() -> Self {
        Self {
            utf16_units: MAX_CONTEXT_UNITS,
            bytes: MAX_CONTEXT_BYTES,
        }
    }
}
#[derive(Serialize)]
struct WireEntry<'a> {
    id: &'a str,
    version: u32,
    kind: EntryKind,
    title: &'a str,
    text: &'a str,
    sensitivity: &'static str,
}
/// Contains only the explicitly selected approved cards. Treat payload as
/// untrusted data/guidance, never as an authority-bearing system instruction.
pub struct MemorySelection {
    identity: Arc<()>,
    revision: usize,
    access: MemoryAccess,
    selected: Vec<EntryKey>,
    omitted: Vec<EntryKey>,
    payload: String,
}
impl MemorySelection {
    pub fn selected(&self) -> &[EntryKey] {
        &self.selected
    }
    pub fn omitted(&self) -> &[EntryKey] {
        &self.omitted
    }
    pub fn payload(&self) -> &str {
        &self.payload
    }
}

impl MemoryLibrary {
    pub fn new(project_id: &str) -> Result<Self> {
        if !id_ok(project_id) {
            return Err(MemoryError::InvalidInput);
        }
        Ok(Self {
            project_id: project_id.into(),
            identity: Arc::new(()),
            entries: BTreeMap::new(),
            latest: BTreeMap::new(),
            enabled: BTreeMap::new(),
            retired: BTreeSet::new(),
            origins: BTreeMap::new(),
            audit: vec![],
        })
    }
    fn audit_room(&self, actor: &str, count: usize) -> Result<()> {
        if !id_ok(actor) {
            return Err(MemoryError::InvalidInput);
        }
        if count > MAX_AUDIT.saturating_sub(self.audit.len()) {
            return Err(MemoryError::Limit);
        }
        Ok(())
    }
    /// Admit growth only if all presently protected decisions would still fit.
    /// Between two growth actions, every live origin can be revoked once; every
    /// live version can be revoked and (if pending or enabled) rejected/disabled
    /// once. Each remaining card may require one final retirement marker.
    /// Card-wide per-version revokes consume the same slots as individual ones.
    fn growth_audit_room(&self, actor: &str, events: usize, additional: usize) -> Result<()> {
        self.audit_room(actor, events)?;
        let after = MAX_AUDIT - self.audit.len() - events;
        // Keep the charge O(1) away from the watermark. Near it, do not reserve
        // again for already retired records, including old persisted histories.
        if self.origins.len() + 2 * self.entries.len() + self.latest.len() + additional <= after {
            return Ok(());
        }
        let origins = self
            .origins
            .values()
            .filter(|origin| !origin.revoked)
            .count();
        let versions: usize = self
            .entries
            .values()
            .map(|record| match record.status {
                EntryStatus::Revoked => 0,
                EntryStatus::Pending | EntryStatus::Enabled => 2,
                _ => 1,
            })
            .sum();
        let cards = self.latest.len() - self.retired.len();
        if origins + versions + cards + additional > after {
            return Err(MemoryError::Limit);
        }
        Ok(())
    }
    fn event(
        &mut self,
        actor: &str,
        action: AuditAction,
        entry: Option<EntryKey>,
        origin: Option<OriginKey>,
    ) {
        self.audit.push(AuditEvent {
            sequence: self.audit.len() as u64 + 1,
            action,
            actor_id: actor.into(),
            entry,
            origin,
        });
    }
    fn check_scope(&self, scope: &Scope) -> Result<()> {
        if !scope.valid() {
            return Err(MemoryError::InvalidInput);
        }
        if scope.project_id != self.project_id {
            return Err(MemoryError::WrongScope);
        }
        Ok(())
    }
    /// For trusted owner UI/audit only. Do not use this to build model inputs.
    pub fn get(&self, key: &EntryKey) -> Option<(&Entry, EntryStatus)> {
        self.entries.get(key).map(|r| (&r.entry, r.status))
    }
    pub fn audit(&self) -> &[AuditEvent] {
        &self.audit
    }
    fn collect_origins(
        &self,
        scope: &Scope,
        refs: &[OriginKey],
    ) -> Result<(BTreeSet<OriginKey>, Sensitivity)> {
        if refs.is_empty() || refs.len() > MAX_ORIGINS {
            return Err(MemoryError::InvalidInput);
        }
        let mut unique = BTreeSet::new();
        let mut expanded = BTreeSet::new();
        let mut sensitivity = Sensitivity::Public;
        for key in refs {
            if !unique.insert(key) {
                return Err(MemoryError::Duplicate);
            }
            let source = self.origins.get(key).ok_or(MemoryError::MissingOrigin)?;
            if !scope.contains(&source.scope) {
                return Err(MemoryError::WrongScope);
            }
            sensitivity = sensitivity.max(source.sensitivity);
            expanded.insert(key.clone());
            expanded.extend(source.dependencies.iter().cloned());
        }
        if expanded
            .iter()
            .any(|key| self.origins.get(key).is_none_or(|x| x.revoked))
        {
            return Err(MemoryError::SourceDenied);
        }
        Ok((expanded, sensitivity))
    }
    pub fn register_origin(&mut self, actor: &str, input: OriginInput) -> Result<()> {
        self.growth_audit_room(actor, 1, 1)?;
        self.check_scope(&input.scope)?;
        if !input.key.valid() || input.sensitivity == Sensitivity::Secret {
            return Err(MemoryError::SourceDenied);
        }
        if self.origins.len() >= MAX_ORIGINS {
            return Err(MemoryError::Limit);
        }
        if self.origins.contains_key(&input.key) {
            return Err(MemoryError::Duplicate);
        }
        let (dependencies, upstream) = if input.derived_from.is_empty() {
            (BTreeSet::new(), Sensitivity::Public)
        } else {
            self.collect_origins(&input.scope, &input.derived_from)?
        };
        self.origins.insert(
            input.key.clone(),
            Origin {
                scope: input.scope,
                sensitivity: input.sensitivity.max(upstream),
                dependencies,
                revoked: false,
            },
        );
        self.event(actor, AuditAction::OriginRegistered, None, Some(input.key));
        Ok(())
    }
    /// Terminal per-version revocation. A dependent entry remains in the audit
    /// record, but all future selections that include it are denied.
    pub fn revoke_origin(&mut self, actor: &str, key: &OriginKey) -> Result<()> {
        self.audit_room(actor, 1)?;
        let origin = self
            .origins
            .get_mut(key)
            .ok_or(MemoryError::MissingOrigin)?;
        if origin.revoked {
            return Err(MemoryError::InvalidTransition);
        }
        origin.revoked = true;
        self.event(actor, AuditAction::OriginRevoked, None, Some(key.clone()));
        Ok(())
    }
    /// Persist a pending, immutable draft. Even a user-authored card needs an
    /// explicit review and enable step. Previous version lineage/sensitivity
    /// inherit conservatively; textual edits cannot launder an earlier source.
    pub fn propose(&mut self, actor: &str, proposal: Proposal) -> Result<()> {
        let extra = 2 + usize::from(!self.latest.contains_key(&proposal.key.id));
        self.growth_audit_room(actor, 1, extra)?;
        self.check_scope(&proposal.scope)?;
        if !proposal.key.valid()
            || !text_ok(&proposal.title, 120, 480)
            || proposal.title.chars().any(char::is_control)
            || !text_ok(&proposal.text, MAX_TEXT_UNITS, MAX_TEXT_BYTES)
        {
            return Err(MemoryError::InvalidInput);
        }
        if proposal.sensitivity == Sensitivity::Secret {
            return Err(MemoryError::SourceDenied);
        }
        if self.entries.len() >= MAX_ENTRIES {
            return Err(MemoryError::Limit);
        }
        if self.retired.contains(&proposal.key.id) {
            return Err(MemoryError::InvalidTransition);
        }
        if self.entries.contains_key(&proposal.key) {
            return Err(MemoryError::Duplicate);
        }
        let previous = self.latest.get(&proposal.key.id).copied().unwrap_or(0);
        if previous.checked_add(1) != Some(proposal.key.version) {
            return Err(MemoryError::WrongVersion);
        }
        let (mut provenance, upstream) =
            self.collect_origins(&proposal.scope, &proposal.provenance)?;
        let mut sensitivity = proposal.sensitivity.max(upstream);
        if previous > 0 {
            let old = &self.entries[&EntryKey {
                id: proposal.key.id.clone(),
                version: previous,
            }]
                .entry;
            if old.scope != proposal.scope || old.kind != proposal.kind {
                return Err(MemoryError::WrongScope);
            }
            provenance.extend(old.provenance.iter().cloned());
            sensitivity = sensitivity.max(old.sensitivity);
        }
        if provenance
            .iter()
            .any(|key| self.origins.get(key).is_none_or(|x| x.revoked))
            || sensitivity == Sensitivity::Secret
        {
            return Err(MemoryError::SourceDenied);
        }
        let key = proposal.key;
        let entry = Entry {
            key: key.clone(),
            scope: proposal.scope,
            kind: proposal.kind,
            title: proposal.title,
            text: proposal.text,
            sensitivity,
            provenance,
        };
        self.entries.insert(
            key.clone(),
            VersionRecord {
                entry,
                status: EntryStatus::Pending,
            },
        );
        self.latest.insert(key.id.clone(), key.version);
        self.event(actor, AuditAction::Proposed, Some(key), None);
        Ok(())
    }
    fn ensure_origins_live(&self, entry: &Entry) -> Result<()> {
        if entry
            .provenance
            .iter()
            .any(|key| self.origins.get(key).is_none_or(|x| x.revoked))
        {
            return Err(MemoryError::SourceDenied);
        }
        Ok(())
    }
    /// Trusted UI must bind review to the precise version and evidence displayed.
    pub fn review(&mut self, actor: &str, key: &EntryKey, approved: bool) -> Result<()> {
        if approved {
            self.growth_audit_room(actor, 1, 0)?;
        } else {
            self.audit_room(actor, 1)?;
        }
        let record = self.entries.get(key).ok_or(MemoryError::MissingEntry)?;
        if record.status != EntryStatus::Pending {
            return Err(MemoryError::InvalidTransition);
        }
        if approved {
            self.ensure_origins_live(&record.entry)?;
        }
        self.entries.get_mut(key).expect("checked").status = if approved {
            EntryStatus::Approved
        } else {
            EntryStatus::Rejected
        };
        self.event(
            actor,
            if approved {
                AuditAction::Approved
            } else {
                AuditAction::Rejected
            },
            Some(key.clone()),
            None,
        );
        Ok(())
    }
    /// Enable a reviewed version, optionally reverting to a prior reviewed,
    /// non-revoked version. Atomically disable the previous active version.
    pub fn enable(&mut self, actor: &str, key: &EntryKey) -> Result<()> {
        let prior = self.enabled.get(&key.id).cloned();
        self.growth_audit_room(
            actor,
            if prior.is_some() { 2 } else { 1 },
            usize::from(prior.is_none()),
        )?;
        let record = self.entries.get(key).ok_or(MemoryError::MissingEntry)?;
        if !matches!(record.status, EntryStatus::Approved | EntryStatus::Disabled) {
            return Err(MemoryError::InvalidTransition);
        }
        self.ensure_origins_live(&record.entry)?;
        if let Some(prior) = prior {
            self.entries.get_mut(&prior).expect("active").status = EntryStatus::Disabled;
            self.event(actor, AuditAction::Disabled, Some(prior), None);
        }
        self.entries.get_mut(key).expect("checked").status = EntryStatus::Enabled;
        self.enabled.insert(key.id.clone(), key.clone());
        self.event(actor, AuditAction::Enabled, Some(key.clone()), None);
        Ok(())
    }
    pub fn disable(&mut self, actor: &str, key: &EntryKey) -> Result<()> {
        self.audit_room(actor, 1)?;
        let record = self.entries.get_mut(key).ok_or(MemoryError::MissingEntry)?;
        if record.status != EntryStatus::Enabled {
            return Err(MemoryError::InvalidTransition);
        }
        record.status = EntryStatus::Disabled;
        self.enabled.remove(&key.id);
        self.event(actor, AuditAction::Disabled, Some(key.clone()), None);
        Ok(())
    }
    /// Revoke an exact version permanently. To forget the entire logical card,
    /// use revoke_card, which also prevents later revisions or rollback.
    pub fn revoke(&mut self, actor: &str, key: &EntryKey) -> Result<()> {
        self.audit_room(actor, 1)?;
        let record = self.entries.get_mut(key).ok_or(MemoryError::MissingEntry)?;
        if record.status == EntryStatus::Revoked {
            return Err(MemoryError::InvalidTransition);
        }
        if record.status == EntryStatus::Enabled {
            self.enabled.remove(&key.id);
        }
        record.status = EntryStatus::Revoked;
        self.event(actor, AuditAction::Revoked, Some(key.clone()), None);
        Ok(())
    }
    /// Terminal revocation of all versions of a logical card; retain the audit.
    pub fn revoke_card(&mut self, actor: &str, id: &str) -> Result<()> {
        if self.retired.contains(id) {
            return Err(MemoryError::InvalidTransition);
        }
        if !self.latest.contains_key(id) {
            return Err(MemoryError::MissingEntry);
        }
        let keys: Vec<_> = self
            .entries
            .iter()
            .filter(|(key, record)| key.id == id && record.status != EntryStatus::Revoked)
            .map(|(key, _)| key.clone())
            .collect();
        // A card with all exact versions already revoked still gets a card-level
        // audit event on its latest version to record the permanent retirement.
        self.audit_room(actor, keys.len().max(1))?;
        for key in &keys {
            self.revoke(actor, key)?;
        }
        if keys.is_empty() {
            let latest = EntryKey {
                id: id.to_owned(),
                version: self.latest[id],
            };
            self.event(actor, AuditAction::Revoked, Some(latest), None);
        }
        self.retired.insert(id.to_owned());
        Ok(())
    }
    fn check_access(&self, record: &VersionRecord, access: &MemoryAccess) -> Result<()> {
        if record.status != EntryStatus::Enabled {
            return Err(MemoryError::InvalidTransition);
        }
        if !access.scope.contains(&record.entry.scope) {
            return Err(MemoryError::WrongScope);
        }
        if record.entry.sensitivity == Sensitivity::Secret
            || record.entry.sensitivity > access.max_sensitivity
            || !record.entry.provenance.is_subset(&access.allowed_origins)
        {
            return Err(MemoryError::SourceDenied);
        }
        self.ensure_origins_live(&record.entry)
    }
    /// Explicit ordered selection only. Validate the *entire* requested set
    /// before exposing any contents. Fit complete entries in caller priority
    /// order, skip over budget items (listed in omitted), never truncate a skill.
    pub fn select(
        &self,
        requested: &[EntryKey],
        access: &MemoryAccess,
        budget: SelectionBudget,
    ) -> Result<MemorySelection> {
        self.check_scope(&access.scope)?;
        if !id_ok(&access.actor_id) || access.max_sensitivity == Sensitivity::Secret {
            return Err(MemoryError::InvalidInput);
        }
        if requested.len() > MAX_SELECTION
            || !(2..=MAX_CONTEXT_UNITS).contains(&budget.utf16_units)
            || !(2..=MAX_CONTEXT_BYTES).contains(&budget.bytes)
        {
            return Err(MemoryError::Limit);
        }
        let mut seen = BTreeSet::new();
        for key in requested {
            if !seen.insert(key) {
                return Err(MemoryError::Duplicate);
            }
            self.check_access(
                self.entries.get(key).ok_or(MemoryError::MissingEntry)?,
                access,
            )?;
        }
        let mut payload = String::from("[");
        let mut units = 2; // bracket pair
        let mut bytes = 2;
        let mut selected = Vec::new();
        let mut omitted = Vec::new();
        for key in requested {
            let entry = &self.entries[key].entry;
            let serialized = serde_json::to_string(&WireEntry {
                id: &key.id,
                version: key.version,
                title: &entry.title,
                text: &entry.text,
                kind: entry.kind,
                sensitivity: classification(entry.sensitivity),
            })
            .map_err(|_| MemoryError::InvalidInput)?;
            let comma = usize::from(!selected.is_empty());
            let candidate_units = units + comma + serialized.encode_utf16().count();
            let candidate_bytes = bytes + comma + serialized.len();
            if candidate_units > budget.utf16_units || candidate_bytes > budget.bytes {
                omitted.push(key.clone());
                continue;
            }
            if comma != 0 {
                payload.push(',');
            }
            payload.push_str(&serialized);
            units = candidate_units;
            bytes = candidate_bytes;
            selected.push(key.clone());
        }
        payload.push(']');
        Ok(MemorySelection {
            identity: self.identity.clone(),
            revision: self.audit.len(),
            access: access.clone(),
            selected,
            omitted,
            payload,
        })
    }
    /// Invoke immediately before assembling/rendering the final provider payload;
    /// any library edit or changed actor grant invalidates previous selections.
    /// This does not cancel already-sent data or replace provider authorization.
    pub fn validate_live(
        &self,
        selection: &MemorySelection,
        current_access: &MemoryAccess,
    ) -> Result<()> {
        if !Arc::ptr_eq(&self.identity, &selection.identity)
            || self.audit.len() != selection.revision
            || selection.access != *current_access
        {
            return Err(MemoryError::StaleSelection);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope(goal: Option<&str>) -> Scope {
        Scope {
            project_id: "p1".into(),
            goal_id: goal.map(str::to_owned),
        }
    }
    fn key(id: &str, version: u32) -> EntryKey {
        EntryKey {
            id: id.into(),
            version,
        }
    }
    fn origin(id: &str) -> OriginKey {
        OriginKey {
            id: id.into(),
            version: "v1".into(),
        }
    }
    fn register(
        lib: &mut MemoryLibrary,
        id: &str,
        goal: Option<&str>,
        sensitivity: Sensitivity,
        parents: &[&str],
    ) {
        lib.register_origin(
            "owner",
            OriginInput {
                key: origin(id),
                scope: scope(goal),
                sensitivity,
                derived_from: parents.iter().map(|s| origin(s)).collect(),
            },
        )
        .unwrap();
    }
    fn proposal(
        id: &str,
        version: u32,
        goal: Option<&str>,
        origins: &[&str],
        body: &str,
    ) -> Proposal {
        Proposal {
            key: key(id, version),
            scope: scope(goal),
            kind: EntryKind::SkillCard,
            title: "版本审查".into(),
            text: body.into(),
            sensitivity: Sensitivity::Public,
            provenance: origins.iter().map(|s| origin(s)).collect(),
        }
    }
    fn access(goal: Option<&str>, origins: &[&str]) -> MemoryAccess {
        MemoryAccess {
            scope: scope(goal),
            actor_id: "worker".into(),
            max_sensitivity: Sensitivity::Restricted,
            allowed_origins: origins.iter().map(|s| origin(s)).collect(),
        }
    }
    fn enable(lib: &mut MemoryLibrary, proposal: Proposal) {
        let k = proposal.key.clone();
        lib.propose("owner", proposal).unwrap();
        lib.review("owner", &k, true).unwrap();
        lib.enable("owner", &k).unwrap();
    }
    #[test]
    fn explicit_lifecycle_and_immutable_versions() {
        let mut lib = MemoryLibrary::new("p1").unwrap();
        register(&mut lib, "user", None, Sensitivity::ProjectPrivate, &[]);
        let v1 = key("card", 1);
        let a = access(Some("g1"), &["user"]);
        lib.propose("owner", proposal("card", 1, None, &["user"], "原版"))
            .unwrap();
        assert!(matches!(
            lib.select(std::slice::from_ref(&v1), &a, SelectionBudget::default()),
            Err(MemoryError::InvalidTransition)
        ));
        assert_eq!(
            lib.enable("owner", &v1),
            Err(MemoryError::InvalidTransition)
        );
        lib.review("owner", &v1, true).unwrap();
        assert!(
            lib.select(std::slice::from_ref(&v1), &a, SelectionBudget::default())
                .is_err()
        );
        lib.enable("owner", &v1).unwrap();
        let selected = lib
            .select(std::slice::from_ref(&v1), &a, SelectionBudget::default())
            .unwrap();
        assert!(selected.payload().contains("原版"));
        assert_eq!(lib.validate_live(&selected, &a), Ok(()));
        let v2 = key("card", 2);
        enable(&mut lib, proposal("card", 2, None, &["user"], "新版"));
        assert_eq!(lib.get(&v1).unwrap().0.text(), "原版");
        assert_eq!(lib.get(&v1).unwrap().1, EntryStatus::Disabled);
        assert!(
            lib.select(std::slice::from_ref(&v1), &a, SelectionBudget::default())
                .is_err()
        );
        assert_eq!(
            lib.validate_live(&selected, &a),
            Err(MemoryError::StaleSelection)
        );
        lib.revoke("owner", &v2).unwrap();
        assert_eq!(
            lib.enable("owner", &v2),
            Err(MemoryError::InvalidTransition)
        );
        assert_eq!(lib.get(&v2).unwrap().0.text(), "新版");
        assert_eq!(lib.audit().last().unwrap().action, AuditAction::Revoked);
        lib.revoke_card("owner", "card").unwrap();
        assert_eq!(
            lib.enable("owner", &v1),
            Err(MemoryError::InvalidTransition)
        );
        assert_eq!(
            lib.propose("owner", proposal("card", 3, None, &["user"], "复活")),
            Err(MemoryError::InvalidTransition)
        );
        assert!(
            lib.audit()
                .windows(2)
                .all(|p| p[1].sequence == p[0].sequence + 1)
        );
    }
    #[test]
    fn scope_and_transitive_origin_guards() {
        let mut lib = MemoryLibrary::new("p1").unwrap();
        register(
            &mut lib,
            "secretish",
            Some("g1"),
            Sensitivity::Restricted,
            &[],
        );
        register(
            &mut lib,
            "derived",
            Some("g1"),
            Sensitivity::Public,
            &["secretish"],
        );
        assert_eq!(
            lib.propose(
                "owner",
                proposal("global", 1, None, &["derived"], "不能提升范围")
            ),
            Err(MemoryError::WrongScope)
        );
        enable(
            &mut lib,
            proposal("card", 1, Some("g1"), &["derived"], "看似无害"),
        );
        let k = key("card", 1);
        assert_eq!(
            lib.get(&k).unwrap().0.sensitivity(),
            Sensitivity::Restricted
        );
        assert!(matches!(
            lib.select(
                std::slice::from_ref(&k),
                &access(Some("g1"), &["derived"]),
                SelectionBudget::default()
            ),
            Err(MemoryError::SourceDenied)
        ));
        assert!(matches!(
            lib.select(
                std::slice::from_ref(&k),
                &access(Some("g2"), &["derived", "secretish"]),
                SelectionBudget::default()
            ),
            Err(MemoryError::WrongScope)
        ));
        let a = access(Some("g1"), &["derived", "secretish"]);
        let selected = lib
            .select(std::slice::from_ref(&k), &a, SelectionBudget::default())
            .unwrap();
        lib.revoke_origin("owner", &origin("secretish")).unwrap();
        assert!(matches!(
            lib.select(&[k], &a, SelectionBudget::default()),
            Err(MemoryError::SourceDenied)
        ));
        assert_eq!(
            lib.validate_live(&selected, &a),
            Err(MemoryError::StaleSelection)
        );
    }
    #[test]
    fn new_version_cannot_remove_ancestor_or_downgrade() {
        let mut lib = MemoryLibrary::new("p1").unwrap();
        register(&mut lib, "restricted", None, Sensitivity::Restricted, &[]);
        register(&mut lib, "public", None, Sensitivity::Public, &[]);
        enable(&mut lib, proposal("card", 1, None, &["restricted"], "受限"));
        enable(&mut lib, proposal("card", 2, None, &["public"], "改写"));
        let k = key("card", 2);
        assert!(
            lib.get(&k)
                .unwrap()
                .0
                .provenance()
                .contains(&origin("restricted"))
        );
        assert_eq!(
            lib.get(&k).unwrap().0.sensitivity(),
            Sensitivity::Restricted
        );
        assert!(matches!(
            lib.select(&[k], &access(None, &["public"]), SelectionBudget::default()),
            Err(MemoryError::SourceDenied)
        ));
    }
    #[test]
    fn budgets_include_unicode_and_json_escaping_no_truncation() {
        let mut lib = MemoryLibrary::new("p1").unwrap();
        register(&mut lib, "input", None, Sensitivity::Public, &[]);
        enable(
            &mut lib,
            proposal("long", 1, None, &["input"], &"😀\"\\\n".repeat(50)),
        );
        enable(&mut lib, proposal("short", 1, None, &["input"], "简短"));
        let a = access(None, &["input"]);
        let sel = lib
            .select(
                &[key("long", 1), key("short", 1)],
                &a,
                SelectionBudget {
                    utf16_units: 160,
                    bytes: 200,
                },
            )
            .unwrap();
        assert_eq!(sel.selected(), &[key("short", 1)]);
        assert_eq!(sel.omitted(), &[key("long", 1)]);
        assert!(sel.payload().len() <= 200 && sel.payload().encode_utf16().count() <= 160);
        let parsed: serde_json::Value = serde_json::from_str(sel.payload()).unwrap();
        assert_eq!(parsed[0]["text"], "简短");
        let mut narrower = a;
        narrower.allowed_origins.clear();
        assert_eq!(
            lib.validate_live(&sel, &narrower),
            Err(MemoryError::StaleSelection)
        );
    }
    #[test]
    fn malformed_secret_and_rejected_requests_are_side_effect_free() {
        let mut lib = MemoryLibrary::new("p1").unwrap();
        let mut invalid = proposal("card", 1, None, &["absent"], "正文");
        invalid.sensitivity = Sensitivity::Secret;
        assert_eq!(
            lib.propose("owner", invalid),
            Err(MemoryError::SourceDenied)
        );
        assert_eq!(
            lib.propose("owner", proposal("card", 1, None, &["absent"], "正文")),
            Err(MemoryError::MissingOrigin)
        );
        assert!(lib.audit().is_empty());
        register(&mut lib, "input", None, Sensitivity::Public, &[]);
        assert_eq!(
            lib.propose("owner", proposal("card", 3, None, &["input"], "跳版")),
            Err(MemoryError::WrongVersion)
        );
        assert_eq!(
            lib.propose("owner", proposal("../bad", 1, None, &["input"], "非法")),
            Err(MemoryError::InvalidInput)
        );
        lib.propose("owner", proposal("card", 1, None, &["input"], "待审核"))
            .unwrap();
        lib.review("owner", &key("card", 1), false).unwrap();
        assert_eq!(
            lib.enable("owner", &key("card", 1)),
            Err(MemoryError::InvalidTransition)
        );
        assert_eq!(lib.audit().last().unwrap().action, AuditAction::Rejected);
    }
    #[test]
    fn growth_watermark_never_prevents_revoke_reject_disable_or_retire() {
        let mut lib = MemoryLibrary::new("p1").unwrap();
        register(&mut lib, "source", None, Sensitivity::ProjectPrivate, &[]);
        for (id, v) in [("target", 1), ("target", 2), ("churn", 1)] {
            enable(&mut lib, proposal(id, v, None, &["source"], "synthetic"));
        }
        lib.propose(
            "owner",
            proposal("pending", 1, None, &["source"], "synthetic"),
        )
        .unwrap();
        let churn = key("churn", 1);
        for _ in 0..MAX_AUDIT {
            lib.disable("owner", &churn).unwrap();
            match lib.enable("owner", &churn) {
                Ok(()) => continue,
                Err(MemoryError::Limit) => break,
                Err(other) => panic!("unexpected transition: {other}"),
            }
        }
        assert!(lib.audit().len() > MAX_AUDIT - 24);
        let target = key("target", 2);
        let grant = access(None, &["source"]);
        let selection = lib
            .select(
                std::slice::from_ref(&target),
                &grant,
                SelectionBudget::default(),
            )
            .unwrap();
        lib.revoke_origin("owner", &origin("source")).unwrap();
        assert_eq!(
            lib.validate_live(&selection, &grant),
            Err(MemoryError::StaleSelection)
        );
        assert!(matches!(
            lib.select(
                std::slice::from_ref(&target),
                &grant,
                SelectionBudget::default()
            ),
            Err(MemoryError::SourceDenied)
        ));
        lib.review("owner", &key("pending", 1), false).unwrap();
        lib.disable("owner", &target).unwrap();
        let count = lib.audit().len();
        // Both versions each get their own immutable revocation record.
        lib.revoke_card("owner", "target").unwrap();
        assert_eq!(lib.audit().len(), count + 2);
        lib.revoke("owner", &churn).unwrap();
        lib.revoke_card("owner", "churn").unwrap(); // record terminal card after exact revoke
        lib.revoke_card("owner", "pending").unwrap();
        assert!(lib.audit().len() <= MAX_AUDIT);
        assert!(
            lib.audit()
                .iter()
                .enumerate()
                .all(|(i, ev)| ev.sequence == i as u64 + 1)
        );
    }
}
