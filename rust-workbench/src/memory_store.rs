//! Explicitly reviewed, project-scoped memory and instructional skill journal.
//!
//! The caller supplies a dedicated local Store. This module never opens a
//! default database, discovers sources, reads secrets, calls models, or
//! confers capabilities. A trusted host must authenticate actors and verify
//! origin metadata and review evidence BEFORE submitting a record. This
//! journal contains plaintext approved *and pending/retired* record contents;
//! it is not a credential store or secure erasure API. Terminal revocations
//! suppress future selection and survive replay, but retain an audit history.
//!
//! Only explicit actions are serialized, never MemoryLibrary's internal
//! status or a model selection. Every load and mutation replays the entire
//! bounded journal through MemoryLibrary validation. A new usable library
//! replaces the old one only after Store's revision CAS commits. Failed
//! writes fence the instance. Selections check the current stored journal
//! before selection and validation; a real dispatch host must still hold
//! exclusive dispatch/write ownership across that final validation and send.
//! Semantic replay rejects malformed or inconsistent state, not authenticates
//! plausible forged review records: the host must protect the database.

use crate::{
    memory::{
        AuditEvent, Entry, EntryKey, EntryKind, EntryStatus, MemoryAccess, MemoryError,
        MemoryLibrary, MemorySelection, OriginInput, OriginKey, Proposal, Scope, SelectionBudget,
    },
    policy::Sensitivity,
    store::{Revision, Store, StoreError},
};
use serde::{Deserialize, Serialize};
use std::{error::Error, fmt};

/// Keep room for terminal revoke/reject/disable even after ordinary growth is
/// exhausted. Each origin/entry/version/enable requires a growth record;
/// protective records are bounded by those originals plus explicit retirement.
/// No old revocation is ever evicted, compacted, or reconstructed heuristically.
pub const MAX_GROWTH_RECORDS: usize = 768;
pub const MAX_JOURNAL_RECORDS: usize = 3_072;
pub const MAX_GROWTH_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_JOURNAL_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_DIRECT_REFERENCES: usize = 128;
const MAX_RECORD_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemoryScope {
    pub project_id: String,
    // Explicit null means project-wide. Omission is malformed, never widening.
    #[serde(deserialize_with = "required_nullable_goal")]
    pub goal_id: Option<String>,
}

fn required_nullable_goal<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    Option::<String>::deserialize(deserializer)
}

