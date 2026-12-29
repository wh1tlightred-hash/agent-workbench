//! Test-only default-owner normalization, restricted to an isolated exact
//! self-test child with a distinct TokenStatistics.TokenId. Never used by a
//! production binary or ordinary test process. No privileges are enabled and
//! no account, system policy, parent token, or non-fixture ACL is changed.
#![deny(unsafe_op_in_unsafe_fn)]
use awb_agent_contract::sha256;
use awb_windows_private_store::{PrivateBase, PrivateStoreError};
use std::{
    mem::{offset_of, size_of},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null_mut, read_unaligned},
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, HANDLE},
    Security::{
        EqualSid, GetLengthSid, GetTokenInformation, IsValidSid, PSID, SID_AND_ATTRIBUTES,
        SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_GROUPS, TOKEN_OWNER, TOKEN_QUERY,
        TOKEN_STATISTICS, TOKEN_USER, TokenGroups, TokenOwner, TokenStatistics, TokenUser,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};
pub const PARENT_TOKEN_ID_ENV: &str = "AWB_WINDOWS_PRIVATE_STORE_TEST_PARENT_TOKEN_ID";
const GROUP_OWNER: u32 = 0x8; // Win32 SE_GROUP_OWNER
const GROUP_DENY_ONLY: u32 = 0x10; // Win32 SE_GROUP_USE_FOR_DENY_ONLY
fn token(access: u32) -> std::io::Result<OwnedHandle> {
    let mut handle: HANDLE = null_mut();
    // SAFETY: live process pseudo-handle, valid writable output. No new
    // privileges are requested/enabled; caller chooses query/default-owner.
    if unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut handle) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: successful OpenProcessToken returns an owned handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}
