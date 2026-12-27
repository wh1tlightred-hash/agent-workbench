use std::process::Command;
#[cfg(not(all(windows, feature = "windows-fixture")))]
#[test]
fn default_gate_refuses_launch() {
    let output = Command::new(env!("CARGO_BIN_EXE_awb-windows-supervisor"))
        .arg("ok")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported"));
}
#[cfg(all(windows, feature = "windows-fixture"))]
#[path = "../src/digest.rs"]
mod digest;
#[cfg(all(windows, feature = "windows-fixture"))]
mod actual {
    use super::{Command, digest};
    use std::{
        fs::{self, File, OpenOptions},
        io::{self, Write},
        path::{Path, PathBuf},
        process::{Output, Stdio},
        sync::atomic::{AtomicU64, Ordering},
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };
    struct Harness(PathBuf);
    impl Harness {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let base = std::env::temp_dir().canonicalize().unwrap();
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = loop {
                let d = base.join(format!(
                    "awb test 雪 {}-{stamp}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&d) {
                    Ok(()) => break d,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("{e}"),
                }
            };
            // Cargo may hardlink its target/deps binaries. Stage new regular
            // copies (no inherited hardlinks), exact source bytes only.
            for (source, name) in [
                (
                    env!("CARGO_BIN_EXE_awb-windows-supervisor"),
                    "awb-windows-supervisor.exe",
                ),
                (
                    env!("CARGO_BIN_EXE_awb-windows-fixture"),
                    "awb-windows-fixture.exe",
                ),
            ] {
                let mut source = File::open(source).unwrap();
                let mut target = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(dir.join(name))
                    .unwrap();
                io::copy(&mut source, &mut target).unwrap();
                target.sync_all().unwrap();
            }
            let p = dir.join("awb-windows-fixture.exe").canonicalize().unwrap();
            let actual = digest::digest_file(&digest::validated_file(&p).unwrap()).unwrap();
            assert_eq!(
                Some(actual.as_str()),
                option_env!("AWB_FIXED_FIXTURE_SHA256"),
                "CI must build-enroll the exact fixture before compiling supervisor/tests; no bypass"
            );
            Self(dir)
        }
        fn run(&self, mode: &str) -> Output {
            // Only exact newly-staged owned synthetic supervisor. Outer
            // timeout kills that supervisor via retained std Child handle,
            // never enumerate or kill a PID by name.
            let mut child = Command::new(self.0.join("awb-windows-supervisor.exe"))
                .arg(mode)
                .env("AWB_TEST_PARENT_SENTINEL", "DO_NOT_INHERIT_TEST_ONLY")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let end = Instant::now() + Duration::from_secs(18);
            loop {
                if child.try_wait().unwrap().is_some() {
                    break;
                }
                if Instant::now() >= end {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("owned synthetic supervisor timed out");
                }
                thread::sleep(Duration::from_millis(20));
            }
            child.wait_with_output().unwrap()
        }
        fn corrupt_fixture(&self) {
            let path = self.0.join("awb-windows-fixture.exe");
            assert!(Path::new(&path).is_file());
            let mut f = OpenOptions::new().append(true).open(path).unwrap();
            f.write_all(b"tampered fixture test byte").unwrap();
            f.sync_all().unwrap();
        }
    }
    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn run(mode: &str) -> Output {
        Harness::new().run(mode)
    }
    fn text(output: &Output) -> String {
        let s = String::from_utf8(output.stdout.clone()).unwrap();
        assert!(s.contains("sentinel_clear=true"), "{s}");
        s
    }
    fn check(mode: &str, code: i32, reason: &str) -> String {
        let o = run(mode);
        let s = text(&o);
        assert_eq!(o.status.code(), Some(code), "{s}");
        assert!(s.contains(&format!("reason={reason}")), "{s}");
        assert!(s.contains("cleanup=JobEmptyRootSignaledPipesJoined"), "{s}");
        s
    }
    #[test]
    fn hash_known_answer() {
        assert_eq!(
            digest::hex(&digest::sha256(b"abc").unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
    #[test]
    fn success_exact_stdio() {
        let s = check("ok", 0, "normal");
        assert!(
            s.contains("stage=RunningObserved")
                && s.contains("root=0")
                && s.contains("input=17")
                && s.contains("marker=true"),
            "{s}"
        );
    }
    #[test]
    fn two_independent_supervisors() {
        let a = thread::spawn(|| check("early", 0, "normal"));
        let b = thread::spawn(|| check("ok", 0, "normal"));
        let s = a.join().unwrap();
        assert!(s.contains("grand_signaled=true"), "{s}");
        b.join().unwrap();
    }
    #[test]
    fn normal_root_exit_stops_grandchild_and_closes_inherited_pipes() {
        let s = check("early", 0, "normal");
        assert!(
            s.contains("root=0")
                && s.contains("root_signaled_before_stop=true")
                && s.contains("grand_live_before_stop=true")
                && matches!(
                    s.split_whitespace()
                        .find_map(|v| v.strip_prefix("active_before=")),
                    Some("1" | "2")
                )
                && s.contains("active_after=0")
                && s.contains("root_signaled_after_stop=true")
                && s.contains("grand_signaled=true")
                && s.contains("pipes_joined=true")
                && s.contains("streams_complete=true")
                && s.contains("sentinel_clear=true")
                && s.contains("marker=true"),
            "{s}"
        );
    }
    #[test]
    fn timed_out_tree_and_blocked_stdin() {
        let waiting = check("wait", 3, "timed_out");
        assert!(waiting.contains("grand_signaled=true"), "{waiting}");
        check("blocked", 3, "timed_out");
    }
    #[test]
    fn cancel_running_tree() {
        let s = check("cancel", 3, "cancelled");
        assert!(s.contains("grand_signaled=true"), "{s}");
    }
    #[test]
    fn failure_and_limits_no_success() {
        let failed = check("failed", 3, "root_failed");
        assert!(failed.contains("root=7"), "{failed}");
        check("stdout-limit", 3, "stdout_limit");
        check("stderr-limit", 3, "stderr_limit");
    }
    #[test]
    fn cancel_while_suspended_without_running_marker() {
        let s = check("suspended-cancel", 3, "suspended_cancelled");
        assert!(
            s.contains("stage=CreatedSuspended")
                && s.contains("active_before=1")
                && s.contains("marker=false"),
            "{s}"
        );
    }

    #[test]
    fn pre_cancel_and_tampered_fixture() {
        let o = run("pre-cancel");
        let s = text(&o);
        assert_eq!(o.status.code(), Some(3));
        assert!(
            s.contains("stage=NeverCreated") && s.contains("reason=pre_cancelled"),
            "{s}"
        );
        let h = Harness::new();
        h.corrupt_fixture();
        let o = h.run("ok");
        let s = String::from_utf8(o.stdout).unwrap();
        assert_eq!(o.status.code(), Some(2));
        assert!(
            s.contains("stage=NeverCreated") && s.contains("reason=launch_failed"),
            "{s}"
        );
    }
}
