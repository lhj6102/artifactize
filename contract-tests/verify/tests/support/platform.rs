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

/// Terminate a fixture-owned process unexpectedly to verify crash recovery.
pub(crate) fn kill_process(pid: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        // SAFETY: the caller passes the live fixture engine PID it observed from the state.
        if unsafe { libc::kill(pid as i32, libc::SIGKILL) == 0 } {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(windows)]
    {
        let status = Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "taskkill failed for pid {pid} with {status}"
            )))
        }
    }
}

/// Observe processes associated with this fixture, including ones started implicitly
/// by an entry point. Both commands query the local operating system read-only.
pub(crate) fn fixture_processes(tag: &str) -> std::collections::BTreeSet<u32> {
    #[cfg(unix)]
    let mut inspect = {
        let mut ps = Command::new("ps");
        ps.args(["-ww", "-e", "-o", "pid="]);
        #[cfg(target_os = "linux")]
        // Fork-only reapers inherit the command line. Keep comm separate and
        // args last so ps preserves the full state path rather than truncating it.
        ps.args(["-o", "comm="]);
        ps.args(["-o", "args="]);
        ps
    };
    #[cfg(windows)]
    let mut inspect = {
        let mut cim = Command::new("powershell.exe");
        cim.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
            "Get-CimInstance Win32_Process | ForEach-Object { '{0} {1}' -f $_.ProcessId, $_.CommandLine }"]);
        cim
    };
    let output = super::checked_output(&mut inspect);
    assert!(
        output.status.success(),
        "VE-STATE-SHARED: read fixture process inventory: {output:?}"
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (pid, command) = line.trim().split_once(char::is_whitespace)?;
            #[cfg(target_os = "linux")]
            let command = {
                let (name, args) = command.trim_start().split_once(char::is_whitespace)?;
                if name == "afz-reaper" {
                    return None;
                }
                args
            };
            command.contains(tag).then(|| pid.parse().unwrap())
        })
        .collect()
}

/// A copier child, not libtest, owns the destination's write handle on Unix. Another test
/// forking in parallel cannot accidentally hold that writer and make the image unexecutable.
pub(crate) fn copy_executable(exe: &std::path::Path, to: &std::path::Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        if !exe.try_exists()? {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        let output = Command::new("cp")
            .env("LC_ALL", "C")
            .arg(exe)
            .arg(to)
            .output()?;
        if output.status.success() {
            Ok(())
        } else if !exe.try_exists()?
            || String::from_utf8_lossy(&output.stderr).contains("No such file or directory")
        {
            Err(io::Error::from(io::ErrorKind::NotFound))
        } else {
            Err(io::Error::other(
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ))
        }
    }
    #[cfg(windows)]
    std::fs::copy(exe, to).map(drop)
}

pub(crate) fn program_alias(
    exe: &std::path::Path,
    dir: &std::path::Path,
    name: &str,
) -> std::path::PathBuf {
    let alias = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    copy_executable(exe, &alias).expect("copy executable alias");
    alias
}

/// A folder link at `link` that resolves to `target`: a symbolic link, or on Windows a
/// junction, which needs no privilege.
pub(crate) fn folder_link(target: &std::path::Path, link: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let status = Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "create the fixture junction");
    }
}
