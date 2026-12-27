//! Versioned, local storage for the Rust preview. Never opens a legacy database
//! with SQLite: a nonempty file must first have the Rust application's header.
//! A successful save is one durable transaction. Competing Store instances use
//! compare-and-swap revisions so a stale in-memory copy cannot overwrite it.
//! This is plaintext local storage, not a place to keep tokens or API keys.
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fmt,
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg(test)]
use std::cell::Cell;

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
    IncompleteInitialization,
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
            Self::IncompleteInitialization => f.write_str("existing empty database file (possibly interrupted initialization); not overwritten. Verify and preserve the file, then choose a new preview database or move the empty file aside manually."),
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

/// Opaque revision belonging to the exact Store handle that read a snapshot.
/// Default is an unbound empty-store token, accepted only if no snapshot exists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Revision {
    value: Option<i64>,
    store_id: Option<[u8; 16]>,
}
pub struct Versioned<T> {
    pub revision: Revision,
    pub value: Option<T>,
}

pub struct Store {
    conn: Connection,
    store_id: [u8; 16],
    // None represents an empty snapshot (or no successful load yet).
    // Changing it only after successful decode or commit avoids stale writes.
    #[cfg(test)]
    expected_revision: Cell<Option<i64>>,
}

/// Create a complete initialized SQLite file beside the destination, never an
/// empty shell at the user's chosen path. The private staging directory keeps
/// rollback journals and any interrupted artifacts separate from the real DB.
/// Publish using a native no-replace atomic move on the same filesystem.
/// Never use link-then-unlink: an interruption between these steps makes a
/// valid target retain two live database names and the host must reject it.
/// Unsupported filesystem/platform operations fail closed. Callers never
/// discover or resume a staging database.
struct StagedDatabase {
    dir: PathBuf,
    db: PathBuf,
}
/// A single native *move without replacement*. No copy, overwrite, or
/// hard-link + unlink fallback. Caller already owns the workspace guard and
/// both paths are on the same volume. Unsupported operations refuse creation.
#[cfg(target_os = "linux")]
fn move_new_database(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let old = CString::new(from.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid database path"))?;
    let new = CString::new(to.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid database path"))?;
    // SAFETY: both CStrings remain live, NUL terminated and immutable during
    // the call. AT_FDCWD interprets the caller's existing path. NOREPLACE
    // performs a same-filesystem atomic move without overwriting a winner.
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            old.as_ptr(),
            libc::AT_FDCWD,
            new.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } == 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
#[cfg(windows)]
fn move_new_database(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let mut v: Vec<_> = path.as_os_str().encode_wide().collect();
        if v.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid database path",
            ));
        }
        v.push(0);
        Ok(v)
    }
    let old = wide(from)?;
    let new = wide(to)?;
    // SAFETY: both UTF-16 buffers are valid, NUL-terminated and live during
    // this call. Neither REPLACE_EXISTING nor COPY_ALLOWED is set, so a
    // winning file is not modified and no cross-volume copy can occur.
    if unsafe { MoveFileExW(old.as_ptr(), new.as_ptr(), MOVEFILE_WRITE_THROUGH) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
#[cfg(not(any(target_os = "linux", windows)))]
fn move_new_database(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "safe database publication is not available on this platform",
    ))
}
impl StagedDatabase {
    fn create(parent: &Path) -> Result<Self, StoreError> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce)
            .map_err(|_| io::Error::other("secure initialization ID unavailable"))?;
        use std::fmt::Write as _;
        let mut name = String::from(".awb-db-init-");
        for byte in nonce {
            write!(name, "{byte:02x}").expect("String write");
        }
        let dir = parent.join(name);
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir)?;
        let db = dir.join("ready.db");
        let stage = Self { dir, db };
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        drop(opts.open(&stage.db)?);
        let conn = Connection::open_with_flags(&stage.db, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        // Publish only a standalone, fully committed main database; never a
        // database that needs a private WAL from the staging directory.
        conn.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;")?;
        drop(Store::build(conn, true, false)?);
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(&stage.db)?
            .sync_all()?;
        Ok(stage)
    }
    fn publish(&self, path: &Path) -> Result<(), StoreError> {
        match move_new_database(&self.db, path) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    File::open(
                        path.parent()
                            .filter(|p| !p.as_os_str().is_empty())
                            .unwrap_or(Path::new(".")),
                    )?
                    .sync_all()?;
                    File::open(&self.dir)?.sync_all()?;
                }
                Ok(())
            }
            // A competing initializer completed first. The caller will check
            // the winner's header and schema, and never modify unknown data.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}
