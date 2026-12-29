use super::*;
use std::{
    ffi::{OsStr, OsString, c_void},
    fs::File,
    io::{Read, Write},
    mem::{MaybeUninit, offset_of, size_of},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Path, Prefix},
    ptr::{null, null_mut},
    sync::{Arc, OnceLock},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER,
        ERROR_NO_TOKEN, GENERIC_ALL, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
        LocalFree,
    },
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation,
        GetLengthSid, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetTokenInformation,
        INHERIT_ONLY_ACE, INHERITED_ACE, IsValidAcl, IsValidSecurityDescriptor, IsValidSid,
        IsWellKnownSid, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER, TokenOwner,
        TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid,
    },
    Storage::FileSystem::*,
    System::{
        Com::CoTaskMemFree,
        Threading::{GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken},
    },
    UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath},
};

const DRIVE_FIXED: u32 = 3;
const FILE_PERSISTENT_ACLS: u32 = 8;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
const MAX_WIDE: usize = 32768;

type SharedDir = Arc<Directory>;
type SharedSid = Arc<OwnerSid>;

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
struct FileKey {
    volume: u64,
    id: [u8; 16],
}
#[derive(Clone, Copy)]
enum AclKind {
    ExplicitDir,
    ExplicitFile,
    InheritedFile,
}
fn from_code(code: u32) -> PrivateStoreError {
    match code {
        ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS => PrivateStoreError::AlreadyExists,
        ERROR_FILE_NOT_FOUND => PrivateStoreError::Missing,
        _ => PrivateStoreError::Io(code),
    }
}
fn last_code() -> u32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32
}
fn last() -> PrivateStoreError {
    from_code(last_code())
}
fn fs_error(e: std::io::Error) -> PrivateStoreError {
    from_code(e.raw_os_error().unwrap_or(0) as u32)
}
fn wide(p: &OsStr) -> Result<Vec<u16>> {
    let mut w: Vec<_> = p.encode_wide().collect();
    if w.is_empty() || w.len() >= MAX_WIDE || w.contains(&0) {
        return Err(PrivateStoreError::UnsafePath);
    }
    w.push(0);
    Ok(w)
}
fn path_wide(p: &Path) -> Result<Vec<u16>> {
    wide(p.as_os_str())
}

/// Own a Windows allocation from LocalAlloc-compatible APIs.
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: owned LocalAlloc-compatible result, freed exactly once.
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}
struct ComString(*mut u16);
impl Drop for ComString {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: SHGetKnownFolderPath's owned CoTaskMem allocation.
            unsafe {
                CoTaskMemFree(self.0.cast());
            }
        }
    }
}
fn returned_wide(ptr: *const u16) -> Result<OsString> {
    if ptr.is_null() {
        return Err(PrivateStoreError::UnsafePath);
    }
    // SAFETY: caller supplies an OS-owned NUL-terminated wide string, kept
    // alive during the bounded scan. Returned bytes are copied.
    let mut data = Vec::new();
    for i in 0..MAX_WIDE {
        let c = unsafe { *ptr.add(i) };
        if c == 0 {
            return Ok(OsString::from_wide(&data));
        }
        data.push(c);
    }
    Err(PrivateStoreError::UnsafePath)
}

struct OwnerSid {
    // SID pointers need aligned storage. Buffer length includes padding.
    words: Vec<u32>,
    text: String,
}
impl OwnerSid {
    fn ptr(&self) -> PSID {
        self.words.as_ptr().cast_mut().cast()
    }
}
fn query_token(token: &OwnedHandle, class: i32) -> Result<(Vec<usize>, usize)> {
    let mut size = 0u32;
    // SAFETY: standard size query; null buffer with length zero.
    let ok = unsafe { GetTokenInformation(token.as_raw_handle(), class, null_mut(), 0, &mut size) };
    if ok != 0 || last_code() != ERROR_INSUFFICIENT_BUFFER || size == 0 || size > 64 * 1024 {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    let mut words = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    let mut used = size;
    // SAFETY: aligned allocated buffer, size from bounded query, pointer
    // remains live through call. Token is owned and queried only.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            words.as_mut_ptr().cast(),
            size,
            &mut used,
        )
    } == 0
        || used > size
        || used == 0
    {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    Ok((words, used as usize))
}
fn checked_sid_len(ptr: PSID, base: *const u8, len: usize) -> Result<usize> {
    // Check actual pointer/length before any SID accessor. SID prefix is
    // 8 bytes, SubAuthorityCount gives additional 4-byte elements.
    let off = (ptr as usize)
        .checked_sub(base as usize)
        .ok_or(PrivateStoreError::UnsafeAcl)?;
    if off.checked_add(8).is_none_or(|n| n > len) || off % 4 != 0 {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    // SAFETY: prefix bounded above, pointer from Windows buffer.
    let count = unsafe { *ptr.cast::<u8>().add(1) } as usize;
    let sidlen = 8usize
        .checked_add(count.checked_mul(4).ok_or(PrivateStoreError::UnsafeAcl)?)
        .ok_or(PrivateStoreError::UnsafeAcl)?;
    if off.checked_add(sidlen).is_none_or(|n| n>len)
        // SAFETY: the complete SID is bounded by the validated buffer.
        || unsafe { IsValidSid(ptr) }==0
        // SAFETY: IsValidSid succeeded and the complete SID is present.
        || unsafe { GetLengthSid(ptr) } as usize != sidlen
    {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    Ok(sidlen)
}
fn current_owner() -> Result<SharedSid> {
    let mut h: HANDLE = null_mut();
    // SAFETY: process/thread pseudo handles and writable valid token output.
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut h) } != 0 {
        // SAFETY: successful OpenThreadToken returned owned HANDLE.
        drop(unsafe { OwnedHandle::from_raw_handle(h) });
        return Err(PrivateStoreError::UnsafeAcl);
    }
    if last_code() != ERROR_NO_TOKEN {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    // SAFETY: bounded access request and valid output for process token.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut h) } == 0 {
        return Err(last());
    }
    // SAFETY: successful OpenProcessToken returned owned HANDLE.
    let token = unsafe { OwnedHandle::from_raw_handle(h) };
    let (user, ulen) = query_token(&token, TokenUser)?;
    let (owner, olen) = query_token(&token, TokenOwner)?;
    if ulen < size_of::<TOKEN_USER>() || olen < size_of::<TOKEN_OWNER>() {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    // SAFETY: aligned token buffers initialized by successful queries,
    // checked size for the pointer-containing header.
    let user_sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    // SAFETY: same header check and successful TokenOwner query.
    let owner_sid = unsafe { (*owner.as_ptr().cast::<TOKEN_OWNER>()).Owner };
    let bytes = checked_sid_len(user_sid, user.as_ptr().cast(), ulen)?;
    checked_sid_len(owner_sid, owner.as_ptr().cast(), olen)?;
    // SAFETY: both complete validated SIDs in live query buffers.
    if unsafe { EqualSid(user_sid, owner_sid) } == 0 {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    let mut copy = vec![0u32; bytes.div_ceil(4)];
    // SAFETY: validated size and live SID buffer, destination aligned and
    // sized for complete copy, nonoverlapping.
    unsafe {
        std::ptr::copy_nonoverlapping(user_sid.cast::<u8>(), copy.as_mut_ptr().cast::<u8>(), bytes);
    }
    let mut out = null_mut();
    // SAFETY: validated SID and writable string pointer, ownership LocalFree.
    if unsafe { ConvertSidToStringSidW(user_sid, &mut out) } == 0 {
        return Err(last());
    }
    let string = Local(out.cast());
    let text = returned_wide(string.0.cast())?
        .into_string()
        .map_err(|_| PrivateStoreError::UnsafeAcl)?;
    if !text.starts_with("S-") || !text[2..].bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    Ok(Arc::new(OwnerSid { words: copy, text }))
}
fn owner_sd(sid: &OwnerSid, dir: bool) -> Result<Local> {
    let inheritance = if dir { "OICI" } else { "" };
    let text = format!("O:{}D:P(A;{};FA;;;{})", sid.text, inheritance, sid.text);
    let w = wide(OsStr::new(&text))?;
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: trusted generated SDDL NUL terminated, returned allocation
    // owned by caller and released by Local. No arbitrary SDDL input.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        )
    } == 0
    {
        return Err(last());
    }
    if sd.is_null() {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    Ok(Local(sd))
}
fn attrs(sd: &Local) -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    }
}

