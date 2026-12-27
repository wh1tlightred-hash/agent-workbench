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
        Self::new_mode(false)
    }
    fn new_dag() -> Self {
        Self::new_mode(true)
    }
    fn new_mode(dag: bool) -> Self {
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
        let mode = if dag {
            "init-synthetic-dag"
        } else {
            "init-synthetic"
        };
        let mut init = Session::spawn(&host, &[mode, root.to_str().unwrap()]);
        let response = init.receive();
        event(&response, "initialized");
        assert!(init.finish(), "init failed");
        let marker = response["marker"].clone();
        assert_eq!(
            marker["format"],
            if dag {
                "awb-synthetic-dag-v1"
            } else {
                "awb-synthetic-runtime-v1"
            }
        );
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
        assert_eq!(response["cleanup_root_reaped"], true);
        assert!(matches!(
            response["cleanup_group_signal"].as_str(),
            Some("signal_request_accepted" | "group_absent")
        ));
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
        assert_eq!(run["running_state_committed"], true);
        assert!(
            run.get("running_observed").is_none(),
            "commit is not proof of actual process observation"
        );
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
    assert_eq!(result["cleanup_root_reaped"], true);
    assert!(matches!(
        result["cleanup_group_signal"].as_str(),
        Some("signal_request_accepted" | "group_absent")
    ));
    if scenario == "timeout" {
        assert_eq!(
            result["root_exit_observed"], false,
            "cleanup reaping is not a natural exit observation"
        );
    }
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
fn exhausted_capacity_preflight_consumes_neither_attempt_nor_receipts() {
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
    refused(&initial, "reservation_unavailable");
    assert_eq!(receipt(&mut s, 5), serde_json::json!({"status":"unknown"}));
    assert_eq!(receipt(&mut s, 6), serde_json::json!({"status":"unknown"}));
    assert_eq!(status(&mut s), full);
    // Preflight refusal is definitive and non-consuming. Repeating the same
    // request still fails without claiming success or binding a fake receipt.
    let replay = s.request(&third);
    refused(&replay, "reservation_unavailable");
    assert_eq!(receipt(&mut s, 5), serde_json::json!({"status":"unknown"}));
    assert_eq!(receipt(&mut s, 6), serde_json::json!({"status":"unknown"}));
    assert_eq!(status(&mut s), full);
    // Same attempt can be reviewed again; deterministic preflight must not
    // advance the in-memory catalog watermark or consume the request key.
    let again = fresh(&mut s, 3, 1, "success");
    assert_ne!(again["approval_sha256"], reviewed["approval_sha256"]);
    refused(&s.request(&third), "approval_mismatch");
    refused(
        &s.request(&execute(&again, CLIENT, 5)),
        "reservation_unavailable",
    );
    assert_eq!(receipt(&mut s, 5), serde_json::json!({"status":"unknown"}));
    assert_eq!(receipt(&mut s, 6), serde_json::json!({"status":"unknown"}));
    assert_eq!(status(&mut s), full);
    assert!(f.artifacts().is_empty());
    exit_session(&mut s);
}

#[test]
fn completed_job_cannot_be_dispatched_again_without_a_fresh_job() {
    let f = Fixture::new();
    let (mut s, _) = f.start();
    let reviewed = fresh(&mut s, 13, 1, "success");
    let original = s.request(&execute(&reviewed, CLIENT, 1));
    event(&original, "executed");
    assert_eq!(original["process_spawned"], true);
    let before = status(&mut s);
    let bytes = f.assert_result(&original, &before, &reviewed);
    for attempt in [1, 2, 17] {
        let deny = s.request(
            &serde_json::json!({"op":"review","job_id":13,"attempt":attempt,"scenario":"success"}),
        );
        assert_eq!(deny["ok"], false, "completed task is not retryable: {deny}");
        refused(&deny, "attempt_not_available");
    }
    assert_eq!(status(&mut s), before);
    exit_session(&mut s);
    let (mut s, reopened) = f.start();
    let deny =
        s.request(&serde_json::json!({"op":"review","job_id":13,"attempt":2,"scenario":"success"}));
    assert_eq!(
        deny["ok"], false,
        "completed task is not retryable after reopen: {deny}"
    );
    refused(&deny, "attempt_not_available");
    assert_eq!(status(&mut s), reopened);
    assert_eq!(f.artifacts().len(), 1);
    assert_eq!(fs::read(f.artifacts().first().unwrap()).unwrap(), bytes);
    // A new explicitly reviewed job is a different intent, not a retry of
    // a completed job. Demonstrate that the same host remains usable.
    let next = fresh(&mut s, 14, 1, "success");
    let completed = s.request(&execute(&next, CLIENT, 3));
    event(&completed, "executed");
    let after = status(&mut s);
    assert_eq!(after["dispatch_commits"], 2);
    f.assert_result(&completed, &after, &next);
    assert_eq!(f.artifacts().len(), 2);
    exit_session(&mut s);
}

#[test]
fn nonprivate_workspace_objects_are_refused_without_recovery() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let (mut s, before) = f.start();
    exit_session(&mut s);
    // All objects belong exclusively to this disposable fixture; no real
    // profile or unrelated filesystem permission is touched.
    let database = f.root.join("ledger.sqlite");
    let marker = f.root.join("workspace.json");
    let db = fs::read(&database).unwrap();
    let mark = fs::read(&marker).unwrap();
    for object in [
        f.root.clone(),
        f.root.join("fixture-workdir"),
        f.root.join("artifacts"),
        marker.clone(),
        database.clone(),
        f.root.join("ledger.sqlite.awb-host.lock"),
    ] {
        let metadata = fs::symlink_metadata(&object).unwrap();
        let old = metadata.permissions();
        let widened = fs::Permissions::from_mode(if metadata.is_dir() { 0o755 } else { 0o644 });
        fs::set_permissions(&object, widened).unwrap();
        let mut opened = Session::spawn(&f.host, &["synthetic-session", f.root.to_str().unwrap()]);
        let result = opened.receive();
        // Restore the precise original permission before asserting, including
        // on regression failure, so cleanup never runs in a widened directory.
        let rejected = if result["ok"] == false {
            !opened.finish()
        } else {
            exit_session(&mut opened);
            false
        };
        fs::set_permissions(&object, old).unwrap();
        assert!(
            rejected,
            "workspace opened with nonprivate object {}: {result}",
            object.file_name().unwrap().to_string_lossy()
        );
        refused(&result, "workspace_open_failed");
        assert_eq!(
            fs::read(&database).unwrap(),
            db,
            "refusal must not trigger recovery"
        );
        assert_eq!(fs::read(&marker).unwrap(), mark);
        assert!(f.artifacts().is_empty());
    }
    let (mut s, after) = f.start();
    assert_eq!(
        after["owner_epoch"].as_u64().unwrap(),
        before["owner_epoch"].as_u64().unwrap() + 1,
        "attempted nonprivate opens must not recover ledger"
    );
    assert_eq!(after["dispatch_commits"], 0);
    assert_eq!(after["runs"], before["runs"]);
    exit_session(&mut s);
}

