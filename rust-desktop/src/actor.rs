//! Dedicated single-writer actor shared by native IPC and local unit tests.
//! It alone owns Store/Workspace. No network, external processes or provider calls.
use agent_workbench::{
    host_lock::{HostLockError, HostOwnership},
    service::{
        MutationRoute, ServiceError, WorkspaceInstance, apply_json_idempotent,
        lookup_receipt_current, state_json_current, state_response,
    },
    store::{Store, StoreError},
    workspace::{Workspace, load_workspace_recover},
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
    pub definitive_rejection: bool,
}
impl BridgeError {
    pub fn new(status: u16, error: impl Into<String>) -> Self {
        Self {
            status,
            error: error.into(),
            definitive_rejection: false,
        }
    }
    fn unreachable_actor() -> Self {
        Self::new(503, "本地工作台暂不可用，请重新打开预览。")
    }
}
impl From<ServiceError> for BridgeError {
    fn from(e: ServiceError) -> Self {
        Self {
            status: e.status_code(),
            error: e.message().into(),
            definitive_rejection: e.is_definitive_rejection(),
        }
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
        workspace_instance: Option<String>,
        client_id: Option<String>,
        request_seq: Option<u64>,
    },
    Receipt {
        workspace_instance: Option<String>,
        client_id: String,
        request_seq: u64,
    },
}
type Reply = Result<Value, BridgeError>;
struct Message {
    operation: Operation,
    reply: oneshot::Sender<Reply>,
}

struct Control {
    tx: Option<SyncSender<Message>>,
    worker: Worker,
}
enum Worker {
    Running(JoinHandle<()>),
    Drained,
    Failed,
}
#[must_use]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShutdownStatus {
    Drained,
    TimedOut,
    Failed,
}
impl Control {
    fn shutdown_step(&mut self) -> Option<ShutdownStatus> {
        self.tx.take();
        match &self.worker {
            Worker::Drained => Some(ShutdownStatus::Drained),
            Worker::Failed => Some(ShutdownStatus::Failed),
            Worker::Running(handle) if !handle.is_finished() => None,
            Worker::Running(_) => {
                let prior = std::mem::replace(&mut self.worker, Worker::Failed);
                if let Worker::Running(handle) = prior
                    && handle.join().is_ok()
                {
                    self.worker = Worker::Drained;
                    Some(ShutdownStatus::Drained)
                } else {
                    Some(ShutdownStatus::Failed)
                }
            }
        }
    }
}
pub struct Actor {
    control: Mutex<Control>,
    instance: WorkspaceInstance,
}

