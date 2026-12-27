//! Exclusive lifetime ownership for the HTTP and native workspace hosts.
//! Acquire before opening/recovering Store, retain until Store has closed.
//! CAS independently protects storage, but does not authorize live recovery.
//! Persistent empty lock companion; the OS releases its lock when the owning
//! handle/process exits. No PID files, timeouts, or lock file deletions.
//! Cooperating current-version hosts only. Same-user hostile concurrent path
//! tampering, remote filesystems and OS adversaries are outside this boundary.
use fs2::FileExt;
use std::{
    ffi::{OsStr, OsString},
    fmt,
    fs::{self, File, Metadata, OpenOptions},
    io,
    path::{Component, Path, PathBuf},
};
const LOCK_SUFFIX: &str = ".awb-host.lock";
const SQLITE_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];
#[derive(Debug)]
pub enum HostLockError {
    Busy,
    UnsafePath,
    Io(io::Error),
}
impl fmt::Display for HostLockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("Workspace database is already owned by another host."),
            Self::UnsafePath => f.write_str("Unsafe or unrecognized workspace database/lock path."),
            Self::Io(_) => f.write_str("Unable to acquire workspace database ownership."),
        }
    }
}
impl std::error::Error for HostLockError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}
impl From<io::Error> for HostLockError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}
type Result<T> = std::result::Result<T, HostLockError>;
#[must_use = "hold the guard until the workspace store has closed"]
pub struct HostOwnership {
    _lock: File,
    db: PathBuf,
}
impl HostOwnership {
    pub fn acquire(path: impl AsRef<Path>) -> Result<Self> {
        let chosen = canonical_database_path(path.as_ref())?;
        let lock_path = companion(&chosen, LOCK_SUFFIX)?;
        // Never truncate/delete the companion: deletion would split ownership.
        let lock = open_lock(&lock_path)?;
        match FileExt::try_lock_exclusive(&lock) {
            Ok(()) => {}
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
            {
                return Err(HostLockError::Busy);
            }
            Err(error) => return Err(error.into()),
        }
        // Verify identity/links and SQLite sidecars under the lock, all before
        // Store can open, create, or recover the database.
        if canonical_database_path(&chosen)? != chosen {
            return Err(HostLockError::UnsafePath);
        }
        for suffix in SQLITE_SUFFIXES {
            check_existing_regular(&companion(&chosen, suffix)?)?;
        }
        Ok(Self {
            _lock: lock,
            db: chosen,
        })
    }
    pub fn db_path(&self) -> &Path {
        &self.db
    }
}
fn companion(db: &Path, suffix: &str) -> Result<PathBuf> {
    let mut name = OsString::from(db.file_name().ok_or(HostLockError::UnsafePath)?);
    name.push(suffix);
    Ok(db.with_file_name(name))
}
fn is_plain(meta: &Metadata) -> bool {
    let plain = !meta.file_type().is_symlink();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        plain && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        plain
    }
}
fn present(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn require_plain_directory(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() && is_plain(&meta) {
        Ok(())
    } else {
        Err(HostLockError::UnsafePath)
    }
}
fn plain_regular(meta: &Metadata) -> Result<()> {
    if meta.is_file() && is_plain(meta) {
        Ok(())
    } else {
        Err(HostLockError::UnsafePath)
    }
}
fn no_follow_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options
}
fn require_single_link(file: &File) -> Result<()> {
    let meta = file.metadata()?;
    plain_regular(&meta)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(HostLockError::UnsafePath);
        }
    }
    #[cfg(windows)]
    {
        use std::{mem::MaybeUninit, os::windows::io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: live handle, properly aligned writable struct-sized buffer.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: successful call initialized the output.
        if unsafe { info.assume_init() }.nNumberOfLinks != 1 {
            return Err(HostLockError::UnsafePath);
        }
    }
    #[cfg(not(any(unix, windows)))]
    return Err(HostLockError::UnsafePath);
    #[cfg(any(unix, windows))]
    Ok(())
}
fn check_existing_regular(path: &Path) -> Result<bool> {
    let Some(meta) = present(path)? else {
        return Ok(false);
    };
    plain_regular(&meta)?;
    let file = no_follow_options().read(true).open(path)?;
    require_single_link(&file)?;
    Ok(true)
}
fn open_lock(path: &Path) -> Result<File> {
    let file = match no_follow_options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if !check_existing_regular(path)? {
                return Err(HostLockError::UnsafePath);
            }
            no_follow_options().read(true).write(true).open(path)?
        }
        Err(error) => return Err(error.into()),
    };
    require_single_link(&file)?;
    if file.metadata()?.len() != 0 {
        return Err(HostLockError::UnsafePath);
    }
    Ok(file)
}
#[cfg(windows)]
fn windows_name_is_plain(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    if (name.ends_with('.') || name.ends_with(' '))
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
    {
        return false;
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    !matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|p| {
        base.strip_prefix(*p).is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}
fn plain_component(name: &OsStr) -> Result<()> {
    #[cfg(windows)]
    if !windows_name_is_plain(name) {
        return Err(HostLockError::UnsafePath);
    }
    #[cfg(not(windows))]
    if name.is_empty() {
        return Err(HostLockError::UnsafePath);
    }
    Ok(())
}
fn canonical_parent(parent: &Path) -> Result<PathBuf> {
    // Reject existing symlink/reparse ancestors before resolving dot aliases.
    let mut prefix = PathBuf::new();
    for component in parent.components() {
        match component {
            Component::Prefix(p) => {
                #[cfg(windows)]
                if !matches!(
                    p.kind(),
                    std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
                ) {
                    return Err(HostLockError::UnsafePath);
                }
                prefix.push(component.as_os_str());
                #[cfg(not(windows))]
                let _ = p;
            }
            Component::RootDir => {
                prefix.push(component.as_os_str());
                require_plain_directory(&prefix)?;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                prefix.push(component.as_os_str());
                require_plain_directory(&prefix)?;
            }
            Component::Normal(name) => {
                plain_component(name)?;
                prefix.push(name);
                require_plain_directory(&prefix)?;
            }
        }
    }
    let canonical = fs::canonicalize(parent)?;
    require_plain_directory(&canonical)?;
    Ok(canonical)
}
fn canonical_database_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute()
        && matches!(
            path.components().next(),
            Some(Component::Prefix(_) | Component::RootDir)
        )
    {
        return Err(HostLockError::UnsafePath);
    }
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir()?.join(path)
    };
    let name = absolute.file_name().ok_or(HostLockError::UnsafePath)?;
    plain_component(name)?;
    let lower = name.to_string_lossy().to_ascii_lowercase();
    if lower.ends_with(LOCK_SUFFIX) || SQLITE_SUFFIXES.iter().any(|s| lower.ends_with(s)) {
        return Err(HostLockError::UnsafePath);
    }
    let parent = canonical_parent(absolute.parent().ok_or(HostLockError::UnsafePath)?)?;
    let path = parent.join(name);
    if check_existing_regular(&path)? {
        let resolved = fs::canonicalize(&path)?;
        if resolved.parent() != Some(parent.as_path()) {
            return Err(HostLockError::UnsafePath);
        }
        Ok(resolved)
    } else {
        // Short-style Windows names could become aliases of long filenames.
        #[cfg(windows)]
        if name.to_string_lossy().contains('~') {
            return Err(HostLockError::UnsafePath);
        }
        Ok(path)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            loop {
                let path = fs::canonicalize(std::env::temp_dir())
                    .unwrap()
                    .join(format!(
                        "awb-ownership-{}-{}",
                        std::process::id(),
                        NEXT.fetch_add(1, Ordering::Relaxed)
                    ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("fixture: {e}"),
                }
            }
        }
        fn db(&self) -> PathBuf {
            self.0.join("work.db")
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn ownership_contends_on_alias_and_releases_without_deleting_lock() {
        let f = Fixture::new();
        let first = HostOwnership::acquire(f.db()).unwrap();
        assert!(!first.db_path().exists());
        assert!(matches!(
            HostOwnership::acquire(f.0.join(".").join("work.db")),
            Err(HostLockError::Busy)
        ));
        let child = f.0.join("sub");
        fs::create_dir(&child).unwrap();
        assert!(matches!(
            HostOwnership::acquire(child.join("..").join("work.db")),
            Err(HostLockError::Busy)
        ));
        let independent = HostOwnership::acquire(f.0.join("independent.db")).unwrap();
        assert_ne!(independent.db_path(), first.db_path());
        drop(first);
        assert!(f.0.join("work.db.awb-host.lock").is_file());
        assert!(HostOwnership::acquire(f.db()).is_ok());
    }
    #[test]
    fn refuses_hard_link_alias_and_nonregular_paths() {
        let f = Fixture::new();
        fs::write(f.db(), b"untouched").unwrap();
        let alias = f.0.join("copy.db");
        fs::hard_link(f.db(), &alias).unwrap();
        assert!(matches!(
            HostOwnership::acquire(f.db()),
            Err(HostLockError::UnsafePath)
        ));
        assert!(matches!(
            HostOwnership::acquire(alias),
            Err(HostLockError::UnsafePath)
        ));
        assert_eq!(fs::read(f.db()).unwrap(), b"untouched");
        assert!(!f.0.join("work.db.awb-host.lock").exists());
        for name in [
            &f.0,
            &f.0.join("other.db-wal"),
            &f.0.join("other.db.awb-host.lock"),
        ] {
            assert!(matches!(
                HostOwnership::acquire(name),
                Err(HostLockError::UnsafePath)
            ));
        }
    }
    #[test]
    fn companion_must_be_plain_empty_and_not_hard_linked() {
        let f = Fixture::new();
        let lock = f.0.join("work.db.awb-host.lock");
        fs::write(&lock, b"unrelated").unwrap();
        assert!(matches!(
            HostOwnership::acquire(f.db()),
            Err(HostLockError::UnsafePath)
        ));
        assert_eq!(fs::read(&lock).unwrap(), b"unrelated");
        assert!(!f.db().exists());
        fs::remove_file(&lock).unwrap();
        let other = f.0.join("other");
        fs::write(&other, []).unwrap();
        fs::hard_link(other, &lock).unwrap();
        assert!(matches!(
            HostOwnership::acquire(f.db()),
            Err(HostLockError::UnsafePath)
        ));
        assert!(!f.db().exists());
    }
    #[cfg(unix)]
    #[test]
    fn rejects_db_parent_and_sidecar_links_before_store_access() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let other = f.0.join("untouched");
        fs::write(&other, b"original").unwrap();
        for path in [
            f.db(),
            f.0.join("work.db.awb-host.lock"),
            f.0.join("work.db-wal"),
        ] {
            symlink(&other, &path).unwrap();
            assert!(matches!(
                HostOwnership::acquire(f.db()),
                Err(HostLockError::UnsafePath)
            ));
            fs::remove_file(path).unwrap();
        }
        let alias = f.0.join("alias");
        symlink(&f.0, &alias).unwrap();
        assert!(matches!(
            HostOwnership::acquire(alias.join("work.db")),
            Err(HostLockError::UnsafePath)
        ));
        assert_eq!(fs::read(other).unwrap(), b"original");
        assert!(!f.db().exists());
    }
}
