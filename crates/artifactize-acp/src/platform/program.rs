use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

pub fn resolve_with(
    program: &Path,
    cwd: &Path,
    variable: impl Fn(&str) -> Option<OsString>,
) -> io::Result<PathBuf> {
    artifactize_foundation::platform::program::resolve_with(program, cwd, variable)
}

pub fn resolve(program: &Path, cwd: &Path) -> io::Result<PathBuf> {
    resolve_with(program, cwd, super::environment::var)
}

/// A short, synchronous host-tool probe; no shell is added and no console window opens.
pub fn tool_output<'a>(
    program: &str,
    args: impl IntoIterator<Item = &'a std::ffi::OsStr>,
) -> Option<Vec<u8>> {
    let cwd = std::env::current_dir().ok()?;
    let program = resolve(Path::new(program), &cwd).ok()?;
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(super::environment::snapshot())
        .stdin(std::process::Stdio::null());
    super::hide_console_window(&mut command);
    let output = command.output().ok()?;
    output.status.success().then_some(output.stdout)
}