fn dag_review_request(job: u32, attempt: u32, scenario: &str) -> Value {
    serde_json::json!({"op":"review","job_id":job,"attempt":attempt,"scenario":scenario})
}
fn dag_assert_start(f: &Fixture, view: &Value) {
    assert_eq!(view["dispatch_commits"], 0);
    assert_eq!(view["active_slots"], 0);
    assert_eq!(view["plan_sha256"], f.marker["graph_sha256"]);
    hex(text_field(&f.marker, "graph_sha256"), 64);
}
fn dag_status(s: &mut Session, f: &Fixture, approved: bool) -> Value {
    let response = s.request(&serde_json::json!({"op":"status"}));
    event(&response, "status");
    assert_eq!(response["graph_sha256"], f.marker["graph_sha256"]);
    assert_eq!(response["handoff_approval_in_session"], approved);
    assert_eq!(response["view"]["plan_sha256"], f.marker["graph_sha256"]);
    response["view"].clone()
}
fn run_for_job(view: &Value, job: u32, attempt: u32) -> &Value {
    view["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| {
            run["binding"]["identity"]["job_id"] == job
                && run["binding"]["identity"]["attempt"] == attempt
        })
        .expect("durable exact job attempt")
}
fn file_record(
    f: &Fixture,
    result: &Value,
    reviewed: &Value,
    view: &Value,
    expected: &str,
) -> (Value, Vec<u8>) {
    event(result, "executed");
    assert_eq!(result["process_spawned"], true);
    assert_eq!(result["root_exit_observed"], true);
    assert_eq!(result["cleanup_root_reaped"], true);
    assert_eq!(
        result["phase"],
        serde_json::json!({"phase":"terminal","outcome":{"kind":"completed"}})
    );
    assert!(result["connector_error"].is_null());
    assert!(result["artifact_error"].is_null());
    let d = text_field(reviewed, "dispatch_id");
    assert_eq!(result["dispatch_id"], d);
    let r = &result["artifact"];
    assert_eq!(r["relative_path"], format!("artifacts/{d}.json"));
    let path = f.root.join("artifacts").join(format!("{d}.json"));
    let meta = fs::symlink_metadata(&path).unwrap();
    assert!(meta.is_file() && !meta.file_type().is_symlink());
    let b = fs::read(path).unwrap();
    assert_eq!(r["bytes"], b.len());
    assert_eq!(r["sha256"], awb_agent_contract::sha256(&b));
    let record: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(record["format"], "awb-synthetic-text-result-v1");
    assert_eq!(record["text"], expected);
    assert_eq!(
        r["content_sha256"],
        awb_agent_contract::sha256(expected.as_bytes())
    );
    assert_eq!(record["content_sha256"], r["content_sha256"]);
    let run = run_for_job(
        view,
        reviewed["job_id"].as_u64().unwrap() as u32,
        reviewed["attempt"].as_u64().unwrap() as u32,
    );
    assert_eq!(run["binding"]["identity"], record["identity"]);
    assert_eq!(run["phase"], result["phase"]);
    assert_eq!(run["event_sha256"], record["event_sha256"]);
    hex(text_field(&record, "event_sha256"), 64);
    assert_eq!(
        run["binding"]["graph"]["plan_sha256"],
        f.marker["graph_sha256"]
    );
    assert_eq!(run["running_state_committed"], true);
    (record, b)
}
fn dag_producer(
    f: &Fixture,
    s: &mut Session,
    attempt: u32,
    scenario: &str,
    seq: u64,
) -> (Value, Value, Value, Vec<u8>) {
    let expected = match scenario {
        "success" => "WORKBENCH_SYNTHETIC_OK",
        "review_fail" => "WORKBENCH_SYNTHETIC_NEEDS_REVIEW",
        _ => panic!("not a completed producer scenario"),
    };
    let reviewed = fresh(s, 1, attempt, scenario);
    assert_eq!(reviewed["role"], "worker");
    assert_eq!(reviewed["member_id"], "synthetic-producer");
    assert_eq!(reviewed["depends"], serde_json::json!([]));
    assert!(reviewed["handoff"].is_null());
    assert_eq!(reviewed["graph_sha256"], f.marker["graph_sha256"]);
    let result = s.request(&execute(&reviewed, CLIENT, seq));
    let view = dag_status(s, f, false);
    let (record, bytes) = file_record(f, &result, &reviewed, &view, expected);
    let offer = &result["handoff_offer"];
    assert_eq!(offer["name"], "result.txt");
    assert_eq!(offer["reader"], "synthetic-reviewer");
    assert_eq!(offer["session_only"], true);
    assert_eq!(offer["producer"], record["identity"]);
    assert_eq!(offer["producer"]["member_id"], "synthetic-producer");
    assert_eq!(offer["producer"]["step"], "work");
    assert_eq!(
        offer["producer_launch_sha256"],
        run_for_job(&view, 1, attempt)["binding"]["launch_sha256"]
    );
    assert_eq!(offer["producer_event_sha256"], record["event_sha256"]);
    hex(text_field(offer, "producer_launch_sha256"), 64);
    assert_eq!(offer["artifact"], result["artifact"]);
    assert_eq!(
        offer["content_sha256"],
        awb_agent_contract::sha256(expected.as_bytes())
    );
    assert_eq!(offer["content_bytes"], expected.len());
    assert_eq!(offer["preview_text"], expected);
    assert_eq!(
        run_for_job(&view, 1, attempt)["artifact_declaration"],
        serde_json::json!({"name":"result.txt","bytes":expected.len(),"sha256":offer["content_sha256"]})
    );
    hex(text_field(offer, "approval_sha256"), 64);
    assert_ne!(offer["approval_sha256"], reviewed["approval_sha256"]);
    assert!(result["review_verdict"].is_null());
    assert!(run_for_job(&view, 1, attempt)["binding"]["graph"]["predecessor"].is_null());
    (reviewed, result, view, bytes)
}
fn approve_transfer(s: &mut Session, offer: &Value) -> Value {
    let message = serde_json::json!({"op":"approve_handoff","approval_sha256":text_field(offer,"approval_sha256")});
    let response = s.request(&message);
    event(&response, "handoff_approved");
    assert_eq!(response["process_spawned"], false);
    assert_eq!(response["session_only"], true);
    assert_eq!(response["replayed"], false);
    let reference = response["reference"].clone();
    assert_eq!(
        reference["producer_dispatch_id"],
        offer["producer"]["dispatch_id"]
    );
    assert_eq!(
        reference["producer_work_sha256"],
        offer["producer"]["work_sha256"]
    );
    assert_eq!(
        reference["producer_launch_sha256"],
        offer["producer_launch_sha256"]
    );
    assert_eq!(
        reference["producer_event_sha256"],
        offer["producer_event_sha256"]
    );
    assert_eq!(reference["sha256"], offer["content_sha256"]);
    assert_eq!(reference["bytes"], offer["content_bytes"]);
    assert_eq!(reference["key"]["name"], offer["name"]);
    assert_eq!(reference["key"]["job_id"], 1);
    assert_eq!(reference["key"]["attempt"], offer["producer"]["attempt"]);
    assert_eq!(reference["producer"]["member_id"], "synthetic-producer");
    assert_eq!(reference["sensitivity"], "public");
    let again = s.request(&message);
    event(&again, "handoff_approved");
    assert_eq!(again["replayed"], true);
    assert_eq!(again["process_spawned"], false);
    assert_eq!(again["reference"], reference);
    reference
}
fn dag_reviewer_review(s: &mut Session, f: &Fixture, reference: &Value) -> Value {
    let reviewed = fresh(s, 2, 1, "success");
    assert_eq!(reviewed["role"], "reviewer");
    assert_eq!(reviewed["member_id"], "synthetic-reviewer");
    assert_eq!(reviewed["depends"], serde_json::json!([1]));
    assert_eq!(reviewed["handoff"], *reference);
    assert_eq!(reviewed["graph_sha256"], f.marker["graph_sha256"]);
    reviewed
}
fn dag_finish_reviewer(
    f: &Fixture,
    s: &mut Session,
    reviewed: &Value,
    offer: &Value,
    reference: &Value,
    seq: u64,
    verdict: &str,
) -> Value {
    let message = execute(reviewed, CLIENT, seq);
    let result = s.request(&message);
    let view = dag_status(s, f, true);
    assert_eq!(view["active_slots"], 0);
    let v = &result["review_verdict"];
    assert_eq!(v["verdict"], verdict);
    assert_eq!(
        v["reason"],
        if verdict == "pass" {
            "expected_marker"
        } else {
            "marker_mismatch"
        }
    );
    assert_eq!(v["reviewed_artifact"], reference["key"]);
    assert_eq!(v["producer"], offer["producer"]);
    assert_eq!(v["producer_event_sha256"], offer["producer_event_sha256"]);
    assert_eq!(v["producer_launch_sha256"], offer["producer_launch_sha256"]);
    assert_eq!(v["reviewed_sha256"], offer["content_sha256"]);
    let reviewer = run_for_job(&view, 2, 1);
    assert_eq!(
        reviewer["binding"]["identity"]["member_id"],
        "synthetic-reviewer"
    );
    assert_eq!(reviewer["binding"]["identity"]["step"], "review");
    assert_ne!(
        reviewer["binding"]["identity"]["dispatch_id"],
        offer["producer"]["dispatch_id"]
    );
    assert_eq!(reviewer["binding"]["graph"]["predecessor"], *reference);
    assert!(reviewer["artifact_declaration"].is_null());
    let producer = run_for_job(
        &view,
        1,
        reference["key"]["attempt"].as_u64().unwrap() as u32,
    );
    assert_eq!(
        producer["artifact_declaration"]["sha256"],
        reference["sha256"]
    );
    assert_eq!(
        producer["artifact_declaration"]["bytes"],
        reference["bytes"]
    );
    assert_eq!(
        producer["binding"]["identity"]["dispatch_id"],
        reference["producer_dispatch_id"]
    );
    assert_eq!(
        producer["binding"]["identity"]["work_sha256"],
        reference["producer_work_sha256"]
    );
    assert_eq!(
        producer["binding"]["launch_sha256"],
        reference["producer_launch_sha256"]
    );
    assert_eq!(producer["event_sha256"], reference["producer_event_sha256"]);
    assert!(result["handoff_offer"].is_null());
    // The JSON text in the local result is itself typed-verdict JSON; verify
    // its semantic equality and both artifact hashes, independent of map order.
    let id = text_field(reviewed, "dispatch_id");
    let p = f.root.join("artifacts").join(format!("{id}.json"));
    let data = fs::read(p).unwrap();
    let wrapper: Value = serde_json::from_slice(&data).unwrap();
    let body = text_field(&wrapper, "text");
    assert_eq!(serde_json::from_str::<Value>(body).unwrap(), *v);
    let (_, raw) = file_record(f, &result, reviewed, &view, body);
    assert_eq!(data, raw);
    let replay = s.request(&message);
    event(&replay, "replayed");
    assert_eq!(replay["process_spawned"], false);
    assert_eq!(replay["dispatch_id"], id);
    assert_eq!(dag_status(s, f, true), view);
    assert_eq!(
        fs::read(f.root.join("artifacts").join(format!("{id}.json"))).unwrap(),
        data
    );
    view
}

