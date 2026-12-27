//! Dedicated single-writer actor shared by native IPC and local unit tests.
//! It alone owns Store/Workspace. No network, external processes or provider calls.
use agent_workbench::{
    service::{MutationRoute, ServiceError, apply_json},
    store::Store,
    workspace::{Workspace, load_workspace},
};
use serde::Serialize;
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::oneshot;

const CAPACITY: usize = 8;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
const DB_NAME: &str = "workspace-rust-native-preview-v1.db";
const LOCK_NAME: &str = "native-preview-v1.lock";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BridgeError {
    pub status: u16,
    pub error: String,
}
impl BridgeError {
    pub fn new(status: u16, error: impl Into<String>) -> Self {
        Self {
            status,
            error: error.into(),
        }
    }
    fn unreachable_actor() -> Self {
        Self::new(503, "本地工作台暂不可用，请重新打开预览。")
    }
}
impl From<ServiceError> for BridgeError {
    fn from(e: ServiceError) -> Self {
        Self::new(e.status_code(), e.message())
    }
}
impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error)
    }
}
impl std::error::Error for BridgeError {}

pub enum Operation {
    State,
    Mutate {
        route: MutationRoute,
        payload: String,
    },
}
type Reply = Result<Value, BridgeError>;
struct Message {
    operation: Operation,
    reply: oneshot::Sender<Reply>,
}

struct Control {
    tx: Option<SyncSender<Message>>,
    worker: Option<JoinHandle<()>>,
}

pub struct Actor {
    control: Mutex<Control>,
}

impl Actor {
    /// Caller supplies an independent native preview directory. It cannot be
    /// supplied by an IPC command and is never the original C# data directory.
    pub fn start(data_dir: PathBuf) -> Result<Self, BridgeError> {
        let (tx, rx) = mpsc::sync_channel(CAPACITY);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("workbench-native-store".into())
            .spawn(move || {
                match initialize(&data_dir) {
                    Ok((_lock, mut store, mut state)) => {
                        // The OS file lock remains held as long as the store actor lives.
                        if ready_tx.send(Ok(())).is_err() {
                            return;
                        }
                        serve(rx, &mut store, &mut state);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|_| BridgeError::unreachable_actor())?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                control: Mutex::new(Control {
                    tx: Some(tx),
                    worker: Some(worker),
                }),
            }),
            Ok(Err(e)) => {
                let _ = worker.join();
                Err(e)
            }
            Err(_) => {
                let _ = worker.join();
                Err(BridgeError::unreachable_actor())
            }
        }
    }

    fn submit(&self, operation: Operation) -> Result<oneshot::Receiver<Reply>, BridgeError> {
        if let Operation::Mutate { route, payload } = &operation
            && payload.len() > route.max_body()
        {
            return Err(ServiceError::BodyTooLarge.into());
        }
        let control = self
            .control
            .lock()
            .map_err(|_| BridgeError::unreachable_actor())?;
        let tx = control
            .tx
            .as_ref()
            .ok_or_else(BridgeError::unreachable_actor)?;
        let (reply, rx) = oneshot::channel();
        match tx.try_send(Message { operation, reply }) {
            Ok(()) => Ok(rx),
            Err(TrySendError::Full(_)) => {
                Err(BridgeError::new(503, "工作台本地队列已满，请稍后重试。"))
            }
            Err(TrySendError::Disconnected(_)) => Err(BridgeError::unreachable_actor()),
        }
    }

    #[cfg(windows)]
    pub async fn request(&self, operation: Operation) -> Reply {
        self.submit(operation)?
            .await
            .map_err(|_| BridgeError::unreachable_actor())?
    }