impl Drop for StagedDatabase {
    fn drop(&mut self) {
        // Only known SQLite artifacts inside the newly created private dir.
        for name in [
            "ready.db",
            "ready.db-journal",
            "ready.db-wal",
            "ready.db-shm",
        ] {
            let _ = fs::remove_file(self.dir.join(name));
        }
        let _ = fs::remove_dir(&self.dir);
    }
}

impl Store {
    /// Atomic non-replacing publication of a fully initialized DB. Existing
    /// empty or unmarked files, including interrupted old initializations,
    /// are diagnosed and preserved. Host still owns its lifecycle lock.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref();
        match fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let parent = path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let stage = StagedDatabase::create(parent)?;
                stage.publish(path)?;
                drop(stage);
            }
            Err(e) => return Err(e.into()),
        }
        // Never adopt a symlink, empty, non-regular or unmarked file. The
        // host guards current-user paths and SQLite sidecars independently.
        if !fs::symlink_metadata(path)?.file_type().is_file() {
            return Err(StoreError::ForeignDatabase);
        }
        let mut file = File::open(path)?;
        let info = file.metadata()?;
        if !info.is_file() {
            return Err(StoreError::ForeignDatabase);
        }
        if info.len() == 0 {
            return Err(StoreError::IncompleteInitialization);
        }
        let mut header = [0u8; 100];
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
        let version = i32::from_be_bytes([header[60], header[61], header[62], header[63]]);
        if version != SCHEMA_VERSION {
            return Err(StoreError::UnsupportedVersion(version));
        }
        drop(file);
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        Self::build(conn, false, true)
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
        let mut store_id = [0u8; 16];
        getrandom::fill(&mut store_id)
            .map_err(|_| StoreError::Io(io::Error::other("secure revision ID unavailable")))?;
        Ok(Self {
            conn,
            store_id,
            #[cfg(test)]
            expected_revision: Cell::new(None),
        })
    }

    #[cfg(test)]
    pub(crate) fn load<T: DeserializeOwned>(&self) -> Result<Option<T>, StoreError> {
        self.load_versioned().map(|state| state.value)
    }
    pub fn load_versioned<T: DeserializeOwned>(&self) -> Result<Versioned<T>, StoreError> {
        // Invalidate a test compatibility cursor before attempting to decode.
        #[cfg(test)]
        self.expected_revision.set(None);
        // CASE checks length in SQLite before rusqlite allocates the Rust Vec.
        let row: Option<(i64, Option<Vec<u8>>)> = self.conn.query_row(
            "SELECT revision, CASE WHEN length(payload) <= ?1 THEN payload END FROM workbench_snapshot WHERE id=1",
            [MAX_SNAPSHOT_BYTES as i64], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?;
        match row {
            None => Ok(Versioned {
                revision: self.token(None),
                value: None,
            }),
            Some((_, None)) => Err(StoreError::SnapshotTooLarge),
            Some((revision, Some(bytes))) => {
                let data = serde_json::from_slice(&bytes)?;
                #[cfg(test)]
                self.expected_revision.set(Some(revision));
                Ok(Versioned {
                    revision: self.token(Some(revision)),
                    value: Some(data),
                })
            }
        }
    }

    fn token(&self, value: Option<i64>) -> Revision {
        Revision {
            value,
            store_id: Some(self.store_id),
        }
    }
    fn expected_value(&self, revision: Revision) -> Result<Option<i64>, StoreError> {
        if revision == Revision::default() || revision.store_id == Some(self.store_id) {
            Ok(revision.value)
        } else {
            Err(StoreError::StaleSnapshot)
        }
    }
    #[cfg(test)]
    pub(crate) fn check_current(&self) -> Result<(), StoreError> {
        self.check_current_at(self.token(self.expected_revision.get()))
    }
    pub fn check_current_at(&self, revision: Revision) -> Result<(), StoreError> {
        let expected = self.expected_value(revision)?;
        let actual: Option<i64> = self
            .conn
            .query_row(
                "SELECT revision FROM workbench_snapshot WHERE id=1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if actual != expected {
            return Err(StoreError::StaleSnapshot);
        }
        Ok(())
    }
    #[cfg(test)]
    pub(crate) fn save<T: Serialize>(&mut self, value: &T) -> Result<(), StoreError> {
        self.save_at(self.token(self.expected_revision.get()), value)
            .map(|_| ())
    }
    pub fn save_at<T: Serialize>(
        &mut self,
        revision: Revision,
        value: &T,
    ) -> Result<Revision, StoreError> {
        let expected = self.expected_value(revision)?;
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
        #[cfg(test)]
        self.expected_revision.set(Some(revision));
        Ok(self.token(Some(revision)))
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
    fn explicit_revision_is_bound_to_read_snapshot_and_store_handle() {
        let mut store = Store::memory().unwrap();
        store.save_at(Revision::default(), &"zero").unwrap();
        let old = store.load_versioned::<String>().unwrap();
        let new = store.load_versioned::<String>().unwrap();
        let committed = store.save_at(new.revision, &"first").unwrap();
        let later = store.load_versioned::<String>().unwrap();
        assert_eq!(later.revision, committed);
        assert_eq!(later.value.as_deref(), Some("first"));
        assert!(matches!(
            store.save_at(old.revision, &"stale"),
            Err(StoreError::StaleSnapshot)
        ));
        assert!(matches!(
            store.check_current_at(old.revision),
            Err(StoreError::StaleSnapshot)
        ));
        store.check_current_at(committed).unwrap();

        let mut other = Store::memory().unwrap();
        other.save_at(Revision::default(), &"foreign").unwrap();
        let foreign = other.load_versioned::<String>().unwrap();
        other.save_at(foreign.revision, &"foreign-next").unwrap();
        assert!(matches!(
            other.save_at(committed, &"wrong-database"),
            Err(StoreError::StaleSnapshot)
        ));
        assert!(matches!(
            other.check_current_at(committed),
            Err(StoreError::StaleSnapshot)
        ));
    }

    #[test]
    fn no_op_revision_check_does_not_write_or_refresh_stale_lease() {
        let d = TempDir::new();
        let mut first = Store::open(d.db()).unwrap();
        let initial = first.save_at(Revision::default(), &"initial").unwrap();
        let mut other = Store::open(d.db()).unwrap();
        let observed = other.load_versioned::<String>().unwrap();
        first.check_current_at(initial).unwrap();
        let next = other.save_at(observed.revision, &"next").unwrap();
        assert!(matches!(
            first.check_current_at(initial),
            Err(StoreError::StaleSnapshot)
        ));
        assert!(matches!(
            first.save_at(initial, &"stale"),
            Err(StoreError::StaleSnapshot)
        ));
        other.check_current_at(next).unwrap();
        assert_eq!(
            other.load_versioned::<String>().unwrap().value.as_deref(),
            Some("next")
        );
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
        s.check_current().unwrap();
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
            Err(StoreError::IncompleteInitialization)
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
    fn existing_empty_file_is_never_adopted_and_has_a_recovery_diagnostic() {
        let d = TempDir::new();
        let db = d.db();
        File::create(&db).unwrap();
        let msg = match Store::open(&db) {
            Ok(_) => panic!("empty file adopted"),
            Err(err) => err.to_string(),
        };
        assert!(
            msg.contains("empty") && msg.contains("not overwritten"),
            "{msg}"
        );
        assert_eq!(fs::metadata(&db).unwrap().len(), 0);
        assert_eq!(fs::read_dir(&d.0).unwrap().count(), 1);
    }
    #[test]
    fn interrupted_stage_does_not_leave_empty_destination_or_prevent_restart() {
        let d = TempDir::new();
        let target = d.db();
        let stage = StagedDatabase::create(&d.0).unwrap();
        let stage_path = stage.db.clone();
        // Simulate abrupt process loss before publishing; keep the staged file
        // as an unowned orphan, which a new opener must never adopt.
        std::mem::forget(stage);
        assert!(!target.exists());
        assert!(stage_path.exists());
        let mut opened = Store::open(&target).unwrap();
        assert!(opened.load::<String>().unwrap().is_none());
        opened.save(&"fresh").unwrap();
        drop(opened);
        let opened = Store::open(&target).unwrap();
        assert_eq!(opened.load::<String>().unwrap().as_deref(), Some("fresh"));
        assert!(stage_path.exists());
    }
    #[test]
    fn published_database_survives_interruption_before_stage_cleanup_with_host_lock() {
        use crate::host_lock::HostOwnership;
        let dir = TempDir::new();
        let target = dir.db();
        let first = HostOwnership::acquire(&target).unwrap();
        let stage = StagedDatabase::create(&dir.0).unwrap();
        let stage_path = stage.db.clone();
        stage.publish(first.db_path()).unwrap();
        // Model a crash immediately after publication: the directory guard
        // is gone, but StagedDatabase::drop never executes.
        std::mem::forget(stage);
        drop(first);
        let owner = HostOwnership::acquire(&target)
            .expect("published target must be singly linked even before cleanup");
        assert!(
            !stage_path.exists(),
            "publish must not leave a second live DB pathname"
        );
        let mut s = Store::open(owner.db_path()).unwrap();
        assert!(s.load::<String>().unwrap().is_none());
        s.save(&"reopened safely").unwrap();
        drop(s);
        drop(owner);
        let owner = HostOwnership::acquire(&target).unwrap();
        assert_eq!(
            Store::open(owner.db_path())
                .unwrap()
                .load::<String>()
                .unwrap()
                .as_deref(),
            Some("reopened safely")
        );
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn legacy_double_link_residue_is_not_auto_removed_or_adopted() {
        use crate::host_lock::{HostLockError, HostOwnership};
        let dir = TempDir::new();
        let target = dir.db();
        let stage = StagedDatabase::create(&dir.0).unwrap();
        // Simulate the previous hard-link publication protocol interrupted
        // before cleanup. We cannot infer from a filename that an alias is
        // safe to unlink; the existing ownership guard must remain strict.
        fs::hard_link(&stage.db, &target).unwrap();
        let alias = stage.db.clone();
        std::mem::forget(stage);
        assert!(matches!(
            HostOwnership::acquire(&target),
            Err(HostLockError::UnsafePath)
        ));
        assert_eq!(fs::read(&target).unwrap(), fs::read(&alias).unwrap());
        assert!(target.exists() && alias.exists());
    }

    #[test]
    fn staged_publication_never_replaces_existing_foreign_or_initialized_database() {
        let d = TempDir::new();
        let target = d.db();
        let stage = StagedDatabase::create(&d.0).unwrap();
        fs::write(&target, b"unmarked foreign data").unwrap();
        stage.publish(&target).unwrap();
        assert!(matches!(
            Store::open(&target),
            Err(StoreError::ForeignDatabase)
        ));
        assert_eq!(fs::read(&target).unwrap(), b"unmarked foreign data");
        // A distinct winner already has an immutable committed application
        // snapshot; the stage must never overwrite it.
        let winner = d.0.join("winner.db");
        let mut store = Store::open(&winner).unwrap();
        store.save(&123u32).unwrap();
        drop(store);
        stage.publish(&winner).unwrap();
        assert_eq!(
            Store::open(&winner).unwrap().load::<u32>().unwrap(),
            Some(123)
        );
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