#[test]
fn fixed_dag_worker_then_independent_reviewer_requires_two_reviews_and_handoff() {
    let f = Fixture::new_dag();
    let (mut s, empty) = f.start();
    dag_assert_start(&f, &empty);
    refused(
        &s.request(&dag_review_request(2, 1, "success")),
        "handoff_unavailable",
    );
    refused(
        &s.request(&dag_review_request(3, 1, "success")),
        "invalid_graph_task",
    );
    refused(
        &s.request(&dag_review_request(2, 1, "failed")),
        "invalid_reviewer_scenario",
    );
    refused(&s.request(&serde_json::json!({"op":"review","job_id":1,"attempt":1,"scenario":"success","role":"reviewer"})),"invalid_command");
    refused(&s.request(&serde_json::json!({"op":"review","job_id":2,"attempt":1,"scenario":"success","member_id":"synthetic-producer"})),"invalid_command");
    refused(&s.request(&serde_json::json!({"op":"approve_handoff","approval_sha256":"0".repeat(64),"path":"dummy-sibling.txt"})),"invalid_command");
    assert_eq!(dag_status(&mut s, &f, false), empty);
    let (producer, first, after, bytes) = dag_producer(&f, &mut s, 1, "success", 1);
    assert_eq!(after["dispatch_commits"], 1);
    assert_eq!(after["runs"].as_array().unwrap().len(), 1);
    assert_eq!(f.artifacts().len(), 1);
    let r = s.request(&execute(&producer, CLIENT, 1));
    event(&r, "replayed");
    assert_eq!(r["process_spawned"], false);
    assert_eq!(dag_status(&mut s, &f, false), after);
    refused(
        &s.request(&dag_review_request(2, 1, "success")),
        "handoff_unavailable",
    );
    refused(&s.request(&serde_json::json!({"op":"approve_handoff","approval_sha256":producer["approval_sha256"]})),"handoff_approval_mismatch");
    refused(
        &s.request(&dag_review_request(1, 2, "success")),
        "attempt_not_available",
    );
    let offer = &first["handoff_offer"];
    let ref_ = approve_transfer(&mut s, offer);
    assert_eq!(
        dag_status(&mut s, &f, true),
        after,
        "session-only handoff grants no launch"
    );
    let reviewed = dag_reviewer_review(&mut s, &f, &ref_);
    assert_ne!(reviewed["approval_sha256"], producer["approval_sha256"]);
    refused(
        &s.request(&execute(&producer, CLIENT, 3)),
        "approval_mismatch",
    );
    let view = dag_finish_reviewer(&f, &mut s, &reviewed, offer, &ref_, 3, "pass");
    assert_eq!(view["dispatch_commits"], 2);
    assert_eq!(view["runs"].as_array().unwrap().len(), 2);
    assert_eq!(f.artifacts().len(), 2);
    let producer_path = f
        .root
        .join("artifacts")
        .join(format!("{}.json", text_field(&producer, "dispatch_id")));
    assert_eq!(fs::read(&producer_path).unwrap(), bytes);
    exit_session(&mut s);
    let (mut s, reopened) = f.start();
    assert_eq!(reopened["runs"], view["runs"]);
    assert_eq!(reopened["dispatch_commits"], 2);
    assert_eq!(dag_status(&mut s, &f, false), reopened);
    refused(
        &s.request(
            &serde_json::json!({"op":"approve_handoff","approval_sha256":offer["approval_sha256"]}),
        ),
        "handoff_unavailable",
    );
    refused(
        &s.request(&dag_review_request(1, 2, "success")),
        "attempt_not_available",
    );
    refused(
        &s.request(&dag_review_request(2, 2, "success")),
        "attempt_not_available",
    );
    for seq in 1..=4 {
        assert_eq!(receipt(&mut s, seq)["status"], "applied");
    }
    assert_eq!(f.artifacts().len(), 2);
    assert_eq!(fs::read(producer_path).unwrap(), bytes);
    exit_session(&mut s);
}

