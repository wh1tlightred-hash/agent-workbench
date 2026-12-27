//! Offline *inventory*, not an importer: inspect a closed, checkpointed copy of
//! the v0.3 C# SQLite database. Do not point this at a running workbench.
//! Unknown JSON fields, prompts, documents, credentials and model outputs are
//! ignored; no provider is invoked, grants recreated, or source DB changed.
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fmt, fs, path::Path};

const MAX_DB: u64 = 256 * 1024 * 1024;
const MAX_ROW: usize = 8 * 1024 * 1024;
const MAX_JSON: usize = 32 * 1024 * 1024;
const MAX_PROJECTS: usize = 512;
const MAX_GOALS: usize = 8192;
const MAX_JOBS: usize = 65_536;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LegacyPreview {
    pub projects: Vec<ProjectSummary>,
    pub goals: usize,
    pub jobs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    pub goals: usize,
    pub jobs: usize,
}

/// Errors deliberately omit input paths, snapshot text, names, prompts and keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyError {
    NotBackup,
    ActiveSidecar,
    UnsupportedPath,
    Database,
    Snapshot,
    Limit,
}
impl fmt::Display for LegacyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotBackup => "Select an existing regular SQLite backup file.",
            Self::ActiveSidecar => "The backup has a journal or WAL. Close the old app and make a complete, checkpointed SQLite backup; do not delete its sidecars.",
            Self::UnsupportedPath => "Use a local backup path representable as UTF-8.",
            Self::Database => "Cannot read a compatible legacy projects table.",
            Self::Snapshot => "A legacy project snapshot has invalid fields or duplicate IDs; no data was imported.",
            Self::Limit => "Backup exceeds the preview safety limit; no data was imported.",
        })
    }
}
impl std::error::Error for LegacyError {}

#[derive(Deserialize)]
struct Project {
    id: String,
    name: String,
    goals: Vec<Goal>,
}
#[derive(Deserialize)]
struct Goal {
    id: String,
    jobs: Vec<Job>,
}
#[derive(Deserialize)]
struct Job {
    id: i32,
}

/// Read-only SQLite URI. Canonicalization and percent-encoding prevent a path
/// such as "a?mode=rw.db" from adding SQLite URI parameters.
fn immutable_uri(path: &Path) -> Result<String, LegacyError> {
    let path = path.to_str().ok_or(LegacyError::UnsupportedPath)?;
    #[cfg(windows)]
    let path = {
        let p = path.strip_prefix(r"\\?\").unwrap_or(path);
        if p.len() < 3
            || !p.as_bytes()[0].is_ascii_alphabetic()
            || p.as_bytes()[1] != b':'
            || p.as_bytes()[2] != b'\\'
        {
            return Err(LegacyError::UnsupportedPath);
        }
        format!("/{}", p.replace('\\', "/"))
    };
    let mut uri = String::from("file:");
    for &byte in path.as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~:".contains(&byte) {
            uri.push(byte.into());
        } else {
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            uri.push('%');
            uri.push(HEX[(byte >> 4) as usize].into());
            uri.push(HEX[(byte & 15) as usize].into());
        }
    }
    uri.push_str("?mode=ro&immutable=1");
    Ok(uri)
}

pub fn inspect(path: impl AsRef<Path>) -> Result<LegacyPreview, LegacyError> {
    let path = fs::canonicalize(path).map_err(|_| LegacyError::NotBackup)?;
    let meta = fs::metadata(&path).map_err(|_| LegacyError::NotBackup)?;
    if !meta.is_file() {
        return Err(LegacyError::NotBackup);
    }
    if meta.len() > MAX_DB {
        return Err(LegacyError::Limit);
    }
    // Immutable mode never creates a WAL/SHM, but could hide changes to an
    // active DB. Refuse even an empty sidecar rather than guessing its state.
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match fs::symlink_metadata(file) {
            Ok(_) => return Err(LegacyError::ActiveSidecar),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(LegacyError::NotBackup),
        }
    }
    let db = Connection::open_with_flags(
        immutable_uri(&path)?,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| LegacyError::Database)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")
        .map_err(|_| LegacyError::Database)?;
    preview(&db)
}

