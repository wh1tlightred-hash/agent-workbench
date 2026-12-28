//! Standalone QA-only actual parent host, killed/observed by a separate test
//! process. It accepts only two fixed test cases, no paths/hash/env authority.
#[cfg(all(
    windows,
    feature = "windows-qa-fixture",
    feature = "windows-supervisor-test-host"
))]
fn main() {
    use awb_windows_supervisor_protocol::{MAX_TIMEOUT_MS, RunRequest};
    use awb_windows_synthetic_supervisor::dedicated_host::{EnrolledHelper, TestAction};
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [mode] = args.as_slice() else {
        std::process::exit(2)
    };
    let action = match mode.as_str() {
        "death" => TestAction::ObserveDeath,
        "force" => TestAction::ObserveForce,
        _ => std::process::exit(2),
    };
    let Some(s) = option_env!("AWB_FIXED_MOCK_AGENT_SHA256") else {
        std::process::exit(2)
    };
    if s.len() != 64
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        std::process::exit(2)
    }
    let mut pin = [0; 32];
    for (i, b) in pin.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).expect("known enrollment");
    }
    let bundle = std::env::current_dir()
        .and_then(|d| d.canonicalize())
        .expect("test bundle");
    let cwd = bundle
        .join("private-run")
        .canonicalize()
        .expect("private test workdir");
    let host = EnrolledHelper::open(&bundle, &cwd).expect("exact staged helper enrollment");
    let req = RunRequest::new([0x3a; 16], pin, MAX_TIMEOUT_MS, b"AWBQA:observe".to_vec())
        .expect("fixed QA request");
    let o = host.run_test_dedicated(req, action);
    if mode == "force"
        && o.clean
        && o.forced
        && o.forced_live_nested
        && o.outer_terminate_requested
        && o.receipt.is_none()
    {
        std::process::exit(0);
    }
    // Death case must actually be terminated by independent observer.
    std::process::exit(3);
}
#[cfg(not(all(
    windows,
    feature = "windows-qa-fixture",
    feature = "windows-supervisor-test-host"
)))]
fn main() {
    std::process::exit(2)
}
