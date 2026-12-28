//! Helper derives the private work directory exclusively from current_dir
//! selected by the trusted parent, never from payload/argv/env.
use crate::native::exact_dir;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
pub(crate) struct Workdir(pub(crate) PathBuf);
impl Workdir {
    pub(crate) fn create() -> io::Result<Self> {
        let base = std::env::current_dir()?.canonicalize()?;
        exact_dir(&base)?;
        if base.read_dir()?.next().is_some() {
            return Err(io::Error::other("expected empty private root"));
        }
        let p = base.join("fixture");
        fs::create_dir(&p)?;
        exact_dir(&p)?;
        Ok(Self(p))
    }
}
impl Drop for Workdir {
    fn drop(&mut self) {
        // Own fixed newly-created directory under the parent's fresh scratch.
        // Unconfirmed helper exit deliberately skips Drop and retains evidence.
        if exact_dir(&self.0).is_ok() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
pub(crate) fn bounded_marker(path: &Path, max: usize) -> io::Result<Option<Vec<u8>>> {
    use std::{io::Read, os::windows::fs::MetadataExt};
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || meta.len() > max as u64
    {
        return Err(io::Error::other("invalid marker"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(max as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(io::Error::other("marker exceeds cap"));
    }
    Ok(Some(bytes))
}
