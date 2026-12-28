//! Independent Windows synthetic private-storage experiment. No runtime/CLI
//! integration, process launch, model, network, arbitrary task paths or
//! restored approval. Default and unsupported builds fail closed.
#![deny(unsafe_op_in_unsafe_fn)]
#[cfg(all(windows, feature = "windows-private-store"))]
use awb_agent_contract::DispatchIdentity;
use awb_agent_contract::{CompletionReceipt, ReviewPlan, sha256};
#[cfg(all(windows, feature = "windows-private-store"))]
use serde::Deserialize;
use serde::Serialize;
use std::{fmt, path::PathBuf};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrivateStoreError {
    Unsupported,
    InvalidId,
    UnsafePath,
    UnsafeAcl,
    AlreadyExists,
    Missing,
    InvalidData,
    PinMismatch,
    Io(u32),
    PublicationUncertain,
}
impl fmt::Display for PrivateStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "private synthetic storage: {self:?}")
    }
}
impl std::error::Error for PrivateStoreError {}
pub type Result<T> = std::result::Result<T, PrivateStoreError>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StorageFile {
    Database,
    Lock,
    Wal,
    Shm,
    Journal,
}
impl StorageFile {
    pub fn basename(self) -> &'static str {
        match self {
            Self::Database => "ledger.sqlite",
            Self::Lock => "ledger.sqlite.awb-host.lock",
            Self::Wal => "ledger.sqlite-wal",
            Self::Shm => "ledger.sqlite-shm",
            Self::Journal => "ledger.sqlite-journal",
        }
    }
}
fn hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

/// Exact host-provided plan and enrolled helper/fixture pins. This marker
/// alone is metadata, not a graph approval, real fixture enrollment, or
/// evidence that SQLite committed. Caller supplies expected approved pins.
#[derive(Clone, Eq, PartialEq, Serialize)]
pub struct WorkspaceMarker {
    format: &'static str,
    policy: &'static str,
    workspace_id: String,
    fixture_sha256: String,
    helper_sha256: Option<String>,
    connector_sha256: String,
    graph_sha256: String,
    plan: ReviewPlan,
}
impl fmt::Debug for WorkspaceMarker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WorkspaceMarker([REDACTED])")
    }
}
impl WorkspaceMarker {
    pub fn new(plan: ReviewPlan, helper_sha256: Option<&str>) -> Result<Self> {
        plan.validate()
            .map_err(|_| PrivateStoreError::InvalidData)?;
        if !hex(plan.workspace_epoch(), 32)
            || !hex(plan.fixture_sha256(), 64)
            || helper_sha256.is_some_and(|s| !hex(s, 64))
        {
            return Err(PrivateStoreError::InvalidData);
        }
        let connectors =
            serde_json::to_vec(&(plan.worker_descriptor(), plan.reviewer_descriptor()))
                .map_err(|_| PrivateStoreError::InvalidData)?;
        Ok(Self {
            format: "awb-windows-private-synthetic-v1",
            policy: "windows-user-only-acl-v1",
            workspace_id: plan.workspace_epoch().into(),
            fixture_sha256: plan.fixture_sha256().into(),
            helper_sha256: helper_sha256.map(str::to_owned),
            connector_sha256: sha256(&connectors),
            graph_sha256: plan.digest().map_err(|_| PrivateStoreError::InvalidData)?,
            plan,
        })
    }
    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }
    pub fn expected_bytes(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self).map_err(|_| PrivateStoreError::InvalidData)?;
        if bytes.is_empty() || bytes.len() > 32 * 1024 {
            return Err(PrivateStoreError::InvalidData);
        }
        Ok(bytes)
    }
}