fn file_info<T>(f: &File, class: FILE_INFO_BY_HANDLE_CLASS) -> Result<T> {
    let mut b = MaybeUninit::<T>::uninit();
    // SAFETY: call sites use the exact documented output T for class,
    // valid live file and correctly aligned struct-sized output.
    if unsafe {
        GetFileInformationByHandleEx(
            f.as_raw_handle(),
            class,
            b.as_mut_ptr().cast(),
            size_of::<T>() as u32,
        )
    } == 0
    {
        return Err(last());
    }
    // SAFETY: matching class succeeded and initialized its documented T.
    Ok(unsafe { b.assume_init() })
}
fn file_key(f: &File, dir: bool) -> Result<(FileKey, u64)> {
    // SAFETY: valid live file handle.
    if unsafe { GetFileType(f.as_raw_handle()) } != FILE_TYPE_DISK {
        return Err(PrivateStoreError::UnsafePath);
    }
    let tag: FILE_ATTRIBUTE_TAG_INFO = file_info(f, FileAttributeTagInfo)?;
    if tag.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || tag.ReparseTag != 0
        || (tag.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != dir
    {
        return Err(PrivateStoreError::UnsafePath);
    }
    let standard: FILE_STANDARD_INFO = file_info(f, FileStandardInfo)?;
    if standard.DeletePending
        || standard.Directory != dir
        || (!dir && standard.NumberOfLinks != 1)
        || standard.EndOfFile < 0
    {
        return Err(PrivateStoreError::UnsafePath);
    }
    let id: FILE_ID_INFO = file_info(f, FileIdInfo)?;
    Ok((
        FileKey {
            volume: id.VolumeSerialNumber,
            id: id.FileId.Identifier,
        },
        standard.EndOfFile as u64,
    ))
}
fn final_path(f: &File) -> Result<PathBuf> {
    let mut w = vec![0u16; MAX_WIDE];
    // SAFETY: buffer has declared capacity, live file handle.
    let n = unsafe {
        GetFinalPathNameByHandleW(
            f.as_raw_handle(),
            w.as_mut_ptr(),
            w.len() as u32,
            FILE_NAME_NORMALIZED | VOLUME_NAME_DOS,
        )
    } as usize;
    if n == 0 || n >= w.len() || w[n] != 0 {
        return Err(PrivateStoreError::UnsafePath);
    }
    Ok(PathBuf::from(OsString::from_wide(&w[..n])))
}
fn verify_local_volume(f: &File) -> Result<()> {
    let mut flags = 0;
    let mut fsname = vec![0u16; 64];
    // SAFETY: optional output pointers null; remaining buffers valid.
    if unsafe {
        GetVolumeInformationByHandleW(
            f.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            fsname.as_mut_ptr(),
            fsname.len() as u32,
        )
    } == 0
    {
        return Err(last());
    }
    let end = fsname
        .iter()
        .position(|&x| x == 0)
        .ok_or(PrivateStoreError::UnsafePath)?;
    if OsString::from_wide(&fsname[..end]) != "NTFS" || flags & FILE_PERSISTENT_ACLS == 0 {
        return Err(PrivateStoreError::UnsafePath);
    }
    Ok(())
}

/// Verify exact owner and DACL on actual handle. No broad allow or repair.
fn verify_acl(f: &File, sid: &OwnerSid, kind: AclKind) -> Result<()> {
    let mut owner: PSID = null_mut();
    let mut acl: *mut ACL = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: live handle, outputs writable, security descriptor allocated
    // by API, other output pointers borrowed from descriptor.
    let code = unsafe {
        GetSecurityInfo(
            f.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        )
    };
    let allocation = Local(sd);
    if code != 0 {
        return Err(from_code(code));
    }
    if allocation.0.is_null() || owner.is_null() || acl.is_null()
        // SAFETY: non-null OS-returned descriptor/SID/ACL kept alive by allocation.
        || unsafe { IsValidSecurityDescriptor(sd) }==0
        // SAFETY: same valid OS descriptor output pointers.
        || unsafe { IsValidSid(owner) }==0
        // SAFETY: owner and copied token SID validated.
        || unsafe { EqualSid(owner,sid.ptr()) }==0
        // SAFETY: OS-returned ACL pointer from live validated descriptor.
        || unsafe { IsValidAcl(acl) }==0
    {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    let mut present = 0;
    let mut defaulted = 0;
    let mut dacl = null_mut();
    let mut ctrl = 0u16;
    let mut version = 0;
    // SAFETY: descriptor is live and all output pointers valid.
    if unsafe { GetSecurityDescriptorDacl(sd,&mut present,&mut dacl,&mut defaulted) }==0
        || present==0 || dacl!=acl
        // SAFETY: same validated descriptor and writable output pointers.
        || unsafe { GetSecurityDescriptorControl(sd,&mut ctrl,&mut version) }==0
    {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    let protected = ctrl & SE_DACL_PROTECTED != 0;
    let flags = match kind {
        AclKind::ExplicitDir if protected => OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
        AclKind::ExplicitFile if protected => 0,
        AclKind::InheritedFile if !protected => INHERITED_ACE,
        _ => return Err(PrivateStoreError::UnsafeAcl),
    };
    let mut info = MaybeUninit::<ACL_SIZE_INFORMATION>::uninit();
    // SAFETY: validated ACL and correct writable output type.
    if unsafe {
        GetAclInformation(
            acl,
            info.as_mut_ptr().cast(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    } == 0
    {
        return Err(last());
    }
    // SAFETY: previous call succeeded and initialized info.
    let info = unsafe { info.assume_init() };
    // SAFETY: live validated ACL header.
    let capacity = unsafe { (*acl).AclSize } as usize;
    if info.AceCount != 1
        || info.AclBytesInUse as usize > capacity
        || (info.AclBytesInUse as usize) < size_of::<ACL>()
    {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    let mut ace = null_mut();
    // SAFETY: exactly one validated ACE, valid output pointer.
    if unsafe { GetAce(acl, 0, &mut ace) } == 0 || ace.is_null() {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    let off = (ace as usize)
        .checked_sub(acl as usize)
        .ok_or(PrivateStoreError::UnsafeAcl)?;
    if off
        .checked_add(size_of::<ACE_HEADER>())
        .is_none_or(|end| end > info.AclBytesInUse as usize)
    {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    // SAFETY: ACE header within validated ACL extent; unaligned read explicit.
    let header = unsafe { std::ptr::read_unaligned(ace.cast::<ACE_HEADER>()) };
    let length = header.AceSize as usize;
    let sid_off = offset_of!(ACCESS_ALLOWED_ACE, SidStart);
    if header.AceType != ACCESS_ALLOWED_ACE_TYPE
        || u32::from(header.AceFlags) != flags
        || length < sid_off + 8
        || off
            .checked_add(length)
            .is_none_or(|end| end > info.AclBytesInUse as usize)
    {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    // SAFETY: valid allow ACE structure with bounded header/mask and SID prefix.
    let mask = unsafe {
        std::ptr::read_unaligned(
            ace.cast::<u8>()
                .add(offset_of!(ACCESS_ALLOWED_ACE, Mask))
                .cast::<u32>(),
        )
    };
    // SAFETY: offset within verified allow ACE length.
    let actual = unsafe { ace.cast::<u8>().add(sid_off) }.cast::<c_void>();
    let sid_len = checked_sid_len(actual, ace.cast(), length)?;
    if sid_off+sid_len!=length || mask!=FILE_ALL_ACCESS
        // SAFETY: validated complete ACE SID and owned validated token SID.
        || unsafe {EqualSid(actual,sid.ptr())}==0
    {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    Ok(())
}

// The OS-managed LocalAppData directory does not itself need our private
// ACL, but reject an unrelated principal with effective modification rights
// at the immediate parent of a new protected private workspace base.
fn verify_profile_access(f: &File, sid: &OwnerSid) -> Result<()> {
    let mut owner: PSID = null_mut();
    let mut acl: *mut ACL = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: live metadata handle, valid outputs, returned descriptor owned.
    let rc = unsafe {
        GetSecurityInfo(
            f.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        )
    };
    let allocation = Local(sd);
    if rc != 0 {
        return Err(from_code(rc));
    }
    if allocation.0.is_null() || owner.is_null() || acl.is_null()
        // SAFETY: pointers in live OS-returned descriptor.
        || unsafe { IsValidSecurityDescriptor(sd) } == 0
        // SAFETY: non-null ACL and SID pointers in valid descriptor.
        || unsafe { IsValidAcl(acl) } == 0
        || unsafe { IsValidSid(owner) } == 0
    {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    // The OS-managed profile ancestor may have its user, SYSTEM and
    // Administrators; our new base/children never grant the latter groups.
    let trusted = |candidate: PSID| {
        // SAFETY: call sites supply validated complete SID pointers.
        unsafe {
            EqualSid(candidate, sid.ptr()) != 0
                || IsWellKnownSid(candidate, WinLocalSystemSid) != 0
                || IsWellKnownSid(candidate, WinBuiltinAdministratorsSid) != 0
        }
    };
    if !trusted(owner) {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    let mut info = MaybeUninit::<ACL_SIZE_INFORMATION>::uninit();
    // SAFETY: OS-validated ACL, correct output type.
    if unsafe {
        GetAclInformation(
            acl,
            info.as_mut_ptr().cast(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    } == 0
    {
        return Err(last());
    }
    // SAFETY: successful query initialized info.
    let info = unsafe { info.assume_init() };
    // SAFETY: validated ACL header, lifetime held by allocation.
    let capacity = unsafe { (*acl).AclSize } as usize;
    if info.AceCount == 0 || info.AceCount > 256 || info.AclBytesInUse as usize > capacity {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    let mutation = GENERIC_ALL
        | GENERIC_WRITE
        | FILE_WRITE_DATA
        | FILE_APPEND_DATA
        | FILE_WRITE_EA
        | FILE_WRITE_ATTRIBUTES
        | FILE_DELETE_CHILD
        | DELETE
        | WRITE_DAC
        | WRITE_OWNER;
    for i in 0..info.AceCount {
        let mut ace = null_mut();
        // SAFETY: index bounded by validated ACL count; valid output.
        if unsafe { GetAce(acl, i, &mut ace) } == 0 || ace.is_null() {
            return Err(PrivateStoreError::UnsafeAcl);
        }
        let off = (ace as usize)
            .checked_sub(acl as usize)
            .ok_or(PrivateStoreError::UnsafeAcl)?;
        if off
            .checked_add(size_of::<ACE_HEADER>())
            .is_none_or(|n| n > info.AclBytesInUse as usize)
        {
            return Err(PrivateStoreError::UnsafeAcl);
        }
        // SAFETY: header within checked ACL extent.
        let header = unsafe { std::ptr::read_unaligned(ace.cast::<ACE_HEADER>()) };
        let length = header.AceSize as usize;
        if length < size_of::<ACE_HEADER>()
            || off
                .checked_add(length)
                .is_none_or(|n| n > info.AclBytesInUse as usize)
        {
            return Err(PrivateStoreError::UnsafeAcl);
        }
        // A standard deny ACE adds no permission; all unmodeled ACE types
        // fail closed. Inherit-only entries do not grant effective access
        // here, and our dedicated child is created with protected ACL.
        if header.AceType == 1 {
            continue;
        }
        if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
            return Err(PrivateStoreError::UnsafeAcl);
        }
        let sid_off = offset_of!(ACCESS_ALLOWED_ACE, SidStart);
        if length < sid_off + 8 {
            return Err(PrivateStoreError::UnsafeAcl);
        }
        // SAFETY: mask and SID prefix within bounded validated allow ACE.
        let mask = unsafe {
            std::ptr::read_unaligned(
                ace.cast::<u8>()
                    .add(offset_of!(ACCESS_ALLOWED_ACE, Mask))
                    .cast::<u32>(),
            )
        };
        // SAFETY: bounded SID prefix in valid ACE allocation.
        let candidate = unsafe { ace.cast::<u8>().add(sid_off) }.cast::<c_void>();
        let sid_len = checked_sid_len(candidate, ace.cast(), length)?;
        if sid_len + sid_off != length {
            return Err(PrivateStoreError::UnsafeAcl);
        }
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE == 0
            && mask & mutation != 0
            && !trusted(candidate)
        {
            return Err(PrivateStoreError::UnsafeAcl);
        }
    }
    Ok(())
}
fn verify_current_sid(expected: &OwnerSid) -> Result<()> {
    let actual = current_owner()?;
    // SAFETY: both SID copies are validated owned storage.
    if unsafe { EqualSid(actual.ptr(), expected.ptr()) } == 0 {
        return Err(PrivateStoreError::UnsafeAcl);
    }
    Ok(())
}

fn open_file(
    path: &Path,
    access: u32,
    share: u32,
    create: u32,
    flags: u32,
    security: Option<&SECURITY_ATTRIBUTES>,
) -> Result<File> {
    let p = path_wide(path)?;
    // SAFETY: valid NUL-terminated path; optional initialized security
    // attributes (noninheritable), no template; caller checks actual handle.
    let h = unsafe {
        CreateFileW(
            p.as_ptr(),
            access,
            share,
            security.map_or(null(), |s| s),
            create,
            flags,
            null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(last());
    }
    // SAFETY: successful CreateFileW returned owned file handle.
    Ok(unsafe { File::from_raw_handle(h) })
}
fn checked_component(name: &OsStr) -> Result<()> {
    let s = name.to_str().ok_or(PrivateStoreError::UnsafePath)?;
    if s.is_empty()
        || s.ends_with('.')
        || s.ends_with(' ')
        || s.contains('~')
        || s.chars().any(|c| {
            c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|' | '/' | '\\')
        })
    {
        return Err(PrivateStoreError::UnsafePath);
    }
    let base = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        base.strip_prefix(p).is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    }) {
        return Err(PrivateStoreError::UnsafePath);
    }
    Ok(())
}
fn dir_handle(path: &Path) -> Result<File> {
    // Attribute/ACL-only opens do not reliably participate in Windows
    // sharing checks. Directory data access + no FILE_SHARE_DELETE pins
    // the actual object against ordinary DELETE/rename while held.
    open_file(
        path,
        FILE_LIST_DIRECTORY | READ_CONTROL | FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        None,
    )
}
struct Directory {
    file: File,
    path: PathBuf,
    key: FileKey,
}
impl Directory {
    fn open_private(path: &Path, sid: &OwnerSid) -> Result<Self> {
        let file = dir_handle(path)?;
        let (key, _) = file_key(&file, true)?;
        verify_acl(&file, sid, AclKind::ExplicitDir)?;
        verify_local_volume(&file)?;
        let canonical = final_path(&file)?;
        if canonical != path {
            return Err(PrivateStoreError::UnsafePath);
        }
        Ok(Self {
            file,
            path: canonical,
            key,
        })
    }
    fn create_private(path: &Path, sid: &OwnerSid) -> Result<Self> {
        let sd = owner_sd(sid, true)?;
        let a = attrs(&sd);
        let w = path_wide(path)?;
        // SAFETY: generated fixed path, initialized owner-only protected
        // SECURITY_ATTRIBUTES live during atomic CreateDirectoryW.
        if unsafe { CreateDirectoryW(w.as_ptr(), &a) } == 0 {
            return Err(last());
        }
        Self::open_private(path, sid)
    }
    fn verify(&self, sid: &OwnerSid) -> Result<()> {
        let (key, _) = file_key(&self.file, true)?;
        if key != self.key || final_path(&self.file)? != self.path {
            return Err(PrivateStoreError::UnsafePath);
        }
        verify_acl(&self.file, sid, AclKind::ExplicitDir)?;
        let reopened = dir_handle(&self.path)?;
        if file_key(&reopened, true)?.0 != self.key || final_path(&reopened)? != self.path {
            return Err(PrivateStoreError::UnsafePath);
        }
        verify_acl(&reopened, sid, AclKind::ExplicitDir)
    }
}
/// Only the OS-known current-user LocalAppData directory may host the
/// generated disposable QA base. Inspect original ancestor components
/// before normalization; no user/agent path or environment variable.
fn local_app_data(sid: &OwnerSid) -> Result<Directory> {
    let mut raw = null_mut();
    // SAFETY: documented known-folder call with current user and writable
    // output. CoTaskMemFree returned allocation even on failure.
    let hr = unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, null_mut(), &mut raw) };
    let w = ComString(raw);
    if hr < 0 {
        return Err(PrivateStoreError::UnsafePath);
    }
    let path = PathBuf::from(returned_wide(w.0)?);
    let mut prefix = PathBuf::new();
    let mut disk = None;
    let mut last_dir = None;
    for component in path.components() {
        match component {
            Component::Prefix(p) => {
                let Prefix::Disk(letter) = p.kind() else {
                    return Err(PrivateStoreError::UnsafePath);
                };
                disk = Some(letter);
                prefix.push(p.as_os_str());
                continue;
            }
            Component::RootDir => prefix.push(component.as_os_str()),
            Component::Normal(name) => {
                checked_component(name)?;
                prefix.push(name);
            }
            _ => return Err(PrivateStoreError::UnsafePath),
        }
        let f = dir_handle(&prefix)?;
        file_key(&f, true)?;
        last_dir = Some(f);
    }
    let letter = disk.ok_or(PrivateStoreError::UnsafePath)? as char;
    let root = wide(OsStr::new(&format!("{letter}:\\")))?;
    // SAFETY: valid absolute drive root string.
    if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
        return Err(PrivateStoreError::UnsafePath);
    }
    let drive = wide(OsStr::new(&format!("{letter}:")))?;
    let mut device = vec![0u16; MAX_WIDE];
    // SAFETY: NUL-terminated drive name and correctly sized output.
    let n = unsafe { QueryDosDeviceW(drive.as_ptr(), device.as_mut_ptr(), device.len() as u32) }
        as usize;
    let end = device
        .iter()
        .position(|&x| x == 0)
        .ok_or(PrivateStoreError::UnsafePath)?;
    if n == 0 || end >= n {
        return Err(PrivateStoreError::UnsafePath);
    }
    let device = String::from_utf16(&device[..end]).map_err(|_| PrivateStoreError::UnsafePath)?;
    let device = device.to_ascii_lowercase();
    let suffix = device
        .strip_prefix("\\device\\harddiskvolume")
        .ok_or(PrivateStoreError::UnsafePath)?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PrivateStoreError::UnsafePath);
    }
    let file = last_dir.ok_or(PrivateStoreError::UnsafePath)?;
    verify_local_volume(&file)?;
    verify_profile_access(&file, sid)?;
    let canonical = final_path(&file)?;
    let (key, _) = file_key(&file, true)?;
    Ok(Directory {
        file,
        path: canonical,
        key,
    })
}

pub struct PrivateBase {
    profile: SharedDir,
    base: SharedDir,
    sid: SharedSid,
}
impl fmt::Debug for PrivateBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PrivateBase([REDACTED])")
    }
}
impl PrivateBase {
    pub fn create_new_qa(id: &str) -> Result<Self> {
        Self::base(id, true)
    }
    pub fn open_qa(id: &str) -> Result<Self> {
        Self::base(id, false)
    }
    fn base(id: &str, create: bool) -> Result<Self> {
        if !hex(id, 32) {
            return Err(PrivateStoreError::InvalidId);
        }
        let sid = current_owner()?;
        let profile = Arc::new(local_app_data(&sid)?);
        let path = profile
            .path
            .join(format!("awb-windows-private-store-qa-{id}"));
        let base = Arc::new(if create {
            Directory::create_private(&path, &sid)?
        } else {
            Directory::open_private(&path, &sid)?
        });
        if base.key.volume != profile.key.volume {
            return Err(PrivateStoreError::UnsafePath);
        }
        Ok(Self { profile, base, sid })
    }
    pub fn path(&self) -> &Path {
        &self.base.path
    }
    pub fn create_workspace(&self, id: &str) -> Result<PrivateWorkspace> {
        self.workspace(id, true)
    }
    /// A pre-existing directory is not an initialized workspace. Require
    /// even the path guard to have a private bounded nonempty marker.
    /// Caller must still verify exact expected graph/build marker BEFORE
    /// acquiring/recovering the runtime ledger.
    pub fn open_workspace(&self, id: &str) -> Result<PrivateWorkspace> {
        let ws = self.workspace(id, false)?;
        ws.read_private(&ws.root, "workspace.json", 32 * 1024)?;
        Ok(ws)
    }
    pub fn open_workspace_checked(
        &self,
        id: &str,
        expected: &WorkspaceMarker,
    ) -> Result<PrivateWorkspace> {
        let ws = self.open_workspace(id)?;
        ws.verify_marker(expected)?;
        Ok(ws)
    }
    fn workspace(&self, id: &str, create: bool) -> Result<PrivateWorkspace> {
        if !hex(id, 32) {
            return Err(PrivateStoreError::InvalidId);
        }
        verify_current_sid(&self.sid)?;
        verify_profile_access(&self.profile.file, &self.sid)?;
        self.base.verify(&self.sid)?;
        let path = self.base.path.join(id);
        let make = |p: &Path| {
            if create {
                Directory::create_private(p, &self.sid)
            } else {
                Directory::open_private(p, &self.sid)
            }
        };
        let root = make(&path)?;
        let workdir = make(&root.path.join("fixture-workdir"))?;
        let artifacts = make(&root.path.join("artifacts"))?;
        if [root.key.volume, workdir.key.volume, artifacts.key.volume]
            .iter()
            .any(|&v| v != self.base.key.volume)
        {
            return Err(PrivateStoreError::UnsafePath);
        }
        let db = root.path.join(StorageFile::Database.basename());
        Ok(PrivateWorkspace {
            _profile: self.profile.clone(),
            base: self.base.clone(),
            root,
            workdir,
            artifacts,
            sid: self.sid.clone(),
            id: id.into(),
            db,
            database_pin: OnceLock::new(),
        })
    }
}
struct DatabasePin {
    file: File,
    key: FileKey,
}
pub struct PrivateWorkspace {
    _profile: SharedDir,
    base: SharedDir,
    root: Directory,
    workdir: Directory,
    artifacts: Directory,
    sid: SharedSid,
    id: String,
    db: PathBuf,
    // A real DB data-read handle, not a metadata-only check, remains
    // open without delete sharing for the entire workspace session.
    // Never rebind this live capability to another file object.
    database_pin: OnceLock<DatabasePin>,
}
impl fmt::Debug for PrivateWorkspace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PrivateWorkspace([REDACTED])")
    }
}
impl PrivateWorkspace {
    pub fn root_path(&self) -> &Path {
        &self.root.path
    }
    pub fn db_path(&self) -> &Path {
        &self.db
    }
    pub fn fixed_path(&self, kind: StorageFile) -> PathBuf {
        self.root.path.join(kind.basename())
    }
    fn verify_identity(&self) -> Result<()> {
        verify_current_sid(&self.sid)?;
        verify_profile_access(&self._profile.file, &self.sid)?;
        if file_key(&self._profile.file, true)?.0 != self._profile.key
            || final_path(&self._profile.file)? != self._profile.path
        {
            return Err(PrivateStoreError::UnsafePath);
        }
        self.base.verify(&self.sid)?;
        self.root.verify(&self.sid)?;
        self.workdir.verify(&self.sid)?;
        self.artifacts.verify(&self.sid)?;
        Ok(())
    }
    fn verified_storage(&self, kind: StorageFile) -> Result<Option<(File, FileKey, u64)>> {
        let p = self.fixed_path(kind);
        let (access, share) = if kind == StorageFile::Database {
            (
                FILE_READ_DATA | READ_CONTROL | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
            )
        } else {
            // SQLite may legitimately create/remove sidecars. These
            // short-lived verification handles must not pin sidecars.
            (
                READ_CONTROL | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            )
        };
        let f = match open_file(
            &p,
            access,
            share,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        ) {
            Ok(f) => f,
            Err(PrivateStoreError::Missing) => return Ok(None),
            Err(e) => return Err(e),
        };
        let (key, len) = file_key(&f, false)?;
        verify_acl(&f, &self.sid, AclKind::InheritedFile)?;
        if key.volume != self.root.key.volume || final_path(&f)? != p {
            return Err(PrivateStoreError::UnsafePath);
        }
        if kind == StorageFile::Lock && len != 0 {
            return Err(PrivateStoreError::UnsafePath);
        }
        Ok(Some((f, key, len)))
    }
    fn pin_database(&self, file: File, key: FileKey) -> Result<()> {
        // The file came from verified_storage(Database): it has data
        // read access and forbids delete sharing. Concurrent callers
        // may both inspect, but only the first exact object can bind.
        if self.database_pin.get().is_none() {
            let _ = self.database_pin.set(DatabasePin { file, key });
        }
        let pin = self
            .database_pin
            .get()
            .ok_or(PrivateStoreError::UnsafePath)?;
        if pin.key != key
            || file_key(&pin.file, false)?.0 != key
            || final_path(&pin.file)? != self.db
        {
            return Err(PrivateStoreError::UnsafePath);
        }
        verify_acl(&pin.file, &self.sid, AclKind::InheritedFile)
    }
    fn require_no_rollback_journal(&self) -> Result<()> {
        // An existing rollback journal can cause SQLite to replay or
        // delete recovery material before a later checked callback.
        // Strict WAL storage does not authorize that recovery mode.
        // Inspect the name itself without following a reparse point;
        // only definite absence is accepted, never read or delete it.
        match std::fs::symlink_metadata(self.fixed_path(StorageFile::Journal)) {
            Ok(_) => Err(PrivateStoreError::UnsafePath),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(fs_error(e)),
        }
    }
    fn ledger_paths(&self, require_db: bool, require_lock: bool) -> Result<()> {
        self.verify_identity()?;
        self.require_no_rollback_journal()?;
        match self.verified_storage(StorageFile::Database)? {
            Some((file, key, _)) if require_db => self.pin_database(file, key)?,
            Some(_) => return Err(PrivateStoreError::AlreadyExists),
            None if require_db => return Err(PrivateStoreError::Missing),
            None if self.database_pin.get().is_some() => {
                return Err(PrivateStoreError::UnsafePath);
            }
            None => {}
        }
        for kind in [StorageFile::Wal, StorageFile::Shm] {
            // Initialization may not ask SQLite to interpret or remove
            // any orphan companion, even with a correct inherited ACL.
            // Existing strict WAL recovery accepts verified WAL/SHM only.
            if self.verified_storage(kind)?.is_some() && !require_db {
                return Err(PrivateStoreError::UnsafePath);
            }
        }
        if self.verified_storage(StorageFile::Lock)?.is_none() && require_lock {
            return Err(PrivateStoreError::Missing);
        }
        Ok(())
    }
    /// Before a fresh initialization (false), require absent DB and
    /// absent WAL/SHM/journal; before strict WAL recovery (true), retain
    /// the exact verified DB object and permit only verified WAL/SHM.
    /// No preexisting rollback journal in either mode. SQLite's own
    /// transient schema-creation journal may exist between checked hooks,
    /// never when the caller performs a strict preflight/checkpoint.
    pub fn preflight_ledger_paths(&self, require_db: bool) -> Result<()> {
        self.ledger_paths(require_db, false)
    }
    /// Same create/existing semantics as preflight, but caller holds the
    /// existing shared HostOwnership and its exact empty lock must exist.
    /// This check does not itself establish OS lock ownership.
    pub fn verify_ledger_paths(&self, require_db: bool) -> Result<()> {
        self.ledger_paths(require_db, true)
    }
    /// Verify the actual freshly created or opened DB/header handle passed
    /// by a trusted ledger checkpoint, not a later path-only check.
    pub fn verify_ledger_path_handle(&self, kind: StorageFile, file: &File) -> Result<()> {
        self.verify_identity()?;
        let (key, len) = file_key(file, false)?;
        verify_acl(file, &self.sid, AclKind::InheritedFile)?;
        if key.volume != self.root.key.volume || (kind == StorageFile::Lock && len != 0) {
            return Err(PrivateStoreError::UnsafePath);
        }
        let (reopened, actual, _) = self
            .verified_storage(kind)?
            .ok_or(PrivateStoreError::Missing)?;
        // Distinguish a different valid file object from an incorrect
        // path. Byte-identical files with the same owner/ACL are not
        // interchangeable even before checking the actual handle name.
        if actual != key {
            return Err(PrivateStoreError::PinMismatch);
        }
        if final_path(file)? != self.fixed_path(kind) {
            return Err(PrivateStoreError::UnsafePath);
        }
        if kind == StorageFile::Database {
            self.pin_database(reopened, key)?;
        }
        Ok(())
    }
    /// Caller must have held shared owner and successfully closed committed
    /// ledger already; marker-last metadata is never proof of a ledger CAS.
    pub fn publish_marker(&self, marker: &WorkspaceMarker) -> Result<()> {
        if marker.workspace_id() != self.id {
            return Err(PrivateStoreError::PinMismatch);
        }
        self.verify_ledger_paths(true)?;
        self.publish_bytes(
            &self.root,
            ".workspace.pending",
            "workspace.json",
            &marker.expected_bytes()?,
        )?;
        Ok(())
    }
    pub fn verify_marker(&self, expected: &WorkspaceMarker) -> Result<()> {
        if expected.workspace_id() != self.id {
            return Err(PrivateStoreError::PinMismatch);
        }
        self.verify_identity()?;
        let (bytes, _) = self.read_private(&self.root, "workspace.json", 32 * 1024)?;
        if bytes != expected.expected_bytes()? {
            return Err(PrivateStoreError::PinMismatch);
        }
        Ok(())
    }
}

fn rename_no_replace(file: &File, target: &Path) -> Result<()> {
    let name = path_wide(target)?;
    let units = name.len() - 1;
    let namebytes = units.checked_mul(2).ok_or(PrivateStoreError::InvalidData)?;
    let offset = offset_of!(FILE_RENAME_INFO, FileName);
    // Include extra zero terminator in allocated storage without including
    // it in FileNameLength. Allocate correctly aligned initialized memory.
    let total = offset
        .checked_add(namebytes)
        .and_then(|n| n.checked_add(2))
        .ok_or(PrivateStoreError::InvalidData)?
        .max(size_of::<FILE_RENAME_INFO>());
    let size = u32::try_from(total).map_err(|_| PrivateStoreError::InvalidData)?;
    if std::mem::align_of::<FILE_RENAME_INFO>() > std::mem::align_of::<usize>() {
        return Err(PrivateStoreError::Unsupported);
    }
    let mut buf = vec![0usize; total.div_ceil(size_of::<usize>())];
    let p = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: usize alignment is sufficient on supported Windows x64,
    // checked size and offsets include complete variable UTF-16 tail.
    // Initialize union flags zero (no replace or POSIX semantics),
    // RootDirectory null and absolute generated sibling target.
    unsafe {
        std::ptr::write(
            p,
            FILE_RENAME_INFO {
                Anonymous: FILE_RENAME_INFO_0 { Flags: 0 },
                RootDirectory: null_mut(),
                FileNameLength: namebytes as u32,
                FileName: [0],
            },
        );
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            p.cast::<u8>().add(offset).cast::<u16>(),
            units,
        );
        if SetFileInformationByHandle(file.as_raw_handle(), FileRenameInfo, p.cast(), size) == 0 {
            return Err(last());
        }
    }
    Ok(())
}

/// Live receipt for bytes published by this process; not serializable,
/// cloneable or reconstructible from a path/JSON object or database row.
pub struct ArtifactReceipt {
    binding: ArtifactBinding,
    key: FileKey,
    relative_path: String,
    sha256: String,
    bytes: usize,
}
impl fmt::Debug for ArtifactReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ArtifactReceipt([REDACTED])")
    }
}
impl ArtifactReceipt {
    pub fn relative_path(&self) -> &str {
        &self.relative_path
    }
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
    pub fn content_sha256(&self) -> &str {
        &self.binding.content_sha256
    }
}

impl PrivateWorkspace {
    fn verify_explicit_file(
        &self,
        f: &File,
        dir: &Directory,
        name: &str,
    ) -> Result<(FileKey, u64)> {
        let (key, len) = file_key(f, false)?;
        verify_acl(f, &self.sid, AclKind::ExplicitFile)?;
        if key.volume != dir.key.volume || final_path(f)? != dir.path.join(name) {
            return Err(PrivateStoreError::UnsafePath);
        }
        Ok((key, len))
    }
    fn read_private(
        &self,
        dir: &Directory,
        name: &str,
        limit: usize,
    ) -> Result<(Vec<u8>, FileKey)> {
        checked_component(OsStr::new(name))?;
        dir.verify(&self.sid)?;
        let mut f = open_file(
            &dir.path.join(name),
            GENERIC_READ | READ_CONTROL,
            FILE_SHARE_READ,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )?;
        let (key, len) = self.verify_explicit_file(&f, dir, name)?;
        if len == 0 || len > limit as u64 {
            return Err(PrivateStoreError::InvalidData);
        }
        let mut bytes = Vec::with_capacity(len as usize);
        (&mut f)
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(fs_error)?;
        if bytes.len() != len as usize || self.verify_explicit_file(&f, dir, name)? != (key, len) {
            return Err(PrivateStoreError::InvalidData);
        }
        dir.verify(&self.sid)?;
        Ok((bytes, key))
    }
    fn publish_bytes(
        &self,
        dir: &Directory,
        stage: &str,
        target: &str,
        bytes: &[u8],
    ) -> Result<FileKey> {
        checked_component(OsStr::new(stage))?;
        checked_component(OsStr::new(target))?;
        if bytes.is_empty() || bytes.len() > 64 * 1024 || stage == target {
            return Err(PrivateStoreError::InvalidData);
        }
        self.verify_identity()?;
        dir.verify(&self.sid)?;
        let sd = owner_sd(&self.sid, false)?;
        let a = attrs(&sd);
        // Source handle has DELETE for the handle-based rename, no sharing.
        // Source is created exclusively with protected explicit user ACL.
        let mut stage_file = open_file(
            &dir.path.join(stage),
            GENERIC_READ | GENERIC_WRITE | READ_CONTROL | DELETE,
            0,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            Some(&a),
        )?;
        let (key, len) = self.verify_explicit_file(&stage_file, dir, stage)?;
        if len != 0 {
            return Err(PrivateStoreError::InvalidData);
        }
        // Recheck the held parent and object before the first write.
        // The data-access directory pins prevent ordinary rename across
        // these checks; this is not a hostile same-user OS sandbox.
        self.verify_identity()?;
        dir.verify(&self.sid)?;
        if self.verify_explicit_file(&stage_file, dir, stage)? != (key, 0) {
            return Err(PrivateStoreError::UnsafePath);
        }
        stage_file.write_all(bytes).map_err(fs_error)?;
        stage_file.sync_all().map_err(fs_error)?;
        if self.verify_explicit_file(&stage_file, dir, stage)? != (key, bytes.len() as u64) {
            return Err(PrivateStoreError::InvalidData);
        }
        self.verify_identity()?;
        dir.verify(&self.sid)?;
        rename_no_replace(&stage_file, &dir.path.join(target))?;
        // From this point the target may exist. Failure preserves it and
        // must be reported as uncertainty, not permission to rerun/replace.
        if self.verify_explicit_file(&stage_file, dir, target).ok()
            != Some((key, bytes.len() as u64))
            || stage_file.sync_all().is_err()
        {
            return Err(PrivateStoreError::PublicationUncertain);
        }
        drop(stage_file);
        let (published, actual) = self
            .read_private(dir, target, 64 * 1024)
            .map_err(|_| PrivateStoreError::PublicationUncertain)?;
        if actual != key || published != bytes {
            return Err(PrivateStoreError::PublicationUncertain);
        }
        Ok(key)
    }
    /// Host only: call AFTER genuine durable terminal CAS and validated
    /// declared output. This storage experiment cannot prove that CAS or
    /// authorize a handoff; it checks the genuine contract receipt and text.
    pub fn publish_artifact(
        &self,
        receipt: &CompletionReceipt,
        text: &str,
    ) -> Result<ArtifactReceipt> {
        let binding = ArtifactBinding::from_completion(receipt)?;
        if binding.identity.workspace_epoch != self.id {
            return Err(PrivateStoreError::PinMismatch);
        }
        self.verify_ledger_paths(true)?;
        let dispatch = &binding.identity.dispatch_id;
        let name = format!("{dispatch}.json");
        let stage = format!(".{dispatch}.pending");
        let record = ArtifactRecord::new(&binding, text)?;
        let bytes = record.bytes()?;
        let key = self.publish_bytes(&self.artifacts, &stage, &name, &bytes)?;
        Ok(ArtifactReceipt {
            key,
            relative_path: format!("artifacts/{name}"),
            sha256: sha256(&bytes),
            bytes: bytes.len(),
            binding,
        })
    }
    pub fn read_artifact(
        &self,
        published: &ArtifactReceipt,
        receipt: &CompletionReceipt,
    ) -> Result<String> {
        let binding = ArtifactBinding::from_completion(receipt)?;
        if binding != published.binding || binding.identity.workspace_epoch != self.id {
            return Err(PrivateStoreError::PinMismatch);
        }
        self.verify_ledger_paths(true)?;
        let name = format!("{}.json", binding.identity.dispatch_id);
        if published.relative_path != format!("artifacts/{name}") {
            return Err(PrivateStoreError::InvalidData);
        }
        let (bytes, key) = self.read_private(&self.artifacts, &name, 64 * 1024)?;
        if key != published.key
            || bytes.len() != published.bytes
            || sha256(&bytes) != published.sha256
        {
            return Err(PrivateStoreError::InvalidData);
        }
        let record: ArtifactRecord =
            serde_json::from_slice(&bytes).map_err(|_| PrivateStoreError::InvalidData)?;
        // Require exact canonical named object emitted by this publisher,
        // not a positional-array interpretation or alternate data shape.
        if record.bytes()? != bytes {
            return Err(PrivateStoreError::InvalidData);
        }
        record.verify(&binding)
    }
}

// Pure test-only mapping; never expose volume identifiers or concrete paths
// in an invariant failure. The probe's closed stage classifier owns it.
#[cfg(test)]
fn probe_identity_result(volume_matches: bool, path_matches: bool) -> Result<()> {
    if volume_matches && path_matches {
        Ok(())
    } else {
        Err(PrivateStoreError::UnsafePath)
    }
}

// Hosted diagnostic only. Keep production create/open and all ACL predicates
// unchanged. This uses a separate generated, empty disposable QA base, never
// the later preview's base/IDs. It cannot confer workspace/dispatch authority.
#[cfg(test)]
#[test]
#[ignore = "explicit isolated hosted base-stage probe only"]
fn hosted_base_acl_probe() {
    println!(); // Separate libtest's test-name prefix from evidence.
    fn checked<T>(stage: &'static str, result: Result<T>) -> T {
        result.unwrap_or_else(|err| {
            let fault = match err {
                PrivateStoreError::UnsafeAcl => "unsafe_acl",
                PrivateStoreError::UnsafePath => "unsafe_path",
                PrivateStoreError::Unsupported => "unsupported",
                PrivateStoreError::AlreadyExists => "already_exists",
                PrivateStoreError::Io(_) => "io",
                _ => "other",
            };
            eprintln!("DIAGNOSTIC S1 hosted base probe stage={stage} fault={fault}");
            panic!("hosted private base stage refused");
        })
    }
    assert!(
        std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
            && std::env::var("RUNNER_OS").as_deref() == Ok("Windows"),
        "hosted Windows QA required"
    );
    let sid = checked("current_owner", current_owner());
    let profile = checked("known_folder_profile", local_app_data(&sid));
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).expect("hosted base probe random identity");
    let id: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let leaf = format!("awb-windows-private-store-qa-{id}");
    let path = profile.path.join(&leaf);
    let base = checked(
        "atomic_private_base",
        Directory::create_private(&path, &sid),
    );
    checked(
        "private_base_recheck",
        probe_identity_result(
            base.key.volume == profile.key.volume,
            base.path == path && base.path.parent() == Some(profile.path.as_path()),
        ),
    );
    // Exact pinned object, owner/ACL, canonical path and volume checks.
    checked("private_base_recheck", base.verify(&sid));
    // Leave this unique empty verified fixture to disposable-runner cleanup.
    // Never drop its no-delete pin and then delete a pathname that could
    // have changed identity; never sweep any directory.
    println!("PASS S1 hosted exact base ACL probe");
}