#[test]
fn reviewer_negative_verdict_is_not_a_failed_process_or_new_work_authorization() {
    let f = Fixture::new_dag();
    let (mut s, empty) = f.start();
    dag_assert_start(&f, &empty);
    let (_, first, after, _) = dag_producer(&f, &mut s, 1, "review_fail", 1);
    assert_eq!(after["dispatch_commits"], 1);
    let offer = &first["handoff_offer"];
    let reference = approve_transfer(&mut s, offer);
    let reviewed = dag_reviewer_review(&mut s, &f, &reference);
    let view = dag_finish_reviewer(&f, &mut s, &reviewed, offer, &reference, 3, "fail");
    assert_eq!(view["dispatch_commits"], 2);
    assert_eq!(f.artifacts().len(), 2);
    refused(
        &s.request(&dag_review_request(1, 2, "success")),
        "attempt_not_available",
    );
    refused(
        &s.request(&dag_review_request(2, 2, "success")),
        "attempt_not_available",
    );
    exit_session(&mut s);
}

#[test]
fn producer_failure_blocks_reviewer_until_explicit_successful_new_attempt() {
    let f = Fixture::new_dag();
    let (mut s, empty) = f.start();
    dag_assert_start(&f, &empty);
    let failed = fresh(&mut s, 1, 1, "failed");
    let result = s.request(&execute(&failed, CLIENT, 1));
    event(&result, "executed");
    assert_eq!(result["process_spawned"], true);
    assert_eq!(
        result["phase"],
        serde_json::json!({"phase":"terminal","outcome":{"kind":"failed","reason":"agent_error"}})
    );
    assert!(result["artifact"].is_null() && result["handoff_offer"].is_null());
    let view = dag_status(&mut s, &f, false);
    assert_eq!(view["dispatch_commits"], 1);
    assert_eq!(view["active_slots"], 0);
    assert!(f.artifacts().is_empty());
    refused(
        &s.request(&dag_review_request(2, 1, "success")),
        "handoff_unavailable",
    );
    refused(
        &s.request(&dag_review_request(1, 1, "success")),
        "attempt_not_available",
    );
    let (_, first, after, _) = dag_producer(&f, &mut s, 2, "success", 3);
    assert_eq!(after["dispatch_commits"], 2);
    let offer = &first["handoff_offer"];
    let reference = approve_transfer(&mut s, offer);
    assert_eq!(reference["key"]["attempt"], 2);
    let reviewed = dag_reviewer_review(&mut s, &f, &reference);
    let finished = dag_finish_reviewer(&f, &mut s, &reviewed, offer, &reference, 5, "pass");
    assert_eq!(finished["dispatch_commits"], 3);
    assert_eq!(finished["runs"].as_array().unwrap().len(), 3);
    assert_eq!(f.artifacts().len(), 2);
    exit_session(&mut s);
}

