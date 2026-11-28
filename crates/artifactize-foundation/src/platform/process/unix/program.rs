//! Ordinary images run at their native path, but only through a protected name.

use std::{
    ffi::{CString, OsStr, OsString},
    fs::File,
    io,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use rustix::fs::{Access, AtFlags, CWD, FileType, Stat, accessat, fstat, lstat, stat};

use crate::platform::executable::unix::interpreter::{
    self, launch_source, protected_mode, shebang,
};
use tokio::process::Command;

use super::ResolvedCommand;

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
        let native = &images.last().expect("the native image is held").file;
        #[cfg(target_os = "linux")]
        let loader = interpreter::elf::loader(native)?
            .map(|loader| Loader::open(&loader.path))
            .transpose()?;
        #[cfg(target_os = "macos")]
        let loader = interpreter::macho::loader_path(native)?
            .map(Loader::open)
            .transpose()?;
        let check = Check { images, loader };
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
        Ok(ResolvedCommand::native(command, move || {
            self.check.verify()
        }))
    }
}

struct Check {
    images: Vec<Image>,
    loader: Option<Loader>,
}

impl Check {
    fn verify(&self) -> io::Result<()> {
        self.images.iter().try_for_each(Image::verify)?;
        if let Some(loader) = &self.loader {
            loader.verify()?;
        }
        Ok(())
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
        let image = Self::pinned(&canonical, file)?;
        Ok((canonical, image))
    }

    fn pinned(canonical: &Path, file: File) -> io::Result<Self> {
        let stat = fstat(&file)?;
        let mut parents = canonical
            .ancestors()
            .skip(1)
            .map(native_path)
            .collect::<Result<Vec<_>, _>>()?;
        parents.reverse();
        Ok(Self {
            path: native_path(canonical)?,
            parents,
            file,
            stat,
        })
    }

    fn verify(&self) -> io::Result<()> {
        // A protected name must stay protected, including across an admission wait.
        // Walk from the root, rejecting any replaced directory that is not protected.
        for parent in &self.parents {
            verify_directory(parent)?;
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

struct Loader {
    path: CString,
    image: Image,
    components: Vec<LoaderComponent>,
}

enum LoaderComponent {
    Directory(CString),
    Link(CString, Stat),
}

impl Loader {
    fn open(path: &Path) -> io::Result<Self> {
        let mut components = Vec::new();
        let (canonical, file) = interpreter::launch_loader(path, |path, link| {
            let path = native_path(path)?;
            components.push(if link {
                let stat = lstat(path.as_c_str())?;
                LoaderComponent::Link(path, stat)
            } else {
                LoaderComponent::Directory(path)
            });
            Ok(())
        })?;
        // A Linux loader is loaded as a native ELF image, not another dispatch.
        #[cfg(target_os = "linux")]
        if interpreter::elf::loader(&file)?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported nested ELF loader",
            ));
        }
        Ok(Self {
            path: native_path(path)?,
            image: Image::pinned(&canonical, file)?,
            components,
        })
    }

    fn verify(&self) -> io::Result<()> {
        self.image.verify()?;
        for component in &self.components {
            match component {
                LoaderComponent::Directory(path) => verify_directory(path)?,
                LoaderComponent::Link(path, expected) => {
                    let actual = lstat(path.as_c_str())?;
                    if FileType::from_raw_mode(actual.st_mode) != FileType::Symlink
                        || actual.st_dev != expected.st_dev
                        || actual.st_ino != expected.st_ino
                        || actual.st_uid != expected.st_uid
                    {
                        return Err(io::Error::from_raw_os_error(libc::EACCES));
                    }
                }
            }
        }
        let actual = stat(self.path.as_c_str())?;
        if actual.st_dev != self.image.stat.st_dev || actual.st_ino != self.image.stat.st_ino {
            return Err(io::Error::from_raw_os_error(libc::EACCES));
        }
        Ok(())
    }
}

fn native_path(path: &Path) -> io::Result<CString> {
    Ok(CString::new(path.as_os_str().as_bytes())?)
}

fn verify_directory(path: &std::ffi::CStr) -> io::Result<()> {
    let stat = lstat(path)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory
        || !protected(path, &stat, true)?
    {
        return Err(io::Error::from_raw_os_error(libc::EACCES));
    }
    Ok(())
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
