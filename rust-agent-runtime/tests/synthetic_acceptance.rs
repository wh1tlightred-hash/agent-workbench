//! Independent synthetic acceptance harness for the provisional alpha.6 umbrella CLI.
//! Public CLI acceptance for the actual bundled synthetic subprocess only.
//! Linux-only: Windows OwnedProcess and real adapter activation are deliberately
//! unsupported, as are a team DAG, live cancellation IPC, and real artifact handoff.
#![cfg(target_os = "linux")]
use serde_json::Value;
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

const LINE_LIMIT: usize = 512 * 1024;
const DEADLINE: Duration = Duration::from_secs(20);
static UNIQUE: AtomicU64 = AtomicU64::new(0);

struct Sandbox {
    root: PathBuf,
}
impl Sandbox {
    fn new() -> Self {
        let base = std::env::temp_dir();
        for _ in 0..64 {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos();
            let n = UNIQUE.fetch_add(1, Ordering::Relaxed);
            let root = base.join(format!(
                "awb-synthetic-acceptance-{}-{stamp}-{n}",
                std::process::id()
            ));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&root) {
                Ok(()) => return Self { root },
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("cannot create isolated acceptance fixture: {e}"),
            }
        }
        panic!("cannot allocate unique fixture root")
    }
    fn data_dir(&self) -> PathBuf {
        self.root.join("synthetic-data")
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        // This root was exclusively created by this test, and no externally
        // supplied path or symlink is followed by remove_dir_all.
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn read_bounded_line(reader: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            return if out.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unterminated response",
                ))
            };
        }
        let end = buffer.iter().position(|&b| b == b'\n');
        let count = end.map_or(buffer.len(), |p| p + 1);
        if count > LINE_LIMIT.saturating_sub(out.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "response exceeds test cap",
            ));
        }
        out.extend_from_slice(&buffer[..count]);
        reader.consume(count);
        if end.is_some() {
            return Ok(Some(out));
        }
    }
}

