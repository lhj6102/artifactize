use super::super::private_tempdir_in;
use super::*;

#[test]
fn temporary_directory_has_an_explicit_owner_only_dacl_under_a_shared_parent() {
    let parent = tempfile::tempdir().unwrap();
    // This Windows system tool gives Everyone a read ACE that children would inherit.
    let shared = std::process::Command::new("icacls")
        .arg(parent.path())
        .args(["/grant", "*S-1-1-0:(OI)(CI)(R)"])
        .output()
        .unwrap();
    assert!(shared.status.success(), "{shared:?}");
    assert!(!is_private_dir(parent.path()).unwrap());

    let lease = private_tempdir_in("draft-", parent.path()).unwrap();
    let path = lease.path().to_owned();
    assert!(is_private_dir(&path).unwrap());
    assert!(!has_inherited_aces(&path));
    let file = path.join("draft");
    std::fs::write(&file, "private").unwrap();
    let file = File::open(file).unwrap();
    assert!(is_private_file(&file).unwrap());
    drop(file);
    drop(lease);
    assert!(!path.exists());
}

fn has_inherited_aces(path: &Path) -> bool {
    use windows_sys::Win32::Security::INHERITED_ACE;

    let directory = OpenOptions::new()
        .access_mode(READ_CONTROL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .unwrap();
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut descriptor = ptr::null_mut();
    // SAFETY: the directory is open; output pointers stay valid for the call. The returned
    // descriptor owns the ACL storage and stays alive until all ACEs have been inspected.
    unsafe {
        assert_eq!(
            GetSecurityInfo(
                directory.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut descriptor
            ),
            ERROR_SUCCESS
        );
        let _descriptor = Local(descriptor);
        assert!(!dacl.is_null());
        let mut size = ACL_SIZE_INFORMATION::default();
        assert_ne!(
            GetAclInformation(
                dacl,
                (&raw mut size).cast(),
                mem::size_of_val(&size) as u32,
                AclSizeInformation
            ),
            0
        );
        (0..size.AceCount).any(|index| {
            let mut ace = ptr::null_mut();
            assert_ne!(GetAce(dacl, index, &mut ace), 0);
            let header = ace.cast::<ACE_HEADER>().read_unaligned();
            u32::from(header.AceFlags) & INHERITED_ACE != 0
        })
    }
}
