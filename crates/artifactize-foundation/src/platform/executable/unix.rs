use super::super::private::file_identity;
#[cfg(not(target_os = "linux"))]
use super::super::private::private_tempdir_in;
use super::{Executable, ImageKind, Launch, Prepared, ResolvedCommand};
use std::{
    ffi::OsStr,
    fs::File,
    io,
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::Stdio,
};
use tokio::process::Command;

/// Open a regular file without following a final link. This does not verify a launch;
/// use [`super::Executable`] to bind the file's bytes to a subsequent spawn.
pub fn open_executable(path: &Path) -> io::Result<File> {
    super::super::files::open_regular(path)
}

/// Open a verified working directory without following a final link, so the child can bind to
/// that exact directory via `fchdir`.
pub fn open_verified_directory(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(super::super::files::terminal_component(path).0)?;
    if file.metadata()?.is_dir() {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a directory",
        ))
    }
}

/// Whether `path` currently resolves (without following a link in its final component) to the
/// exact same regular file inode as `file`.
pub fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    let current = open_executable(path)?;
    Ok(file_identity(file)? == file_identity(&current)?)
}

/// Whether `path` currently resolves (without following a link in its final component) to the
/// exact same directory inode as `dir`.
pub fn same_directory(dir: &File, path: &Path) -> io::Result<bool> {
    let current = open_verified_directory(path)?;
    Ok(file_identity(dir)? == file_identity(&current)?)
}

mod image;
pub(in crate::platform) mod interpreter;

/// An operation-local Darwin stage whose bytes can be attested before the exec gate.
#[cfg(target_os = "macos")]
pub(super) struct StagedImage {
    image: image::Image,
    images: image::Images,
}

#[cfg(target_os = "macos")]
impl StagedImage {
    pub(super) fn copy(mut source: impl io::Read) -> io::Result<Self> {
        let mut images = image::Images::new()?;
        let mut source = io::BufReader::with_capacity(super::COPY_BUFFER, &mut source);
        let image = images.stage_from(&mut source)?;
        Ok(Self { image, images })
    }

    #[cfg(test)]
    pub(super) fn path(&self) -> &Path {
        &self.image.path
    }

    pub(super) fn inspect<T>(
        &mut self,
        limit: u64,
        observe: impl FnOnce(&mut dyn io::Read) -> io::Result<T>,
    ) -> io::Result<(super::DigestBytes, T)> {
        use std::io::{Seek, SeekFrom};
        let result = super::inspect_digest(&mut self.image.file, limit, observe)?;
        self.image.file.seek(SeekFrom::Start(0))?;
        self.image.check_binding()?;
        Ok(result)
    }
}

/// Snapshot the Linux interpreter chain at verification time so same-user edits to a custom
/// script interpreter or ELF loader cannot swap the bytes staged during launch.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub(super) struct BoundInterpreters {
    pub(super) shebangs: Vec<(std::path::PathBuf, super::DigestBytes)>,
    pub(super) elf_loader: Option<(std::path::PathBuf, super::DigestBytes)>,
}

#[cfg(target_os = "linux")]
pub(super) fn capture_interpreters(file: &mut File) -> BoundInterpreters {
    use interpreter::shebang;
    use std::io::Seek;

    let mut bound = BoundInterpreters::default();
    let mut owned_current: Option<File> = None;
    let mut static_chain = true;

    for depth in 0..=shebang::MAX_DEPTH {
        let current = owned_current.as_ref().unwrap_or(file);
        match shebang::read(current) {
            Ok(Some(script)) => {
                if depth == shebang::MAX_DEPTH {
                    static_chain = false;
                    break;
                }
                let Ok((canonical, mut next_file)) = interpreter::trusted(&script.path) else {
                    static_chain = false;
                    break;
                };
                if script.uses_env(&canonical) {
                    static_chain = false;
                    break;
                }
                let Ok(digest) = super::file_digest(&mut next_file) else {
                    static_chain = false;
                    break;
                };
                bound.shebangs.push((canonical, digest));
                owned_current = Some(next_file);
            }
            Ok(None) => break,
            Err(_) => {
                static_chain = false;
                break;
            }
        }
    }

    if static_chain {
        let current = owned_current.as_ref().unwrap_or(file);
        if let Ok(Some(loader)) = interpreter::elf::loader(current)
            && let Ok((canonical, mut loader_file)) = interpreter::trusted(&loader.path)
            && let Ok(digest) = super::file_digest(&mut loader_file)
        {
            bound.elf_loader = Some((canonical, digest));
        }
    }

    let _ = file.seek(std::io::SeekFrom::Start(0));
    bound
}