struct Session {
    child: Child,
    input: Option<ChildStdin>,
    responses: Receiver<Result<Value, String>>,
    stdout_thread: Option<thread::JoinHandle<()>>,
    stderr_thread: Option<thread::JoinHandle<()>>,
}
impl Session {
    fn spawn(binary: &Path, args: &[&str]) -> Self {
        assert!(binary.is_absolute(), "must use exact compiled fixture host");
        let mut cmd = Command::new(binary);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Host gets no inherited model credentials or user app configuration.
        cmd.env_clear();
        #[cfg(windows)]
        if let Some(value) = std::env::var_os("SystemRoot") {
            cmd.env("SystemRoot", value);
        }
        let mut child = cmd.spawn().expect("launch exact synthetic host");
        let input = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");
        let (tx, responses) = mpsc::sync_channel(16);
        let stdout_thread = thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            loop {
                let item = match read_bounded_line(&mut r) {
                    Ok(Some(bytes)) => serde_json::from_slice(&bytes)
                        .map_err(|e| format!("bad JSON output ({} bytes): {e}", bytes.len())),
                    Ok(None) => break,
                    Err(e) => {
                        let _ = tx.send(Err(format!("read response: {e}")));
                        break;
                    }
                };
                if tx.send(item).is_err() {
                    break;
                }
            }
        });
        let stderr_thread = thread::spawn(move || {
            // Drain to avoid a child blocking on a full pipe; do not capture or
            // expose arbitrary stderr. This is a synthetic-only invocation.
            let mut buffer = [0u8; 8192];
            loop {
                match stderr.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => (),
                }
            }
        });
        Self {
            child,
            input: Some(input),
            responses,
            stdout_thread: Some(stdout_thread),
            stderr_thread: Some(stderr_thread),
        }
    }
    fn receive(&self) -> Value {
        self.responses
            .recv_timeout(DEADLINE)
            .expect("host response (bounded time)")
            .expect("well-formed single JSON response")
    }
    fn request(&mut self, request: &Value) -> Value {
        let input = self.input.as_mut().expect("open fixture host input");
        serde_json::to_writer(&mut *input, request).expect("serialize synthetic request");
        input.write_all(b"\n").expect("send request line");
        input.flush().expect("flush request");
        self.receive()
    }
    fn finish(&mut self) -> bool {
        self.input.take();
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().expect("poll fixture host") {
                return status.success();
            }
            if start.elapsed() >= DEADLINE {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("fixture host failed to exit in bounded time");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.input.take();
        if matches!(self.child.try_wait(), Ok(None)) {
            // This object owns precisely the child it spawned, not any
            // installed Agent process. No global process-name termination.
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        // A test failure may leave a protocol reader blocked in a full
        // pipe/channel. Drop handles rather than an unbounded join; the
        // receiver is dropped immediately with this object.
        drop(self.stdout_thread.take());
        drop(self.stderr_thread.take());
    }
}

const CLIENT: &str = "0123456789abcdef0123456789abcdef";
const OTHER_CLIENT: &str = "fedcba9876543210fedcba9876543210";

fn event(value: &Value, name: &str) {
    assert_eq!(value["ok"], true, "{value}");
    assert_eq!(value["event"], name, "{value}");
}
fn refused(value: &Value, code: &str) {
    assert_eq!(value["ok"], false, "{value}");
    assert_eq!(value["event"], "error", "{value}");
    assert_eq!(value["error"], code, "{value}");
}
fn hex(s: &str, size: usize) {
    assert_eq!(s.len(), size);
    assert!(
        s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
}
fn text_field<'a>(v: &'a Value, name: &str) -> &'a str {
    v[name]
        .as_str()
        .unwrap_or_else(|| panic!("missing {name}: {v}"))
}
fn fresh(s: &mut Session, job: u32, attempt: u32, scenario: &str) -> Value {
    let response = s.request(
        &serde_json::json!({"op":"review","job_id":job,"attempt":attempt,"scenario":scenario}),
    );
    event(&response, "review");
    assert_eq!(response["job_id"], job);
    assert_eq!(response["attempt"], attempt);
    assert_eq!(response["scenario"], scenario);
    assert_eq!(response["process_spawned"], false);
    hex(text_field(&response, "approval_sha256"), 64);
    hex(text_field(&response, "work_sha256"), 64);
    hex(text_field(&response, "dispatch_id"), 32);
    response
}
fn execute(review: &Value, client: &str, seq: u64) -> Value {
    serde_json::json!({"op":"execute","approval_sha256":text_field(review,"approval_sha256"),"client_id":client,"reserve_seq":seq,"activate_seq":seq+1})
}
fn status(s: &mut Session) -> Value {
    let response = s.request(&serde_json::json!({"op":"status"}));
    event(&response, "status");
    response["view"].clone()
}
fn receipt(s: &mut Session, seq: u64) -> Value {
    let response =
        s.request(&serde_json::json!({"op":"receipt","client_id":CLIENT,"request_seq":seq}));
    event(&response, "receipt");
    response["status"].clone()
}
fn receipt_matches(r: &Value, client: &str, seq: u64, dispatch: &str, phase: &str, replayed: bool) {
    assert_eq!(r["client_id"], client, "{r}");
    assert_eq!(r["request_seq"], seq);
    assert_eq!(r["dispatch_id"], dispatch);
    assert_eq!(r["phase"]["phase"], phase);
    assert_eq!(r["replayed"], replayed);
}

