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
        use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
        use std::os::fd::AsRawFd;

        let mut file = File::from(memfd_create(
            c"artifactize-verified",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?);
        source.seek(SeekFrom::Start(0))?;
        io::copy(source, &mut file)?;
        fcntl_add_seals(
            &file,
            SealFlags::WRITE | SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL,
        )?;
        let path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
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

pub(super) struct Shebang {
    interpreter: PathBuf,
    option: Option<OsString>,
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
    let line = body
        .split(|&byte| byte == b'\n')
        .next()
        .expect("split includes the first line");
    if line.len() == HEADER_LIMIT - MARKER.len() || line.contains(&0) {
        return Err(invalid_shebang());
    }
    let whitespace = |byte: &u8| matches!(byte, b' ' | b'\t');
    let first = line
        .iter()
        .position(|byte| !whitespace(byte))
        .ok_or_else(invalid_shebang)?;
    let line = &line[first..];
    let end = line.iter().position(whitespace).unwrap_or(line.len());
    let interpreter = PathBuf::from(OsStr::from_bytes(&line[..end]));
    let remainder = &line[end..];
    let option = remainder
        .iter()
        .position(|byte| !whitespace(byte))
        .map(|first| {
            let last = remainder
                .iter()
                .rposition(|byte| !whitespace(byte))
                .unwrap();
            OsStr::from_bytes(&remainder[first..=last]).to_owned()
        });
    if !interpreter.is_absolute() {
        return Err(invalid_shebang());
    }
    Ok(Some(Shebang {
        interpreter,
        option,
    }))
}

impl Shebang {
    pub fn resolve(
        self,
        cwd: &Path,
        environment: &BTreeMap<OsString, OsString>,
    ) -> io::Result<(PathBuf, File, Option<OsString>)> {
        let (interpreter, file) = super::interpreter::trusted(&self.interpreter)?;
        // The standard env dispatcher is a second interpreter lookup, not an opaque
        // child-program action. Resolve the simple `env program` form here; other env
        // syntax (assignments, options, split strings) cannot delegate verified exec.
        if self.interpreter == Path::new("/usr/bin/env") || interpreter == Path::new("/usr/bin/env")
        {
            let program = self
                .option
                .filter(|value| {
                    let bytes = value.as_bytes();
                    !bytes.starts_with(b"-")
                        && !bytes
                            .iter()
                            .any(|byte| byte.is_ascii_whitespace() || *byte == b'=')
                })
                .ok_or_else(invalid_shebang)?;
            let path = program::resolve_with(Path::new(&program), cwd, |key| {
                environment.get(OsStr::new(key)).cloned()
            })?;
            let (_, file) = super::interpreter::trusted(&path)?;
            return Ok((PathBuf::from(program), file, None));
        }
        // Names such as `sh` select an interpreter mode even when the file is also
        // installed as `bash` or a multicall executable. Keep the original argv[0].
        Ok((self.interpreter, file, self.option))
    }
}

fn invalid_shebang() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "unsupported verified script interpreter declaration",
    )
}
