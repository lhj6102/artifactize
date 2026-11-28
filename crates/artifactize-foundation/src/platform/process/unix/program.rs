//! Ordinary images run at their native path, but only through a protected name.

use std::{
    ffi::{CString, OsStr, OsString},
    fs::File,
    io,
    ops::{Deref, DerefMut},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Arc,
};

use rustix::fs::{Access, AtFlags, CWD, FileType, Stat, accessat, fstat, lstat};

use crate::platform::executable::unix::interpreter::{launch_source, protected_mode, shebang};
use tokio::process::Command;

/// Selected native images, with open inodes and a resolved interpreter chain.
pub struct Program {
    path: PathBuf,
    canonical: PathBuf,
    executable: PathBuf,
    argv0: OsString,
    arguments: Vec<OsString>,
    check: Check,
}

impl Program {
    pub(in crate::platform) fn open(
        path: &Path,
        cwd: Option<&Path>,
        variable: &impl Fn(&str) -> Option<OsString>,
    ) -> io::Result<Self> {
        let (canonical, first) = Image::open(path)?;
        let mut executable = canonical.clone();
        let mut argv0 = path.as_os_str().to_owned();
        let mut arguments = Vec::new();
        let mut images = vec![first];
        let mut native_depth = 0;
        // An env forward starts a new kernel exec, but the whole chain must stay bounded.
        const MAX_DISPATCHES: usize = 4;
        for depth in 0..=MAX_DISPATCHES {
            let current = images.last().expect("the selected image is held");
            let Some(script) = shebang::read(&current.file)? else {
                break;
            };
            if depth == MAX_DISPATCHES || native_depth == shebang::MAX_DEPTH {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "too many script interpreters",
                ));
            }
            native_depth += 1;
            let (interpreter, image) = Image::open(&script.path)?;
            let (interpreter, image, name, options) = if script.uses_env(&interpreter) {
                native_depth = 0;
                images.push(image);
                let inherited;
                let cwd = match cwd {
                    Some(cwd) => cwd,
                    None => {
                        inherited = std::env::current_dir()?;
                        &inherited
                    }
                };
                let (name, target) = script.env_target(cwd, variable("PATH").as_deref())?;
                let (interpreter, image) = Image::open(&target)?;
                (interpreter, image, name.to_owned(), Vec::new())
            } else {
                (
                    interpreter,
                    image,
                    script.path.into_os_string(),
                    script.options,
                )
            };
            // Reproduce the kernel's argument injection using the protected native
            // script name. A bare env dispatch is already resolved, so there is no
            // second PATH search (including execvp fallback to another candidate).
            arguments.splice(
                ..0,
                options.into_iter().chain([executable.into_os_string()]),
            );
            executable = interpreter;
            argv0 = name;
            images.push(image);
        }
        let check = Check(images);
        check.verify()?;
        Ok(Self {
            path: path.to_owned(),
            canonical,
            executable,
            argv0,
            arguments,
            check,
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

    /// Prepare the selected image without searching for it or its interpreters again.
    /// Recheck ownership, permissions, and file metadata just before native exec, retaining
    /// the selected locations for programs that use them to find their resources. These checks
    /// cannot revoke a writable descriptor opened while the file was writable to another user.
    /// Use [`crate::platform::executable::Launch`] to execute pinned bytes instead.
    pub fn command(
        self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ) -> io::Result<ResolvedCommand> {
        let mut command = Command::new(self.executable);
        // Multicall binaries (including toolchain shims) select a mode from argv[0].
        command.arg0(self.argv0).args(self.arguments).args(args);
        let check = Arc::new(self.check);
        let immediate = check.clone();
        // SAFETY: the child check uses native stat/ACL syscalls, preallocated paths,
        // stack data and integer comparisons. The open files pin each inode.
        unsafe { command.pre_exec(move || immediate.verify()) };
        Ok(ResolvedCommand { command, check })
    }
}

pub(super) struct Check(Vec<Image>);

impl Check {
    pub(super) fn verify(&self) -> io::Result<()> {
        self.0.iter().try_for_each(Image::verify)
    }
}

struct Image {
    path: CString,
    parents: Vec<CString>,
    file: File,
    stat: Stat,
}

impl Image {
    fn open(path: &Path) -> io::Result<(PathBuf, Self)> {
        let (canonical, file) = launch_source(path)?;
        let stat = fstat(&file)?;
        let c_path = |path: &Path| CString::new(path.as_os_str().as_bytes());
        let mut parents = canonical
            .ancestors()
            .skip(1)
            .map(c_path)
            .collect::<Result<Vec<_>, _>>()?;
        parents.reverse();
        Ok((
            canonical.clone(),
            Self {
                path: c_path(&canonical)?,
                parents,
                file,
                stat,
            },
        ))
    }

    fn verify(&self) -> io::Result<()> {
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
            // In a script dispatch, the interpreter opens the script as data.
            // Keep the kernel's execute-permission check on those entries too.
            accessat(CWD, self.path.as_c_str(), Access::EXEC_OK, AtFlags::EACCESS)?;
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