#[test]
fn unknown_producer_blocks_dependency_and_retry_across_restart() {
    for (scenario, reason) in [
        ("malformed", "protocol_violation"),
        ("timeout", "timed_out"),
    ] {
        let f = Fixture::new_dag();
        let (mut s, empty) = f.start();
        dag_assert_start(&f, &empty);
        let reviewed = fresh(&mut s, 1, 1, scenario);
        let request = execute(&reviewed, CLIENT, 1);
        let result = s.request(&request);
        event(&result, "executed");
        assert_eq!(result["process_spawned"], true);
        assert_eq!(
            result["phase"],
            serde_json::json!({"phase":"unknown","reason":reason})
        );
        assert!(result["handoff_offer"].is_null() && result["artifact"].is_null());
        let before = dag_status(&mut s, &f, false);
        assert_eq!(before["dispatch_commits"], 1);
        assert_eq!(before["active_slots"], 1);
        refused(
            &s.request(&dag_review_request(2, 1, "success")),
            "handoff_unavailable",
        );
        refused(
            &s.request(&dag_review_request(1, 2, "success")),
            "attempt_not_available",
        );
        assert!(f.artifacts().is_empty());
        exit_session(&mut s);
        let (mut s, after) = f.start();
        assert_eq!(after["runs"], before["runs"]);
        assert_eq!(after["active_slots"], 1);
        assert_eq!(after["dispatch_commits"], 1);
        refused(&s.request(&request), "fresh_review_required");
        refused(
            &s.request(&dag_review_request(2, 1, "success")),
            "handoff_unavailable",
        );
        refused(
            &s.request(&dag_review_request(1, 2, "success")),
            "attempt_not_available",
        );
        assert!(f.artifacts().is_empty());
        exit_session(&mut s);
    }
}