/// Bind the working directory by descriptor and every image in the interpreter chain
/// to bytes protected from replacement. The kernel never opens the source script or
/// its shebang pathname in the fork-to-exec interval.
pub(super) fn prepare(launch: Launch<'_>, kind: ImageKind) -> io::Result<Prepared> {
    let Launch {
        executable:
            Executable {
                path,
                mut file,
                digest,
                #[cfg(target_os = "linux")]
                bound_interpreters,
                #[cfg(target_os = "macos")]
                    staged: inspected,
            },
        cwd,
        directory,
        args,
        environment,
    } = launch;
    if !same_directory(&directory, cwd)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "verified launch working directory changed before spawn",
        ));
    }
    let cwd_fd = directory.as_raw_fd();
    #[cfg(target_os = "linux")]
    let (mut images, mut staged) = {
        let mut images = image::Images::new();
        let mut staged = images.stage(&mut file)?;
        staged.verify_contents(digest)?;
        (images, staged)
    };
    #[cfg(target_os = "macos")]
    let (mut images, mut staged) = match inspected {
        Some(StagedImage { image, images }) => {
            // The digest and bootstrap data came from this exact staged file. Retain
            // its binding through the pre-exec check, without staging a second image.
            image.check_binding()?;
            (images, image)
        }
        None => {
            let mut images = image::Images::new()?;
            let mut staged = images.stage(&mut file)?;
            staged.verify_contents(digest)?;
            (images, staged)
        }
    };
    let mut original = path;
    let mut args = args.to_vec();
    #[cfg(target_os = "linux")]
    let mut used_env = false;

    use interpreter::shebang;
    for depth in 0..=shebang::MAX_DEPTH {
        let Some(script) = shebang::read(&staged.file)? else {
            break;
        };
        if kind == ImageKind::Native {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "native launch does not accept scripts",
            ));
        }
        if depth == shebang::MAX_DEPTH {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many script interpreters",
            ));
        }
        let (canonical, interpreter_file) = interpreter::trusted(&script.path)?;
        let (interpreter, resolved_canonical, mut interpreter_file, options) =
            if script.uses_env(&canonical) {
                let search = environment
                    .get(OsStr::new("PATH"))
                    .filter(|value| std::env::split_paths(value).all(|path| path.is_absolute()))
                    .map(|value| value.as_os_str());
                let (name, path) = script.env_target(cwd, search)?;
                #[cfg(target_os = "linux")]
                let (target_canonical, file) = {
                    used_env = true;
                    interpreter::trusted_system(&path)?
                };
                #[cfg(not(target_os = "linux"))]
                let (target_canonical, file) = interpreter::trusted(&path)?;
                (name.into(), target_canonical, file, Vec::new())
            } else {
                (script.path, canonical, interpreter_file, script.options)
            };
        // Prepend the same arguments the kernel would inject for this interpreter.
        args.splice(
            ..0,
            options
                .into_iter()
                .chain([staged.path.clone().into_os_string()]),
        );
        images.retain_script(staged);
        // The script was digest-checked above. Stage the interpreter selected by
        // the trusted lookup from its held descriptor, never by reopening its name.
        staged = images.stage(&mut interpreter_file)?;
        #[cfg(target_os = "linux")]
        if !used_env {
            let Some((expected_path, expected_digest)) = bound_interpreters.shebangs.get(depth)
            else {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "verified script interpreter changed before spawn",
                ));
            };
            if expected_path != &resolved_canonical {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "verified script interpreter changed before spawn",
                ));
            }
            staged.verify_contents(*expected_digest)?;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = resolved_canonical;
        original = interpreter;
    }

    #[cfg(target_os = "linux")]
    let loader = if let Some(loader) = interpreter::elf::loader(&staged.file)? {
        // Read PT_INTERP from the sealed image, then select the loader by trusted
        // lookup. Stage its held descriptor and make exec use that sealed copy.
        let (loader_canonical, mut source) = interpreter::trusted(&loader.path)?;
        let mut image = images.stage(&mut source)?;
        if !used_env {
            let Some((expected_path, expected_digest)) = &bound_interpreters.elf_loader else {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "verified executable loader changed before spawn",
                ));
            };
            if expected_path != &loader_canonical {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "verified executable loader changed before spawn",
                ));
            }
            image.verify_contents(*expected_digest)?;
        } else {
            interpreter::require_system_owner(&source)?;
        }
        if interpreter::elf::loader(&image.file)?.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported nested ELF loader",
            ));
        }
        let expected = super::digest(&mut loader.bound_image(&staged.file, &image.path)?)?;
        let mut rewritten =
            images.stage_from(&mut loader.bound_image(&staged.file, &image.path)?)?;
        rewritten.verify_contents(expected)?;
        staged = rewritten;
        Some(image)
    } else {
        None
    };
    #[cfg(target_os = "macos")]
    let loader = interpreter::macho::loader(&staged.file)?;

    let mut command = std::process::Command::new(&staged.path);
    command.arg0(original);
    command
        .args(args)
        .env_clear()
        .envs(environment.iter())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (lease, scripts) = images.finish();
    #[cfg(target_os = "linux")]
    let script_fds: Vec<_> = scripts
        .iter()
        .map(|script| script.file.as_raw_fd())
        .collect();
    let guards = (lease.clone(), directory, staged, scripts, loader);
    let mut command = Command::from(command);
    command.kill_on_drop(true);
    let command = ResolvedCommand::verified(command, move || {
        // Keep these descriptors (including the working directory) and any private
        // stage live even if a supervisor hands off or cancels the spawn future.
        let (_lease, _directory, staged, scripts, _loader) = &guards;
        let checked = scripts.iter().chain([staged]);
        #[cfg(target_os = "linux")]
        let checked = checked.chain(_loader.iter());
        checked
            .into_iter()
            .try_for_each(image::Image::check_binding)?;
        // SAFETY: fchdir and fcntl take live descriptors owned by the binding.
        unsafe {
            if libc::fchdir(cwd_fd) == -1 {
                return Err(io::Error::last_os_error());
            }
            #[cfg(target_os = "linux")]
            for &fd in &script_fds {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
        }
        Ok(())
    });
    Ok(Prepared { command, lease })
}

#[cfg(not(target_os = "linux"))]
fn staging_parent() -> io::Result<std::path::PathBuf> {
    use std::os::unix::fs::MetadataExt;

    // A writable ancestor could let a different user replace a whole staging subtree.
    // Canonicalize first, then walk from the filesystem root without following links.
    let home = std::env::home_dir()
        .ok_or(io::ErrorKind::NotFound)?
        .canonicalize()?;
    let components = home.ancestors().collect::<Vec<_>>();
    let user = rustix::process::geteuid().as_raw();
    // No group/other write bit; the superuser (including system-owned roots) is trusted.
    const SHARED_WRITE: u32 = 0o022;
    const ROOT_USER: u32 = 0;
    for path in components.into_iter().rev() {
        let directory = open_verified_directory(path)?;
        let metadata = directory.metadata()?;
        if (metadata.uid() != user && (metadata.uid() != ROOT_USER || path == home))
            || metadata.mode() & SHARED_WRITE != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "executable staging requires protected home directory ancestors",
            ));
        }
        #[cfg(target_os = "macos")]
        if !super::super::private::macos::has_no_grants(&directory)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "executable staging requires protected home directory ACLs",
            ));
        }
    }
    Ok(home)
}