#[cfg(all(windows, feature = "windows-private-store"))]
#[derive(Clone, Eq, PartialEq)]
struct ArtifactBinding {
    identity: DispatchIdentity,
    launch_sha256: String,
    event_sha256: String,
    graph_sha256: Option<String>,
    content_sha256: String,
    content_bytes: u64,
}
#[cfg(all(windows, feature = "windows-private-store"))]
impl ArtifactBinding {
    fn from_completion(receipt: &CompletionReceipt) -> Result<Self> {
        receipt
            .identity()
            .validate()
            .map_err(|_| PrivateStoreError::InvalidData)?;
        let (bytes, digest) = receipt
            .artifact_declaration("result.txt")
            .ok_or(PrivateStoreError::InvalidData)?;
        if bytes == 0
            || bytes > 8192
            || !hex(digest, 64)
            || !hex(receipt.launch_sha256(), 64)
            || !hex(receipt.event_sha256(), 64)
            || receipt.graph_sha256().is_some_and(|h| !hex(h, 64))
        {
            return Err(PrivateStoreError::InvalidData);
        }
        Ok(Self {
            identity: receipt.identity().clone(),
            launch_sha256: receipt.launch_sha256().into(),
            event_sha256: receipt.event_sha256().into(),
            graph_sha256: receipt.graph_sha256().map(str::to_owned),
            content_sha256: digest.into(),
            content_bytes: bytes,
        })
    }
    fn verifies_text(&self, text: &str) -> bool {
        text.len() as u64 == self.content_bytes && sha256(text.as_bytes()) == self.content_sha256
    }
}
#[cfg(all(windows, feature = "windows-private-store"))]
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ArtifactRecord {
    format: String,
    identity: DispatchIdentity,
    launch_sha256: String,
    event_sha256: String,
    graph_sha256: Option<String>,
    content_sha256: String,
    text: String,
}
#[cfg(all(windows, feature = "windows-private-store"))]
impl ArtifactRecord {
    fn new(binding: &ArtifactBinding, text: &str) -> Result<Self> {
        if !binding.verifies_text(text) {
            return Err(PrivateStoreError::InvalidData);
        }
        Ok(Self {
            format: "awb-windows-verified-artifact-v1".into(),
            identity: binding.identity.clone(),
            launch_sha256: binding.launch_sha256.clone(),
            event_sha256: binding.event_sha256.clone(),
            graph_sha256: binding.graph_sha256.clone(),
            content_sha256: binding.content_sha256.clone(),
            text: text.into(),
        })
    }
    fn bytes(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self).map_err(|_| PrivateStoreError::InvalidData)?;
        if bytes.is_empty() || bytes.len() > 64 * 1024 {
            return Err(PrivateStoreError::InvalidData);
        }
        Ok(bytes)
    }
    fn verify(self, b: &ArtifactBinding) -> Result<String> {
        if self.format != "awb-windows-verified-artifact-v1"
            || self.identity != b.identity
            || self.launch_sha256 != b.launch_sha256
            || self.event_sha256 != b.event_sha256
            || self.graph_sha256 != b.graph_sha256
            || self.content_sha256 != b.content_sha256
            || !b.verifies_text(&self.text)
        {
            return Err(PrivateStoreError::InvalidData);
        }
        Ok(self.text)
    }
}

#[cfg(all(windows, feature = "windows-private-store"))]
mod win;
#[cfg(all(windows, feature = "windows-private-store"))]
pub use win::{ArtifactReceipt, PrivateBase, PrivateWorkspace};

#[cfg(not(all(windows, feature = "windows-private-store")))]
mod unsupported {
    use super::*;
    use std::{fs::File, path::Path};
    #[derive(Debug)]
    pub struct PrivateBase {
        _private: (),
    }
    #[derive(Debug)]
    pub struct PrivateWorkspace {
        _private: (),
    }
    #[derive(Debug)]
    pub struct ArtifactReceipt {
        _private: (),
    }
    fn unavailable<T>() -> Result<T> {
        Err(PrivateStoreError::Unsupported)
    }
    impl PrivateBase {
        pub fn create_new_qa(_: &str) -> Result<Self> {
            unavailable()
        }
        pub fn open_qa(_: &str) -> Result<Self> {
            unavailable()
        }
        pub fn path(&self) -> &Path {
            Path::new("")
        }
        pub fn create_workspace(&self, _: &str) -> Result<PrivateWorkspace> {
            unavailable()
        }
        pub fn open_workspace(&self, _: &str) -> Result<PrivateWorkspace> {
            unavailable()
        }
        pub fn open_workspace_checked(
            &self,
            _: &str,
            _: &WorkspaceMarker,
        ) -> Result<PrivateWorkspace> {
            unavailable()
        }
    }
    impl PrivateWorkspace {
        pub fn root_path(&self) -> &Path {
            Path::new("")
        }
        pub fn db_path(&self) -> &Path {
            Path::new("")
        }
        pub fn fixed_path(&self, _: StorageFile) -> PathBuf {
            PathBuf::new()
        }
        pub fn preflight_ledger_paths(&self, _: bool) -> Result<()> {
            unavailable()
        }
        pub fn verify_ledger_paths(&self, _: bool) -> Result<()> {
            unavailable()
        }
        pub fn verify_ledger_path_handle(&self, _: StorageFile, _: &File) -> Result<()> {
            unavailable()
        }
        pub fn publish_marker(&self, _: &WorkspaceMarker) -> Result<()> {
            unavailable()
        }
        pub fn verify_marker(&self, _: &WorkspaceMarker) -> Result<()> {
            unavailable()
        }
        pub fn publish_artifact(&self, _: &CompletionReceipt, _: &str) -> Result<ArtifactReceipt> {
            unavailable()
        }
        pub fn read_artifact(&self, _: &ArtifactReceipt, _: &CompletionReceipt) -> Result<String> {
            unavailable()
        }
    }
    impl ArtifactReceipt {
        pub fn relative_path(&self) -> &str {
            ""
        }
        pub fn sha256(&self) -> &str {
            ""
        }
        pub fn bytes(&self) -> usize {
            0
        }
        pub fn content_sha256(&self) -> &str {
            ""
        }
    }
}
#[cfg(not(all(windows, feature = "windows-private-store")))]
pub use unsupported::{ArtifactReceipt, PrivateBase, PrivateWorkspace};