#[test]
fn durable_producer_artifact_does_not_recreate_handoff_approval_after_restart() {
    let f = Fixture::new_dag();
    let (mut s, empty) = f.start();
    dag_assert_start(&f, &empty);
    let (producer, result, view, bytes) = dag_producer(&f, &mut s, 1, "success", 1);
    let offer = &result["handoff_offer"];
    let reference = approve_transfer(&mut s, offer);
    let reviewed = dag_reviewer_review(&mut s, &f, &reference);
    // Explicit handoff and reviewer approval exist only in this session.
    exit_session(&mut s);
    let (mut s, after) = f.start();
    assert_eq!(after["runs"], view["runs"]);
    assert_eq!(after["dispatch_commits"], 1);
    assert_eq!(dag_status(&mut s, &f, false), after);
    refused(
        &s.request(
            &serde_json::json!({"op":"approve_handoff","approval_sha256":offer["approval_sha256"]}),
        ),
        "handoff_unavailable",
    );
    refused(
        &s.request(&execute(&reviewed, CLIENT, 3)),
        "fresh_review_required",
    );
    refused(
        &s.request(&dag_review_request(2, 1, "success")),
        "handoff_unavailable",
    );
    refused(
        &s.request(&dag_review_request(1, 2, "success")),
        "attempt_not_available",
    );
    assert_eq!(receipt(&mut s, 3), serde_json::json!({"status":"unknown"}));
    assert_eq!(receipt(&mut s, 4), serde_json::json!({"status":"unknown"}));
    assert_eq!(f.artifacts().len(), 1);
    let p = f
        .root
        .join("artifacts")
        .join(format!("{}.json", text_field(&producer, "dispatch_id")));
    assert_eq!(fs::read(p).unwrap(), bytes);
    exit_session(&mut s);
}

