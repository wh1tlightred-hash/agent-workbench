#![cfg(target_os = "linux")]
use awb_owned_process::{GroupSignalOutcome, LocalStop, OwnedProcess};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
struct Fixture(PathBuf);
impl Fixture {
    fn new(early: bool) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().canonicalize().unwrap().join(format!(
                "awb-pipe-tree-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => {
                    fs::write(
                        path.join("mode"),
                        if early {
                            b"early".as_slice()
                        } else {
                            b"wait".as_slice()
                        },
                    )
                    .unwrap();
                    return Self(path);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        }
    }
    fn exe() -> PathBuf {
        Path::new(env!("CARGO_BIN_EXE_awb-owned-process-fixture"))
            .canonicalize()
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn poll<T>(mut f: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(value) = f() {
            return value;
        }
        assert!(start.elapsed() < Duration::from_secs(8), "fixture timeout");
        thread::sleep(Duration::from_millis(20));
    }
}
fn marker(path: &Path) -> u32 {
    poll(|| fs::read_to_string(path).ok()?.trim().parse().ok())
}
fn live_identity(pid: u32) -> Option<(u64, char)> {
    // Only exact PID given by our own fixture; no enumeration or killing by PID.
    let s = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, fields) = s.rsplit_once(") ")?;
    let parts: Vec<_> = fields.split_whitespace().collect();
    Some((parts.get(19)?.parse().ok()?, parts.first()?.chars().next()?))
}
fn assert_stopped(pid: u32, starting: u64) {
    poll(|| match live_identity(pid) {
        None => Some(()),
        Some((other, state)) if other != starting || matches!(state, 'Z' | 'X') => Some(()),
        _ => None,
    });
}
fn count(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}
fn start(f: &Fixture) -> OwnedProcess {
    let mut process = OwnedProcess::spawn_fixture(&Fixture::exe(), &f.0).unwrap();
    let mut input = process.take_stdin().unwrap();
    input.write_all(b"fixture").unwrap();
    drop(input);
    process
}
fn reader(mut input: impl Read + Send + 'static) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (send, recv) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut data = Vec::new();
        let result = input
            .by_ref()
            .take(4096)
            .read_to_end(&mut data)
            .map(|_| data);
        let _ = send.send(result);
    });
    recv
}
fn drain(receiver: mpsc::Receiver<io::Result<Vec<u8>>>, needle: &[u8]) {
    let data = receiver
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert!(data.windows(needle.len()).any(|w| w == needle));
}
fn exercise(early: bool) {
    let f = Fixture::new(early);
    let mut tree = start(&f);
    let out = reader(tree.take_stdout().unwrap());
    let err = reader(tree.take_stderr().unwrap());
    let grand = marker(&f.0.join("grand.ready"));
    let start = live_identity(grand).unwrap().0;
    poll(|| (count(&f.0.join("grand.heartbeat")) > 1).then_some(()));
    if early {
        let status = poll(|| tree.try_wait().unwrap());
        assert!(status.success());
        // Ensure ordinary root-exit observation did not reap group leader.
        assert!(
            out.try_recv().is_err(),
            "grandchild should still hold stdout open"
        );
    } else {
        assert!(tree.try_wait().unwrap().is_none());
    }
    assert_eq!(
        tree.terminate_and_wait().unwrap(),
        LocalStop::RootReaped {
            group: GroupSignalOutcome::SignalRequestAccepted
        }
    );
    assert_eq!(
        tree.terminate_and_wait().unwrap(),
        LocalStop::RootReaped {
            group: GroupSignalOutcome::SignalRequestAccepted
        }
    );
    assert!(tree.try_wait().unwrap().is_some());
    if early {
        assert!(tree.try_wait().unwrap().unwrap().success());
    }
    assert_stopped(grand, start);
    drain(out, b"fixture-root");
    drain(err, b"fixture-status");
}
#[test]
fn root_and_inherited_pipes_stop() {
    exercise(false);
}
#[test]
fn root_exit_is_nonreaping_and_grandchild_pipes_are_drained() {
    exercise(true);
}
#[test]
fn independent_cooperative_groups_remain_independent() {
    let a = Fixture::new(false);
    let b = Fixture::new(false);
    let mut first = start(&a);
    let mut second = start(&b);
    let pa = a.0.join("grand.heartbeat");
    let pb = b.0.join("grand.heartbeat");
    poll(|| (count(&pa) > 1 && count(&pb) > 1).then_some(()));
    assert_eq!(
        first.terminate_and_wait().unwrap(),
        LocalStop::RootReaped {
            group: GroupSignalOutcome::SignalRequestAccepted
        }
    );
    let previous = count(&pb);
    poll(|| (count(&pb) > previous + 1).then_some(()));
    assert!(second.try_wait().unwrap().is_none());
    assert_eq!(
        second.terminate_and_wait().unwrap(),
        LocalStop::RootReaped {
            group: GroupSignalOutcome::SignalRequestAccepted
        }
    );
}