impl From<&MemoryScope> for Scope {
    fn from(scope: &MemoryScope) -> Self {
        Self {
            project_id: scope.project_id.clone(),
            goal_id: scope.goal_id.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OriginRef {
    pub id: String,
    pub version: String,
}

impl From<&OriginRef> for OriginKey {
    fn from(key: &OriginRef) -> Self {
        Self {
            id: key.id.clone(),
            version: key.version.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryRef {
    pub id: String,
    pub version: u32,
}

impl From<&EntryRef> for EntryKey {
    fn from(key: &EntryRef) -> Self {
        Self {
            id: key.id.clone(),
            version: key.version,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    Public,
    ProjectPrivate,
    Restricted,
    /// Represent explicitly so input and replay reject rather than downgrade.
    Secret,
}

impl From<Classification> for Sensitivity {
    fn from(value: Classification) -> Self {
        match value {
            Classification::Public => Self::Public,
            Classification::ProjectPrivate => Self::ProjectPrivate,
            Classification::Restricted => Self::Restricted,
            Classification::Secret => Self::Secret,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardKind {
    Memory,
    SkillCard,
}

impl From<CardKind> for EntryKind {
    fn from(value: CardKind) -> Self {
        match value {
            CardKind::Memory => Self::Memory,
            CardKind::SkillCard => Self::SkillCard,
        }
    }
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Action {
    RegisterOrigin {
        key: OriginRef,
        scope: MemoryScope,
        sensitivity: Classification,
        derived_from: Vec<OriginRef>,
    },
    Propose {
        key: EntryRef,
        scope: MemoryScope,
        card_kind: CardKind,
        title: String,
        text: String,
        sensitivity: Classification,
        provenance: Vec<OriginRef>,
    },
    Review {
        key: EntryRef,
        approved: bool,
    },
    Enable {
        key: EntryRef,
    },
    Disable {
        key: EntryRef,
    },
    RevokeVersion {
        key: EntryRef,
    },
    RevokeCard {
        id: String,
    },
    RevokeOrigin {
        key: OriginRef,
    },
}

impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self {
            Self::RegisterOrigin { .. } => "RegisterOrigin",
            Self::Propose { .. } => "Propose",
            Self::Review { .. } => "Review",
            Self::Enable { .. } => "Enable",
            Self::Disable { .. } => "Disable",
            Self::RevokeVersion { .. } => "RevokeVersion",
            Self::RevokeCard { .. } => "RevokeCard",
            Self::RevokeOrigin { .. } => "RevokeOrigin",
        };
        f.debug_struct(kind).finish_non_exhaustive()
    }
}

impl Action {
    fn protective(&self) -> bool {
        matches!(
            self,
            Self::Review {
                approved: false,
                ..
            } | Self::Disable { .. }
                | Self::RevokeVersion { .. }
                | Self::RevokeCard { .. }
                | Self::RevokeOrigin { .. }
        )
    }

    fn execute(&self, library: &mut MemoryLibrary, actor: &str) -> Result<()> {
        match self {
            Self::RegisterOrigin {
                key,
                scope,
                sensitivity,
                derived_from,
            } => {
                if derived_from.len() > MAX_DIRECT_REFERENCES {
                    return Err(JournalError::Limit);
                }
                if *sensitivity == Classification::Secret {
                    return Err(JournalError::Memory(MemoryError::SourceDenied));
                }
                library.register_origin(
                    actor,
                    OriginInput {
                        key: key.into(),
                        scope: scope.into(),
                        sensitivity: (*sensitivity).into(),
                        derived_from: derived_from.iter().map(OriginKey::from).collect(),
                    },
                )?;
            }
            Self::Propose {
                key,
                scope,
                card_kind,
                title,
                text,
                sensitivity,
                provenance,
            } => {
                if provenance.len() > MAX_DIRECT_REFERENCES {
                    return Err(JournalError::Limit);
                }
                if *sensitivity == Classification::Secret {
                    return Err(JournalError::Memory(MemoryError::SourceDenied));
                }
                library.propose(
                    actor,
                    Proposal {
                        key: key.into(),
                        scope: scope.into(),
                        kind: (*card_kind).into(),
                        title: title.clone(),
                        text: text.clone(),
                        sensitivity: (*sensitivity).into(),
                        provenance: provenance.iter().map(OriginKey::from).collect(),
                    },
                )?;
            }
            Self::Review { key, approved } => library.review(actor, &key.into(), *approved)?,
            Self::Enable { key } => library.enable(actor, &key.into())?,
            Self::Disable { key } => library.disable(actor, &key.into())?,
            Self::RevokeVersion { key } => library.revoke(actor, &key.into())?,
            Self::RevokeCard { id } => library.revoke_card(actor, id)?,
            Self::RevokeOrigin { key } => library.revoke_origin(actor, &key.into())?,
        }
        Ok(())
    }
}

/// Immutable versioned action. Host verifies the actor before accepting it.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionRequest {
    pub project_id: String,
    pub expected_revision: u64,
    pub actor_id: String,
    pub action: Action,
}

impl fmt::Debug for ActionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActionRequest")
            .field("expected_revision", &self.expected_revision)
            .field("action", &self.action)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Record {
    sequence: u64,
    actor_id: String,
    action: Action,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Format {
    MemoryJournalV1,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Journal {
    format: Format,
    project_id: String,
    records: Vec<Record>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Receipt {
    pub revision: u64,
    /// Inclusive one-based sequence range of metadata-only MemoryLibrary audit.
    pub audit_first: u64,
    pub audit_last: u64,
}

#[derive(Debug)]
pub enum JournalError {
    Store(StoreError),
    Memory(MemoryError),
    AlreadyExists,
    NotFound,
    WrongProject,
    WrongRevision { expected: u64, actual: u64 },
    InvalidJournal,
    Limit,
    Fenced,
}

impl From<StoreError> for JournalError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<MemoryError> for JournalError {
    fn from(error: MemoryError) -> Self {
        Self::Memory(error)
    }
}

impl fmt::Display for JournalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // Do not interpolate material, actor IDs, paths or journal content.
            Self::Store(StoreError::StaleSnapshot) => {
                f.write_str("资料库已被另一实例更新，请重新打开。")
            }
            Self::Store(_) => f.write_str("资料库本地存储读写失败。"),
            Self::Memory(error) => error.fmt(f),
            Self::AlreadyExists => f.write_str("此存储已经有资料库，不能覆盖。"),
            Self::NotFound => f.write_str("此存储没有资料库。"),
            Self::WrongProject => f.write_str("资料库或指令不属于当前项目。"),
            Self::WrongRevision { expected, actual } => {
                write!(f, "资料库版本已改变（预期 {expected}，当前 {actual}）。")
            }
            Self::InvalidJournal => f.write_str("资料库审计记录不完整或不可重放。"),
            Self::Limit => f.write_str("资料库达到有界记录或内容大小限制。"),
            Self::Fenced => f.write_str("此资料库实例已失效，请重新打开。"),
        }
    }
}

impl Error for JournalError {}
type Result<T> = std::result::Result<T, JournalError>;

fn encoded_len<T: Serialize>(value: &T) -> Result<usize> {
    // A record is bounded through MemoryLibrary validation first. This also
    // counts JSON escaping/metadata rather than just body byte length.
    serde_json::to_vec(value)
        .map(|bytes| bytes.len())
        .map_err(|_| JournalError::InvalidJournal)
}

impl Journal {
    fn empty(project_id: &str) -> Self {
        Self {
            format: Format::MemoryJournalV1,
            project_id: project_id.into(),
            records: Vec::new(),
        }
    }

    /// Do not trust cached status, derived sensitivity, lineage or approval
    /// fields in a serialized snapshot. Rebuild all via the public API.
    fn replay(&self) -> Result<MemoryLibrary> {
        if self.records.len() > MAX_JOURNAL_RECORDS {
            return Err(JournalError::Limit);
        }
        let mut library = MemoryLibrary::new(&self.project_id)?;
        let mut bytes = encoded_len(&Self::empty(&self.project_id))?;
        let mut growth = 0usize;
        for (i, record) in self.records.iter().enumerate() {
            if record.sequence != i as u64 + 1 {
                return Err(JournalError::InvalidJournal);
            }
            record.action.execute(&mut library, &record.actor_id)?;
            let size = encoded_len(record)?;
            if size > MAX_RECORD_BYTES {
                return Err(JournalError::Limit);
            }
            bytes = bytes
                .checked_add(size + usize::from(i > 0))
                .ok_or(JournalError::Limit)?;
            if bytes > MAX_JOURNAL_BYTES {
                return Err(JournalError::Limit);
            }
            if !record.action.protective() {
                growth += 1;
                if growth > MAX_GROWTH_RECORDS || bytes > MAX_GROWTH_BYTES {
                    return Err(JournalError::Limit);
                }
            }
        }
        Ok(library)
    }
}

/// The only mutable authority is the journal persisted in the dedicated Store.
/// No MemoryLibrary reference is exported (which would bypass freshness checks).
pub struct MemoryStore {
    store: Store,
    storage_revision: Revision,
    journal: Journal,
    library: MemoryLibrary,
    fenced: bool,
}

impl MemoryStore {
    /// Create in an empty Store; never adopt or overwrite a differently typed
    /// Workspace, execution snapshot, unknown version, or legacy database.
    pub fn create(mut store: Store, project_id: &str) -> Result<Self> {
        let journal = Journal::empty(project_id);
        let library = journal.replay()?;
        let loaded = store.load_versioned::<Journal>()?;
        if loaded.value.is_some() {
            return Err(JournalError::AlreadyExists);
        }
        let storage_revision = store.save_at(loaded.revision, &journal)?;
        Ok(Self {
            store,
            storage_revision,
            journal,
            library,
            fenced: false,
        })
    }

    /// Replay an existing journal after checking its explicit project scope.
    pub fn open(store: Store, expected_project: &str) -> Result<Self> {
        // Validate expected project ID even if no journal exists.
        MemoryLibrary::new(expected_project)?;
        let loaded = store.load_versioned::<Journal>()?;
        let storage_revision = loaded.revision;
        let journal = loaded.value.ok_or(JournalError::NotFound)?;
        if journal.project_id != expected_project {
            return Err(JournalError::WrongProject);
        }
        let library = journal.replay()?;
        Ok(Self {
            store,
            storage_revision,
            journal,
            library,
            fenced: false,
        })
    }

    pub fn is_fenced(&self) -> bool {
        self.fenced
    }
    /// This number is the last locally committed record, not a fresh DB read.
    pub fn revision(&self) -> u64 {
        self.journal.records.len() as u64
    }
    pub fn project_id(&self) -> &str {
        &self.journal.project_id
    }

    fn check_unfenced(&self) -> Result<()> {
        if self.fenced {
            Err(JournalError::Fenced)
        } else {
            Ok(())
        }
    }

    /// Stage a new explicit action by replaying it alongside committed history;
    /// only make the new library usable after a successful durable CAS. A
    /// rejected action does not consume a revision or mutate the old library.
    ///
    /// The host supplies the current expected journal revision and separately
    /// authenticates actor/action and the exact version being reviewed.
    pub fn apply(&mut self, request: ActionRequest) -> Result<Receipt> {
        self.check_unfenced()?;
        if request.project_id != self.journal.project_id {
            return Err(JournalError::WrongProject);
        }
        if request.expected_revision != self.revision() {
            return Err(JournalError::WrongRevision {
                expected: request.expected_revision,
                actual: self.revision(),
            });
        }
        if self.journal.records.len() >= MAX_JOURNAL_RECORDS {
            return Err(JournalError::Limit);
        }
        let mut candidate = self.journal.clone();
        let revision = self.revision() + 1;
        candidate.records.push(Record {
            sequence: revision,
            actor_id: request.actor_id,
            action: request.action,
        });
        let library = candidate.replay()?;
        let receipt = Receipt {
            revision,
            audit_first: self.library.audit().len() as u64 + 1,
            audit_last: library.audit().len() as u64,
        };
        self.storage_revision = match self.store.save_at(self.storage_revision, &candidate) {
            Ok(revision) => revision,
            Err(error) => {
                self.fenced = true;
                return Err(error.into());
            }
        };
        self.journal = candidate;
        self.library = library;
        Ok(receipt)
    }

    /// Verify the physical revision paired with this logical journal. A read
    /// never advances our write token. Also keep the content check so a
    /// malformed or replaced journal cannot silently revive stale selections.
    fn ensure_fresh(&mut self) -> Result<()> {
        self.check_unfenced()?;
        match self.store.load_versioned::<Journal>() {
            Ok(current)
                if current.revision == self.storage_revision
                    && current.value.as_ref() == Some(&self.journal) =>
            {
                Ok(())
            }
            Ok(_) => {
                self.fenced = true;
                Err(StoreError::StaleSnapshot.into())
            }
            Err(error) => {
                self.fenced = true;
                Err(error.into())
            }
        }
    }

    /// Trusted owner review interface only. Pending/rejected/retired content
    /// must never be supplied to a model by this route.
    pub fn inspect_entry(&mut self, key: &EntryKey) -> Result<Option<(&Entry, EntryStatus)>> {
        self.ensure_fresh()?;
        Ok(self.library.get(key))
    }

    /// Metadata-only owner audit, not a retrieval mechanism.
    pub fn audit(&mut self) -> Result<&[AuditEvent]> {
        self.ensure_fresh()?;
        Ok(self.library.audit())
    }

    /// Only enabled, current, explicitly requested cards with exact allowed
    /// provenance and scope are selected. Pending/approved-but-disabled,
    /// restricted or revoked records are rejected by MemoryLibrary rules.
    pub fn select(
        &mut self,
        requested: &[EntryKey],
        access: &MemoryAccess,
        budget: SelectionBudget,
    ) -> Result<MemorySelection> {
        self.ensure_fresh()?;
        Ok(self.library.select(requested, access, budget)?)
    }

    /// Validate again immediately before a future host uses the selection;
    /// a changed library, actor grant or persisted journal invalidates it.
    pub fn validate_live(
        &mut self,
        selection: &MemorySelection,
        access: &MemoryAccess,
    ) -> Result<()> {
        self.ensure_fresh()?;
        Ok(self.library.validate_live(selection, access)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    struct TempDb(PathBuf);
    impl TempDb {
        fn new() -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "aw-memory-test-{}-{stamp}-{id}",
                std::process::id()
            ));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> PathBuf {
            self.0.join("synthetic-memory.sqlite")
        }
        fn open(&self) -> Store {
            Store::open(self.path()).unwrap()
        }
    }
    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const PROJECT: &str = "synthetic-project";
    fn scope(goal: Option<&str>) -> MemoryScope {
        MemoryScope {
            project_id: PROJECT.into(),
            goal_id: goal.map(str::to_owned),
        }
    }
    fn origin(id: &str) -> OriginRef {
        OriginRef {
            id: id.into(),
            version: "v1".into(),
        }
    }
    fn key(id: &str, version: u32) -> EntryRef {
        EntryRef {
            id: id.into(),
            version,
        }
    }
    fn access(goal: Option<&str>, refs: &[&str]) -> MemoryAccess {
        MemoryAccess {
            scope: Scope::from(&scope(goal)),
            actor_id: "synthetic-reader".into(),
            max_sensitivity: Sensitivity::Restricted,
            allowed_origins: refs.iter().map(|id| OriginKey::from(&origin(id))).collect(),
        }
    }
    fn register(
        id: &str,
        goal: Option<&str>,
        sensitivity: Classification,
        parents: &[&str],
    ) -> Action {
        Action::RegisterOrigin {
            key: origin(id),
            scope: scope(goal),
            sensitivity,
            derived_from: parents.iter().map(|id| origin(id)).collect(),
        }
    }
    fn propose(
        id: &str,
        version: u32,
        goal: Option<&str>,
        refs: &[&str],
        kind: CardKind,
        text: &str,
    ) -> Action {
        Action::Propose {
            key: key(id, version),
            scope: scope(goal),
            card_kind: kind,
            title: "Synthetic title".into(),
            text: text.into(),
            sensitivity: Classification::Public,
            provenance: refs.iter().map(|id| origin(id)).collect(),
        }
    }
    fn req(revision: u64, action: Action) -> ActionRequest {
        ActionRequest {
            project_id: PROJECT.into(),
            expected_revision: revision,
            actor_id: "synthetic-owner".into(),
            action,
        }
    }
    fn apply(store: &mut MemoryStore, action: Action) -> Receipt {
        store.apply(req(store.revision(), action)).unwrap()
    }
    fn status(store: &mut MemoryStore, k: &EntryRef) -> EntryStatus {
        store.inspect_entry(&k.into()).unwrap().unwrap().1
    }
    fn select(store: &mut MemoryStore, k: &EntryRef, a: &MemoryAccess) -> Result<MemorySelection> {
        store.select(&[k.into()], a, SelectionBudget::default())
    }
    fn approve_enable(store: &mut MemoryStore, k: &EntryRef) {
        apply(
            store,
            Action::Review {
                key: k.clone(),
                approved: true,
            },
        );
        apply(store, Action::Enable { key: k.clone() });
    }
    fn disk(db: &TempDb) -> Journal {
        db.open().load::<Journal>().unwrap().unwrap()
    }

    #[test]
    fn pending_review_enable_and_commit_before_usability() {
        let db = TempDb::new();
        let mut store = MemoryStore::create(db.open(), PROJECT).unwrap();
        assert_eq!(disk(&db).records.len(), 0);
        apply(
            &mut store,
            register("source", None, Classification::ProjectPrivate, &[]),
        );
        let k = key("card", 1);
        let receipt = apply(
            &mut store,
            propose(
                "card",
                1,
                None,
                &["source"],
                CardKind::SkillCard,
                "Synthetic plain guidance",
            ),
        );
        assert_eq!(receipt.revision, 2);
        assert_eq!((receipt.audit_first, receipt.audit_last), (2, 2));
        let a = access(Some("goal-a"), &["source"]);
        assert_eq!(status(&mut store, &k), EntryStatus::Pending);
        assert!(matches!(
            select(&mut store, &k, &a),
            Err(JournalError::Memory(MemoryError::InvalidTransition))
        ));
        assert!(matches!(
            store.apply(req(2, Action::Enable { key: k.clone() })),
            Err(JournalError::Memory(MemoryError::InvalidTransition))
        ));
        assert_eq!(store.revision(), 2);
        assert_eq!(disk(&db).records.len(), 2);
        apply(
            &mut store,
            Action::Review {
                key: k.clone(),
                approved: true,
            },
        );
        assert_eq!(status(&mut store, &k), EntryStatus::Approved);
        assert!(select(&mut store, &k, &a).is_err());
        apply(&mut store, Action::Enable { key: k.clone() });
        let committed = disk(&db).replay().unwrap();
        assert_eq!(committed.get(&(&k).into()).unwrap().1, EntryStatus::Enabled);
        let selection = select(&mut store, &k, &a).unwrap();
        assert!(selection.payload().contains("Synthetic plain guidance"));
        assert!(selection.payload().contains("skill_card"));
        assert!(selection.payload().contains("project_private"));
        store.validate_live(&selection, &a).unwrap();
    }

    #[test]
    fn goal_scope_transitive_provenance_and_secret_sensitivity_fail_closed() {
        let mut store = MemoryStore::create(Store::memory().unwrap(), PROJECT).unwrap();
        apply(
            &mut store,
            register("root", None, Classification::ProjectPrivate, &[]),
        );
        apply(
            &mut store,
            register(
                "derived",
                Some("goal-a"),
                Classification::Restricted,
                &["root"],
            ),
        );
        let k = key("goal-card", 1);
        apply(
            &mut store,
            propose(
                "goal-card",
                1,
                Some("goal-a"),
                &["derived"],
                CardKind::Memory,
                "Synthetic goal memory",
            ),
        );
        approve_enable(&mut store, &k);
        assert!(
            select(
                &mut store,
                &k,
                &access(Some("goal-b"), &["root", "derived"])
            )
            .is_err()
        );
        assert!(select(&mut store, &k, &access(None, &["root", "derived"])).is_err());
        assert!(matches!(
            select(&mut store, &k, &access(Some("goal-a"), &["derived"])),
            Err(JournalError::Memory(MemoryError::SourceDenied))
        ));
        let mut restricted = access(Some("goal-a"), &["root", "derived"]);
        restricted.max_sensitivity = Sensitivity::ProjectPrivate;
        assert!(select(&mut store, &k, &restricted).is_err());
        assert!(
            select(
                &mut store,
                &k,
                &access(Some("goal-a"), &["root", "derived"])
            )
            .unwrap()
            .payload()
            .contains("restricted")
        );
        let revision = store.revision();
        assert!(matches!(
            store.apply(req(
                revision,
                register("secret", None, Classification::Secret, &[])
            )),
            Err(JournalError::Memory(MemoryError::SourceDenied))
        ));
        let mut action = propose(
            "secret",
            1,
            None,
            &["root"],
            CardKind::Memory,
            "Synthetic forbidden",
        );
        if let Action::Propose { sensitivity, .. } = &mut action {
            *sensitivity = Classification::Secret;
        }
        assert!(matches!(
            store.apply(req(revision, action)),
            Err(JournalError::Memory(MemoryError::SourceDenied))
        ));
        assert!(matches!(
            store.apply(req(
                revision,
                propose(
                    "launder",
                    1,
                    None,
                    &["derived"],
                    CardKind::Memory,
                    "No promotion"
                )
            )),
            Err(JournalError::Memory(MemoryError::WrongScope))
        ));
        assert_eq!(store.revision(), revision);
    }

    #[test]
    fn exact_version_and_revision_conflicts_and_rollback_preserve_history() {
        let mut store = MemoryStore::create(Store::memory().unwrap(), PROJECT).unwrap();
        apply(
            &mut store,
            register("source", None, Classification::Public, &[]),
        );
        let v1 = key("card", 1);
        let v2 = key("card", 2);
        apply(
            &mut store,
            propose(
                "card",
                1,
                None,
                &["source"],
                CardKind::Memory,
                "Version one",
            ),
        );
        approve_enable(&mut store, &v1);
        let a = access(None, &["source"]);
        let old = select(&mut store, &v1, &a).unwrap();
        let revision = store.revision();
        assert!(matches!(
            store.apply(req(revision - 1, Action::Disable { key: v1.clone() })),
            Err(JournalError::WrongRevision { .. })
        ));
        assert!(matches!(
            store.apply(req(
                revision,
                propose(
                    "card",
                    3,
                    None,
                    &["source"],
                    CardKind::Memory,
                    "Version three"
                )
            )),
            Err(JournalError::Memory(MemoryError::WrongVersion))
        ));
        assert_eq!(store.revision(), revision);
        apply(
            &mut store,
            propose(
                "card",
                2,
                None,
                &["source"],
                CardKind::Memory,
                "Version two",
            ),
        );
        apply(
            &mut store,
            Action::Review {
                key: v2.clone(),
                approved: true,
            },
        );
        let receipt = apply(&mut store, Action::Enable { key: v2.clone() });
        assert_eq!(receipt.audit_last - receipt.audit_first, 1); // disables prior and enables new
        assert_eq!(status(&mut store, &v1), EntryStatus::Disabled);
        assert_eq!(status(&mut store, &v2), EntryStatus::Enabled);
        assert!(matches!(
            store.validate_live(&old, &a),
            Err(JournalError::Memory(MemoryError::StaleSelection))
        ));
        assert!(select(&mut store, &v1, &a).is_err());
        apply(&mut store, Action::Disable { key: v2.clone() });
        assert_eq!(status(&mut store, &v2), EntryStatus::Disabled);
        apply(&mut store, Action::Enable { key: v1.clone() });
        assert!(
            select(&mut store, &v1, &a)
                .unwrap()
                .payload()
                .contains("Version one")
        );
        assert!(matches!(
            store.apply(req(store.revision(), Action::Enable { key: v1 })),
            Err(JournalError::Memory(MemoryError::InvalidTransition))
        ));
    }

    #[test]
    fn revocations_and_rejections_survive_restart_and_terminal_card_blocks_future_versions() {
        let db = TempDb::new();
        let mut store = MemoryStore::create(db.open(), PROJECT).unwrap();
        apply(
            &mut store,
            register("root", None, Classification::Public, &[]),
        );
        apply(
            &mut store,
            register("derived", None, Classification::Public, &["root"]),
        );
        apply(
            &mut store,
            register("independent", None, Classification::Public, &[]),
        );
        for (id, refs) in [
            ("dependent", vec!["derived"]),
            ("versioned", vec!["independent"]),
            ("retired", vec!["independent"]),
        ] {
            apply(
                &mut store,
                propose(id, 1, None, &refs, CardKind::Memory, "Synthetic item"),
            );
            approve_enable(&mut store, &key(id, 1));
        }
        apply(
            &mut store,
            propose(
                "rejected",
                1,
                None,
                &["independent"],
                CardKind::Memory,
                "Synthetic rejected item",
            ),
        );
        apply(
            &mut store,
            Action::Review {
                key: key("rejected", 1),
                approved: false,
            },
        );
        apply(
            &mut store,
            Action::RevokeOrigin {
                key: origin("root"),
            },
        );
        apply(
            &mut store,
            Action::RevokeVersion {
                key: key("versioned", 1),
            },
        );
        apply(
            &mut store,
            Action::RevokeCard {
                id: "retired".into(),
            },
        );
        let revision = store.revision();
        drop(store);
        let mut reopened = MemoryStore::open(db.open(), PROJECT).unwrap();
        assert_eq!(reopened.revision(), revision);
        assert_eq!(
            status(&mut reopened, &key("versioned", 1)),
            EntryStatus::Revoked
        );
        assert_eq!(
            status(&mut reopened, &key("retired", 1)),
            EntryStatus::Revoked
        );
        assert_eq!(
            status(&mut reopened, &key("rejected", 1)),
            EntryStatus::Rejected
        );
        let a = access(None, &["root", "derived", "independent"]);
        for id in ["dependent", "versioned", "retired", "rejected"] {
            assert!(select(&mut reopened, &key(id, 1), &a).is_err());
        }
        assert!(matches!(
            reopened.apply(req(
                revision,
                propose(
                    "retired",
                    2,
                    None,
                    &["independent"],
                    CardKind::Memory,
                    "Forbidden resurrection"
                )
            )),
            Err(JournalError::Memory(MemoryError::InvalidTransition))
        ));
        assert!(matches!(
            reopened.apply(req(
                revision,
                Action::Enable {
                    key: key("versioned", 1)
                }
            )),
            Err(JournalError::Memory(MemoryError::InvalidTransition))
        ));
        assert!(matches!(
            reopened.apply(req(
                revision,
                Action::Review {
                    key: key("rejected", 1),
                    approved: true
                }
            )),
            Err(JournalError::Memory(MemoryError::InvalidTransition))
        ));
        assert_eq!(disk(&db).records.len(), revision as usize);
    }

    fn enabled_db(db: &TempDb) -> MemoryStore {
        let mut store = MemoryStore::create(db.open(), PROJECT).unwrap();
        apply(
            &mut store,
            register("source", None, Classification::Public, &[]),
        );
        apply(
            &mut store,
            propose(
                "card",
                1,
                None,
                &["source"],
                CardKind::Memory,
                "Synthetic persisted card",
            ),
        );
        approve_enable(&mut store, &key("card", 1));
        store
    }

    #[test]
    fn competing_store_write_conflict_fences_stale_instance_and_discards_candidate() {
        let db = TempDb::new();
        let mut stale = enabled_db(&db);
        let mut current = MemoryStore::open(db.open(), PROJECT).unwrap();
        let old_revision = stale.revision();
        apply(
            &mut current,
            Action::RevokeVersion {
                key: key("card", 1),
            },
        );
        let authoritative = disk(&db);
        assert!(matches!(
            stale.apply(req(
                old_revision,
                Action::Disable {
                    key: key("card", 1)
                }
            )),
            Err(JournalError::Store(StoreError::StaleSnapshot))
        ));
        assert!(stale.is_fenced());
        assert_eq!(stale.revision(), old_revision);
        assert!(matches!(
            select(&mut stale, &key("card", 1), &access(None, &["source"])),
            Err(JournalError::Fenced)
        ));
        assert_eq!(disk(&db), authoritative);
        assert!(select(&mut current, &key("card", 1), &access(None, &["source"])).is_err());
    }

    #[test]
    fn freshness_check_denies_stale_selection_even_before_another_write_attempt() {
        let db = TempDb::new();
        let mut stale = enabled_db(&db);
        let a = access(None, &["source"]);
        let prior = select(&mut stale, &key("card", 1), &a).unwrap();
        let mut writer = MemoryStore::open(db.open(), PROJECT).unwrap();
        apply(
            &mut writer,
            Action::RevokeOrigin {
                key: origin("source"),
            },
        );
        assert!(matches!(
            stale.validate_live(&prior, &a),
            Err(JournalError::Store(StoreError::StaleSnapshot))
        ));
        assert!(stale.is_fenced());
        assert!(matches!(
            select(&mut stale, &key("card", 1), &a),
            Err(JournalError::Fenced)
        ));
        let mut fresh = MemoryStore::open(db.open(), PROJECT).unwrap();
        assert!(matches!(
            select(&mut fresh, &key("card", 1), &a),
            Err(JournalError::Memory(MemoryError::SourceDenied))
        ));
        assert!(fresh.validate_live(&prior, &a).is_err());
    }

    #[test]
    fn actual_sql_save_failure_prevents_pending_card_becoming_usable_and_fences() {
        let db = TempDb::new();
        let mut store = MemoryStore::create(db.open(), PROJECT).unwrap();
        apply(
            &mut store,
            register("source", None, Classification::Public, &[]),
        );
        let k = key("card", 1);
        apply(
            &mut store,
            propose(
                "card",
                1,
                None,
                &["source"],
                CardKind::Memory,
                "Synthetic item",
            ),
        );
        apply(
            &mut store,
            Action::Review {
                key: k.clone(),
                approved: true,
            },
        );
        let before = disk(&db);
        // Only this disposable test database is modified to inject failure.
        let fault = rusqlite::Connection::open_with_flags(
            db.path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .unwrap();
        fault.execute_batch("CREATE TRIGGER memory_injected_failure BEFORE UPDATE ON workbench_snapshot BEGIN SELECT RAISE(ABORT,'synthetic write failure'); END;").unwrap();
        assert!(matches!(
            store.apply(req(3, Action::Enable { key: k.clone() })),
            Err(JournalError::Store(StoreError::Sql(_)))
        ));
        assert!(store.is_fenced());
        assert_eq!(store.revision(), 3);
        assert!(matches!(
            select(&mut store, &k, &access(None, &["source"])),
            Err(JournalError::Fenced)
        ));
        fault
            .execute_batch("DROP TRIGGER memory_injected_failure;")
            .unwrap();
        drop(fault);
        assert_eq!(disk(&db), before);
        let mut fresh = MemoryStore::open(db.open(), PROJECT).unwrap();
        assert_eq!(status(&mut fresh, &k), EntryStatus::Approved);
        assert!(select(&mut fresh, &k, &access(None, &["source"])).is_err());
    }

    fn record(sequence: u64, action: Action) -> Record {
        Record {
            sequence,
            actor_id: "synthetic-owner".into(),
            action,
        }
    }

    #[test]
    fn invalid_tampered_journal_replay_fails_without_library_publication() {
        let origin_action = register("source", None, Classification::Public, &[]);
        let proposal = propose(
            "card",
            1,
            None,
            &["source"],
            CardKind::Memory,
            "Synthetic item",
        );
        let mut secret = origin_action.clone();
        if let Action::RegisterOrigin { sensitivity, .. } = &mut secret {
            *sensitivity = Classification::Secret;
        }
        for records in [
            vec![record(2, origin_action.clone())], // discontinuity
            vec![record(1, secret)],                // secret
            vec![
                record(1, origin_action.clone()),
                record(2, proposal.clone()),
                record(
                    3,
                    Action::Enable {
                        key: key("card", 1),
                    },
                ),
            ], // skipped review
            vec![record(1, proposal.clone())],      // missing origin
            vec![
                record(1, origin_action.clone()),
                record(2, origin_action.clone()),
            ], // duplicate
            vec![
                record(1, origin_action.clone()),
                record(2, proposal.clone()),
                record(
                    3,
                    Action::Review {
                        key: key("card", 1),
                        approved: true,
                    },
                ),
                record(
                    4,
                    Action::RevokeOrigin {
                        key: origin("source"),
                    },
                ),
                record(
                    5,
                    Action::Enable {
                        key: key("card", 1),
                    },
                ),
            ], // revoked origin
        ] {
            let mut db = Store::memory().unwrap();
            db.save(&Journal {
                format: Format::MemoryJournalV1,
                project_id: PROJECT.into(),
                records,
            })
            .unwrap();
            assert!(MemoryStore::open(db, PROJECT).is_err());
        }
        for corrupted in [
            serde_json::json!({"format":"bogus","projectId":PROJECT,"records":[]}),
            serde_json::json!({"format":"memory_journal_v1","projectId":PROJECT,"records":[],"enabled":true}),
            serde_json::json!({"format":"memory_journal_v1","projectId":PROJECT,"records":[{"sequence":1,"actorId":"owner","action":{"kind":"enable","key":{"id":"card","version":1},"approved":true}}]}),
        ] {
            let mut db = Store::memory().unwrap();
            db.save(&corrupted).unwrap();
            assert!(matches!(
                MemoryStore::open(db, PROJECT),
                Err(JournalError::Store(StoreError::Json(_)))
            ));
        }
    }

    #[test]
    fn dedicated_store_and_wrong_project_guards() {
        let db = TempDb::new();
        assert!(matches!(
            MemoryStore::open(db.open(), PROJECT),
            Err(JournalError::NotFound)
        ));
        let mut store = MemoryStore::create(db.open(), PROJECT).unwrap();
        assert!(matches!(
            MemoryStore::create(db.open(), PROJECT),
            Err(JournalError::AlreadyExists)
        ));
        assert!(matches!(
            MemoryStore::open(db.open(), "other-project"),
            Err(JournalError::WrongProject)
        ));
        assert!(matches!(
            store.apply(ActionRequest {
                project_id: "other-project".into(),
                expected_revision: 0,
                actor_id: "owner".into(),
                action: register("source", None, Classification::Public, &[])
            }),
            Err(JournalError::WrongProject)
        ));
        assert_eq!(disk(&db).records.len(), 0);
        let mut other = Store::memory().unwrap();
        other
            .save(&serde_json::json!({"workspaces":[],"version":1}))
            .unwrap();
        assert!(matches!(
            MemoryStore::create(other, PROJECT),
            Err(JournalError::Store(StoreError::Json(_)))
        ));
        // A legacy/unmarked SQLite database is rejected by the shared Store
        // ownership guard before this module can read or adopt its contents.
        let legacy = db.0.join("synthetic-legacy.sqlite");
        rusqlite::Connection::open(&legacy)
            .unwrap()
            .execute_batch("CREATE TABLE projects (id TEXT PRIMARY KEY, snapshot TEXT NOT NULL);")
            .unwrap();
        assert!(matches!(
            Store::open(legacy),
            Err(StoreError::ForeignDatabase)
        ));
    }

    #[test]
    fn growth_limit_retains_protective_revocation_headroom_and_replay_bounds() {
        let records: Vec<_> = (1..=MAX_GROWTH_RECORDS)
            .map(|i| {
                record(
                    i as u64,
                    register(&format!("src-{i}"), None, Classification::Public, &[]),
                )
            })
            .collect();
        let journal = Journal {
            format: Format::MemoryJournalV1,
            project_id: PROJECT.into(),
            records,
        };
        let mut db = Store::memory().unwrap();
        db.save(&journal).unwrap();
        let mut store = MemoryStore::open(db, PROJECT).unwrap();
        assert_eq!(store.revision(), MAX_GROWTH_RECORDS as u64);
        assert!(matches!(
            store.apply(req(
                store.revision(),
                register("extra", None, Classification::Public, &[])
            )),
            Err(JournalError::Limit)
        ));
        apply(
            &mut store,
            Action::RevokeOrigin {
                key: origin("src-1"),
            },
        );
        assert_eq!(store.revision(), MAX_GROWTH_RECORDS as u64 + 1);
        let committed = store.store.load::<Journal>().unwrap().unwrap();
        assert!(committed.replay().is_ok());
        assert!(matches!(
            store.apply(req(
                store.revision(),
                register("extra", None, Classification::Public, &[])
            )),
            Err(JournalError::Limit)
        ));
        apply(
            &mut store,
            Action::RevokeOrigin {
                key: origin("src-2"),
            },
        );
    }

    #[test]
    fn bounds_direct_references_and_rejects_overlong_content_without_mutation() {
        let mut store = MemoryStore::create(Store::memory().unwrap(), PROJECT).unwrap();
        apply(
            &mut store,
            register("source", None, Classification::Public, &[]),
        );
        let excessive = vec!["source"; MAX_DIRECT_REFERENCES + 1];
        assert!(matches!(
            store.apply(req(
                1,
                propose("card", 1, None, &excessive, CardKind::Memory, "Synthetic")
            )),
            Err(JournalError::Limit)
        ));
        let long = "x".repeat(crate::memory::MAX_TEXT_UNITS + 1);
        assert!(matches!(
            store.apply(req(
                1,
                propose("card", 1, None, &["source"], CardKind::Memory, &long)
            )),
            Err(JournalError::Memory(MemoryError::InvalidInput))
        ));
        assert_eq!(store.revision(), 1);
    }
    #[test]
    fn scope_field_must_be_present_on_requests_and_in_existing_journals() {
        for action in [
            register("source", Some("g1"), Classification::Public, &[]),
            propose(
                "card",
                1,
                Some("g1"),
                &["source"],
                CardKind::Memory,
                "synthetic",
            ),
        ] {
            let mut wire = serde_json::to_value(req(0, action.clone())).unwrap();
            assert_eq!(wire["action"]["scope"]["goalId"], "g1");
            let scope = &mut wire["action"]["scope"];
            scope.as_object_mut().unwrap().remove("goalId");
            assert!(serde_json::from_value::<ActionRequest>(wire.clone()).is_err());
            wire["action"]["scope"]["goalId"] = serde_json::Value::Null;
            let explicit: ActionRequest = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(explicit).unwrap(), wire);
            wire["action"]["scope"]["goalId"] = serde_json::json!(42);
            assert!(serde_json::from_value::<ActionRequest>(wire).is_err());

            let mut j = Journal::empty(PROJECT);
            if matches!(&action, Action::Propose { .. }) {
                j.records.push(record(
                    1,
                    register("source", Some("g1"), Classification::Public, &[]),
                ));
            }
            j.records.push(record(j.records.len() as u64 + 1, action));
            let mut saved = serde_json::to_value(j).unwrap();
            let final_record = saved["records"].as_array_mut().unwrap().last_mut().unwrap();
            final_record["action"]["scope"]
                .as_object_mut()
                .unwrap()
                .remove("goalId");
            let mut db = Store::memory().unwrap();
            db.save(&saved).unwrap();
            assert!(matches!(
                MemoryStore::open(db, PROJECT),
                Err(JournalError::Store(StoreError::Json(_)))
            ));
        }
    }
    #[test]
    fn request_debug_is_metadata_only_while_roundtrip_preserves_content() {
        let a = Action::Propose {
            key: key("private-card-id", 1),
            scope: scope(Some("private-goal-id")),
            card_kind: CardKind::SkillCard,
            title: "private-title-marker".into(),
            text: "private-body-marker".into(),
            sensitivity: Classification::Restricted,
            provenance: vec![origin("private-source-marker")],
        };
        let request = ActionRequest {
            project_id: "private-project-marker".into(),
            actor_id: "private-actor-marker".into(),
            expected_revision: 7,
            action: a,
        };
        let printed = format!("{request:?} {:?}", request.action);
        assert!(printed.contains("Propose") && printed.contains('7'));
        assert!(!printed.contains("private-"));
        let wire = serde_json::to_vec(&request).unwrap();
        assert_eq!(
            serde_json::from_slice::<ActionRequest>(&wire).unwrap(),
            request
        );
    }
    #[test]
    fn identical_journal_rewrite_is_stale_for_selection_and_cas() {
        let db = TempDb::new();
        let mut reader = enabled_db(&db);
        let mut writer = MemoryStore::open(db.open(), PROJECT).unwrap();
        let grant = access(None, &["source"]);
        let prior = select(&mut reader, &key("card", 1), &grant).unwrap();
        let mut competing = db.open();
        let loaded = competing.load_versioned::<Journal>().unwrap();
        let same = loaded.value.unwrap();
        competing.save_at(loaded.revision, &same).unwrap();
        assert!(matches!(
            reader.validate_live(&prior, &grant),
            Err(JournalError::Store(StoreError::StaleSnapshot))
        ));
        assert!(reader.is_fenced());
        assert!(matches!(
            writer.apply(req(
                writer.revision(),
                Action::Disable {
                    key: key("card", 1)
                }
            )),
            Err(JournalError::Store(StoreError::StaleSnapshot))
        ));
        assert!(writer.is_fenced());
        assert_eq!(disk(&db), same);
    }
}
