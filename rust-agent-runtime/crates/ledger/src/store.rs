//! Dedicated prototype SQLite CAS store. No production DB adoption.
use super::{Error, Result, Snapshot, StorageCheckpoint, storage_check};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, config::DbConfig};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::Duration,
};
const APP_ID: i32 = 0x41574c36;
const SCHEMA_VERSION: i32 = 1;
const MAX_SNAPSHOT: usize = 2 * 1024 * 1024;
const TABLE: &str = "CREATE TABLE awb_run_snapshot(id INTEGER PRIMARY KEY CHECK(id=1),revision INTEGER NOT NULL CHECK(typeof(revision)='integer' AND revision>=1),payload BLOB NOT NULL CHECK(typeof(payload)='blob' AND length(payload) BETWEEN 1 AND 2097152))";
fn sql<T>(v: rusqlite::Result<T>) -> Result<T> {
    v.map_err(|_| Error::Storage)
}
pub(super) struct Store {
    conn: Connection,
    path: PathBuf,
    strict_checked: bool,
}
impl Store {
    #[cfg(test)]
    pub fn create(path: &Path) -> Result<Self> {
        Self::create_checked(path, false, &mut super::unchecked_storage)
    }
    pub fn create_checked(
        path: &Path,
        strict_checked: bool,
        check: &mut impl for<'a> FnMut(StorageCheckpoint<'a>, &Path) -> Result<()>,
    ) -> Result<Self> {
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Error::AlreadyExists
            } else {
                Error::Storage
            }
        })?;
        storage_check(check, StorageCheckpoint::CreatedDatabase(&file), path)?;
        // A verified newly-created file must still be empty. Never ask
        // SQLite to interpret a partially populated initial path.
        if file.metadata().map_err(|_| Error::Storage)?.len() != 0 {
            return Err(Error::Storage);
        }
        drop(file);
        let mut conn = sql(Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        ))?;
        Self::configure_checkpoint_policy(&conn, strict_checked)?;
        {
            let tx = sql(conn.transaction_with_behavior(TransactionBehavior::Immediate))?;
            sql(tx.execute_batch(TABLE))?;
            sql(tx.pragma_update(None, "application_id", APP_ID))?;
            sql(tx.pragma_update(None, "user_version", SCHEMA_VERSION))?;
            sql(tx.commit())?;
        }
        Self::configure(conn, path, strict_checked, false)
    }
    #[cfg(test)]
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_checked(path, false, &mut super::unchecked_storage)
    }
    pub fn open_checked(
        path: &Path,
        strict_checked: bool,
        check: &mut impl for<'a> FnMut(StorageCheckpoint<'a>, &Path) -> Result<()>,
    ) -> Result<Self> {
        let mut header = [0_u8; 100];
        let mut file = File::open(path).map_err(|e| {
            if strict_checked && e.kind() != std::io::ErrorKind::NotFound {
                Error::Storage
            } else {
                Error::Missing
            }
        })?;
        storage_check(check, StorageCheckpoint::OpenedHeader(&file), path)?;
        // The trusted verifier should inspect metadata only, but &File can
        // share a seek cursor. Interpret the actual header at offset zero.
        file.seek(SeekFrom::Start(0)).map_err(|_| Error::Storage)?;
        file.read_exact(&mut header).map_err(|e| {
            if strict_checked && e.kind() != std::io::ErrorKind::UnexpectedEof {
                Error::Storage
            } else {
                Error::ForeignStore
            }
        })?;
        drop(file);
        if &header[..16] != b"SQLite format 3\0"
            || header[68..72] != APP_ID.to_be_bytes()
            // Checked recovery accepts only a previously initialized WAL
            // store. Reject rollback journal mode from the actual header
            // before SQLite can interpret a hot journal or switch modes.
            || (strict_checked && header[18..20] != [2, 2])
        {
            return Err(Error::ForeignStore);
        }
        if strict_checked {
            // Even a WAL-mode *header* does not suppress SQLite's first
            // pager hot rollback-journal probe. A pre-existing journal can
            // be replayed or deleted before any subsequent SQL guard.
            // Require actual absence, including non-regular/dangling paths,
            // before handing the exact checked path to SQLite at all.
            Self::require_no_rollback_journal(path)?;
            // SQLite's VFS can resolve an alias to the actual filename.
            // The platform verifier owns the path/FileKey pin; checking
            // the canonical spelling too prevents overlooking that suffix.
            let canonical = fs::canonicalize(path).map_err(|_| Error::Storage)?;
            if canonical != path {
                Self::require_no_rollback_journal(&canonical)?;
            }
        }
        let conn = sql(Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        ))?;
        // Recovery may already be opening a WAL-mode database. Install the
        // policy before any query, schema inspection, or other WAL access.
        Self::configure_checkpoint_policy(&conn, strict_checked)?;
        Self::configure(conn, path, strict_checked, true)
    }
    fn require_no_rollback_journal(path: &Path) -> Result<()> {
        let mut journal = path.as_os_str().to_os_string();
        journal.push("-journal");
        match fs::symlink_metadata(PathBuf::from(journal)) {
            // Only verified absence is accepted; don't follow, read,
            // repair, truncate, or remove any unexpected journal.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(Error::Storage),
        }
    }
    fn configure_checkpoint_policy(conn: &Connection, strict_checked: bool) -> Result<()> {
        if strict_checked {
            // This connection never checkpoints implicitly, including upon
            // error/unwind/Drop/close after a denied storage check or fence.
            // Set before the first SQL or access to an existing WAL.
            if !sql(conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true))? {
                return Err(Error::Storage);
            }
            let limit: i64 = sql(conn.query_row("PRAGMA wal_autocheckpoint=0", [], |r| r.get(0)))?;
            if limit != 0 {
                return Err(Error::Storage);
            }
        }
        Ok(())
    }
    fn configure(
        conn: Connection,
        path: &Path,
        strict_checked: bool,
        opening_existing: bool,
    ) -> Result<Self> {
        sql(conn.busy_timeout(Duration::from_secs(2)))?;
        sql(conn.execute_batch("PRAGMA trusted_schema=OFF;"))?;
        let app: i32 = sql(conn.query_row("PRAGMA application_id", [], |r| r.get(0)))?;
        let ver: i32 = sql(conn.query_row("PRAGMA user_version", [], |r| r.get(0)))?;
        if app != APP_ID || ver != SCHEMA_VERSION {
            return Err(Error::ForeignStore);
        }
        let (n,m):(i64,i64)=sql(conn.query_row("SELECT count(*), count(CASE WHEN type='table' AND name='awb_run_snapshot' AND sql=?1 THEN 1 END) FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'",[TABLE],|r|Ok((r.get(0)?,r.get(1)?))))?;
        if n != 1 || m != 1 {
            return Err(Error::ForeignStore);
        }
        // A strict recovery should already be WAL: do not silently switch an
        // existing private database's journal mode while reopening it.
        let command = if strict_checked && opening_existing {
            "PRAGMA journal_mode"
        } else {
            "PRAGMA journal_mode=WAL"
        };
        let mode: String = sql(conn.query_row(command, [], |r| r.get(0)))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(Error::Storage);
        }
        sql(conn.execute_batch("PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;"))?;
        Ok(Self {
            conn,
            path: path.to_owned(),
            strict_checked,
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn strict_checked(&self) -> bool {
        self.strict_checked
    }
    /// Called only after the Ledger has validated its current revision and
    /// the trusted owner/platform checker accepted the exact path.
    pub fn checkpoint(&self) -> Result<()> {
        if !self.strict_checked
            || !sql(self
                .conn
                .db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE))?
        {
            return Err(Error::Storage);
        }
        let automatic: i64 = sql(self
            .conn
            .query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0)))?;
        if automatic != 0 {
            return Err(Error::Storage);
        }
        // TRUNCATE success means no busy condition and the WAL was fully
        // checkpointed and truncated; a busy/partial/error result does not
        // prove unchanged bytes. Do not retry or claim a successful flush.
        let status: (i64, i64, i64) =
            sql(self
                .conn
                .query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                }))?;
        if status != (0, 0, 0) {
            return Err(Error::Storage);
        }
        Ok(())
    }
    pub fn close(self) -> Result<()> {
        self.conn.close().map_err(|_| Error::Storage)
    }
    pub fn load(&self) -> Result<(i64, Snapshot)> {
        let row:Option<(i64,Option<Vec<u8>>)>=sql(self.conn.query_row("SELECT revision,CASE WHEN length(payload)<=?1 THEN payload END FROM awb_run_snapshot WHERE id=1",[MAX_SNAPSHOT as i64],|r|Ok((r.get(0)?,r.get(1)?))).optional())?;
        let (rev, bytes) = row.ok_or(Error::Missing)?;
        let snap: Snapshot = serde_json::from_slice(&bytes.ok_or(Error::CorruptStore)?)
            .map_err(|_| Error::CorruptStore)?;
        snap.validate()?;
        Ok((rev, snap))
    }
    pub fn check(&self, rev: i64) -> Result<()> {
        let current: Option<i64> = sql(self
            .conn
            .query_row(
                "SELECT revision FROM awb_run_snapshot WHERE id=1",
                [],
                |r| r.get(0),
            )
            .optional())?;
        if current == Some(rev) {
            Ok(())
        } else {
            Err(Error::StaleRevision)
        }
    }
    pub fn save(&mut self, expected: Option<i64>, next: &Snapshot) -> Result<i64> {
        next.validate()?;
        let bytes = serde_json::to_vec(next).map_err(|_| Error::Storage)?;
        if bytes.is_empty() || bytes.len() > MAX_SNAPSHOT {
            return Err(Error::Limit);
        }
        // Reserve exact one-time recovery space before making any new
        // candidate durable; never strand a launch-intent at the byte cap.
        let recovered = serde_json::to_vec(&next.recovered()?).map_err(|_| Error::Storage)?;
        if recovered.len() > MAX_SNAPSHOT {
            return Err(Error::Limit);
        }
        let tx = sql(self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate))?;
        let actual: Option<i64> = sql(tx
            .query_row(
                "SELECT revision FROM awb_run_snapshot WHERE id=1",
                [],
                |r| r.get(0),
            )
            .optional())?;
        if actual != expected {
            return Err(Error::StaleRevision);
        }
        let revision = actual.unwrap_or(0).checked_add(1).ok_or(Error::Limit)?;
        sql(tx.execute("INSERT INTO awb_run_snapshot(id,revision,payload) VALUES(1,?1,?2) ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,payload=excluded.payload",rusqlite::params![revision,bytes]))?;
        sql(tx.commit())?;
        Ok(revision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limits;
    use crate::RouteGrant;
    use awb_agent_contract::{
        CapabilityManifest, ConnectorDescriptor, ConnectorMode, OutputChannel, Sensitivity, sha256,
    };
    use std::{collections::BTreeSet, fs};

    fn test_snapshot() -> Snapshot {
        let connector = ConnectorDescriptor {
            id: "fake".into(),
            version: "v1".into(),
            profile: "synthetic".into(),
            capabilities: CapabilityManifest {
                mode: ConnectorMode::Fake,
                structured_events: true,
                supports_cancel: true,
                allowed_channels: BTreeSet::from([OutputChannel::Agent]),
                max_sensitivity: Sensitivity::Public,
                max_events: 4,
                max_output_bytes: 1024,
                max_artifacts: 0,
                timeout_ms: 1000,
            },
        };
        Snapshot {
            workspace: "00112233445566778899aabbccddeeff".into(),
            limits: Limits {
                per_project: 1,
                global: 1,
            },
            owner_epoch: 1,
            grants: vec![RouteGrant::fake(&connector, 1).unwrap()],
            plan: None,
            runs: vec![],
            clients: vec![],
            receipts: vec![],
        }
    }

    #[test]
    fn simultaneous_saved_revision_loser_cannot_overwrite_winner() {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).unwrap();
        let dir = std::env::temp_dir().join(format!("awb-alpha6-cas-{}", sha256(&random)));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("cas.sqlite");
        let mut a = Store::create(&path).unwrap();
        let snapshot = test_snapshot();
        let rev = a.save(None, &snapshot).unwrap();
        let mut b = Store::open(&path).unwrap();
        let (same, mut loser) = b.load().unwrap();
        assert_eq!(same, rev);
        let mut winner = snapshot;
        winner.owner_epoch = 2;
        loser.owner_epoch = 3;
        let next = a.save(Some(rev), &winner).unwrap();
        assert_eq!(b.save(Some(same), &loser), Err(Error::StaleRevision));
        let (loaded_rev, loaded) = b.load().unwrap();
        assert_eq!(loaded_rev, next);
        assert_eq!(loaded.owner_epoch, 2);
        drop(a);
        drop(b);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn strict_store_crosses_automatic_checkpoint_threshold_without_writing_main_db() {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).unwrap();
        let dir = std::env::temp_dir().join(format!("awb-strict-wal-{}", sha256(&random)));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("cas.sqlite");
        let wal = dir.join("cas.sqlite-wal");
        let mut a =
            Store::create_checked(&path, true, &mut super::super::unchecked_storage).unwrap();
        let mut snapshot = test_snapshot();
        let mut revision = a.save(None, &snapshot).unwrap();
        let main_before = sha256(&fs::read(&path).unwrap());
        // Each changed snapshot page produces a committed WAL frame. This
        // exceeds SQLite's normal 1000-frame automatic-checkpoint threshold.
        for _ in 0..1050 {
            snapshot.owner_epoch += 1;
            revision = a.save(Some(revision), &snapshot).unwrap();
        }
        let image = fs::read(&wal).unwrap();
        let page_size = u32::from_be_bytes(image[8..12].try_into().unwrap()) as usize;
        assert!((image.len() - 32) / (page_size + 24) > 1000);
        assert_eq!(sha256(&fs::read(&path).unwrap()), main_before);
        a.close().unwrap();
        assert_eq!(sha256(&fs::read(&path).unwrap()), main_before);
        assert_eq!(fs::read(&wal).unwrap(), image);
        fs::remove_dir_all(&dir).unwrap();
    }
}
