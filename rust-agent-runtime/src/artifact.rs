//! Local synthetic text result, written only after terminal ledger CAS.
//! Separate from contract-approved agent artifact/handoff, which is not
//! available on this text-only fixture route. No arbitrary path from child.
use awb_agent_contract::{DispatchIdentity, sha256};
use serde::Serialize;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::Path,
};
#[derive(Serialize)]
struct LocalArtifact<'a> {
    format: &'static str,
    identity: &'a DispatchIdentity,
    event_sha256: &'a str,
    content_sha256: String,
    text: &'a str,
}
#[derive(Debug, Clone, Serialize)]
pub struct ArtifactReceipt {
    pub relative_path: String,
    pub sha256: String,
    pub bytes: usize,
    pub content_sha256: String,
}
fn valid_hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
#[cfg(target_os = "linux")]
fn publish_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let a = CString::new(from.as_os_str().as_bytes())?;
    let b = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both CStrings are NUL-terminated and live for the entire call;
    // same-directory atomic move never replaces an existing destination.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
#[cfg(not(target_os = "linux"))]
fn publish_no_replace(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "synthetic artifact platform not validated",
    ))
}
pub(crate) fn publish(
    dir: &Path,
    identity: &DispatchIdentity,
    event_sha256: &str,
    text: &str,
) -> io::Result<ArtifactReceipt> {
    if !valid_hex(&identity.dispatch_id, 32)
        || !valid_hex(event_sha256, 64)
        || text.is_empty()
        || text.len() > 8192
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid bounded synthetic result",
        ));
    }
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsafe artifact root",
        ));
    }
    let content_sha256 = sha256(text.as_bytes());
    let record = LocalArtifact {
        format: "awb-synthetic-text-result-v1",
        identity,
        event_sha256,
        content_sha256: content_sha256.clone(),
        text,
    };
    let bytes = serde_json::to_vec(&record).map_err(io::Error::other)?;
    let name = format!("{}.json", identity.dispatch_id);
    let stage = dir.join(format!(".{}.pending", identity.dispatch_id));
    let target = dir.join(&name);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&stage)?;
    f.write_all(&bytes)?;
    f.sync_all()?;
    drop(f);
    // If interrupted, a stage file is not a published artifact; do not
    // overwrite or rerun the worker. The file and its directory entry are
    // synced before issuing a receipt. If directory sync fails after the move,
    // preserve the destination, report uncertainty, and never rerun the worker.
    publish_no_replace(&stage, &target)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(ArtifactReceipt {
        relative_path: format!("artifacts/{name}"),
        sha256: sha256(&bytes),
        bytes: bytes.len(),
        content_sha256,
    })
}