#[test]
fn handoff_checks_exact_private_artifact_before_approval_review_and_execute() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new_dag();
    let (mut s, empty) = f.start();
    dag_assert_start(&f, &empty);
    let (producer, result, view, bytes) = dag_producer(&f, &mut s, 1, "success", 1);
    let offer = &result["handoff_offer"];
    let path = f
        .root
        .join("artifacts")
        .join(format!("{}.json", text_field(&producer, "dispatch_id")));
    let retained = f._sandbox.root.join("fixture-retained-original.json");
    let dummy = f._sandbox.root.join("fixture-unrelated-sentinel.txt");
    fs::write(&dummy, b"UNRELATED_SYNTHETIC_SENTINEL").unwrap();
    let approve_req =
        serde_json::json!({"op":"approve_handoff","approval_sha256":offer["approval_sha256"]});
    // A missing or symlinked artifact is not an admissible handoff, even
    // when the caller knows the hash of the original published result.
    fs::rename(&path, &retained).unwrap();
    refused(&s.request(&approve_req), "handoff_artifact_invalid");
    symlink(&dummy, &path).unwrap();
    refused(&s.request(&approve_req), "handoff_artifact_invalid");
    fs::remove_file(&path).unwrap();
    fs::rename(&retained, &path).unwrap();
    fs::write(&path, b"test-only modified bytes").unwrap();
    refused(&s.request(&approve_req), "handoff_artifact_invalid");
    fs::write(&path, &bytes).unwrap();
    assert_eq!(dag_status(&mut s, &f, false), view);
    let reference = approve_transfer(&mut s, offer);
    fs::write(&path, b"test-only changed after approval").unwrap();
    refused(
        &s.request(&dag_review_request(2, 1, "success")),
        "handoff_artifact_invalid",
    );
    fs::write(&path, &bytes).unwrap();
    let reviewed = dag_reviewer_review(&mut s, &f, &reference);
    fs::write(&path, b"test-only changed after reviewer approval").unwrap();
    let message = execute(&reviewed, CLIENT, 3);
    refused(&s.request(&message), "handoff_artifact_invalid");
    assert_eq!(receipt(&mut s, 3), serde_json::json!({"status":"unknown"}));
    assert_eq!(receipt(&mut s, 4), serde_json::json!({"status":"unknown"}));
    assert_eq!(dag_status(&mut s, &f, true), view);
    assert_eq!(fs::read(&dummy).unwrap(), b"UNRELATED_SYNTHETIC_SENTINEL");
    // Exact restoration of the test-owned artifact permits the already
    // reviewed request; the earlier deterministic denial consumed no keys.
    fs::write(&path, &bytes).unwrap();
    let completed = dag_finish_reviewer(&f, &mut s, &reviewed, offer, &reference, 3, "pass");
    assert_eq!(completed["dispatch_commits"], 2);
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert_eq!(fs::read(dummy).unwrap(), b"UNRELATED_SYNTHETIC_SENTINEL");
    assert_eq!(f.artifacts().len(), 2);
    exit_session(&mut s);
}
