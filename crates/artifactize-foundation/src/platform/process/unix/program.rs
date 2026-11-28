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
    /// The protected path guards against replacement by other unprivileged OS users, and the
    /// pre-exec check rejects changes to the verified file's content up to that check. It does
    /// not guard against a process of the same user replacing the path before exec.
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
        // SAFETY: the child check uses lstat on preallocated C strings, geteuid,
        // and integer comparisons. The open image pins the inode.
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
                || !protected_mode(stat.st_uid, stat.st_mode, true)
            {
                return Err(io::Error::from_raw_os_error(libc::EACCES));
            }
        }
        let actual = lstat(self.path.as_c_str())?;
        let expected = &self.stat;
        if actual.st_dev == expected.st_dev
            && actual.st_ino == expected.st_ino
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
