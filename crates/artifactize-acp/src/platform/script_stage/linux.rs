//! A detached read-only tmpfs keeps native filesystem semantics, without a writable backing
//! pathname or changes to the interpreter's workspace, user namespace or credentials.
use std::{
    collections::BTreeMap,
    ffi::CString,
    fs::File,
    io::{self, IoSlice, IoSliceMut},
    os::{fd::AsFd, unix::ffi::OsStrExt},
    path::{Path, PathBuf},
};

use rustix::{
    fd::AsRawFd,
    fs::{self, Mode, OFlags, ResolveFlags},
    mount::{self, FsMountFlags, FsOpenFlags, MountAttrFlags},
    net::{
        self, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags,
        SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType,
    },
    process::{self, Pid, WaitOptions},
    thread::{self, UnshareFlags},
};

use super::{Entry, PrivateTempDir, changed};

pub(super) const RECHECK_CONTENTS: bool = false;

pub(super) struct Sealed {
    root: File,
    path: PathBuf,
}

impl Sealed {
    pub(super) fn new(
        draft: PrivateTempDir,
        entries: &BTreeMap<PathBuf, Entry>,
    ) -> io::Result<Self> {
        let draft_root = super::super::open_verified_worktree(draft.path())?;
        let paths = entries
            .iter()
            .map(|(path, entry)| Ok((CString::new(path.as_os_str().as_bytes())?, *entry)))
            .collect::<io::Result<Vec<_>>>()?;
        let uid = process::geteuid().as_raw();
        let gid = process::getegid().as_raw();
        let uid_map = format!("{uid} {uid} 1\n");
        let gid_map = format!("{gid} {gid} 1\n");
        let (receive, send) = net::socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )?;
        // SAFETY: the child uses only syscalls on inherited descriptors, prepared C strings
        // and stack data, then calls _exit. It never unwinds, calls Rust allocation, or uses
        // state shared with the daemon. The parent receives one descriptor and reaps it here.
        let pid = match unsafe { libc::fork() } {
            -1 => return Err(io::Error::last_os_error()),
            0 => {
                drop(receive);
                let result = build(&draft_root, &paths, uid_map.as_bytes(), gid_map.as_bytes());
                let mut buffer =
                    [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
                let mut control = SendAncillaryBuffer::new(&mut buffer);
                let rights = result.as_ref().ok().map(|root| [root.as_fd()]);
                if let Some(rights) = &rights {
                    control.push(SendAncillaryMessage::ScmRights(rights));
                }
                let errno = result
                    .as_ref()
                    .err()
                    .map_or(0, |error| error.raw_os_error());
                let _ = net::sendmsg(
                    &send,
                    &[IoSlice::new(&errno.to_ne_bytes())],
                    &mut control,
                    SendFlags::NOSIGNAL,
                );
                // SAFETY: this is the staging child; no destructors or shared runtime may run.
                unsafe { libc::_exit(0) };
            }
            raw => Pid::from_raw(raw).expect("fork returned a child process ID"),
        };
        drop(send);
        let received = receive_root(receive);
        while matches!(
            process::waitpid(Some(pid), WaitOptions::empty()),
            Err(rustix::io::Errno::INTR)
        ) {}
        let root = received?;
        // Keep the owner PID in the address so tools spawned by the interpreter can open
        // staged assets without inheriting a special file descriptor themselves.
        let path = PathBuf::from(format!(
            "/proc/{}/fd/{}",
            std::process::id(),
            root.as_raw_fd()
        ));
        Ok(Self { path, root })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn root(&self) -> io::Result<File> {
        File::open(&self.path)
    }

    pub(super) fn is_current(&self) -> io::Result<bool> {
        let current = self.root()?;
        Ok(
            super::super::file_identity(&current)? == super::super::file_identity(&self.root)?
                && fs::fstatvfs(&current)?
                    .f_flag
                    .contains(fs::StatVfsMountFlags::RDONLY),
        )
    }
}

fn receive_root(socket: rustix::fd::OwnedFd) -> io::Result<File> {
    let mut data = [0; size_of::<i32>()];
    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let result = net::recvmsg(
        socket,
        &mut [IoSliceMut::new(&mut data)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    if result.bytes != data.len() {
        return Err(changed());
    }
    let errno = i32::from_ne_bytes(data);
    if errno != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "Cannot seal ACP script snapshot: {}",
                io::Error::from_raw_os_error(errno)
            ),
        ));
    }
    control
        .drain()
        .find_map(|message| match message {
            RecvAncillaryMessage::ScmRights(mut descriptors) => descriptors.next().map(File::from),
            _ => None,
        })
        .ok_or_else(changed)
}

