//! Local synthetic text result, written only after terminal ledger CAS.
//! Separate from contract-approved agent artifact/handoff, which is not
//! available on this text-only fixture route. No arbitrary path from child.
use crate::workspace::private_owned;
use awb_agent_contract::{DispatchIdentity, sha256};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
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
    private_owned(dir, true)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "unsafe artifact root"))?;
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

// The local JSON is an immutable published result wrapper, not itself a grant.
// Read only the path deterministically derived from the verified dispatch; no
// user-supplied path, raw file-content authority or post-restart approval
// reconstruction. Compare exact receipt bytes/hash and logical result content.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalArtifactRead {
    format: String,
    identity: DispatchIdentity,
    event_sha256: String,
    content_sha256: String,
    text: String,
}
pub(crate) fn read_verified(
    dir: &Path,
    receipt: &ArtifactReceipt,
    identity: &DispatchIdentity,
    event_sha256: &str,
) -> io::Result<String> {
    const MAX_FILE: usize = 64 * 1024;
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid immutable synthetic artifact",
        )
    };
    if !valid_hex(&identity.dispatch_id, 32)
        || !valid_hex(event_sha256, 64)
        || !valid_hex(&receipt.sha256, 64)
        || !valid_hex(&receipt.content_sha256, 64)
        || receipt.bytes == 0
        || receipt.bytes > MAX_FILE
    {
        return Err(invalid());
    }
    let name = format!("{}.json", identity.dispatch_id);
    if receipt.relative_path != format!("artifacts/{name}") {
        return Err(invalid());
    }
    private_owned(dir, true).map_err(|_| invalid())?;
    let path = dir.join(name);
    private_owned(&path, false).map_err(|_| invalid())?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = options.open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() || meta.len() != receipt.bytes as u64 {
        return Err(invalid());
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid is a syscall with no memory arguments.
        if meta.nlink() != 1
            || meta.mode() & 0o7777 != 0o600
            || meta.uid() != unsafe { libc::geteuid() }
        {
            return Err(invalid());
        }
    }
    let mut bytes = Vec::with_capacity(receipt.bytes);
    f.take((MAX_FILE + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() != receipt.bytes || sha256(&bytes) != receipt.sha256 {
        return Err(invalid());
    }
    let parsed: LocalArtifactRead = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if parsed.format != "awb-synthetic-text-result-v1"
        || parsed.identity != *identity
        || parsed.event_sha256 != event_sha256
        || parsed.content_sha256 != receipt.content_sha256
        || parsed.text.is_empty()
        || parsed.text.len() > 8192
        || sha256(parsed.text.as_bytes()) != parsed.content_sha256
    {
        return Err(invalid());
    }
    Ok(parsed.text)
}
