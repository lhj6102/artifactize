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

/// Give a fixture's CLI and detached workers a unique, observable executable name.
pub(crate) fn named_executable(
    source: &std::path::Path,
    folder: &std::path::Path,
) -> std::path::PathBuf {
    let suffix = folder
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .trim_start_matches('.');
    let destination = folder.join(format!("vfy-{suffix}{}", std::env::consts::EXE_SUFFIX));
    if std::fs::hard_link(source, &destination).is_err() {
        std::fs::copy(source, &destination).expect("copy the fixture's executable");
    }
    destination
}

/// Only count the fixtures' own executable, not unrelated users' Artifactize processes.
pub(crate) fn executable_running(executable: &std::path::Path) -> bool {
    let name = executable.file_name().unwrap().to_str().unwrap();
    #[cfg(unix)]
    {
        let output = Command::new("ps")
            .args(["-A", "-o", "state=", "-o", "comm="])
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            let Some((state, program)) = line.trim().split_once(char::is_whitespace) else {
                return false;
            };
            !state.starts_with('Z')
                && std::path::Path::new(program.trim())
                    .file_name()
                    .is_some_and(|base| base == name)
        })
    }
    #[cfg(windows)]
    {
        let output = Command::new("tasklist")
            .args(["/NH", "/FO", "CSV", "/FI", &format!("IMAGENAME eq {name}")])
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            line.split('"')
                .nth(1)
                .is_some_and(|base| base.eq_ignore_ascii_case(name))
        })
    }
}
