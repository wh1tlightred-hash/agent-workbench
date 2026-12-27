//! Dedicated prototype SQLite CAS store. No production DB adoption.
use super::{Error, Result, Snapshot};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::{
    fs::{File, OpenOptions},
    io::Read,
    path::Path,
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
}
impl Store {
    pub fn create(path: &Path) -> Result<Self> {
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        opts.open(path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Error::AlreadyExists
            } else {
                Error::Storage
            }
        })?;
        let mut conn = sql(Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        ))?;
        {
            let tx = sql(conn.transaction_with_behavior(TransactionBehavior::Immediate))?;
            sql(tx.execute_batch(TABLE))?;
            sql(tx.pragma_update(None, "application_id", APP_ID))?;
            sql(tx.pragma_update(None, "user_version", SCHEMA_VERSION))?;
            sql(tx.commit())?;
        }
        Self::configure(conn)
    }
    pub fn open(path: &Path) -> Result<Self> {
        let mut header = [0_u8; 100];
        File::open(path)
            .map_err(|_| Error::Missing)?
            .read_exact(&mut header)
            .map_err(|_| Error::ForeignStore)?;
        if &header[..16] != b"SQLite format 3\0" || header[68..72] != APP_ID.to_be_bytes() {
            return Err(Error::ForeignStore);
        }
        let conn = sql(Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        ))?;
        Self::configure(conn)
    }
    fn configure(conn: Connection) -> Result<Self> {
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
        let mode: String = sql(conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0)))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(Error::Storage);
        }
        sql(conn.execute_batch("PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;"))?;
        Ok(Self { conn })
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

    #[test]
    fn simultaneous_saved_revision_loser_cannot_overwrite_winner() {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).unwrap();
        let dir = std::env::temp_dir().join(format!("awb-alpha6-cas-{}", sha256(&random)));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("cas.sqlite");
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
        let mut a = Store::create(&path).unwrap();
        let snapshot = Snapshot {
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
        };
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
}
