//! Parse native wrapper spellings into a portable interpreter and entry path; never run them.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

type Environment = BTreeMap<OsString, OsString>;

/// An input that declares an interpreter or its launch flags may not be supplied by a checkout.
pub(crate) fn outside_repository(path: &Path) -> std::io::Result<bool> {
    for ancestor in path.ancestors().skip(1) {
        if super::entry_exists(&ancestor.join(".git"))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Interpret only plans we run ourselves. No `sh`, `cmd`, `env`, npm, or expansion language
/// ever sees the shim, so extra statements cannot redirect the admitted interpreter/script.
pub(crate) fn shim(
    text: &str,
    path: &Path,
    env: &Environment,
    supported: impl Fn(&Path) -> bool,
) -> Option<(String, PathBuf)> {
    if super::image::batch(path) {
        return batch_shim(text, path, env);
    }
    let first = text.lines().next()?.strip_prefix("#!")?.trim();
    let mut words = first.split_whitespace();
    let mut interpreter = words.next()?;
    let name = super::image::program_name(Path::new(interpreter))?;
    if name == "env" {
        interpreter = words.next()?;
        if interpreter == "-S" {
            interpreter = words.next()?;
        }
    }
    if supported(Path::new(interpreter))
        && words.next().is_none()
        && (name == "env" || Path::new(interpreter).is_absolute())
    {
        return Some((interpreter.to_owned(), path.to_path_buf()));
    }
    if !matches!(name.as_str(), "sh" | "bash" | "dash") {
        return None;
    }
    // A deterministic `exec "$ENV_NODE" "$ENV_SCRIPT" "$@"` shim, with no shell interpretation.
    if let Some((program, entry)) = text
        .lines()
        .nth(1)
        .and_then(|line| line.trim().strip_prefix("exec \"$"))
        .and_then(|line| line.strip_suffix("\" \"$@\""))
        .and_then(|line| line.split_once("\" \"$"))
    {
        return environment_shim(program, entry, env);
    }
    // POSIX package-manager shims advertise the `node` fallback and an entry path relative
    // to `$basedir`; resolve that one declared path without evaluating any other shell text.
    let entry = text.lines().map(str::trim).find_map(|line| {
        let script = line.strip_prefix("exec node")?.trim_start();
        script
            .strip_prefix("\"$basedir/")?
            .strip_suffix("\" \"$@\"")
    })?;
    if entry.contains(['"', '$', '`']) {
        return None;
    }
    let parent = path.parent()?;
    let interpreter = preferred_node(parent);
    Some((interpreter, parent.join(entry)))
}

fn environment_shim(program: &str, entry: &str, env: &Environment) -> Option<(String, PathBuf)> {
    let read = |name: &str| {
        (!name.is_empty()
            && name
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_'))
        .then(|| super::environment::lookup(env, name).and_then(OsStr::to_str))
        .flatten()
    };
    let program = read(program)?;
    let entry = PathBuf::from(read(entry)?);
    (Path::new(program).is_absolute() && entry.is_absolute()).then(|| (program.to_owned(), entry))
}

fn batch_shim(text: &str, path: &Path, env: &Environment) -> Option<(String, PathBuf)> {
    let parent = path.parent()?;
    for line in text.lines().map(str::trim) {
        if let Some((program, entry)) = line
            .strip_prefix("@\"%")
            .and_then(|line| line.strip_suffix("%\" %*"))
            .and_then(|line| line.split_once("%\" \"%"))
            && let Some(plan) = environment_shim(program, entry, env)
        {
            return Some(plan);
        }
        // npm cmd-shim uses `%dp0%` (older versions use `%~dp0`) to anchor the entry.
        let script = line
            .split_once("\"%dp0%\\")
            .or_else(|| line.split_once("\"%~dp0\\"));
        if let Some((prefix, script)) = script
            && (prefix.trim_end().ends_with("\"%_prog%\"")
                || prefix.trim_end().ends_with("\"node\""))
            && let Some(entry) = script.strip_suffix("\" %*")
            && !entry.contains(['"', '%', '!'])
        {
            return Some((preferred_node(parent), parent.join(entry)));
        }
    }
    None
}

fn preferred_node(parent: &Path) -> String {
    let adjacent = parent.join(super::image::node_filename());
    if adjacent.is_file() {
        super::path_text(&adjacent)
    } else {
        "node".into()
    }
}

#[cfg(test)]
mod tests;
