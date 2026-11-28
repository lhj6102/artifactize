//! Observe child creation in a disposable test process, independent of its stdio.

use std::io;

// A subreaper still owns an orphaned child before the shim executes its first instruction.
#[cfg(target_os = "linux")]
pub struct NoChildren;

#[cfg(target_os = "linux")]
impl NoChildren {
    pub fn observe() -> io::Result<Self> {
        // SAFETY: prctl takes simple integer arguments for this process attribute.
        if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self)
    }

    pub fn check(self) -> io::Result<bool> {
        let mut observation = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
        // SAFETY: the output buffer matches waitid. A live but not yet waitable
        // child still gives success with WNOHANG; WNOWAIT leaves it untouched.
        let status = unsafe {
            libc::waitid(
                libc::P_ALL,
                0,
                observation.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if status == 0 {
            return Ok(false);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ECHILD) {
            Ok(true)
        } else {
            Err(error)
        }
    }
}

// Observe a kernel fork notification, including children that exit or detach immediately.
#[cfg(target_os = "macos")]
pub struct NoChildren(std::os::fd::OwnedFd);

#[cfg(target_os = "macos")]
impl NoChildren {
    pub fn observe() -> io::Result<Self> {
        use std::os::fd::{AsRawFd, FromRawFd};
        // SAFETY: kqueue has no arguments and returns a new owned descriptor.
        let fd = unsafe { libc::kqueue() };
        if fd == -1 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fd is the successful kqueue call's new descriptor.
        let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
        let watch = libc::kevent {
            ident: std::process::id() as _,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: libc::NOTE_FORK,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: one initialized watch, no results requested, no timeout needed.
        if unsafe {
            libc::kevent(
                fd.as_raw_fd(),
                &watch,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        } == -1
        {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(fd))
    }

    pub fn check(self) -> io::Result<bool> {
        use std::os::fd::AsRawFd;
        let mut event = std::mem::MaybeUninit::uninit();
        let timeout = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: the queue is live and its single output buffer and timeout are valid.
        match unsafe {
            libc::kevent(
                self.0.as_raw_fd(),
                std::ptr::null(),
                0,
                event.as_mut_ptr(),
                1,
                &timeout,
            )
        } {
            -1 => Err(io::Error::last_os_error()),
            count => Ok(count == 0),
        }
    }
}

// A nested native Job counts process creation, including exited and detached children.
#[cfg(windows)]
pub struct NoChildren(std::os::windows::io::OwnedHandle);

#[cfg(windows)]
impl NoChildren {
    pub fn observe() -> io::Result<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle};
        use windows_sys::Win32::System::{JobObjects::*, Threading::GetCurrentProcess};
        // SAFETY: no attributes or name creates a non-inheritable Job handle.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a successful CreateJobObjectW returned this new handle.
        let job = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(job) };
        // SAFETY: the Job is open and only the disposable fixture joins it.
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), GetCurrentProcess()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(job))
    }

    pub fn check(self) -> io::Result<bool> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::*;
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the open Job handle, output struct, and size match the information class.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                std::mem::size_of_val(&info) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.TotalProcesses == 1)
    }
}
