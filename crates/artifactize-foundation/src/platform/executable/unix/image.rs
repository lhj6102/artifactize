//! Staged Unix executable images and the kernel shebang boundary.
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Seek, SeekFrom},
    os::{
        fd::RawFd,
        unix::{ffi::OsStrExt, fs::FileExt},
    },
    path::{Path, PathBuf},
};

use super::super::Lease;
use crate::platform::program;

pub(super) struct Image {
    pub file: File,
    pub path: PathBuf,
}

pub(super) struct Images {
    #[cfg(target_os = "linux")]
    scripts: Vec<File>,
    #[cfg(not(target_os = "linux"))]
    directory: crate::platform::private::PrivateTempDir,
    #[cfg(not(target_os = "linux"))]
    count: usize,
}

impl Images {
    #[cfg(target_os = "linux")]
    pub fn new() -> Self {
        Self {
            scripts: Vec::new(),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn new() -> io::Result<Self> {
        let directory =
            super::private_tempdir_in("artifactize-verified-", &super::staging_parent()?)?;
        Ok(Self {
            directory,
            count: 0,
        })
    }

    #[cfg(target_os = "linux")]
    pub fn stage(&mut self, source: &mut File) -> io::Result<Image> {
        source.seek(SeekFrom::Start(0))?;
        self.stage_from(source)
    }

    #[cfg(target_os = "linux")]
    pub fn stage_from(&self, source: &mut impl io::Read) -> io::Result<Image> {
        use rustix::fs::{MemfdFlags, memfd_create};
        use std::os::fd::AsRawFd;

        let mut file = File::from(memfd_create(
            c"artifactize-verified",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        io::copy(source, &mut file)?;
        seal(&file)?;
        let path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        check_proc_path(&file, &path)?;
        Ok(Image { file, path })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn stage(&mut self, source: &mut File) -> io::Result<Image> {
        use std::os::unix::fs::PermissionsExt;
        // Remove owner-write permission before opening the image for exec.
        const OWNER_READ_EXECUTE: u32 = 0o500;
        let path = self.directory.path().join(format!("image-{}", self.count));
        self.count += 1;
        let mut target = super::create_private_file(&path)?;
        source.seek(SeekFrom::Start(0))?;
        io::copy(source, &mut target)?;
        target.set_permissions(std::fs::Permissions::from_mode(OWNER_READ_EXECUTE))?;
        drop(target);
        Ok(Image {
            file: super::open_verified_executable(&path)?,
            path,
        })
    }

    pub fn retain_script(&mut self, file: File) {
        #[cfg(target_os = "linux")]
        self.scripts.push(file);
        #[cfg(not(target_os = "linux"))]
        drop(file); // The protected directory lease already owns its script paths.
    }

    pub fn script_fds(&self) -> Vec<RawFd> {
        #[cfg(target_os = "linux")]
        return self
            .scripts
            .iter()
            .map(std::os::fd::AsRawFd::as_raw_fd)
            .collect();
        #[cfg(not(target_os = "linux"))]
        Vec::new()
    }

    pub fn finish(self) -> (Lease, Vec<File>) {
        #[cfg(target_os = "linux")]
        return (Lease::default(), self.scripts);
        #[cfg(not(target_os = "linux"))]
        (Lease::staged(self.directory), Vec::new())
    }
}

#[cfg(target_os = "linux")]
pub(super) fn seal(file: &File) -> io::Result<()> {
    use rustix::fs::{SealFlags, fcntl_add_seals};
    fcntl_add_seals(
        file,
        SealFlags::WRITE | SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL,
    )?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn check_proc_path(file: &File, path: &Path) -> io::Result<()> {
    use rustix::fs::{PROC_SUPER_MAGIC, fstatfs};
    // In a chroot /proc need not be procfs. Reject a fake descriptor directory
    // even if it currently leads to equivalent bytes. Unprivileged users cannot
    // replace a root-owned procfs mount or redirect its per-process magic links.
    super::interpreter::check(&super::open_verified_directory(Path::new("/"))?)?;
    let proc = super::open_verified_directory(Path::new("/proc"))?;
    let fds = super::open_verified_directory(Path::new("/proc/self/fd"))?;
    let resolved = File::open(path)?;
    if fstatfs(&proc)?.f_type == PROC_SUPER_MAGIC
        && fstatfs(&fds)?.f_type == PROC_SUPER_MAGIC
        && super::file_identity(file)? == super::file_identity(&resolved)?
    {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "verified launch requires native descriptor paths",
        ))
    }
}

#[cfg(target_os = "macos")]
pub(super) struct StagedPath {
    path: std::ffi::CString,
    fd: RawFd,
}

#[cfg(target_os = "macos")]
impl StagedPath {
    pub fn new(image: &Image) -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        Ok(Self {
            path: std::ffi::CString::new(image.path.as_os_str().as_bytes())?,
            fd: image.file.as_raw_fd(),
        })
    }

    /// Recheck the expected inode in the child; trusted staging ancestors and
    /// owner-only access protect the name from replacement by other OS users.
    pub fn check(&self) -> io::Result<()> {
        use std::mem::MaybeUninit;
        let mut expected = MaybeUninit::<libc::stat>::uninit();
        let mut actual = MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the path is a live C string, the fd is held by Prepared and
        // each output buffer is read only after its call initializes it.
        let (expected, actual) = unsafe {
            if libc::fstat(self.fd, expected.as_mut_ptr()) != 0
                || libc::lstat(self.path.as_ptr(), actual.as_mut_ptr()) != 0
            {
                return Err(io::Error::last_os_error());
            }
            (expected.assume_init(), actual.assume_init())
        };
        if expected.st_dev != actual.st_dev || expected.st_ino != actual.st_ino {
            return Err(io::Error::from_raw_os_error(libc::EACCES));
        }
        Ok(())
    }
}

pub(super) struct Shebang {
    interpreter: PathBuf,
    options: Vec<OsString>,
}

pub(super) fn shebang(file: &File) -> io::Result<Option<Shebang>> {
    // Linux caps the entire first line at 256 bytes. Darwin's image activator accepts
    // longer lines; inspect up to its 512-byte header rather than reading script content.
    #[cfg(target_os = "linux")]
    const HEADER_LIMIT: usize = 256;
    #[cfg(not(target_os = "linux"))]
    const HEADER_LIMIT: usize = 512;
    const MARKER: &[u8] = b"#!";
    let mut header = [0_u8; HEADER_LIMIT];
    let read = file.read_at(&mut header, 0)?;
    let Some(body) = header[..read].strip_prefix(MARKER) else {
        return Ok(None);
    };
    let (line, options) = split_shebang(body, HEADER_LIMIT - MARKER.len())?;
    let interpreter = PathBuf::from(OsStr::from_bytes(line));
    if !interpreter.is_absolute() {
        return Err(invalid_shebang());
    }
    Ok(Some(Shebang {
        interpreter,
        options,
    }))
}

fn split_shebang(body: &[u8], limit: usize) -> io::Result<(&[u8], Vec<OsString>)> {
    let whitespace = |byte: &u8| matches!(byte, b' ' | b'\t');
    #[cfg(target_os = "linux")]
    let end = body.iter().position(|byte| *byte == b'\n');
    #[cfg(target_os = "macos")]
    let end = body.iter().position(|byte| matches!(byte, b'\n' | b'#'));
    #[cfg(target_os = "macos")]
    if end.is_none() {
        return Err(invalid_shebang());
    }
    let line = &body[..end.unwrap_or(body.len())];
    if line.len() == limit || line.contains(&0) {
        return Err(invalid_shebang());
    }
    let first = line
        .iter()
        .position(|byte| !whitespace(byte))
        .ok_or_else(invalid_shebang)?;
    let last = line
        .iter()
        .rposition(|byte| !whitespace(byte))
        .expect("nonempty line");
    let line = &line[first..=last];
    let end = line.iter().position(whitespace).unwrap_or(line.len());
    #[cfg(target_os = "linux")]
    let args = line[end..]
        .iter()
        .position(|byte| !whitespace(byte))
        .map(|first| OsStr::from_bytes(&line[end + first..]).to_owned())
        .into_iter()
        .collect();
    #[cfg(target_os = "macos")]
    let args = line[end..]
        .split(whitespace)
        .filter(|arg| !arg.is_empty())
        .map(|arg| OsStr::from_bytes(arg).to_owned())
        .collect();
    Ok((&line[..end], args))
}

impl Shebang {
    pub fn resolve(
        self,
        cwd: &Path,
        environment: &BTreeMap<OsString, OsString>,
    ) -> io::Result<(PathBuf, File, Vec<OsString>)> {
        let (interpreter, file) = super::interpreter::trusted(&self.interpreter)?;
        // A bare `env program` uses the child's explicit PATH. Dynamic env
        // syntax or directories relative to the child's cwd cannot be pinned.
        if self.interpreter == Path::new("/usr/bin/env") || interpreter == Path::new("/usr/bin/env")
        {
            let [name] = self.options.as_slice() else {
                return Err(invalid_shebang());
            };
            let bytes = name.as_bytes();
            if bytes.starts_with(b"-")
                || bytes
                    .iter()
                    .any(|byte| byte.is_ascii_whitespace() || *byte == b'=')
            {
                return Err(invalid_shebang());
            }
            let name = Path::new(name);
            let path = if name.is_absolute() {
                name.to_owned()
            } else {
                let search = environment
                    .get(OsStr::new("PATH"))
                    .ok_or_else(invalid_shebang)?;
                if bytes.contains(&b'/')
                    || std::env::split_paths(search).any(|path| !path.is_absolute())
                {
                    return Err(invalid_shebang());
                }
                program::resolve_with(name, cwd, |key| environment.get(OsStr::new(key)).cloned())?
            };
            let (_, file) = super::interpreter::trusted(&path)?;
            return Ok((name.to_owned(), file, Vec::new()));
        }
        // Names such as `sh` select an interpreter mode even when the file is also
        // installed as `bash` or a multicall executable. Keep the original argv[0].
        Ok((self.interpreter, file, self.options))
    }
}

fn invalid_shebang() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "unsupported verified script interpreter declaration",
    )
}
