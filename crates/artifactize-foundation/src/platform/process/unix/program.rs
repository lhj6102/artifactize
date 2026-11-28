//! Ordinary images run at their native path, but only through a protected name.

use std::{
    ffi::{CString, OsStr},
    fs::File,
    io,
    ops::{Deref, DerefMut},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Arc,
};

use rustix::fs::{FileType, Stat, fstat, lstat};

use crate::platform::executable::unix::interpreter::{launch_source, protected_mode};
use tokio::process::Command;

/// A selected image, holding its inode so it cannot be recycled into a replacement.
pub struct Program {
    path: PathBuf,
    canonical: PathBuf,
    image: File,
    stat: Stat,
}

impl Program {
    pub(in crate::platform) fn open(path: &Path) -> io::Result<Self> {
        let (canonical, image) = launch_source(path)?;
        let stat = fstat(&image)?;
        Ok(Self {
            path: path.to_owned(),
            canonical,
            image,
            stat,
        })
    }

    /// The selected spelling, before symlink expansion.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The protected name of the selected image.
    pub fn canonical_path(&self) -> &Path {
        &self.canonical
    }

    /// Prepare the selected image without searching for it again.
    /// Recheck ownership, permissions, and file metadata just before native exec, retaining
    /// the selected location for programs that use it to find their resources. These checks
    /// cannot revoke a writable descriptor opened while the file was writable to another user.
    /// Use [`crate::platform::executable::Launch`] to execute pinned bytes instead.
    pub fn command(
        self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> io::Result<ResolvedCommand> {
        let mut command = Command::new(&self.canonical);
        // Multicall binaries (including toolchain shims) select a mode from argv[0].
        command.arg0(&self.path).args(args);
        let path = |path: &Path| CString::new(path.as_os_str().as_bytes());
        let mut parents = self
            .canonical
            .ancestors()
            .skip(1)
            .map(path)
            .collect::<Result<Vec<_>, _>>()?;
        parents.reverse();
        let check = Arc::new(Check {
            path: path(&self.canonical)?,
            parents,
            _image: self.image,
            stat: self.stat,
        });
        let immediate = check.clone();
        // SAFETY: the child check uses native stat/ACL syscalls, preallocated paths,
        // stack data and integer comparisons. The open image pins the inode.
        unsafe { command.pre_exec(move || immediate.verify()) };
        Ok(ResolvedCommand { command, check })
    }
}

pub(super) struct Check {
    path: CString,
    parents: Vec<CString>,
    _image: File,
    stat: Stat,
}

impl Check {
    pub(super) fn verify(&self) -> io::Result<()> {
        // A protected name must stay protected, including across an admission wait.
        // Walk from the root, rejecting any replaced directory that is not protected.
        for parent in &self.parents {
            let stat = lstat(parent.as_c_str())?;
            if FileType::from_raw_mode(stat.st_mode) != FileType::Directory
                || !protected(parent, &stat, true)?
            {
                return Err(io::Error::from_raw_os_error(libc::EACCES));
            }
        }
        let actual = lstat(self.path.as_c_str())?;
        let expected = &self.stat;
        if protected(&self.path, &actual, false)?
            && actual.st_dev == expected.st_dev
            && actual.st_ino == expected.st_ino
            && actual.st_uid == expected.st_uid
            && actual.st_mode == expected.st_mode
            && actual.st_size == expected.st_size
            && actual.st_mtime == expected.st_mtime
            && actual.st_mtime_nsec == expected.st_mtime_nsec
            && actual.st_ctime == expected.st_ctime
            && actual.st_ctime_nsec == expected.st_ctime_nsec
        {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(libc::EACCES))
        }
    }
}

fn protected(
    #[cfg_attr(
        target_os = "linux",
        expect(unused_variables, reason = "POSIX ACLs are reflected in mode bits")
    )]
    path: &std::ffi::CStr,
    stat: &Stat,
    allow_sticky: bool,
) -> io::Result<bool> {
    // Linux POSIX ACLs use the group mode bits as the effective mask for named
    // users and groups, so effective write access appears in the mode check.
    if !protected_mode(stat.st_uid, stat.st_mode, allow_sticky) {
        return Ok(false);
    }
    // Darwin extended ACL grants are independent of the POSIX mode.
    #[cfg(target_os = "macos")]
    return crate::platform::private::macos::path_has_no_grants(path);
    #[cfg(target_os = "linux")]
    Ok(true)
}

/// A command whose native exec checks the admitted image even if it is spawned directly.
pub struct ResolvedCommand {
    command: Command,
    check: Arc<Check>,
}

impl ResolvedCommand {
    pub(super) fn into_parts(self) -> (Command, Arc<Check>) {
        (self.command, self.check)
    }
}

impl Deref for ResolvedCommand {
    type Target = Command;

    fn deref(&self) -> &Self::Target {
        &self.command
    }
}

impl DerefMut for ResolvedCommand {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.command
    }
}
