use windows_sys::Win32::Security::{
    Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
    GetSecurityDescriptorDacl,
};

use super::*;

fn check_acl(sddl: &str, kind: RuntimePath) -> io::Result<()> {
    let sddl = sddl.encode_utf16().chain([0]).collect::<Vec<_>>();
    let mut descriptor = Local(ptr::null_mut());
    let mut present = 0;
    let mut defaulted = 0;
    let mut acl = ptr::null_mut();
    // SAFETY: the text is NUL terminated; the descriptor and the borrowed ACL are live until
    // the test finishes, and we check availability before reading the ACL.
    unsafe {
        assert_ne!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor.0,
                ptr::null_mut(),
            ),
            0
        );
        assert_ne!(
            GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut acl, &mut defaulted),
            0
        );
    }
    assert!(present != 0 && !acl.is_null());
    // SAFETY: verify_acl supplies an initialized SID from the descriptor kept above.
    verify_acl(acl, Entry::Runtime(kind), |sid| unsafe {
        IsWellKnownSid(sid, WinLocalSystemSid) != 0
    })
}

#[test]
fn default_drive_creation_right_cannot_modify_bootstrap_inputs() {
    // In a file ACL the default drive's LC bit is FILE_ADD_SUBDIRECTORY, not
    // FILE_DELETE_CHILD (0x40). Adding siblings is safe only above a protected input.
    let drive = "D:(A;;FA;;;SY)(A;;LC;;;AU)";
    assert!(check_acl(drive, RuntimePath::VolumeAncestor).is_ok());
    assert!(check_acl(drive, RuntimePath::Input).is_err());
    let removable = "D:(A;;FA;;;SY)(A;;0x40;;;AU)";
    assert!(check_acl(removable, RuntimePath::VolumeAncestor).is_err());
}
