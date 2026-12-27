//! Versioned, local storage for the Rust preview. Never opens a legacy database
//! with SQLite: a nonempty file must first have the Rust application's header.
//! A successful save is one durable transaction. Competing Store instances use
//! compare-and-swap revisions so a stale in-memory copy cannot overwrite it.
//! This is plaintext local storage, not a place to keep tokens or API keys.
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    cell::Cell,
    fmt,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

const APP_ID: i32 = 0x41575253; // AWRS
const SCHEMA_VERSION: i32 = 2;
pub const MAX_SNAPSHOT_BYTES: usize = 16 * 1024 * 1024;
const TABLE_SQL: &str = "CREATE TABLE workbench_snapshot (id INTEGER PRIMARY KEY CHECK (id = 1), revision INTEGER NOT NULL CHECK (typeof(revision) = 'integer' AND revision >= 1), payload BLOB NOT NULL CHECK (typeof(payload) = 'blob' AND length(payload) BETWEEN 1 AND 16777216))";

#[derive(Debug)]
pub enum StoreError {
    Io(io::Error),
    Sql(rusqlite::Error),
    Json(serde_json::Error),
    ForeignDatabase,
    UnsupportedVersion(i32),
    InvalidSchema,
    SnapshotTooLarge,
    StaleSnapshot,
    RevisionExhausted,
}
impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "local data file: {e}"),
            Self::Sql(e) => write!(f, "SQLite: {e}"),
            Self::Json(e) => write!(f, "invalid snapshot: {e}"),
            Self::ForeignDatabase => f.write_str("not a Rust Workbench database; refusing to open"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported Workbench database version {v}"),
            Self::InvalidSchema => f.write_str("unexpected Workbench database schema"),
            Self::SnapshotTooLarge => write!(f, "snapshot exceeds {MAX_SNAPSHOT_BYTES} bytes"),
            Self::StaleSnapshot => {
                f.write_str("snapshot changed in another instance; reload before saving")
            }
            Self::RevisionExhausted => f.write_str("snapshot revision limit reached"),
        }
    }
}
impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Sql(e) => Some(e),
            Self::Json(e) => Some(e),
            _ => None,
        }
    }
}
impl From<io::Error> for StoreError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Sql(e)
    }
}
impl From<serde_json::Error> for StoreError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

pub struct Store {
    conn: Connection,
    // None represents an empty snapshot (or no successful load yet).
    // Changing it only after successful decode or commit avoids stale writes.
    expected_revision: Cell<Option<i64>>,
}

