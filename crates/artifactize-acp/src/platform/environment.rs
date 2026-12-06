//! The process environment, read in one place: variable lookup, which ignores the case of
//! names on Windows, snapshots handed to children, and lookups in such snapshots. Every child
//! gets a snapshot, never this process's environment by inheritance.

use std::{
    borrow::Cow,
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::Path,
};

#[cfg(windows)]
mod windows;

/// One variable of this process's environment; `None` when it is unset.
pub fn var(name: &str) -> Option<OsString> {
    std::env::var_os(name)
}

/// One variable as text; `None` when it is unset or not Unicode.
pub fn var_text(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// The whole environment of a child that runs as the person using artifactize: this
/// process's, read with the platform’s native variable names.
pub fn snapshot() -> BTreeMap<OsString, OsString> {
    std::env::vars_os().collect()
}

/// The prefix of artifactize's own variables: its credentials, settings and the variables it
/// sets for one command.
const OWN_PREFIX: &str = "ARTIFACTIZE_";

/// The environment of a command an author declared: this process's whole environment, as in
/// the author's terminal, without artifactize's own variables. A caller adds the few that
/// the command is meant to see.
pub fn for_command() -> BTreeMap<OsString, OsString> {
    let mut environment = snapshot();
    environment.retain(|name, _| {
        !name
            .to_str()
            .is_some_and(|name| name.to_ascii_uppercase().starts_with(OWN_PREFIX))
    });
    environment
}

/// The environment for agent lookup and launch. Refresh the system search path before
/// applying any explicit agent overrides, so a long-lived daemon can find new installs.
pub(crate) fn for_agent() -> BTreeMap<OsString, OsString> {
    #[cfg(unix)]
    let environment = for_command();
    #[cfg(windows)]
    let environment = windows::with_search_path(for_command(), windows::registry_paths);
    environment
}

/// Use the same environment for program lookup and launch. When a caller supplies aliases,
/// the last entry in map order wins, as when passing the ordered map to `Command::envs`.
pub fn for_child(
    environment: &BTreeMap<OsString, OsString>,
) -> Cow<'_, BTreeMap<OsString, OsString>> {
    if !super::ENV_NAMES_IGNORE_CASE {
        return Cow::Borrowed(environment);
    }
    let mut normalized = BTreeMap::new();
    for (name, value) in environment {
        insert(&mut normalized, name, value.clone());
    }
    Cow::Owned(normalized)
}

/// Set one variable of a built environment, replacing a variable of the same name as this
/// system compares names.
pub fn set(environment: &mut BTreeMap<OsString, OsString>, name: &str, value: impl Into<OsString>) {
    insert(environment, OsStr::new(name), value.into());
}

fn insert(environment: &mut BTreeMap<OsString, OsString>, name: &OsStr, value: OsString) {
    if super::ENV_NAMES_IGNORE_CASE {
        environment.retain(|key, _| !same_name(key, name));
    }
    environment.insert(name.into(), value);
}

/// Remove one variable of a built environment, matching its name as this system compares
/// names.
pub fn remove(environment: &mut BTreeMap<OsString, OsString>, name: &str) {
    if super::ENV_NAMES_IGNORE_CASE {
        environment.retain(|key, _| !same_name(key, OsStr::new(name)));
    } else {
        environment.remove(OsStr::new(name));
    }
}

/// One variable of an environment built for a child, matching names as this system does:
/// exactly on Unix, without regard to case on Windows.
pub fn lookup<'a>(environment: &'a BTreeMap<OsString, OsString>, name: &str) -> Option<&'a OsStr> {
    if super::ENV_NAMES_IGNORE_CASE {
        environment
            .iter()
            .find_map(|(key, value)| same_name(key, OsStr::new(name)).then_some(value.as_os_str()))
    } else {
        environment.get(OsStr::new(name)).map(OsString::as_os_str)
    }
}

#[cfg(unix)]
/// Compare two variable names using the host environment’s rules.
pub fn same_name(left: &OsStr, right: &OsStr) -> bool {
    left == right
}