fn id_ok(id: &str) -> bool {
    // Wire.Id() in the old app is Guid.NewGuid().ToString("N").
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn preview(db: &Connection) -> Result<LegacyPreview, LegacyError> {
    // Reject views/virtual tables: only the real v0.3 projects table is in scope.
    let kind: String = db
        .query_row(
            "SELECT type FROM pragma_table_list WHERE schema='main' AND name='projects'",
            [],
            |row| row.get(0),
        )
        .map_err(|_| LegacyError::Database)?;
    if kind != "table" {
        return Err(LegacyError::Database);
    }
    // Guard before handing a potentially oversized text column to Rust/serde.
    let mut query = db.prepare("SELECT CASE WHEN typeof(snapshot)<>'text' THEN NULL WHEN length(CAST(snapshot AS BLOB))>?1 THEN 1 ELSE snapshot END FROM main.projects ORDER BY rowid DESC LIMIT ?2")
        .map_err(|_| LegacyError::Database)?;
    let mut rows = query
        .query([MAX_ROW as i64, (MAX_PROJECTS + 1) as i64])
        .map_err(|_| LegacyError::Database)?;
    let mut result = LegacyPreview {
        projects: Vec::new(),
        goals: 0,
        jobs: 0,
    };
    let mut project_ids = HashSet::new();
    let mut bytes = 0usize;
    while let Some(row) = rows.next().map_err(|_| LegacyError::Database)? {
        if result.projects.len() >= MAX_PROJECTS {
            return Err(LegacyError::Limit);
        }
        let data = match row.get_ref(0).map_err(|_| LegacyError::Database)? {
            rusqlite::types::ValueRef::Text(data) => data,
            rusqlite::types::ValueRef::Integer(1) => return Err(LegacyError::Limit),
            _ => return Err(LegacyError::Snapshot),
        };
        bytes += data.len();
        if bytes > MAX_JSON {
            return Err(LegacyError::Limit);
        }
        let p: Project = serde_json::from_slice(data).map_err(|_| LegacyError::Snapshot)?;
        if !id_ok(&p.id)
            || !project_ids.insert(p.id.to_ascii_lowercase())
            || p.name.trim().is_empty()
            || p.name.len() > 512
            || p.name.chars().any(char::is_control)
        {
            return Err(LegacyError::Snapshot);
        }
        let mut goal_ids = HashSet::new();
        let mut count = 0;
        result.goals += p.goals.len();
        if result.goals > MAX_GOALS {
            return Err(LegacyError::Limit);
        }
        for goal in &p.goals {
            if !id_ok(&goal.id) || !goal_ids.insert(goal.id.to_ascii_lowercase()) {
                return Err(LegacyError::Snapshot);
            }
            let mut job_ids = HashSet::new();
            count += goal.jobs.len();
            if result.jobs + count > MAX_JOBS {
                return Err(LegacyError::Limit);
            }
            for j in &goal.jobs {
                if j.id < 1 || !job_ids.insert(j.id) {
                    return Err(LegacyError::Snapshot);
                }
            }
        }
        result.jobs += count;
        result.projects.push(ProjectSummary {
            id: p.id,
            name: p.name,
            goals: p.goals.len(),
            jobs: count,
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    const P: &str = "0123456789abcdef0123456789abcdef";
    const G: &str = "a123456789abcdef0123456789abcdef";
    fn example() -> serde_json::Value {
        json!({"id":P,"name":"试点项目","goals":[{"id":G,"brief":"private-document","jobs":[{"id":1,"output":"private-agent-output"}]}], "key":"secret-example","future_field":{"x":10}})
    }
    fn create(db: &Connection, json: &str) {
        db.execute_batch("CREATE TABLE projects(id TEXT PRIMARY KEY, snapshot TEXT NOT NULL)")
            .unwrap();
        db.execute("INSERT INTO projects VALUES(?1,?2)", [P, json])
            .unwrap();
    }
    #[test]
    fn preview_redacts_and_counts() {
        let db = Connection::open_in_memory().unwrap();
        create(&db, &example().to_string());
        let p = preview(&db).unwrap();
        assert_eq!((p.projects.len(), p.goals, p.jobs), (1, 1, 1));
        let s = serde_json::to_string(&p).unwrap();
        assert!(!s.contains("private") && !s.contains("secret") && !s.contains("future"));
    }
    #[test]
    fn broken_json_or_duplicate_job_rejected() {
        let db = Connection::open_in_memory().unwrap();
        create(&db, "not a snapshot; secret-example");
        assert_eq!(preview(&db), Err(LegacyError::Snapshot));
        let mut p = example();
        p["goals"][0]["jobs"] = json!([{"id":1},{"id":1}]);
        db.execute("UPDATE projects SET snapshot=?1", [p.to_string()])
            .unwrap();
        assert_eq!(preview(&db), Err(LegacyError::Snapshot));
    }
    #[test]
    fn rejects_oversized_snapshot_and_missing_goals() {
        let db = Connection::open_in_memory().unwrap();
        create(&db, &" ".repeat(MAX_ROW + 1));
        assert_eq!(preview(&db), Err(LegacyError::Limit));
        db.execute(
            "UPDATE projects SET snapshot=?1",
            [json!({"id": P, "name":"trial"}).to_string()],
        )
        .unwrap();
        assert_eq!(preview(&db), Err(LegacyError::Snapshot));
    }
    #[test]
    fn legacy_table_must_not_be_a_view() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE VIEW projects AS SELECT 'x' AS snapshot")
            .unwrap();
        assert_eq!(preview(&db), Err(LegacyError::Database));
    }
    #[test]
    fn inspect_keeps_bytes_and_rejects_sidecars() {
        let dir = std::env::temp_dir().join(format!(
            "workbench-legacy-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("源 #1.db");
        {
            let db = Connection::open(&file).unwrap();
            create(&db, &example().to_string());
        }
        let before = fs::read(&file).unwrap();
        assert_eq!(inspect(&file).unwrap().jobs, 1);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(fs::read(&file).unwrap(), before);
        let wal = dir.join("源 #1.db-wal");
        fs::write(&wal, []).unwrap();
        assert_eq!(inspect(&file), Err(LegacyError::ActiveSidecar));
        fs::remove_file(wal).unwrap();
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
