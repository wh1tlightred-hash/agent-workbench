#[cfg(not(all(windows, feature = "windows-private-store")))]
#[test]
fn unsupported_build_refuses_before_any_storage_api() {
    use awb_windows_private_store::{PrivateBase, PrivateStoreError};
    assert!(matches!(
        PrivateBase::create_new_qa("0123456789abcdef0123456789abcdef"),
        Err(PrivateStoreError::Unsupported)
    ));
    assert!(matches!(
        PrivateBase::open_qa("0123456789abcdef0123456789abcdef"),
        Err(PrivateStoreError::Unsupported)
    ));
}
