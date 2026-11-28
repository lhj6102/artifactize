use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::platform::private::{
    create_private_dir_all, create_private_file, is_owner_only, is_private_dir, is_private_file,
    private_tempdir_in, restrict_file,
};

// SAFETY: this declaration matches Darwin's sys/acl.h; the result is an owned acl_t.
unsafe extern "C" {
    fn acl_from_text(text: *const libc::c_char) -> *mut c_void;
}

fn apply_inheritable_grant(directory: &File) {
    // Darwin's well-known Everyone UUID. Deliberately grant access through an ACL while
    // leaving the POSIX mode unchanged; an ordinary child will inherit the grant.
    let text = c"!#acl 1\ngroup:ABCDEFAB-CDEF-ABCD-EFAB-CDEF0000000C:::allow,file_inherit,directory_inherit:read,list,search\n";
    // SAFETY: text is terminated; check for NULL before owning the allocation.
    let acl = unsafe { acl_from_text(text.as_ptr()) };
    assert!(!acl.is_null(), "{}", io::Error::last_os_error());
    let acl = Acl(acl);
    // SAFETY: the directory and the parsed ACL are both live.
    status(unsafe { acl_set_fd_np(directory.as_raw_fd(), acl.0, ACL_TYPE_EXTENDED) }).unwrap();
}

#[test]
fn acl_grants_are_rejected_and_do_not_survive_private_creation_or_restriction() {
    let parent = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let path = parent.path();
    apply_inheritable_grant(&File::open(path).unwrap());
    assert!(!is_private_dir(path).unwrap());

    let shared = path.join("ordinary child");
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&shared)
        .unwrap();
    assert!(!is_private_file(&file).unwrap());
    assert!(!is_owner_only(&file).unwrap());
    restrict_file(&file).unwrap();
    assert!(is_private_file(&file).unwrap());

    let file = create_private_file(&path.join("protected child")).unwrap();
    assert!(is_private_file(&file).unwrap());
    let nested = path.join("new parent/new child");
    create_private_dir_all(&nested).unwrap();
    assert!(is_private_dir(nested.parent().unwrap()).unwrap());
    assert!(is_private_dir(&nested).unwrap());
    let temporary = private_tempdir_in("acl-", path).unwrap();
    assert!(is_private_dir(temporary.path()).unwrap());
}