impl Store {
    /// New stores use a newly created private file. Existing unmarked databases
    /// and empty files are never adopted. Callers should use a dedicated path.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let fresh = match opts.open(path) {
            Ok(_) => true,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let mut header = [0u8; 100];
                let mut file = File::open(path)?;
                if !file.metadata()?.is_file() {
                    return Err(StoreError::ForeignDatabase);
                }
                match file.read_exact(&mut header) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                        return Err(StoreError::ForeignDatabase);
                    }
                    Err(e) => return Err(e.into()),
                }
                if &header[..16] != b"SQLite format 3\0" || header[68..72] != APP_ID.to_be_bytes() {
                    return Err(StoreError::ForeignDatabase);
                }
                // Inspect the live SQLite version after opening too, in case a
                // newer writer has updated it in WAL but not checkpointed the file.
                let version = i32::from_be_bytes([header[60], header[61], header[62], header[63]]);
                if version != SCHEMA_VERSION {
                    return Err(StoreError::UnsupportedVersion(version));
                }
                false
            }
            Err(e) => return Err(e.into()),
        };
        // No URI flag, no implicit CREATE. The ownership marker and schema
        // are first committed in rollback-journal mode so the main file header
        // identifies new databases even before the first WAL checkpoint.
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        Self::build(conn, fresh, true)
    }

    pub fn memory() -> Result<Self, StoreError> {
        Self::build(Connection::open_in_memory()?, true, false)
    }

    fn build(mut conn: Connection, fresh: bool, disk: bool) -> Result<Self, StoreError> {
        conn.busy_timeout(Duration::from_secs(3))?;
        conn.execute_batch("PRAGMA trusted_schema=OFF;")?;
        if fresh {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            // A changed destination must not silently become ours.
            let objects: i64 =
                tx.query_row("SELECT count(*) FROM sqlite_schema", [], |r| r.get(0))?;
            if objects != 0 {
                return Err(StoreError::ForeignDatabase);
            }
            tx.execute_batch(TABLE_SQL)?;
            tx.pragma_update(None, "application_id", APP_ID)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            tx.commit()?;
        }
        let app_id: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        if app_id != APP_ID {
            return Err(StoreError::ForeignDatabase);
        }
        let version: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            return Err(StoreError::UnsupportedVersion(version));
        }
        let (count, matches): (i64,i64) = conn.query_row(
            "SELECT count(*), count(CASE WHEN type='table' AND name='workbench_snapshot' AND sql=?1 THEN 1 END) FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'",
            [TABLE_SQL], |r| Ok((r.get(0)?,r.get(1)?)),
        )?;
        if count != 1 || matches != 1 {
            return Err(StoreError::InvalidSchema);
        }
        if disk {
            let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
            if !mode.eq_ignore_ascii_case("wal") {
                return Err(StoreError::InvalidSchema);
            }
        }
        conn.execute_batch("PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;")?;
        Ok(Self {
            conn,
            expected_revision: Cell::new(None),
        })
    }

    pub fn load<T: DeserializeOwned>(&self) -> Result<Option<T>, StoreError> {
        // Invalidate any previously loaded revision before attempting to decode.
        self.expected_revision.set(None);
        // CASE checks length in SQLite before rusqlite allocates the Rust Vec.
        let row: Option<(i64, Option<Vec<u8>>)> = self.conn.query_row(
            "SELECT revision, CASE WHEN length(payload) <= ?1 THEN payload END FROM workbench_snapshot WHERE id=1",
            [MAX_SNAPSHOT_BYTES as i64], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?;
        match row {
            None => Ok(None),
            Some((_, None)) => Err(StoreError::SnapshotTooLarge),
            Some((revision, Some(bytes))) => {
                let data = serde_json::from_slice(&bytes)?;
                self.expected_revision.set(Some(revision));
                Ok(Some(data))
            }
        }
    }

    pub fn save<T: Serialize>(&mut self, value: &T) -> Result<(), StoreError> {
        // Reject serialization failures/oversized snapshots before acquiring
        // a write lock. Even a very large input cannot grow the buffer unbounded.
        let mut out = BoundedWriter {
            bytes: Vec::new(),
            exceeded: false,
        };
        let encoded = serde_json::to_writer(&mut out, value);
        if out.exceeded {
            return Err(StoreError::SnapshotTooLarge);
        }
        encoded?;
        let expected = self.expected_revision.get();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // BEGIN IMMEDIATE holds the write reservation through the revision read
        // and update. A second writer may proceed only once this one commits.
        let actual: Option<i64> = tx
            .query_row(
                "SELECT revision FROM workbench_snapshot WHERE id=1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if actual != expected {
            return Err(StoreError::StaleSnapshot);
        }
        let revision = actual
            .unwrap_or(0)
            .checked_add(1)
            .ok_or(StoreError::RevisionExhausted)?;
        tx.execute(
            "INSERT INTO workbench_snapshot(id,revision,payload) VALUES(1,?1,?2) ON CONFLICT(id) DO UPDATE SET revision=excluded.revision,payload=excluded.payload",
            rusqlite::params![revision, &out.bytes],
        )?;
        tx.commit()?;
        self.expected_revision.set(Some(revision));
        Ok(())
    }
}