fn query(token: &OwnedHandle, class: i32) -> (Vec<usize>, usize) {
    let mut needed = 0u32;
    // SAFETY: standard size probe with null buffer and valid length pointer.
    let result =
        unsafe { GetTokenInformation(token.as_raw_handle(), class, null_mut(), 0, &mut needed) };
    assert_eq!(result, 0);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(ERROR_INSUFFICIENT_BUFFER as i32)
    );
    assert!((1..=64 * 1024).contains(&needed));
    let mut buffer = vec![0usize; (needed as usize).div_ceil(size_of::<usize>())];
    let mut used = needed;
    // SAFETY: bounded, aligned allocated output and live token handle.
    assert_ne!(
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                class,
                buffer.as_mut_ptr().cast(),
                needed,
                &mut used,
            )
        },
        0,
        "token query failed: {}",
        std::io::Error::last_os_error()
    );
    assert!((1..=needed).contains(&used));
    (buffer, used as usize)
}
fn checked_sid(pointer: PSID, buffer: &[usize], used: usize) -> PSID {
    let base = buffer.as_ptr() as usize;
    let start = (pointer as usize)
        .checked_sub(base)
        .expect("SID outside token buffer");
    assert!(start % 4 == 0 && start.checked_add(8).is_some_and(|v| v <= used));
    // SAFETY: SID header fits the actual OS-returned buffer.
    let count = unsafe { *pointer.cast::<u8>().add(1) } as usize;
    let length = 8usize.checked_add(count.checked_mul(4).unwrap()).unwrap();
    assert!(start.checked_add(length).is_some_and(|v| v <= used));
    // SAFETY: full SID prefix and subauthorities are within the live buffer.
    assert_ne!(unsafe { IsValidSid(pointer) }, 0);
    assert_eq!(unsafe { GetLengthSid(pointer) } as usize, length);
    pointer
}
fn equal(a: PSID, b: PSID) -> bool {
    // SAFETY: only called with complete checked SID pointers in live buffers.
    (unsafe { EqualSid(a, b) }) != 0
}
fn token_id_from(t: &OwnedHandle) -> String {
    let (buf, used) = query(t, TokenStatistics);
    assert!(used >= size_of::<TOKEN_STATISTICS>());
    // SAFETY: aligned buffer initialized by GetTokenInformation, checked size.
    let stats = unsafe { &*buf.as_ptr().cast::<TOKEN_STATISTICS>() };
    format!(
        "{:08x}{:08x}",
        stats.TokenId.HighPart as u32, stats.TokenId.LowPart
    )
}
pub fn test_token_id() -> String {
    token_id_from(&token(TOKEN_QUERY).expect("test token query"))
}
fn random_id() -> String {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).unwrap();
    sha256(&nonce)[..32].into()
}
fn mismatched_default_owner_denied() {
    // Fresh random ID, not a pre-existing user path; source must reject
    // mismatched owner before creating/querying a private QA workspace.
    assert_eq!(
        PrivateBase::create_new_qa(&random_id()).err(),
        Some(PrivateStoreError::UnsafeAcl)
    );
    eprintln!("AWB_NATIVE_OWNER_MISMATCH_DENIED");
}
fn owner_sid(t: &OwnedHandle) -> (Vec<usize>, usize, PSID) {
    let (buf, used) = query(t, TokenOwner);
    assert!(used >= size_of::<TOKEN_OWNER>());
    // SAFETY: token owner header checked and buffer aligned.
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_OWNER>()).Owner };
    let sid = checked_sid(sid, &buf, used);
    (buf, used, sid)
}
fn set_owner(t: &OwnedHandle, sid: PSID) -> bool {
    let info = TOKEN_OWNER { Owner: sid };
    // SAFETY: caller supplies an actual verified SID already present on this
    // token, live buffer and valid TOKEN_OWNER. Only child default owner.
    (unsafe {
        SetTokenInformation(
            t.as_raw_handle(),
            TokenOwner,
            (&info as *const TOKEN_OWNER).cast(),
            size_of::<TOKEN_OWNER>() as u32,
        )
    }) != 0
}
fn try_alternate_owner(t: &OwnedHandle, user: PSID) -> bool {
    let (buf, used) = query(t, TokenGroups);
    let offset = offset_of!(TOKEN_GROUPS, Groups);
    assert!(used >= offset);
    // SAFETY: TOKEN_GROUPS count header is within validated buffer.
    let count = unsafe { (*buf.as_ptr().cast::<TOKEN_GROUPS>()).GroupCount } as usize;
    assert!(
        offset
            .checked_add(count.checked_mul(size_of::<SID_AND_ATTRIBUTES>()).unwrap())
            .is_some_and(|v| v <= used)
    );
    for i in 0..count {
        // SAFETY: entry is within the actual initialized group array and
        // read_unaligned avoids assuming a stronger buffer alignment.
        let p = unsafe {
            buf.as_ptr()
                .cast::<u8>()
                .add(offset + i * size_of::<SID_AND_ATTRIBUTES>())
                .cast::<SID_AND_ATTRIBUTES>()
        };
        let entry = unsafe { read_unaligned(p) };
        if entry.Attributes & GROUP_OWNER == 0 || entry.Attributes & GROUP_DENY_ONLY != 0 {
            continue;
        }
        let sid = checked_sid(entry.Sid, &buf, used);
        if equal(sid, user) {
            continue;
        }
        if set_owner(t, sid) {
            return true;
        }
    }
    false
}
/// Called only after a parent explicitly launches this exact test child and
/// supplies its own unique TokenId. A distinct child token is required even
/// if its default owner already matches. The original owner is normalized to
/// the current TokenUser for subsequent isolated synthetic files only.
/// Returns true only after an actual strict mismatched-owner refusal; false
/// retains the original unavailable diagnostic for standalone B tests.
pub fn set_test_token_owner() -> bool {
    let parent = std::env::var(PARENT_TOKEN_ID_ENV)
        .expect("test-owner setup requires an isolated self-test child");
    let current = test_token_id();
    assert!(current != parent, "refuse to alter a shared/parent token");
    let read = token(TOKEN_QUERY).expect("test token query");
    let (user_buffer, user_used) = query(&read, TokenUser);
    assert!(user_used >= size_of::<TOKEN_USER>());
    // SAFETY: checked pointer-containing header and live aligned buffer.
    let user = checked_sid(
        unsafe { (*user_buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid },
        &user_buffer,
        user_used,
    );
    let (_owner_buffer, _, original) = owner_sid(&read);
    let denied = if !equal(user, original) {
        // Actual elevated/default-group-owner runner case; prove strict source
        // policy refuses before adjusting ONLY this isolated test token.
        mismatched_default_owner_denied();
        let adjust =
            token(TOKEN_QUERY | TOKEN_ADJUST_DEFAULT).expect("isolated child default-owner access");
        assert!(
            token_id_from(&adjust) == current,
            "test child token identity changed"
        );
        assert!(
            set_owner(&adjust, user),
            "test child owner normalization failed: {}",
            std::io::Error::last_os_error()
        );
        true
    } else if let Ok(adjust) = token(TOKEN_QUERY | TOKEN_ADJUST_DEFAULT) {
        assert!(
            token_id_from(&adjust) == current,
            "test child token identity changed"
        );
        // If this runner owns another valid group, exercise actual mismatch
        // without adding a group/privilege. Otherwise report limited evidence.
        if try_alternate_owner(&adjust, user) {
            let (_buf, _, changed) = owner_sid(&adjust);
            assert!(!equal(user, changed));
            mismatched_default_owner_denied();
            assert!(
                set_owner(&adjust, user),
                "restore test child user owner failed: {}",
                std::io::Error::last_os_error()
            );
            true
        } else {
            eprintln!(
                "AWB_NATIVE_OWNER_MISMATCH_UNAVAILABLE: test token already user-owned; no alternate owner-capable group."
            );
            false
        }
    } else {
        eprintln!("AWB_NATIVE_OWNER_MISMATCH_UNAVAILABLE: default-owner adjustment unavailable.");
        false
    };
    let (_final_buffer, _, final_owner) = owner_sid(&read);
    assert!(
        equal(user, final_owner),
        "test child TokenOwner must equal TokenUser"
    );
    eprintln!("AWB_NATIVE_TEST_OWNER_EQUALS_USER");
    denied
}

// Read-only observation reused by the separate hosted preview QA harness.
// Preserve the complete owner/user bytes privately to compare the original
// parent before and after sacrificial children; never print SIDs or TokenId.
#[allow(dead_code)]
#[derive(PartialEq, Eq)]
pub struct TestTokenContext {
    token_id: String,
    owner: Vec<u8>,
    user: Vec<u8>,
}
#[allow(dead_code)]
impl TestTokenContext {
    pub fn token_id(&self) -> &str {
        &self.token_id
    }
    pub fn owner_equals_user(&self) -> bool {
        self.owner == self.user
    }
    pub fn same_user_as(&self, other: &Self) -> bool {
        self.user == other.user
    }
}
#[allow(dead_code)]
pub fn checked_test_token_context() -> TestTokenContext {
    use windows_sys::Win32::{
        Foundation::ERROR_NO_TOKEN,
        System::Threading::{GetCurrentThread, OpenThreadToken},
    };
    let mut handle: HANDLE = null_mut();
    // SAFETY: live pseudo handle and writable output; query only.
    if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut handle) } != 0 {
        // SAFETY: successful query returned an owned handle.
        drop(unsafe { OwnedHandle::from_raw_handle(handle) });
        panic!("hosted QA refuses an impersonation token");
    }
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(ERROR_NO_TOKEN as i32),
        "hosted QA thread token query refused"
    );
    let t = token(TOKEN_QUERY).expect("hosted QA process token query");
    let (u, used) = query(&t, TokenUser);
    assert!(used >= size_of::<TOKEN_USER>());
    // SAFETY: initialized, aligned header in the bounded token query.
    let user = checked_sid(
        unsafe { (*u.as_ptr().cast::<TOKEN_USER>()).User.Sid },
        &u,
        used,
    );
    let (_owner_buffer, _, owner) = owner_sid(&t);
    // SAFETY: both pointers and lengths are fully checked above. Copy while
    // the corresponding token buffers are still live.
    let copy = |p: PSID| unsafe {
        std::slice::from_raw_parts(p.cast::<u8>(), GetLengthSid(p) as usize).to_vec()
    };
    TestTokenContext {
        token_id: token_id_from(&t),
        owner: copy(owner),
        user: copy(user),
    }
}
