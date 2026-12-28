//! Standalone test bundle staging. Never a production executable selector.
use super::{digest, native};
use awb_windows_supervisor_protocol::RunRequest;
pub(crate) use awb_windows_synthetic_supervisor::dedicated_host::Observation;
pub(crate) use awb_windows_synthetic_supervisor::dedicated_host::TestAction as Action;
use awb_windows_synthetic_supervisor::dedicated_host::{EnrolledHelper, TestAction};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};
const FIXTURE_PIN: Option<&str> = option_env!("AWB_FIXED_MOCK_AGENT_SHA256");
const HELPER_PIN: Option<&str> = option_env!("AWB_FIXED_WIN_SUPERVISOR_SHA256");
const BUNDLE: Option<&str> = option_env!("AWB_TEST_FIXED_BUNDLE_DIR");
const HELPER: &str = "awb-win-synthetic-supervisor.exe";
const FIXTURE: &str = "awb-mock-agent.exe";
pub(crate) fn hex_pin() -> [u8; 32] {
    let s = FIXTURE_PIN.expect("CI fixture compile enrollment required");
    assert_eq!(s.len(), 64);
    let mut p = [0; 32];
    for (i, b) in p.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
    }
    p
}
pub(crate) struct Bundle(PathBuf);
impl Bundle {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let staged = Path::new(BUNDLE.expect("CI immutable test bundle compile path required"))
            .canonicalize()
            .unwrap();
        native::exact_dir(&staged).unwrap();
        let base = std::env::temp_dir().canonicalize().unwrap();
        native::exact_dir(&base).unwrap();
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = loop {
            let d = base.join(format!(
                "awb win helper 雪 {}-{stamp}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&d) {
                Ok(()) => break d,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{e}"),
            }
        };
        for (name, pin) in [(HELPER, HELPER_PIN), (FIXTURE, FIXTURE_PIN)] {
            let mut input = File::open(staged.join(name)).unwrap();
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dir.join(name))
                .unwrap();
            io::copy(&mut input, &mut output).unwrap();
            output.sync_all().unwrap();
            drop(output);
            let copied = dir.join(name).canonicalize().unwrap();
            let hash = digest::digest_file(&digest::validated_file(&copied).unwrap()).unwrap();
            assert_eq!(Some(hash.as_str()), pin, "immutable staged binary mismatch");
        }
        fs::create_dir(dir.join("private-run")).unwrap();
        Self(dir)
    }
    #[cfg(not(feature = "windows-qa-fixture"))]
    pub(crate) fn corrupt_fixture(&self) {
        use std::io::Write;
        let mut f = OpenOptions::new()
            .append(true)
            .open(self.0.join(FIXTURE))
            .unwrap();
        f.write_all(b"synthetic tamper test").unwrap();
        f.sync_all().unwrap();
    }
    #[cfg(feature = "windows-qa-fixture")]
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
    pub(crate) fn enrolled(&self) -> io::Result<EnrolledHelper> {
        EnrolledHelper::open(
            &self.0.canonicalize()?,
            &self.0.join("private-run").canonicalize()?,
        )
    }
    pub(crate) fn run(&self, request: RunRequest, action: TestAction) -> Observation {
        self.enrolled()
            .expect("known staged pin enrollment")
            .run_test_dedicated(request, action)
    }
}
impl Drop for Bundle {
    fn drop(&mut self) {
        if native::exact_dir(&self.0).is_ok() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
