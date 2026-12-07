//! Staged Unix executable images.
use std::{
    fs::File,
    io::{self, Seek, SeekFrom},
    path::PathBuf,
};

#[cfg(target_os = "linux")]
use std::path::Path;

use super::super::{DigestBytes, Lease, verify_image};

pub(super) struct Image {
    pub file: File,
    pub path: PathBuf,
    binding: ImagePath,
}

impl Image {
    fn new(file: File, path: PathBuf) -> io::Result<Self> {
        // Take the binding from the staged file before reading its bytes for verification.
        // A later snapshot could bless a content change between hashing and native admission.
        let binding = ImagePath::new(&file, &path)?;
        Ok(Self {
            file,
            path,
            binding,
        })
    }

    pub fn verify_contents(&mut self, digest: DigestBytes) -> io::Result<()> {
        verify_image(&mut self.file, digest)?;
        self.check_binding()
    }

    pub fn check_binding(&self) -> io::Result<()> {
        self.binding.check()
    }
}

pub(super) struct Images {
    scripts: Vec<Image>,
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
            scripts: Vec::new(),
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
        Image::new(file, path)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn stage(&mut self, source: &mut File) -> io::Result<Image> {
        let path = self.directory.path().join(format!("image-{}", self.count));
        self.count += 1;
        let mut target = crate::platform::private::macos::create_executable_image(&path)?;
        source.seek(SeekFrom::Start(0))?;
        io::copy(source, &mut target)?;
        drop(target);
        Image::new(super::open_executable(&path)?, path)
    }

    pub fn retain_script(&mut self, script: Image) {
        self.scripts.push(script);
    }

    pub fn finish(self) -> (Lease, Vec<Image>) {
        #[cfg(target_os = "linux")]
        return (Lease::default(), self.scripts);
        #[cfg(not(target_os = "linux"))]
        (Lease::staged(self.directory), self.scripts)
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

struct ImagePath {
    path: std::ffi::CString,
    expected: rustix::fs::Stat,
}

impl ImagePath {
    fn new(file: &File, path: &std::path::Path) -> io::Result<Self> {
        use std::os::unix::ffi::OsStrExt;
        Ok(Self {
            path: std::ffi::CString::new(path.as_os_str().as_bytes())?,
            expected: rustix::fs::fstat(file)?,
        })
    }

    /// Recheck the exact name in the child after admission, using only native syscalls.
    /// The verified file is a sealed descriptor on Linux and a private pathname on macOS.
    fn check(&self) -> io::Result<()> {
        use rustix::fs::{AtFlags, CWD, statat};

        #[cfg(target_os = "linux")]
        let flags = AtFlags::empty(); // Resolve the native descriptor link.
        #[cfg(target_os = "macos")]
        let flags = AtFlags::SYMLINK_NOFOLLOW;
        let expected = &self.expected;
        let actual = statat(CWD, self.path.as_c_str(), flags)?;
        if expected.st_dev == actual.st_dev
            && expected.st_ino == actual.st_ino
            && expected.st_mode == actual.st_mode
            && expected.st_size == actual.st_size
            && expected.st_mtime == actual.st_mtime
            && expected.st_mtime_nsec == actual.st_mtime_nsec
            && expected.st_ctime == actual.st_ctime
            && expected.st_ctime_nsec == actual.st_ctime_nsec
        {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(libc::EACCES))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Linux uses anonymous sealed memory rather than publishing a staged filename.
    #[cfg(target_os = "macos")]
    #[test]
    fn staged_image_has_no_write_permission_even_before_the_creator_fills_it() {
        use std::{io::Write, os::unix::fs::PermissionsExt};
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("native-image");
        let mut creator = crate::platform::private::macos::create_executable_image(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o500
        );
        if rustix::process::geteuid().as_raw() != 0 {
            let opened = std::fs::OpenOptions::new().write(true).open(&path);
            assert_eq!(opened.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
        creator.write_all(b"staged fixture bytes").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"staged fixture bytes");
    }

    #[test]
    fn a_checked_image_does_not_rebase_its_binding_after_verification() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("staged-image");
        std::fs::write(&path, b"staged bytes").unwrap();
        let mut image = Image::new(File::open(&path).unwrap(), path.clone()).unwrap();
        let expected = super::super::super::digest(&mut &b"staged bytes"[..]).unwrap();
        image.verify_contents(expected).unwrap();

        // Alter the isolated fixture after the byte check, before the check used at exec.
        std::fs::write(&path, b"changed fixture bytes").unwrap();
        assert_eq!(
            image.check_binding().unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}