    /// Stop accepting work, drain the bounded queue of already-accepted local
    /// operations, and allow a short grace to exit. No external jobs survive
    /// this preview process; SQLite transactions stay atomic if process exit
    /// interrupts an accepted write.
    pub fn shutdown(&self) -> bool {
        let worker = match self.control.lock() {
            Ok(mut control) => {
                control.tx.take();
                control.worker.take()
            }
            Err(_) => return false,
        };
        let Some(worker) = worker else { return true };
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while !worker.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if worker.is_finished() {
            worker.join().is_ok()
        } else {
            false
        }
    }
}
impl Drop for Actor {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// Refuse file-system indirection for files/directories we expect in the
/// private preview directory. Same-user TOCTOU or hostile OS administrators
/// remain outside this desktop-preview security boundary.
pub(crate) fn ensure_plain_directory(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || is_indirection(&metadata) {
        return Err(io::Error::other("invalid preview directory"));
    }
    Ok(())
}
fn ensure_regular_or_absent(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && !is_indirection(&m) => Ok(()),
        Ok(_) => Err(io::Error::other("invalid preview file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
fn is_indirection(m: &fs::Metadata) -> bool {
    let symlink = m.file_type().is_symlink();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        symlink || (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
    }
    #[cfg(not(windows))]
    {
        symlink
    }
}
fn initialize(dir: &Path) -> Result<(File, Store, Workspace), BridgeError> {
    let generic = || BridgeError::new(500, "无法打开独立 Rust 桌面预览数据。");
    ensure_plain_directory(dir).map_err(|_| generic())?;
    let lock_path = dir.join(LOCK_NAME);
    ensure_regular_or_absent(&lock_path).map_err(|_| generic())?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .map_err(|_| generic())?;
    lock.try_lock()
        .map_err(|_| BridgeError::new(409, "已有一个 Rust 桌面预览实例正在使用数据。"))?;
    // Validate known DB and SQLite sidecar paths before opening. No arbitrary
    // import path is exposed, and Store additionally rejects non-preview schema.
    for name in [
        DB_NAME,
        "workspace-rust-native-preview-v1.db-wal",
        "workspace-rust-native-preview-v1.db-shm",
        "workspace-rust-native-preview-v1.db-journal",
    ] {
        ensure_regular_or_absent(&dir.join(name)).map_err(|_| generic())?;
    }
    let store = Store::open(dir.join(DB_NAME)).map_err(|_| generic())?;
    let state = load_workspace(&store).map_err(|_| generic())?;
    Ok((lock, store, state))
}
fn timestamp() -> Result<i64, BridgeError> {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| BridgeError::new(400, "系统时间无效"))?;
    i64::try_from(d.as_millis()).map_err(|_| BridgeError::new(400, "系统时间超出范围"))
}
fn execute(op: Operation, store: &mut Store, state: &mut Workspace) -> Reply {
    match op {
        Operation::State => {}
        Operation::Mutate { route, payload } => {
            let ts = if route == MutationRoute::MilestoneEdit {
                timestamp()?
            } else {
                0
            };
            apply_json(store, state, route, payload.as_bytes(), ts)?;
        }
    }
    serde_json::to_value(state).map_err(|_| BridgeError::new(500, "无法序列化本地状态"))
}
fn serve(rx: Receiver<Message>, store: &mut Store, state: &mut Workspace) {
    for message in rx {
        let result = execute(message.operation, store, state);
        let _ = message.reply.send(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            Self(std::env::temp_dir().join(format!(
                "agent-workbench-native-{}-{}-{id}",
                std::process::id(),
                timestamp().unwrap()
            )))
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn call(actor: &Actor, operation: Operation) -> Reply {
        actor
            .submit(operation)?
            .blocking_recv()
            .map_err(|_| BridgeError::unreachable_actor())?
    }
    fn mutate(actor: &Actor, route: MutationRoute, payload: &str) -> Reply {
        call(
            actor,
            Operation::Mutate {
                route,
                payload: payload.into(),
            },
        )
    }

    #[test]
    fn one_owner_persists_and_reopens() {
        let temp = Temp::new();
        let a = Actor::start(temp.0.clone()).unwrap();
        assert!(
            call(&a, Operation::State).unwrap()["goals"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let blocked = match Actor::start(temp.0.clone()) {
            Err(e) => e,
            Ok(_) => panic!("second instance opened"),
        };
        assert_eq!(blocked.status, 409);
        mutate(&a, MutationRoute::GoalCreate, r#"{"title":"测试"}"#).unwrap();
        mutate(&a, MutationRoute::DemoRun, r#"{"goal_id":1}"#).unwrap();
        let finished = mutate(
            &a,
            MutationRoute::Approval,
            r#"{"id":1,"decision":"approve"}"#,
        )
        .unwrap();
        assert_eq!(finished["approvals"][0]["status"], "approved");
        assert!(a.shutdown());
        assert_eq!(call(&a, Operation::State).unwrap_err().status, 503);
        let b = Actor::start(temp.0.clone()).unwrap();
        assert_eq!(call(&b, Operation::State).unwrap(), finished);
        assert!(b.shutdown());
    }
    #[test]
    fn rejects_bad_or_oversized_input_and_drains_accepted_request() {
        let temp = Temp::new();
        let a = Actor::start(temp.0.clone()).unwrap();
        let before = call(&a, Operation::State).unwrap();
        let err = mutate(
            &a,
            MutationRoute::GoalCreate,
            r#"{"title":"目标","mode":"shell"}"#,
        )
        .unwrap_err();
        assert_eq!(err.status, 400);
        let err = mutate(
            &a,
            MutationRoute::GoalCreate,
            &"x".repeat(MutationRoute::GoalCreate.max_body() + 1),
        )
        .unwrap_err();
        assert_eq!(err.status, 413);
        assert_eq!(call(&a, Operation::State).unwrap(), before);
        let accepted = a
            .submit(Operation::Mutate {
                route: MutationRoute::GoalCreate,
                payload: r#"{"title":"关闭前接受"}"#.into(),
            })
            .unwrap();
        assert!(a.shutdown());
        assert_eq!(
            accepted.blocking_recv().unwrap().unwrap()["goals"][0]["title"],
            "关闭前接受"
        );
        let b = Actor::start(temp.0.clone()).unwrap();
        assert_eq!(
            call(&b, Operation::State).unwrap()["goals"][0]["title"],
            "关闭前接受"
        );
    }
    #[test]
    fn bounded_queue_rejects_overflow_without_waiting() {
        let (tx, rx) = mpsc::sync_channel(CAPACITY);
        let actor = Actor {
            control: Mutex::new(Control {
                tx: Some(tx),
                worker: None,
            }),
        };
        let mut pending = Vec::new();
        for _ in 0..CAPACITY {
            pending.push(actor.submit(Operation::State).unwrap());
        }
        assert_eq!(actor.submit(Operation::State).unwrap_err().status, 503);
        assert!(rx.try_recv().is_ok());
        assert!(actor.submit(Operation::State).is_ok());
        assert!(actor.shutdown());
        assert_eq!(actor.submit(Operation::State).unwrap_err().status, 503);
    }
    #[cfg(unix)]
    #[test]
    fn rejects_symlink_preview_database() {
        let temp = Temp::new();
        ensure_plain_directory(&temp.0).unwrap();
        let other = temp.0.join("fake-original.db");
        fs::write(&other, b"unrelated").unwrap();
        std::os::unix::fs::symlink(&other, temp.0.join(DB_NAME)).unwrap();
        assert!(Actor::start(temp.0.clone()).is_err());
        assert_eq!(fs::read(other).unwrap(), b"unrelated");
    }
}
