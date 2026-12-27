//! Unsupported process ownership platforms must not consume durable state.
#![cfg(not(target_os = "linux"))]
use awb_agent_runtime::{RuntimeSession, WorkspaceError, initialize};
#[test]
fn rejects_before_workspace_creation() {
    let root = std::env::temp_dir().join(format!(
        "awb-unsupported-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    assert!(!root.exists());
    assert_eq!(
        initialize(&root).unwrap_err(),
        WorkspaceError::UnsupportedPlatform
    );
    assert_eq!(
        RuntimeSession::open(&root).err(),
        Some("unsupported_platform")
    );
    assert!(!root.exists());
}