#[cfg(windows)]
/// Compare two variable names using the host environment’s rules.
pub fn same_name(left: &OsStr, right: &OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
    let left: Vec<_> = left.encode_wide().collect();
    let right: Vec<_> = right.encode_wide().collect();
    let (Ok(left_len), Ok(right_len)) = (i32::try_from(left.len()), i32::try_from(right.len()))
    else {
        return false;
    };
    // SAFETY: both UTF-16 buffers remain live for their explicit lengths; no pointer is retained.
    unsafe {
        CompareStringOrdinal(left.as_ptr(), left_len, right.as_ptr(), right_len, 1) == CSTR_EQUAL
    }
}

/// Remove empty and relative segments (such as `.` or `./bin`) from `PATH` before spawning a
/// child with `cwd = worktree`, so sub-scripts (`#!/usr/bin/env node`) cannot be hijacked by
/// repository files. With no absolute entry left, `PATH` is removed: an empty `PATH` is itself
/// one empty entry, which Unix searches as the current directory.
pub fn strip_relative_path_entries(environment: &mut BTreeMap<OsString, OsString>) {
    retain_path_entries(environment, Path::is_absolute);
}

pub(crate) fn retain_path_entries(
    environment: &mut BTreeMap<OsString, OsString>,
    keep: impl Fn(&Path) -> bool,
) {
    let Some(current) = lookup(environment, "PATH") else {
        return;
    };
    let kept = std::env::split_paths(current).filter(|entry| keep(entry));
    match super::paths::join_search_path(kept) {
        Ok(joined) if !joined.is_empty() => set(environment, "PATH", joined),
        _ => remove(environment, "PATH"),
    }
}

/// Loader, shell, interpreter and package-manager startup override families.
const STARTUP_OVERRIDE_PREFIXES: &[&str] = &[
    "LD_",
    "DYLD_",
    "BASH_FUNC_",
    "PYTHON",
    "NODE_",
    "NPM_CONFIG_",
    "UV_",
    "PERL5",
    "RUBY",
    "BUNDLE_",
    "LUA_",
    "CORECLR_",
    "COR_",
    "COMPLUS_",
    "DOTNET_ROOT",
    "DOTNET_PROFILER",
];

const STARTUP_OVERRIDE_NAMES: &[&str] = &[
    "GCONV_PATH",
    "BASH_ENV",
    "ENV",
    "FPATH",
    "ZDOTDIR",
    "PSMODULEPATH",
    "JAVA_TOOL_OPTIONS",
    "JDK_JAVA_OPTIONS",
    "_JAVA_OPTIONS",
    "CLASSPATH",
    "OPENSSL_CONF",
    "OPENSSL_CONF_INCLUDE",
    "OPENSSL_ENGINES",
    "OPENSSL_MODULES",
    "GCONV_PATH",
    "GLIBC_TUNABLES",
    "DOTNET_STARTUP_HOOKS",
    "DOTNET_ADDITIONAL_DEPS",
    "DOTNET_SHARED_STORE",
    "DOTNET_BUNDLE_EXTRACT_BASE_DIR",
    "VIRTUAL_ENV",
    "PIP_CONFIG_FILE",
    "GEM_HOME",
    "GEM_PATH",
    "PERLLIB",
];

pub(crate) fn is_startup_override(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    STARTUP_OVERRIDE_NAMES.contains(&key.as_str())
        || STARTUP_OVERRIDE_PREFIXES
            .iter()
            .any(|prefix| key.starts_with(prefix))
}

pub(crate) fn is_search_path(key: &str) -> bool {
    same_name(key.as_ref(), "PATH".as_ref())
}

pub(crate) fn split_search_path(value: &str) -> impl Iterator<Item = std::path::PathBuf> + '_ {
    std::env::split_paths(value)
}

/// Drop these variables outright from both ACP and package installer environments, including
/// explicit overrides. Each runtime interprets its own paths, lists or flags; attempting to
/// identify paths in those strings would miss relative paths and runtime-specific syntax.
/// Normal tool lookup and agent-specific settings still use the child environment.
pub(crate) fn strip_startup_overrides(environment: &mut BTreeMap<OsString, OsString>) {
    environment.retain(|key, _| !is_startup_override(&key.to_string_lossy()));
}

pub(crate) fn installer_env() -> BTreeMap<OsString, OsString> {
    let mut environment = for_command();
    strip_relative_path_entries(&mut environment);
    strip_startup_overrides(&mut environment);
    environment
}
