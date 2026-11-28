use std::{ffi::c_void, fs::File, io, os::fd::AsRawFd, ptr};

// Darwin sys/acl.h constants for iterating extended access grants.
const EXTENDED: libc::c_int = 0x100;
const FIRST: libc::c_int = 0;
const NEXT: libc::c_int = -1;
const DENY: libc::c_uint = 2;

// SAFETY: Darwin's sys/acl.h uses opaque pointers for ACLs and entries.
unsafe extern "C" {
    fn acl_get_fd_np(fd: libc::c_int, kind: libc::c_int) -> *mut c_void;
    fn acl_get_entry(acl: *mut c_void, index: libc::c_int, entry: *mut *mut c_void) -> libc::c_int;
    fn acl_get_tag_type(entry: *mut c_void, kind: *mut libc::c_uint) -> libc::c_int;
    fn acl_free(acl: *mut c_void) -> libc::c_int;
}

struct Acl(*mut c_void);

impl Drop for Acl {
    fn drop(&mut self) {
        // SAFETY: this allocation belongs to a successful acl_get_fd_np call.
        unsafe { acl_free(self.0) };
    }
}

pub(super) fn protected_filesystem(directory: &File) -> io::Result<bool> {
    // SAFETY: the descriptor stays open and the ACL type is a Darwin constant.
    let raw = unsafe { acl_get_fd_np(directory.as_raw_fd(), EXTENDED) };
    if raw.is_null() {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENOENT | libc::ENOTSUP) => Ok(true),
            _ => Err(error),
        };
    }
    let acl = Acl(raw);
    let mut index = FIRST;
    loop {
        let mut entry = ptr::null_mut();
        let mut kind = 0;
        // SAFETY: the ACL's entries stay live and the out pointers are writable for each call.
        unsafe {
            if acl_get_entry(acl.0, index, &mut entry) != 0 {
                let error = io::Error::last_os_error();
                // Darwin returns EINVAL at the end of the list.
                return if error.raw_os_error() == Some(libc::EINVAL) {
                    Ok(true)
                } else {
                    Err(error)
                };
            }
            if acl_get_tag_type(entry, &mut kind) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        // An ACL grant can bypass POSIX mode bits; native deny entries cannot.
        if kind != DENY {
            return Ok(false);
        }
        index = NEXT;
    }
}
