//! Parse native wrapper spellings into a portable interpreter and entry path; never run them.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::File,
    io,
    path::{Path, PathBuf},
};

type Environment = BTreeMap<OsString, OsString>;

/// Search from a directory, whose `.git` can be a directory, a gitfile or a broken link.
pub(crate) fn checkout_root(directory: &Path) -> io::Result<Option<PathBuf>> {
    for ancestor in directory.ancestors() {
        if super::entry_exists(&ancestor.join(".git"))? {
            return Ok(Some(ancestor.to_owned()));
        }
    }
    Ok(None)
}

/// Check which checkout owns a file or link declaration without following its final entry.
pub(crate) fn repository_root(path: &Path) -> io::Result<Option<PathBuf>> {
    path.parent()
        .map(checkout_root)
        .transpose()
        .map(Option::flatten)
}

/// Open a canonical source without following a substituted link at any path component.
pub(crate) fn open_absolute(path: &Path) -> io::Result<File> {
    use super::files::{EntryName, open_entry, split_root};
    let (root, names) = split_root(path).ok_or(io::ErrorKind::InvalidInput)?;
    names
        .into_iter()
        .try_fold(super::open_verified_worktree(root)?, |dir, component| {
            let name = EntryName::new(component).ok_or(io::ErrorKind::InvalidInput)?;
            open_entry(&dir, &name)
        })
}

/// Visit link declarations as well as the final target: an outside link can name a
/// repository link which in turn points back outside. A package cannot supply that hop.
pub(crate) fn check_aliases<E: From<io::Error>>(
    path: &Path,
    check: impl FnMut(&Path) -> Result<(), E>,
) -> Result<(), E> {
    check_aliases_with(path, check, alias_at, super::canonicalize).map(|_| ())
}

/// Share native prefix metadata across the entries of one PATH check. Every link that was
/// found still has its target read and visited, under the same hop limit as a single path.
#[derive(Default)]
pub(crate) struct PathAliases {
    prefixes: BTreeMap<OsString, bool>,
    canonical: BTreeMap<OsString, PathBuf>,
}

impl PathAliases {
    /// Check all alias declarations and resolve the search entry. Linux's realpath leaves an
    /// absolute, plain, link-free spelling unchanged; the prefix walk already proved it.
    pub(crate) fn target<E: From<io::Error>>(
        &mut self,
        path: &Path,
        check: impl FnMut(&Path) -> Result<(), E>,
    ) -> Result<PathBuf, E> {
        let linked = self.check_with(path, check, alias_at)?;
        #[cfg(target_os = "linux")]
        if !linked && plain_absolute(path) {
            return Ok(path.to_owned());
        }
        #[cfg(not(target_os = "linux"))]
        let _ = linked;
        canonical_once(&mut self.canonical, path)
            .or_else(|_| super::paths::resolve_target(path))
            .map_err(E::from)
    }

    fn check_with<E: From<io::Error>>(
        &mut self,
        path: &Path,
        check: impl FnMut(&Path) -> Result<(), E>,
        mut read_alias: impl FnMut(&Path) -> io::Result<bool>,
    ) -> Result<bool, E> {
        use std::collections::btree_map::Entry;
        let Self {
            prefixes,
            canonical,
        } = self;
        check_aliases_with(
            path,
            check,
            |prefix| {
                Ok(*match prefixes.entry(prefix.as_os_str().to_owned()) {
                    Entry::Occupied(previous) => previous.into_mut(),
                    Entry::Vacant(entry) => entry.insert(read_alias(prefix)?),
                })
            },
            |path| canonical_once(canonical, path),
        )
    }
}

#[cfg(target_os = "linux")]
fn plain_absolute(path: &Path) -> bool {
    use std::path::Component;
    path.is_absolute()
        && path
            .components()
            .all(|part| matches!(part, Component::RootDir | Component::Normal(_)))
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
}

fn canonical_once(paths: &mut BTreeMap<OsString, PathBuf>, path: &Path) -> io::Result<PathBuf> {
    use std::collections::btree_map::Entry;
    Ok(match paths.entry(path.as_os_str().to_owned()) {
        Entry::Occupied(previous) => previous.get().clone(),
        Entry::Vacant(entry) => entry.insert(super::canonicalize(path)?).clone(),
    })
}

fn check_aliases_with<E: From<io::Error>>(
    path: &Path,
    mut check: impl FnMut(&Path) -> Result<(), E>,
    mut read_alias: impl FnMut(&Path) -> io::Result<bool>,
    mut canonical: impl FnMut(&Path) -> io::Result<PathBuf>,
) -> Result<bool, E> {
    // Refuse unusually indirect paths or a cycle introduced after canonicalization.
    const MAX_ALIAS_HOPS: usize = 128;
    let mut remaining = MAX_ALIAS_HOPS;
    visit_aliases(
        path,
        &mut check,
        &mut read_alias,
        &mut canonical,
        &mut remaining,
    )?;
    Ok(remaining != MAX_ALIAS_HOPS)
}

fn visit_aliases<E: From<io::Error>>(
    path: &Path,
    check: &mut impl FnMut(&Path) -> Result<(), E>,
    read_alias: &mut impl FnMut(&Path) -> io::Result<bool>,
    canonical: &mut impl FnMut(&Path) -> io::Result<PathBuf>,
    hops: &mut usize,
) -> Result<(), E> {
    let prefixes: Vec<_> = path.ancestors().collect();
    for prefix in prefixes.into_iter().rev() {
        let Some((parent, name)) = prefix.parent().zip(prefix.file_name()) else {
            continue;
        };
        if !read_alias(prefix)? {
            continue;
        }
        *hops = hops.checked_sub(1).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Too many ACP launch path aliases",
            )
        })?;
        let parent = canonical(parent)?;
        let link = parent.join(name);
        check(&link)?;
        let target = parent.join(super::files::link_target(&link)?);
        check(&target)?;
        visit_aliases(&target, check, read_alias, canonical, hops)?;
    }
    Ok(())
}

fn alias_at(prefix: &Path) -> io::Result<bool> {
    match prefix.symlink_metadata() {
        Ok(metadata) => Ok(is_alias(&metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn is_alias(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

#[cfg(windows)]
fn is_alias(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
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
