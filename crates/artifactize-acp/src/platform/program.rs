use std::{
    collections::BTreeMap,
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
    let trace = super::e2e_trace::Phase::begin("host Git query");
    let cwd = std::env::current_dir().ok()?;
    let scope = super::canonicalize(scope).ok()?;
    let mut environment = super::environment::installer_env();
    environment.retain(|key, _| {
        !key.to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
    });
    let canonical = host_git(&cwd, &scope, &environment)?;
    let mut command = std::process::Command::new(canonical);
    command
        .args(args)
        .env_clear()
        .envs(environment)
        .stdin(std::process::Stdio::null());
    super::hide_console_window(&mut command);
    trace.mark("spawning");
    let output = command.output().ok()?;
    trace.mark(if output.status.success() {
        "exit success"
    } else {
        "exit failure"
    });
    trace.done();
    output.status.success().then_some(output.stdout)
}

fn host_git(
    cwd: &Path,
    scope: &Path,
    environment: &BTreeMap<OsString, OsString>,
) -> Option<PathBuf> {
    // Search each entry independently: a checkout (including a package manager's own
    // checkout) may put a Git earlier on PATH without making a later host Git unavailable.
    let path = super::environment::lookup(environment, "PATH")?;
    std::env::split_paths(path).find_map(|folder| {
        let path = std::env::join_paths([folder]).ok()?;
        let program = resolve_with(Path::new("git"), cwd, |name| {
            if name.eq_ignore_ascii_case("PATH") {
                Some(path.clone())
            } else {
                super::environment::lookup(environment, name).map(ToOwned::to_owned)
            }
        })
        .ok()?;
        admit_git(&program, scope)
    })
}

fn admit_git(program: &Path, scope: &Path) -> Option<PathBuf> {
    let canonical = super::canonicalize(program).ok()?;
    // Checkout discovery cannot depend on which repository already won discovery. A Git
    // executable from any checkout (including a sibling or an alias into it) is not host Git.
    let in_checkout = |path: &Path| {
        super::launch_source::repository_root(path)
            .ok()
            .is_none_or(|root| root.is_some())
    };
    if super::is_within(&canonical, scope) || in_checkout(program) || in_checkout(&canonical) {
        return None;
    }
    super::launch_source::check_aliases(program, |alias| {
        if in_checkout(alias) {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Git lookup traverses a checkout alias",
            ))
        } else {
            Ok(())
        }
    })
    .ok()?;
    Some(canonical)
}

#[cfg(test)]
mod tests;