struct BoundedWriter {
    bytes: Vec<u8>,
    exceeded: bool,
}
impl Write for BoundedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > MAX_SNAPSHOT_BYTES.saturating_sub(self.bytes.len()) {
            self.exceeded = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "snapshot size limit",
            ));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };
    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos();
                let p = std::env::temp_dir().join(format!(
                    "awb-store-{}-{stamp}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&p) {
                    Ok(()) => return Self(p),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("{e}"),
                }
            }
        }
        fn db(&self) -> PathBuf {
            self.0.join("test.sqlite")
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn roundtrip_disk_wal_full_and_reopen() {
        let tmp = TempDir::new();
        let mut s = Store::open(tmp.db()).unwrap();
        let mode: String = s
            .conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        let sync: i64 = s
            .conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap();
        assert_eq!((mode.as_str(), sync), ("wal", 2));
        assert_eq!(s.load::<Vec<String>>().unwrap(), None);
        s.save(&vec!["一", "two"]).unwrap();
        let other = Store::open(tmp.db()).unwrap();
        assert_eq!(other.load::<Vec<String>>().unwrap().unwrap(), ["一", "two"]);
        drop(other);
        s.save(&vec!["new"]).unwrap();
        drop(s);
        assert_eq!(
            Store::open(tmp.db())
                .unwrap()
                .load::<Vec<String>>()
                .unwrap()
                .unwrap(),
            ["new"]
        );
    }

    #[test]
    fn refuses_legacy_without_wal_or_modification() {
        let d = TempDir::new();
        let db = d.db();
        let c = Connection::open(&db).unwrap();
        c.execute_batch("CREATE TABLE projects(id TEXT PRIMARY KEY, snapshot TEXT NOT NULL); INSERT INTO projects VALUES('p','{}');").unwrap();
        drop(c);
        let before = fs::read(&db).unwrap();
        assert!(matches!(Store::open(&db), Err(StoreError::ForeignDatabase)));
        assert_eq!(fs::read(&db).unwrap(), before);
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }

    #[test]
    fn refuses_empty_files_foreign_schema_and_future_version() {
        let d = TempDir::new();
        let empty = d.0.join("empty");
        File::create(&empty).unwrap();
        assert!(matches!(
            Store::open(&empty),
            Err(StoreError::ForeignDatabase)
        ));
        let s = Store::open(d.db()).unwrap();
        s.conn.pragma_update(None, "user_version", 5).unwrap();
        drop(s);
        assert!(matches!(
            Store::open(d.db()),
            Err(StoreError::UnsupportedVersion(5))
        ));
        let other = d.0.join("other");
        let s = Store::open(&other).unwrap();
        s.conn
            .execute_batch("CREATE TABLE unknown (data BLOB)")
            .unwrap();
        drop(s);
        assert!(matches!(Store::open(other), Err(StoreError::InvalidSchema)));
    }

    #[test]
    fn errors_and_oversized_writes_preserve_previous_snapshot() {
        let mut s = Store::memory().unwrap();
        s.save(&"stable").unwrap();
        s.conn.execute_batch("CREATE TRIGGER block_test BEFORE UPDATE ON workbench_snapshot BEGIN SELECT RAISE(ABORT,'test abort'); END;").unwrap();
        assert!(matches!(s.save(&"other"), Err(StoreError::Sql(_))));
        assert_eq!(s.load::<String>().unwrap().as_deref(), Some("stable"));
        let input = "x".repeat(MAX_SNAPSHOT_BYTES);
        assert!(matches!(s.save(&input), Err(StoreError::SnapshotTooLarge)));
        assert_eq!(s.load::<String>().unwrap().as_deref(), Some("stable"));
    }

    #[test]
    fn corrupt_json_is_not_silently_reset() {
        let mut s = Store::memory().unwrap();
        s.conn
            .execute(
                "INSERT INTO workbench_snapshot(id,revision,payload) VALUES(1,1,?1)",
                [&b"broken"[..]],
            )
            .unwrap();
        assert!(matches!(
            s.load::<serde_json::Value>(),
            Err(StoreError::Json(_))
        ));
        assert!(matches!(
            s.save(&"replace corrupt"),
            Err(StoreError::StaleSnapshot)
        ));
    }

    #[test]
    fn stale_writes_cannot_overwrite_newer_snapshot() {
        let tmp = TempDir::new();
        let mut a = Store::open(tmp.db()).unwrap();
        let mut b = Store::open(tmp.db()).unwrap();
        assert_eq!(a.load::<String>().unwrap(), None);
        assert_eq!(b.load::<String>().unwrap(), None);
        a.save(&"first").unwrap();
        // Both instances initially saw an empty store. Only one can create it.
        assert!(matches!(
            b.save(&"stale empty"),
            Err(StoreError::StaleSnapshot)
        ));
        assert_eq!(b.load::<String>().unwrap().as_deref(), Some("first"));
        a.save(&"second").unwrap();
        assert!(matches!(
            b.save(&"stale first"),
            Err(StoreError::StaleSnapshot)
        ));
        assert!(matches!(
            b.save(&"stale retry"),
            Err(StoreError::StaleSnapshot)
        ));
        assert_eq!(a.load::<String>().unwrap().as_deref(), Some("second"));
        assert_eq!(b.load::<String>().unwrap().as_deref(), Some("second"));
        b.save(&"third").unwrap();
        assert!(matches!(
            a.save(&"stale second"),
            Err(StoreError::StaleSnapshot)
        ));
        drop(a);
        drop(b);
        let mut store = Store::open(tmp.db()).unwrap();
        // Existing populated stores must successfully load before saving.
        assert!(matches!(
            store.save(&"unloaded"),
            Err(StoreError::StaleSnapshot)
        ));
        assert_eq!(store.load::<String>().unwrap().as_deref(), Some("third"));
    }
}