impl Actor {
    /// Caller supplies an independent native preview directory. It cannot be
    /// supplied by an IPC command and is never the original C# data directory.
    pub fn start(data_dir: PathBuf) -> Result<Self, BridgeError> {
        let instance = WorkspaceInstance::new()
            .map_err(|_| BridgeError::new(500, "无法初始化本地工作台实例。"))?;
        let worker_instance = instance.clone();
        let (tx, rx) = mpsc::sync_channel(CAPACITY);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("workbench-native-store".into())
            .spawn(move || {
                match initialize(&data_dir) {
                    Ok(mut resources) => {
                        // The OS file lock remains held as long as the store actor lives.
                        if ready_tx.send(Ok(())).is_err() {
                            return;
                        }
                        serve(
                            rx,
                            &mut resources.store,
                            &mut resources.state,
                            &worker_instance,
                        );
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
                    worker: Worker::Running(worker),
                }),
                instance,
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
        if let Operation::Mutate {
            route,
            payload,
            workspace_instance,
            client_id,
            request_seq,
        } = &operation
        {
            self.instance.require(workspace_instance.as_deref())?;
            if payload.len() > route.max_body() {
                return Err(ServiceError::BodyTooLargeUnknown.into());
            }
            require_bounded_request_metadata(client_id.as_deref(), *request_seq)?;
        }
        if let Operation::Receipt {
            workspace_instance,
            client_id,
            request_seq,
        } = &operation
        {
            self.instance.require(workspace_instance.as_deref())?;
            require_bounded_request_metadata(Some(client_id), Some(*request_seq))?;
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
    pub fn shutdown(&self) -> ShutdownStatus {
        self.shutdown_for(SHUTDOWN_GRACE)
    }
    fn shutdown_for(&self, grace: Duration) -> ShutdownStatus {
        let started = Instant::now();
        loop {
            match self.control.lock() {
                Ok(mut control) => {
                    if let Some(result) = control.shutdown_step() {
                        return result;
                    }
                }
                Err(_) => return ShutdownStatus::Failed,
            }
            // Leave the mutex unlocked while waiting; never lose the join handle.
            let remaining = grace.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return ShutdownStatus::TimedOut;
            }
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }
}
// Do not retain unbounded metadata in the queue. The service is semantic authority.
fn require_bounded_request_metadata(
    client_id: Option<&str>,
    seq: Option<u64>,
) -> Result<(), BridgeError> {
    if !client_id.is_some_and(|id| id.len() == 32) || seq.is_none_or(|n| n == 0) {
        return Err(BridgeError::new(
            400,
            "需要 32 位小写十六进制客户端标识和非零请求序号。",
        ));
    }
    Ok(())
}
impl Drop for Actor {
    fn drop(&mut self) {
        if self.control.get_mut().is_ok_and(|c| c.tx.is_some()) {
            let _ = self.shutdown();
        }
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
// Fields drop in declaration order: Store closes before either guard.
struct NativeResources {
    store: Store,
    state: Workspace,
    _legacy_lock: File,
    _ownership: HostOwnership,
}
fn initialize(dir: &Path) -> Result<NativeResources, BridgeError> {
    let generic = || BridgeError::new(500, "无法打开独立 Rust 桌面预览数据。");
    ensure_plain_directory(dir).map_err(|_| generic())?;
    let ownership = HostOwnership::acquire(dir.join(DB_NAME)).map_err(|error| match error {
        HostLockError::Busy => BridgeError::new(409, "已有一个 Rust 工作台宿主正在使用数据。"),
        _ => generic(),
    })?;
    // Also hold the old native-only lock for compatibility with older native binaries.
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
    let mut store=Store::open(ownership.db_path()).map_err(|error|match error{
        StoreError::IncompleteInitialization=>BridgeError::new(500,"预览数据库是空文件，可能由上次中断的初始化产生。原文件未被覆盖，请核对并手动移开空文件，或选择新的 QA 标识。"),
        _=>generic(),
    })?;
    let state = load_workspace_recover(&mut store).map_err(|_| generic())?;
    Ok(NativeResources {
        store,
        state,
        _legacy_lock: lock,
        _ownership: ownership,
    })
}
fn timestamp() -> Result<i64, BridgeError> {
    let d = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| BridgeError::new(400, "系统时间无效"))?;
    i64::try_from(d.as_millis()).map_err(|_| BridgeError::new(400, "系统时间超出范围"))
}
fn execute(
    op: Operation,
    store: &mut Store,
    state: &mut Workspace,
    instance: &WorkspaceInstance,
) -> Reply {
    match op {
        Operation::State => state_json_current(store, state, instance).map_err(BridgeError::from),
        Operation::Receipt {
            workspace_instance,
            client_id,
            request_seq,
        } => {
            instance.require(workspace_instance.as_deref())?;
            let receipt = lookup_receipt_current(store, state, &client_id, request_seq)?;
            serde_json::to_value(receipt).map_err(|_| BridgeError::new(500, "无法序列化回执"))
        }
        Operation::Mutate {
            route,
            payload,
            workspace_instance,
            client_id,
            request_seq,
        } => {
            instance.require(workspace_instance.as_deref())?;
            let client = client_id.ok_or_else(|| BridgeError::new(400, "缺少客户端请求编号"))?;
            let seq = request_seq.ok_or_else(|| BridgeError::new(400, "缺少请求序号"))?;
            // Invalid clocks reject new edits via service; prior committed replays do not need time.
            let ts = if route == MutationRoute::MilestoneEdit {
                timestamp().unwrap_or(-1)
            } else {
                0
            };
            let receipt =
                apply_json_idempotent(store, state, route, payload.as_bytes(), ts, &client, seq)?;
            serde_json::to_value(state_response(state, instance).with_receipt(receipt))
                .map_err(|_| BridgeError::new(500, "无法序列化本地状态与回执"))
        }
    }
}
fn serve(
    rx: Receiver<Message>,
    store: &mut Store,
    state: &mut Workspace,
    instance: &WorkspaceInstance,
) {
    for message in rx {
        let result = execute(message.operation, store, state, instance);
        let _ = message.reply.send(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static REQUEST_NEXT: AtomicU64 = AtomicU64::new(1);
    const CLIENT: &str = "0123456789abcdef0123456789abcdef";
    fn seq() -> u64 {
        REQUEST_NEXT.fetch_add(1, Ordering::Relaxed)
    }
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
        let mut body = payload.to_owned();
        if matches!(
            route,
            MutationRoute::GoalCreate | MutationRoute::TeamConfigure
        ) && let Ok(mut value) = serde_json::from_str::<Value>(payload)
            && let Some(object) = value.as_object_mut()
        {
            let key = if route == MutationRoute::GoalCreate {
                "expected_team_version"
            } else {
                "expected_version"
            };
            if !object.contains_key(key) {
                object.insert(
                    key.into(),
                    call(actor, Operation::State)?["team_version"].clone(),
                );
            }
            body = serde_json::to_string(&value).unwrap();
        }
        call(
            actor,
            Operation::Mutate {
                route,
                payload: body,
                workspace_instance: Some(actor.instance.as_str().into()),
                client_id: Some(CLIENT.into()),
                request_seq: Some(seq()),
            },
        )
    }
    fn without_instance(mut value: Value) -> Value {
        assert!(
            value
                .as_object_mut()
                .unwrap()
                .remove("workspace_instance")
                .is_some()
        );
        value.as_object_mut().unwrap().remove("mutation_receipt");
        value
    }
    #[test]
    fn stale_or_missing_instance_cannot_mutate_reopened_or_other_workspace() {
        let first = Temp::new();
        let a = Actor::start(first.0.clone()).unwrap();
        let old = call(&a, Operation::State).unwrap()["workspace_instance"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(a.shutdown(), ShutdownStatus::Drained);
        let b = Actor::start(first.0.clone()).unwrap();
        let other = Temp::new();
        let c = Actor::start(other.0.clone()).unwrap();
        for actor in [&b, &c] {
            let before = call(actor, Operation::State).unwrap();
            assert_ne!(before["workspace_instance"], old);
            for presented in [None, Some(old.clone()), Some(String::new())] {
                let error = call(
                    actor,
                    Operation::Mutate {
                        route: MutationRoute::GoalCreate,
                        payload: r#"{"title":"陈旧页面"}"#.into(),
                        workspace_instance: presented,
                        client_id: Some(CLIENT.into()),
                        request_seq: Some(seq()),
                    },
                )
                .unwrap_err();
                assert_eq!(error.status, 409);
                assert_eq!(call(actor, Operation::State).unwrap(), before);
            }
        }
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
        assert_eq!(a.shutdown(), ShutdownStatus::Drained);
        assert_eq!(call(&a, Operation::State).unwrap_err().status, 503);
        let b = Actor::start(temp.0.clone()).unwrap();
        let reopened = call(&b, Operation::State).unwrap();
        assert_ne!(
            reopened["workspace_instance"],
            finished["workspace_instance"]
        );
        assert_eq!(without_instance(reopened), without_instance(finished));
        assert_eq!(b.shutdown(), ShutdownStatus::Drained);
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
                payload: r#"{"title":"关闭前接受","expected_team_version":0}"#.into(),
                workspace_instance: Some(a.instance.as_str().into()),
                client_id: Some(CLIENT.into()),
                request_seq: Some(seq()),
            })
            .unwrap();
        assert_eq!(a.shutdown(), ShutdownStatus::Drained);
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
                worker: Worker::Drained,
            }),
            instance: WorkspaceInstance::new().unwrap(),
        };
        let mut pending = Vec::new();
        for _ in 0..CAPACITY {
            pending.push(actor.submit(Operation::State).unwrap());
        }
        assert_eq!(actor.submit(Operation::State).unwrap_err().status, 503);
        assert!(rx.try_recv().is_ok());
        assert!(actor.submit(Operation::State).is_ok());
        assert_eq!(actor.shutdown(), ShutdownStatus::Drained);
        assert_eq!(actor.submit(Operation::State).unwrap_err().status, 503);
    }
    #[test]
    fn interrupted_empty_native_database_is_preserved_and_explained() {
        let temp = Temp::new();
        ensure_plain_directory(&temp.0).unwrap();
        fs::write(temp.0.join(DB_NAME), []).unwrap();
        let error = match Actor::start(temp.0.clone()) {
            Ok(_) => panic!("empty file overwritten"),
            Err(e) => e,
        };
        assert_eq!(error.status, 500);
        assert!(error.error.contains("空文件"));
        assert_eq!(fs::metadata(temp.0.join(DB_NAME)).unwrap().len(), 0);
    }
    #[test]
    fn native_actor_and_http_style_guard_share_the_same_ownership() {
        let temp = Temp::new();
        ensure_plain_directory(&temp.0).unwrap();
        let guard = HostOwnership::acquire(temp.0.join(DB_NAME)).unwrap();
        let rejected = match Actor::start(temp.0.clone()) {
            Ok(_) => panic!("native actor bypassed shared owner"),
            Err(e) => e,
        };
        assert_eq!(rejected.status, 409);
        assert!(!temp.0.join(DB_NAME).exists());
        drop(guard);
        let actor = Actor::start(temp.0.clone()).unwrap();
        let before = call(&actor, Operation::State).unwrap();
        assert!(matches!(
            HostOwnership::acquire(temp.0.join(".").join(DB_NAME)),
            Err(HostLockError::Busy)
        ));
        assert_eq!(call(&actor, Operation::State).unwrap(), before);
        assert_eq!(actor.shutdown(), ShutdownStatus::Drained);
        assert!(HostOwnership::acquire(temp.0.join(DB_NAME)).is_ok());
    }
    #[test]
    fn bridge_error_preserves_definitive_domain_conflicts_only() {
        for (service, definite) in [
            (ServiceError::RejectedConflict("domain".into()), true),
            (ServiceError::Conflict("stale/collision".into()), false),
            (ServiceError::StorageUncertain("storage".into()), false),
            (ServiceError::BodyTooLarge, true),
            (ServiceError::BodyTooLargeUnknown, false),
        ] {
            let bridge = BridgeError::from(service);
            assert_eq!(bridge.definitive_rejection, definite);
            assert_eq!(
                serde_json::to_value(bridge).unwrap()["definitive_rejection"],
                definite
            );
        }
        assert!(!BridgeError::unreachable_actor().definitive_rejection);
    }
    #[test]
    fn reopening_recovers_inflight_execution_without_redispatch() {
        let temp = Temp::new();
        let a = Actor::start(temp.0.clone()).unwrap();
        mutate(&a, MutationRoute::GoalCreate, r#"{"title":"恢复执行"}"#).unwrap();
        mutate(
            &a,
            MutationRoute::ExecutionCommand,
            r#"{"goal_id":1,"command_id":1,"action":"start"}"#,
        )
        .unwrap();
        let running = mutate(
            &a,
            MutationRoute::ExecutionCommand,
            r#"{"goal_id":1,"command_id":2,"action":"claim"}"#,
        )
        .unwrap();
        assert_eq!(running["goals"][0]["jobs"][0]["state"], "running");
        assert_eq!(running["goals"][0]["jobs"][0]["attempt"], 1);
        assert_eq!(a.shutdown(), ShutdownStatus::Drained);
        let b = Actor::start(temp.0.clone()).unwrap();
        let recovered = call(&b, Operation::State).unwrap();
        assert_eq!(recovered["goals"][0]["jobs"][0]["state"], "stopped");
        assert_eq!(recovered["goals"][0]["jobs"][0]["attempt"], 1);
        assert!(
            recovered["goals"][0]["jobs"]
                .as_array()
                .unwrap()
                .iter()
                .all(|j| j["state"] != "running")
        );
        assert_eq!(b.shutdown(), ShutdownStatus::Drained);
        let c = Actor::start(temp.0.clone()).unwrap();
        let reopened = call(&c, Operation::State).unwrap();
        assert_ne!(
            reopened["workspace_instance"],
            recovered["workspace_instance"]
        );
        assert_eq!(without_instance(reopened), without_instance(recovered));
    }
    fn actor_with_test_worker(worker_fn: impl FnOnce() + Send + 'static) -> Actor {
        let (tx, rx) = mpsc::sync_channel(CAPACITY);
        Actor {
            control: Mutex::new(Control {
                tx: Some(tx),
                worker: Worker::Running(thread::spawn(move || {
                    let _queue = rx;
                    worker_fn();
                })),
            }),
            instance: WorkspaceInstance::new().unwrap(),
        }
    }
    #[test]
    fn timeout_keeps_worker_for_retry_and_never_reopens_admission() {
        let (release, gate) = mpsc::channel();
        let actor = actor_with_test_worker(move || {
            let _ = gate.recv();
        });
        for _ in 0..2 {
            assert_eq!(actor.shutdown_for(Duration::ZERO), ShutdownStatus::TimedOut);
            assert!(matches!(
                actor.control.lock().unwrap().worker,
                Worker::Running(_)
            ));
            assert_eq!(actor.submit(Operation::State).unwrap_err().status, 503);
        }
        release.send(()).unwrap();
        assert_eq!(actor.shutdown(), ShutdownStatus::Drained);
        assert_eq!(actor.shutdown_for(Duration::ZERO), ShutdownStatus::Drained);
    }
    #[test]
    fn worker_failure_remains_failed_on_later_shutdowns() {
        let actor = actor_with_test_worker(|| panic!("synthetic worker failure"));
        assert_eq!(actor.shutdown(), ShutdownStatus::Failed);
        assert_eq!(actor.shutdown_for(Duration::ZERO), ShutdownStatus::Failed);
        assert_eq!(actor.submit(Operation::State).unwrap_err().status, 503);
    }
    #[test]
    fn native_receipt_replay_is_persistent_and_scoped_to_current_instance() {
        let temp = Temp::new();
        let a = Actor::start(temp.0.clone()).unwrap();
        let old_instance = a.instance.as_str().to_owned();
        let create = |instance: &str, payload: &str| Operation::Mutate {
            route: MutationRoute::GoalCreate,
            payload: payload.into(),
            workspace_instance: Some(instance.into()),
            client_id: Some(CLIENT.into()),
            request_seq: Some(1),
        };
        let receipt = |instance: Option<&str>, request_seq| Operation::Receipt {
            workspace_instance: instance.map(str::to_owned),
            client_id: CLIENT.into(),
            request_seq,
        };
        let payload = r#"{"title":"仅创建一次","expected_team_version":0}"#;
        let before = call(&a, Operation::State).unwrap();
        assert!(before.get("request_ledger").is_none());
        assert_eq!(
            call(&a, receipt(Some(&old_instance), 1)).unwrap()["status"],
            "unknown"
        );
        drop(a.submit(create(&old_instance, payload)).unwrap());
        let status = call(&a, receipt(Some(&old_instance), 1)).unwrap();
        assert_eq!(status["status"], "applied");
        assert_eq!(status["receipt"]["created_goal_id"], 1);
        assert_eq!(status["route"], "goal_create");
        assert_eq!(status["request_sha256"].as_str().unwrap().len(), 64);
        let oversized = format!(
            "{}{}",
            payload,
            " ".repeat(MutationRoute::GoalCreate.max_body())
        );
        let rejected = call(&a, create(&old_instance, &oversized)).unwrap_err();
        assert_eq!(rejected.status, 413);
        assert!(!rejected.definitive_rejection);
        assert_eq!(call(&a, receipt(Some(&old_instance), 1)).unwrap(), status);
        let state = call(&a, create(&old_instance, payload)).unwrap();
        assert_eq!(state["mutation_receipt"]["replayed"], true);
        assert_eq!(state["goals"].as_array().unwrap().len(), 1);
        assert_eq!(
            call(
                &a,
                create(
                    &old_instance,
                    r#"{"title":"冲突","expected_team_version":0}"#
                )
            )
            .unwrap_err()
            .status,
            409
        );
        assert_eq!(a.shutdown(), ShutdownStatus::Drained);
        let b = Actor::start(temp.0.clone()).unwrap();
        assert_ne!(b.instance.as_str(), old_instance);
        assert_eq!(
            call(&b, receipt(Some(&old_instance), 1))
                .unwrap_err()
                .status,
            409
        );
        assert_eq!(call(&b, receipt(None, 1)).unwrap_err().status, 409);
        assert_eq!(
            call(&b, receipt(Some(b.instance.as_str()), 1)).unwrap(),
            status
        );
        let replayed = call(&b, create(b.instance.as_str(), payload)).unwrap();
        assert_eq!(replayed["mutation_receipt"]["created_goal_id"], 1);
        assert_eq!(replayed["mutation_receipt"]["replayed"], true);
        assert_eq!(replayed["goals"].as_array().unwrap().len(), 1);
        assert!(replayed.get("request_ledger").is_none());
    }
    #[test]
    fn missing_oversized_or_malformed_request_metadata_never_mutates() {
        let temp = Temp::new();
        let actor = Actor::start(temp.0.clone()).unwrap();
        let before = call(&actor, Operation::State).unwrap();
        for (id, seq) in [
            (None, Some(1)),
            (Some(CLIENT.to_owned()), None),
            (Some(CLIENT.to_owned()), Some(0)),
            (Some("a".repeat(33)), Some(1)),
            (Some("F".repeat(32)), Some(1)),
        ] {
            let op = Operation::Mutate {
                route: MutationRoute::GoalCreate,
                payload: r#"{"title":"拒绝","expected_team_version":0}"#.into(),
                workspace_instance: Some(actor.instance.as_str().into()),
                client_id: id,
                request_seq: seq,
            };
            assert_eq!(call(&actor, op).unwrap_err().status, 400);
        }
        for (id, seq) in [("a".repeat(33), 1), ("F".repeat(32), 1), (CLIENT.into(), 0)] {
            let op = Operation::Receipt {
                workspace_instance: Some(actor.instance.as_str().into()),
                client_id: id,
                request_seq: seq,
            };
            assert_eq!(call(&actor, op).unwrap_err().status, 400);
        }
        assert_eq!(call(&actor, Operation::State).unwrap(), before);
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
