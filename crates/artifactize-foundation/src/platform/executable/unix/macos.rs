//! macOS ACLs can grant write or delete access independently of the POSIX mode.

use std::{ffi::c_void, fs::File, io, os::fd::AsRawFd, ptr};

// Darwin's sys/acl.h: the extended ACL and selectors for iterating over its entries.
const ACL_TYPE_EXTENDED: libc::c_uint = 0x100;
const ACL_FIRST_ENTRY: libc::c_int = 0;
const ACL_NEXT_ENTRY: libc::c_int = -1;
const ACL_EXTENDED_DENY: libc::c_uint = 2;

unsafe extern "C" {
    fn acl_get_fd_np(fd: libc::c_int, kind: libc::c_uint) -> *mut c_void;
    fn acl_get_entry(acl: *mut c_void, index: libc::c_int, entry: *mut *mut c_void) -> libc::c_int;
    fn acl_get_tag_type(entry: *mut c_void, tag: *mut libc::c_uint) -> libc::c_int;
    fn acl_free(acl: *mut c_void) -> libc::c_int;
}

struct Acl(*mut c_void);

impl Drop for Acl {
    fn drop(&mut self) {
        // SAFETY: the successful acl_get_fd_np allocation is owned by this value.
        unsafe { acl_free(self.0) };
    }
}

pub(super) fn reject_writable_acl(directory: &File) -> io::Result<()> {
    // SAFETY: this descriptor is open and the request is for Darwin's extended ACL.
    let acl = unsafe { acl_get_fd_np(directory.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENOENT | libc::ENOTSUP) => Ok(()),
            _ => Err(error),
        };
    }
    let acl = Acl(acl);
    let mut index = ACL_FIRST_ENTRY;
    loop {
        let mut entry = ptr::null_mut();
        // SAFETY: the ACL lives through iteration and entry is an initialized out pointer.
        if unsafe { acl_get_entry(acl.0, index, &mut entry) } != 0 {
            let error = io::Error::last_os_error();
            // Darwin returns EINVAL at the end of a valid ACL's entry list.
            return if error.raw_os_error() == Some(libc::EINVAL) {
                Ok(())
            } else {
                Err(error)
            };
        }
        let mut tag = 0;
        // SAFETY: the entry came from the live ACL and tag is a writable out parameter.
        if unsafe { acl_get_tag_type(entry, &mut tag) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // Deny entries (e.g. the home folder's deny-delete ACE) cannot grant access. Reject
        // other entries rather than guessing which users they include or what they inherit.
        if tag != ACL_EXTENDED_DENY {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "executable staging requires protected home directory ACLs",
            ));
        }
        index = ACL_NEXT_ENTRY;
    }
}
