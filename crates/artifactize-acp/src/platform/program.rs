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

/// Git identity runs before Workspace Trust. Ambient Git and loader overrides do not select
/// the checkout. A PATH entry inside the checkout cannot stand in for the host Git program.
pub fn git_output<'a>(
    args: impl IntoIterator<Item = &'a std::ffi::OsStr>,
    scope: &Path,
) -> Option<Vec<u8>> {
    let cwd = std::env::current_dir().ok()?;
    let scope = super::canonicalize(scope).ok()?;
    let checkout = scope
        .ancestors()
        .find(|ancestor| super::entry_exists(&ancestor.join(".git")).unwrap_or(true));
    let mut environment = super::environment::installer_env();
    environment.retain(|key, _| {
        !key.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
    });
    let program = resolve_with(Path::new("git"), &cwd, |name| {
        super::environment::lookup(&environment, name).map(ToOwned::to_owned)
    })
    .ok()?;
    let program = super::canonicalize(&program).ok()?;
    if super::is_within(&program, &scope)
        || checkout.is_some_and(|root| super::is_within(&program, root))
    {
        return None;
    }
    let mut command = std::process::Command::new(program);
    command
        .args(args)
        .env_clear()
        .envs(environment)
        .stdin(std::process::Stdio::null());
    super::hide_console_window(&mut command);
    let output = command.output().ok()?;
    output.status.success().then_some(output.stdout)
}
