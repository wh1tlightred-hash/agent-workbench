//! SHA-256 via the Windows platform API; no dependency expansion.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Security::Cryptography::{
        BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider, BCryptHash,
        BCryptOpenAlgorithmProvider,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, GetFileInformationByHandle,
    },
};
pub const MAX_BYTES: usize = 64 * 1024 * 1024;
pub fn validated_file(path: &Path) -> io::Result<File> {
    let meta = fs::symlink_metadata(path)?;
    if !path.is_absolute()
        || path.canonicalize()? != path
        || !meta.is_file()
        || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    {
        return Err(io::Error::other("unsafe fixture path"));
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    // SAFETY: writable plain Win32 output, file handle remains owned.
    let mut info = unsafe { std::mem::zeroed::<BY_HANDLE_FILE_INFORMATION>() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || info.nNumberOfLinks != 1 {
        return Err(io::Error::other("fixture link denied"));
    }
    Ok(file)
}
pub fn sha256(data: &[u8]) -> io::Result<[u8; 32]> {
    if data.len() > MAX_BYTES {
        return Err(io::Error::other("digest size exceeded"));
    }
    let mut alg = ptr::null_mut();
    // SAFETY: valid static algorithm string and output handle storage.
    let code =
        unsafe { BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_SHA256_ALGORITHM, ptr::null(), 0) };
    if code < 0 || alg.is_null() {
        return Err(io::Error::other("SHA256 provider unavailable"));
    }
    let mut out = [0u8; 32];
    // SAFETY: valid provider, bounded input and exact digest length; no secret.
    let code = unsafe {
        BCryptHash(
            alg,
            ptr::null(),
            0,
            data.as_ptr(),
            data.len() as u32,
            out.as_mut_ptr(),
            32,
        )
    };
    // SAFETY: algorithm handle is uniquely owned and no hash is outstanding.
    let closed = unsafe { BCryptCloseAlgorithmProvider(alg, 0) };
    if code < 0 || closed < 0 {
        return Err(io::Error::other("SHA256 failed"));
    }
    Ok(out)
}
pub fn digest_file(file: &File) -> io::Result<String> {
    let mut data = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut data)?;
    if data.is_empty() {
        return Err(io::Error::other("empty fixture"));
    }
    Ok(hex(&sha256(&data)?))
}
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for b in bytes {
        write!(out, "{b:02x}").expect("String write");
    }
    out
}
