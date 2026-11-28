//! Portable fixture process setup with the native implementation in one place.
use std::{io, process::Command};

pub(crate) fn interruptible(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        static CONSOLE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        CONSOLE.get_or_init(|| {
            use windows_sys::Win32::System::Console::{AllocConsole, GetConsoleCP};
            // SAFETY: these calls take no arguments. If the CI test process has no
            // console, give its Ctrl+Break fixture a console to inherit.
            unsafe {
                if GetConsoleCP() == 0 {
                    assert_ne!(AllocConsole(), 0, "allocate the fixture's shared console");
                }
            }
        });
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP);
    }
    command
}

pub(crate) fn interrupt(pid: u32) -> io::Result<()> {
    #[cfg(unix)]
    // SAFETY: the caller passes the live CLI subprocess it created.
    let sent = unsafe { libc::kill(pid as i32, libc::SIGINT) == 0 };
    #[cfg(windows)]
    // SAFETY: a nonzero pid identifies only the fixture's own process group.
    let sent = unsafe {
        windows_sys::Win32::System::Console::GenerateConsoleCtrlEvent(
            windows_sys::Win32::System::Console::CTRL_BREAK_EVENT,
            pid,
        ) != 0
    };
    if sent {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
