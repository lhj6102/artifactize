//! Literal program lookup, shared by preflight and process launches.

use std::{
    env,
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
};

/// The variable listing the directories a bare program name is looked up in.
const SEARCH_PATH: &str = "PATH";
/// The Windows variable listing the extensions an extensionless name is tried with.
const EXTENSIONS: &str = "PATHEXT";

/// Resolve using the environment that the child will receive, not the caller's PATH:
/// `variable` reads one variable of that environment.
pub fn resolve_with(
    program: &Path,
    cwd: &Path,
    variable: impl Fn(&str) -> Option<OsString>,
) -> io::Result<PathBuf> {
    resolve_from(
        program,
        cwd,
        variable(SEARCH_PATH).as_deref(),
        variable(EXTENSIONS).as_deref(),
    )
}

fn resolve_from(
    program: &Path,
    cwd: &Path,
    path: Option<&OsStr>,
    pathext: Option<&OsStr>,
) -> io::Result<PathBuf> {
    lookup_paths(program, cwd, path, pathext)
        .into_iter()
        .find(|candidate| is_executable(candidate))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "Program is unavailable: {}",
                    super::files::path_text(program)
                ),
            )
        })
}

fn lookup_paths(
    program: &Path,
    cwd: &Path,
    path: Option<&OsStr>,
    pathext: Option<&OsStr>,
) -> Vec<PathBuf> {
    let candidates = candidates_from(program, pathext);
    if program.is_absolute() || program.components().count() > 1 {
        return candidates
            .into_iter()
            .map(|candidate| cwd.join(candidate))
            .collect();
    }
    env::split_paths(path.unwrap_or_default())
        .flat_map(|directory| {
            let directory = cwd.join(directory);
            candidates
                .iter()
                .map(move |candidate| directory.join(candidate))
        })
        .collect()
}

/// Candidate paths in lookup order, for the environment `variable` reads. Scoped callers
/// validate each candidate inside their own access boundary before allowing it to reach a
/// process launcher.
pub fn candidates(program: &Path, variable: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    candidates_from(program, variable(EXTENSIONS).as_deref())
}

fn candidates_from(program: &Path, pathext: Option<&OsStr>) -> Vec<PathBuf> {
    if USES_PATHEXT && program.extension().is_none() {
        pathext_candidates(program, pathext)
    } else {
        vec![program.to_owned()]
    }
}

/// The Windows default when the variable is absent, not when explicitly empty.
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// One candidate per `PATHEXT` suffix, in its order.
fn pathext_candidates(program: &Path, pathext: Option<&OsStr>) -> Vec<PathBuf> {
    let pathext = pathext.unwrap_or_else(|| OsStr::new(DEFAULT_PATHEXT));
    // Split the native string itself, so an extension keeps every byte or UTF-16 unit it was
    // given rather than a lossy text copy.
    split_list(pathext)
        .into_iter()
        .filter(|extension| {
            let bytes = extension.as_encoded_bytes();
            bytes.first() == Some(&b'.') && !bytes.iter().any(|byte| matches!(byte, b'/' | b'\\'))
        })
        .map(|extension| {
            let mut candidate = program.as_os_str().to_owned();
            candidate.push(extension);
            PathBuf::from(candidate)
        })
        .collect()
}

/// The `;`-separated entries of a native list, each exactly as the OS string holds it.
#[cfg(windows)]
fn split_list(list: &OsStr) -> Vec<OsString> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let units: Vec<u16> = list.encode_wide().collect();
    units
        .split(|unit| *unit == u16::from(b';'))
        .map(OsString::from_wide)
        .collect()
}

/// The `;`-separated entries of a native list, each exactly as the OS string holds it.
#[cfg(unix)]
fn split_list(list: &OsStr) -> Vec<OsString> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    list.as_bytes()
        .split(|byte| *byte == b';')
        .map(|entry| OsString::from_vec(entry.to_vec()))
        .collect()
}

#[cfg(unix)]
/// Unix names programs exactly; extensions carry no meaning for lookup.
const USES_PATHEXT: bool = false;

/// Any execute bit is the declared-command preflight rule.
#[cfg(unix)]
const EXECUTE_BITS: u32 = 0o111;

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|metadata| {
        metadata.is_file() && metadata.permissions().mode() & EXECUTE_BITS != 0
    })
}

#[cfg(windows)]
/// An extensionless program name is tried with each `PATHEXT` suffix.
const USES_PATHEXT: bool = true;

/// Windows has no execute bit; any regular file is a lookup candidate, including batch shims.
#[cfg(windows)]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests;