const PRIVATE_DIRECTORY: Mode = Mode::from_bits_retain(0o700);
const PRIVATE_FILE: Mode = Mode::from_bits_retain(0o600);

fn build(
    draft: &File,
    paths: &[(CString, Entry)],
    uid_map: &[u8],
    gid_map: &[u8],
) -> rustix::io::Result<rustix::fd::OwnedFd> {
    // SAFETY: only this forked, single-threaded stager changes namespaces. No work moves
    // between threads or uses credentials of the new namespace outside this process.
    unsafe { thread::unshare_unsafe(UnshareFlags::NEWUSER | UnshareFlags::NEWNS)? };
    let map = |name: &std::ffi::CStr, bytes: &[u8]| {
        let handle = fs::open(name, OFlags::WRONLY | OFlags::CLOEXEC, Mode::empty())?;
        if rustix::io::write(handle, bytes)? != bytes.len() {
            return Err(rustix::io::Errno::IO);
        }
        Ok(())
    };
    map(c"/proc/self/setgroups", b"deny")?;
    map(c"/proc/self/uid_map", uid_map)?;
    map(c"/proc/self/gid_map", gid_map)?;
    let context = mount::fsopen(c"tmpfs", FsOpenFlags::FSOPEN_CLOEXEC)?;
    mount::fsconfig_set_string(&context, c"mode", c"0700")?;
    mount::fsconfig_create(&context)?;
    let root = mount::fsmount(
        context,
        FsMountFlags::FSMOUNT_CLOEXEC,
        MountAttrFlags::MOUNT_ATTR_NOSUID | MountAttrFlags::MOUNT_ATTR_NODEV,
    )?;
    for (path, entry) in paths {
        match *entry {
            Entry::Directory => fs::mkdirat(&root, path.as_c_str(), PRIVATE_DIRECTORY)?,
            Entry::File {
                len, executable, ..
            } => {
                let input = fs::openat2(
                    draft,
                    path.as_c_str(),
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                    ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
                )?;
                if fs::FileType::from_raw_mode(fs::fstat(&input)?.st_mode)
                    != fs::FileType::RegularFile
                {
                    return Err(rustix::io::Errno::INVAL);
                }
                let output = fs::openat(
                    &root,
                    path.as_c_str(),
                    OFlags::WRONLY | OFlags::EXCL | OFlags::CREATE | OFlags::CLOEXEC,
                    if executable {
                        PRIVATE_DIRECTORY
                    } else {
                        PRIVATE_FILE
                    },
                )?;
                // The manifest bounds the copy even if someone extends the writable draft.
                copy(&input, &output, len)?;
            }
        }
    }
    readonly(&root)?;
    Ok(root)
}

fn copy(input: impl AsFd, output: impl AsFd, len: u64) -> rustix::io::Result<()> {
    // Limit the forked stager's stack consumption while streaming large bundled tools.
    const BUFFER: usize = 64 * 1024;
    let mut bytes = [0; BUFFER];
    let mut left = len;
    while left > 0 {
        let take = left.min(BUFFER as u64) as usize;
        let count = rustix::io::read(&input, &mut bytes[..take])?;
        if count == 0 {
            return Err(rustix::io::Errno::IO);
        }
        left -= count as u64;
        let mut pending = &bytes[..count];
        while !pending.is_empty() {
            let written = rustix::io::write(&output, pending)?;
            if written == 0 {
                return Err(rustix::io::Errno::IO);
            }
            pending = &pending[written..];
        }
    }
    Ok(())
}

fn readonly(root: impl AsFd) -> rustix::io::Result<()> {
    let attributes = libc::mount_attr {
        attr_set: libc::MOUNT_ATTR_RDONLY,
        attr_clr: 0,
        propagation: 0,
        userns_fd: 0,
    };
    // SAFETY: a live mount descriptor, a C string, and an initialized Linux ABI struct.
    let result = unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            root.as_fd().as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            &attributes,
            size_of::<libc::mount_attr>(),
        )
    };
    if result == -1 {
        Err(
            rustix::io::Errno::from_io_error(&io::Error::last_os_error())
                .unwrap_or(rustix::io::Errno::IO),
        )
    } else {
        Ok(())
    }
}
