//! Pin Windows names with nonsharing handles and seal the private tree's ACLs against writes
//! and new directory entries. Restore the ACLs via the original handles for cleanup.
use std::{
    collections::BTreeMap,
    ffi::c_void,
    fs::{File, OpenOptions},
    io,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_SUCCESS, LocalFree},
    Security::{
        ACL,
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT,
            SetSecurityInfo,
        },
        DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, PROTECTED_DACL_SECURITY_INFORMATION,
    },
    Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE, WRITE_DAC,
    },
};

use super::{Entry, PrivateTempDir, changed};

pub(super) const RECHECK_CONTENTS: bool = false;

pub(super) struct Sealed {
    guards: Vec<Guard>,
    _ancestors: Vec<File>,
    directory: PrivateTempDir,
}

impl Sealed {
    pub(super) fn new(
        directory: PrivateTempDir,
        entries: &BTreeMap<PathBuf, Entry>,
    ) -> io::Result<Self> {
        let ancestors = directory.path().ancestors().skip(1).collect::<Vec<_>>();
        let ancestors = ancestors
            .into_iter()
            .rev()
            .map(|path| {
                super::super::files::open_no_follow(
                    OpenOptions::new()
                        .read(true)
                        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS),
                    path,
                )
            })
            .collect::<io::Result<Vec<_>>>()?;
        let mut sealed = Self {
            guards: Vec::new(),
            _ancestors: ancestors,
            directory,
        };
        // OW is OWNER RIGHTS. An explicit ACE for it replaces the owner's automatic
        // WRITE_DAC, so the existing cleanup handle is needed to restore permissions.
        let read = Acl::parse("D:P(A;;GRGX;;;OW)")?;
        sealed.pin(Path::new(""), Entry::Directory, &read)?;
        for (path, entry) in entries {
            sealed.pin(path, *entry, &read)?;
        }
        Ok(sealed)
    }

    fn pin(&mut self, relative: &Path, entry: Entry, read: &Acl) -> io::Result<()> {
        let path = self.directory.path().join(relative);
        let attrs = if matches!(entry, Entry::Directory) {
            FILE_FLAG_BACKUP_SEMANTICS
        } else {
            0
        };
        let admin = super::super::files::open_no_follow(
            OpenOptions::new()
                .access_mode(WRITE_DAC)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(attrs),
            &path,
        )?;
        let pin = match entry {
            Entry::Directory => super::super::open_verified_worktree(&path)?,
            Entry::File { .. } => super::super::open_verified_executable(&path)?,
        };
        if super::super::file_identity(&admin)? != super::super::file_identity(&pin)? {
            return Err(changed());
        }
        read.apply(&admin)?;
        self.guards.push(Guard {
            admin,
            pin,
            path,
            entry,
        });
        Ok(())
    }

    pub(super) fn path(&self) -> &Path {
        self.directory.path()
    }

    pub(super) fn root(&self) -> io::Result<File> {
        super::super::open_verified_worktree(self.path())
    }

    pub(super) fn is_current(&self) -> io::Result<bool> {
        for guard in &self.guards {
            let matches = match guard.entry {
                Entry::Directory => super::super::same_directory(&guard.pin, &guard.path)?,
                Entry::File { .. } => super::super::same_file(&guard.pin, &guard.path)?,
            };
            if !matches {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

struct Guard {
    admin: File,
    pin: File,
    path: PathBuf,
    entry: Entry,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Ok(restore) = Acl::parse("D:P(A;;FA;;;OW)") {
            let _ = restore.apply(&self.admin);
        }
    }
}

struct Acl {
    descriptor: *mut c_void,
    dacl: *mut ACL,
}

impl Acl {
    fn parse(sddl: &str) -> io::Result<Self> {
        let wide = sddl.encode_utf16().chain([0]).collect::<Vec<_>>();
        let mut acl = Self {
            descriptor: ptr::null_mut(),
            dacl: ptr::null_mut(),
        };
        // SAFETY: a NUL-terminated SDDL string and a valid out pointer; LocalFree owns the result.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut acl.descriptor,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let (mut present, mut defaulted) = (0, 0);
        // SAFETY: initialized descriptor and writable out pointers; the descriptor owns the dacl.
        if unsafe {
            GetSecurityDescriptorDacl(acl.descriptor, &mut present, &mut acl.dacl, &mut defaulted)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if present == 0 || acl.dacl.is_null() {
            return Err(changed());
        }
        Ok(acl)
    }

    fn apply(&self, file: &File) -> io::Result<()> {
        // SAFETY: the open cleanup handle and DACL stay live throughout this call.
        let result = unsafe {
            SetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                self.dacl,
                ptr::null_mut(),
            )
        };
        if result == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(result as i32))
        }
    }
}

impl Drop for Acl {
    fn drop(&mut self) {
        // SAFETY: the descriptor was allocated by the Windows SDDL converter (or is null).
        unsafe { LocalFree(self.descriptor) };
    }
}