struct Fixture {
    _sandbox: Sandbox,
    host: PathBuf,
    root: PathBuf,
    marker: Value,
}
impl Fixture {
    fn new() -> Self {
        let sb = Sandbox::new();
        let bin = sb.root.join("bin");
        fs::create_dir(&bin).expect("isolated binaries directory");
        // Cargo can hardlink target/debug binaries into deps. Copy the
        // actual built pair into this new, private directory to satisfy the
        // runtime's fixed-path and single-link fixture contract. Never
        // alter either Cargo's binary or a real installed Agent.
        let host = bin.join("awb-agent-runtime");
        let fake = bin.join("awb-mock-agent");
        fs::copy(env!("CARGO_BIN_EXE_awb-agent-runtime"), &host).expect("host built by Cargo");
        fs::copy(env!("CARGO_BIN_EXE_awb-mock-agent"), &fake).expect("fixture built by Cargo");
        let host = host.canonicalize().unwrap();
        let root = sb.data_dir();
        let mut init = Session::spawn(&host, &["init-synthetic", root.to_str().unwrap()]);
        let response = init.receive();
        event(&response, "initialized");
        assert!(init.finish(), "init failed");
        let marker = response["marker"].clone();
        assert_eq!(marker["format"], "awb-synthetic-runtime-v1");
        hex(text_field(&marker, "workspace_id"), 32);
        hex(text_field(&marker, "connector_sha256"), 64);
        assert_eq!(
            marker["fixture_sha256"],
            awb_agent_contract::sha256(&fs::read(&fake).expect("read exact bundled fixture"))
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(root.join("workspace.json")).unwrap())
                .unwrap(),
            marker
        );
        assert_eq!(fs::read_dir(root.join("artifacts")).unwrap().count(), 0);
        Self {
            _sandbox: sb,
            host,
            root,
            marker,
        }
    }
    fn start(&self) -> (Session, Value) {
        let s = Session::spawn(
            &self.host,
            &["synthetic-session", self.root.to_str().unwrap()],
        );
        let ready = s.receive();
        event(&ready, "ready");
        assert_eq!(ready["workspace_id"], self.marker["workspace_id"]);
        assert_eq!(ready["view"]["workspace"], self.marker["workspace_id"]);
        (s, ready["view"].clone())
    }
    fn artifacts(&self) -> Vec<PathBuf> {
        let mut result: Vec<_> = fs::read_dir(self.root.join("artifacts"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        result.sort();
        result
    }
    fn assert_result(&self, response: &Value, view: &Value, reviewed: &Value) -> Vec<u8> {
        let id = text_field(reviewed, "dispatch_id");
        assert_eq!(response["dispatch_id"], id);
        assert_eq!(
            response["phase"],
            serde_json::json!({"phase":"terminal","outcome":{"kind":"completed"}})
        );
        assert_eq!(
            response["process_spawned"], true,
            "actual owned synthetic child must start"
        );
        assert_eq!(response["root_exit_observed"], true);
        assert!(response["connector_error"].is_null());
        assert!(response["artifact_error"].is_null());
        let artifact = &response["artifact"];
        assert_eq!(artifact["relative_path"], format!("artifacts/{id}.json"));
        let path = self.root.join("artifacts").join(format!("{id}.json"));
        let metadata = fs::symlink_metadata(&path).unwrap();
        assert!(metadata.is_file() && !metadata.file_type().is_symlink());
        let bytes = fs::read(path).expect("result was durably published");
        assert_eq!(artifact["bytes"], bytes.len());
        assert!(
            bytes.len() < 16 * 1024,
            "synthetic result unexpectedly large"
        );
        let record: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(record["format"], "awb-synthetic-text-result-v1");
        assert_eq!(record["text"], "WORKBENCH_SYNTHETIC_OK");
        assert_eq!(record["identity"]["dispatch_id"], id);
        assert_eq!(record["identity"]["job_id"], reviewed["job_id"]);
        assert_eq!(record["identity"]["attempt"], reviewed["attempt"]);
        assert_eq!(
            record["identity"]["workspace_epoch"],
            self.marker["workspace_id"]
        );
        assert_eq!(record["identity"]["project_id"], "synthetic-project");
        assert_eq!(record["identity"]["goal_id"], "synthetic-goal");
        assert_eq!(record["identity"]["work_sha256"], reviewed["work_sha256"]);
        let content_hash = awb_agent_contract::sha256(text_field(&record, "text").as_bytes());
        assert_eq!(record["content_sha256"], content_hash);
        assert_eq!(artifact["content_sha256"], content_hash);
        assert_eq!(artifact["sha256"], awb_agent_contract::sha256(&bytes));
        let run = view["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["binding"]["identity"]["dispatch_id"] == id)
            .expect("durable matching run");
        assert_eq!(run["phase"], response["phase"]);
        assert_eq!(run["binding"]["identity"], record["identity"]);
        assert_eq!(run["launch_committed"], true);
        assert_eq!(run["running_observed"], true);
        assert_eq!(run["event_sha256"], record["event_sha256"]);
        hex(text_field(&record, "event_sha256"), 64);
        bytes
    }
}
fn exit_session(s: &mut Session) {
    event(&s.request(&serde_json::json!({"op":"exit"})), "bye");
    assert!(s.finish());
}

#[test]
fn explicit_approval_subprocess_result_receipt_replay_and_restart() {
    let f = Fixture::new();
    let (mut session, initial) = f.start();
    assert_eq!(initial["dispatch_commits"], 0);
    assert_eq!(initial["active_slots"], 0);
    assert_eq!(initial["runs"], serde_json::json!([]));
    let without_approval = serde_json::json!({"op":"execute","approval_sha256":"0".repeat(64),"client_id":CLIENT,"reserve_seq":1,"activate_seq":2});
    refused(&session.request(&without_approval), "fresh_review_required");
    refused(
        &session.request(
            &serde_json::json!({"op":"review","job_id":0,"attempt":1,"scenario":"success"}),
        ),
        "invalid_scope",
    );
    refused(&session.request(&serde_json::json!({"op":"review","job_id":1,"attempt":1,"scenario":"success","member_id":"unapproved-agent"})),"invalid_command");
    let old = fresh(&mut session, 1, 1, "failed");
    let reviewed = fresh(&mut session, 1, 1, "success");
    assert_ne!(old["approval_sha256"], reviewed["approval_sha256"]);
    refused(
        &session.request(&execute(&old, CLIENT, 1)),
        "approval_mismatch",
    );
    let mut wrong_sequence = execute(&reviewed, CLIENT, 1);
    wrong_sequence["activate_seq"] = serde_json::json!(3);
    refused(&session.request(&wrong_sequence), "invalid_sequence");
    assert_eq!(
        status(&mut session),
        initial,
        "review/failed submissions must not mutate ledger"
    );
    assert_eq!(
        receipt(&mut session, 1),
        serde_json::json!({"status":"unknown"})
    );

    let request = execute(&reviewed, CLIENT, 1);
    let first = session.request(&request);
    event(&first, "executed");
    let id = text_field(&reviewed, "dispatch_id");
    receipt_matches(&first["reserve_receipt"], CLIENT, 1, id, "reserved", false);
    receipt_matches(
        &first["activate_receipt"],
        CLIENT,
        2,
        id,
        "launch_committed",
        false,
    );
    let after = status(&mut session);
    assert_eq!(after["dispatch_commits"], 1);
    assert_eq!(after["active_slots"], 0);
    let bytes = f.assert_result(&first, &after, &reviewed);
    assert_eq!(f.artifacts().len(), 1);
    let replay = session.request(&request);
    event(&replay, "replayed");
    assert_eq!(replay["process_spawned"], false);
    assert_eq!(replay["dispatch_id"], id);
    receipt_matches(
        &replay["reserve_receipt"]["receipt"],
        CLIENT,
        1,
        id,
        "reserved",
        true,
    );
    receipt_matches(
        &replay["activate_receipt"]["receipt"],
        CLIENT,
        2,
        id,
        "launch_committed",
        true,
    );
    refused(
        &session.request(&execute(&reviewed, OTHER_CLIENT, 1)),
        "approval_already_used",
    );
    assert_eq!(status(&mut session), after);
    assert_eq!(fs::read(&f.artifacts()[0]).unwrap(), bytes);

    // The actual host ownership guard must refuse a competing session,
    // without recovering/mutating the live first session's ledger.
    let mut competing = Session::spawn(&f.host, &["synthetic-session", f.root.to_str().unwrap()]);
    refused(&competing.receive(), "workspace_open_failed");
    assert!(!competing.finish());
    assert_eq!(status(&mut session), after);
    exit_session(&mut session);
    let (mut reopened, view) = f.start();
    assert_eq!(view["dispatch_commits"], 1);
    assert_eq!(view["active_slots"], 0);
    assert_eq!(view["runs"], after["runs"]);
    assert!(view["owner_epoch"].as_u64().unwrap() > after["owner_epoch"].as_u64().unwrap());
    let r = receipt(&mut reopened, 1);
    assert_eq!(r["status"], "applied");
    receipt_matches(&r["receipt"], CLIENT, 1, id, "reserved", true);
    let r = receipt(&mut reopened, 2);
    assert_eq!(r["status"], "applied");
    receipt_matches(&r["receipt"], CLIENT, 2, id, "launch_committed", true);
    refused(&reopened.request(&request), "fresh_review_required");
    assert_eq!(status(&mut reopened), view);
    assert_eq!(f.artifacts().len(), 1);
    assert_eq!(fs::read(&f.artifacts()[0]).unwrap(), bytes);
    exit_session(&mut reopened);
}

#[test]
fn failed_run_retry_requires_fresh_review_and_new_receipt() {
    let f = Fixture::new();
    let (mut s, _) = f.start();
    let failed = fresh(&mut s, 8, 1, "failed");
    let first = s.request(&execute(&failed, CLIENT, 1));
    event(&first, "executed");
    assert_eq!(first["process_spawned"], true);
    assert_eq!(first["root_exit_observed"], true);
    assert_eq!(
        first["phase"],
        serde_json::json!({"phase":"terminal","outcome":{"kind":"failed","reason":"agent_error"}})
    );
    assert!(first["artifact"].is_null());
    assert!(!first.to_string().contains("SYNTHETIC_PRIVATE_DIAGNOSTIC"));
    assert!(f.artifacts().is_empty());
    refused(
        &s.request(&serde_json::json!({"op":"review","job_id":8,"attempt":1,"scenario":"success"})),
        "attempt_not_available",
    );
    exit_session(&mut s);
    let (mut s, old) = f.start();
    assert_eq!(old["active_slots"], 0);
    assert_eq!(old["dispatch_commits"], 1);
    refused(
        &s.request(&execute(&failed, CLIENT, 1)),
        "fresh_review_required",
    );
    let reviewed = fresh(&mut s, 8, 2, "success");
    assert_ne!(reviewed["dispatch_id"], failed["dispatch_id"]);
    refused(
        &s.request(&execute(&reviewed, CLIENT, 1)),
        "request_key_not_new",
    );
    let next = s.request(&execute(&reviewed, CLIENT, 3));
    event(&next, "executed");
    let view = status(&mut s);
    assert_eq!(view["dispatch_commits"], 2);
    assert_eq!(view["active_slots"], 0);
    assert_eq!(view["runs"].as_array().unwrap().len(), 2);
    assert_eq!(f.artifacts().len(), 1);
    f.assert_result(&next, &view, &reviewed);
    exit_session(&mut s);
}

fn uncertain_recovery(scenario: &str, reason: &str) {
    let f = Fixture::new();
    let (mut s, _) = f.start();
    let reviewed = fresh(&mut s, 3, 1, scenario);
    let request = execute(&reviewed, CLIENT, 1);
    let result = s.request(&request);
    event(&result, "executed");
    assert_eq!(result["process_spawned"], true);
    assert_eq!(result["phase"]["phase"], "unknown");
    assert_eq!(result["phase"]["reason"], reason);
    assert!(result["artifact"].is_null());
    assert!(f.artifacts().is_empty());
    let view = status(&mut s);
    assert_eq!(view["active_slots"], 1);
    assert_eq!(view["dispatch_commits"], 1);
    let replay = s.request(&request);
    event(&replay, "replayed");
    assert_eq!(replay["process_spawned"], false);
    refused(
        &s.request(&serde_json::json!({"op":"review","job_id":3,"attempt":2,"scenario":"success"})),
        "attempt_not_available",
    );
    assert_eq!(status(&mut s), view);
    exit_session(&mut s);
    let (mut s, recovered) = f.start();
    assert_eq!(recovered["active_slots"], 1);
    assert_eq!(recovered["dispatch_commits"], 1);
    assert_eq!(recovered["runs"], view["runs"]);
    assert_eq!(receipt(&mut s, 2)["status"], "applied");
    refused(&s.request(&request), "fresh_review_required");
    refused(
        &s.request(&serde_json::json!({"op":"review","job_id":3,"attempt":2,"scenario":"success"})),
        "attempt_not_available",
    );
    assert_eq!(status(&mut s), recovered);
    assert!(f.artifacts().is_empty());
    // No API currently reconciles Unknown, so asserting that an automatically
    // retried second process starts would fabricate a feature. The slot
    // remains held and explicit attempts are denied until a future trusted
    // reconciliation endpoint exists.
    exit_session(&mut s);
}
#[test]
fn timeout_is_unknown_and_never_automatically_relaunched() {
    uncertain_recovery("timeout", "timed_out");
}
#[test]
fn malformed_event_is_unknown_and_never_published() {
    uncertain_recovery("malformed", "protocol_violation");
}

#[test]
fn bounded_command_rejected_without_launch_or_mutated_result() {
    let f = Fixture::new();
    let (mut s, initial) = f.start();
    let invalid = serde_json::json!({"op":"review","job_id":1,"attempt":1,"scenario":"success","extra":"x".repeat(32*1024)});
    refused(&s.request(&invalid), "request_too_large_or_unterminated");
    assert!(!s.finish());
    let (mut s, recovered) = f.start();
    assert_eq!(recovered["dispatch_commits"], 0);
    assert_eq!(recovered["active_slots"], 0);
    assert_eq!(recovered["runs"], initial["runs"]);
    assert!(f.artifacts().is_empty());
    exit_session(&mut s);
}

#[test]
fn exhausted_capacity_has_no_receipts_and_retry_must_reconcile_not_report_success() {
    let f = Fixture::new();
    let (mut s, _) = f.start();
    // Two distinct synthetic malformed runs settle Unknown, each retaining
    // one of the two available slots. They must not publish any artifact.
    for (job, seq) in [(1, 1), (2, 3)] {
        let reviewed = fresh(&mut s, job, 1, "malformed");
        let result = s.request(&execute(&reviewed, CLIENT, seq));
        event(&result, "executed");
        assert_eq!(result["process_spawned"], true);
        assert_eq!(result["phase"]["phase"], "unknown");
        assert_eq!(result["phase"]["reason"], "protocol_violation");
        assert!(result["artifact"].is_null());
    }
    let full = status(&mut s);
    assert_eq!(full["active_slots"], 2);
    assert_eq!(full["dispatch_commits"], 2);
    assert_eq!(full["runs"].as_array().unwrap().len(), 2);
    assert!(f.artifacts().is_empty());
    let reviewed = fresh(&mut s, 3, 1, "success");
    let third = execute(&reviewed, CLIENT, 5);
    let initial = s.request(&third);
    refused(&initial, "reserve_failed_check_receipt");
    assert_eq!(receipt(&mut s, 5), serde_json::json!({"status":"unknown"}));
    assert_eq!(receipt(&mut s, 6), serde_json::json!({"status":"unknown"}));
    assert_eq!(status(&mut s), full);
    let replay = s.request(&third);
    assert_eq!(
        replay["ok"], false,
        "uncommitted dispatch must never report success: {replay}"
    );
    assert_eq!(replay["event"], "reconcile_required");
    assert_eq!(replay["error"], "dispatch_not_fully_receipted");
    assert_eq!(replay["process_spawned"], false);
    assert_eq!(replay["dispatch_id"], reviewed["dispatch_id"]);
    assert_eq!(
        replay["reserve_receipt"],
        serde_json::json!({"status":"unknown"})
    );
    assert_eq!(
        replay["activate_receipt"],
        serde_json::json!({"status":"unknown"})
    );
    assert_eq!(status(&mut s), full);
    assert!(f.artifacts().is_empty());
    exit_session(&mut s);
}
