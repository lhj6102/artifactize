use std::{ffi::c_void, fs::File, io, os::windows::io::AsRawHandle, ptr};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, GENERIC_ALL, GENERIC_WRITE, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        Authorization::{ConvertStringSidToSidW, GetSecurityInfo, SE_FILE_OBJECT},
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation, INHERIT_ONLY_ACE,
        IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSID, WinBuiltinAdministratorsSid,
        WinLocalSystemSid,
    },
    Storage::FileSystem::{
        DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES,
        FILE_WRITE_EA, WRITE_DAC, WRITE_OWNER,
    },
    System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
};

pub(super) fn verify(directory: &File) -> io::Result<()> {
    verify_owner(directory, true)
}

pub(in crate::platform) fn verify_runtime(file: &File) -> io::Result<()> {
    verify_owner(file, false)
}

fn verify_owner(directory: &File, trust_current_user: bool) -> io::Result<()> {
    let mut owner: PSID = ptr::null_mut();
    let mut acl: *mut ACL = ptr::null_mut();
    let mut descriptor = Local(ptr::null_mut());
    // SAFETY: directory remains live and all output pointers are writable. The returned
    // owner SID and DACL borrow the security descriptor, which is freed at return.
    let result = unsafe {
        GetSecurityInfo(
            directory.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut acl,
            ptr::null_mut(),
            &mut descriptor.0,
        )
    };
    if result != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(result as i32));
    }
    let sid = parse_sid(&crate::platform::private::user_identity()?)?;
    // The Windows Module Installer service owns the default system volume root.
    const TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    let installer = parse_sid(TRUSTED_INSTALLER)?;
    let trusted = |candidate: PSID| {
        // SAFETY: all SIDs come from a live descriptor or a validated string conversion.
        !candidate.is_null()
            && unsafe {
                (trust_current_user && EqualSid(candidate, sid.0) != 0)
                    || EqualSid(candidate, installer.0) != 0
                    || IsWellKnownSid(candidate, WinBuiltinAdministratorsSid) != 0
                    || IsWellKnownSid(candidate, WinLocalSystemSid) != 0
            }
    };
    if !trusted(owner) || acl.is_null() {
        return Err(super::unprotected());
    }
    let mut info = ACL_SIZE_INFORMATION::default();
    // SAFETY: the descriptor owns a valid ACL; info is initialized and has the exact ABI size.
    if unsafe {
        GetAclInformation(
            acl,
            (&raw mut info).cast(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    for index in 0..info.AceCount {
        let mut ace = ptr::null_mut();
        // SAFETY: index is within the ACL and ace is a writable out pointer.
        if unsafe { GetAce(acl, index, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: all Windows ACE records have the common ACE_HEADER prefix.
        let header = unsafe { &*ace.cast::<ACE_HEADER>() };
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        match u32::from(header.AceType) {
            ACCESS_DENIED_ACE_TYPE => {}
            ACCESS_ALLOWED_ACE_TYPE => {
                // SAFETY: an ACCESS_ALLOWED_ACE has a mask and an inline SID.
                let ace = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
                // Creating a sibling alone cannot replace an existing child. Delete,
                // reparse-point mutation and changes to the ACL/owner can.
                const REPLACE: u32 = DELETE
                    | FILE_DELETE_CHILD
                    | FILE_WRITE_ATTRIBUTES
                    | WRITE_DAC
                    | WRITE_OWNER
                    | GENERIC_ALL
                    | GENERIC_WRITE;
                let rights = if trust_current_user {
                    REPLACE
                } else {
                    REPLACE | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY | FILE_WRITE_EA
                };
                if ace.Mask & rights != 0 && !trusted((&raw const ace.SidStart).cast_mut().cast()) {
                    return Err(super::unprotected());
                }
            }
            _ => return Err(super::unprotected()),
        }
    }
    Ok(())
}

fn parse_sid(text: &str) -> io::Result<Local> {
    let text = text.encode_utf16().chain([0]).collect::<Vec<_>>();
    let mut sid = Local(ptr::null_mut());
    // SAFETY: a terminated UTF-16 SID string and a writable output pointer.
    if unsafe { ConvertStringSidToSidW(text.as_ptr(), &mut sid.0) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(sid)
    }
}

struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: these Windows APIs return local allocations (or null on error).
        unsafe { LocalFree(self.0) };
    }
}
