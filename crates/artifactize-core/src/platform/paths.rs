//! Native path normalization and portable declaration-path checks.

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs::File,
    io,
    path::{Component, Path, PathBuf},
};

/// Whether the target exists through any links or aliases. A dangling link is absent;
/// other filesystem errors leave the target's existence unknown.
pub(crate) fn target_exists(path: &Path) -> io::Result<bool> {
    path.try_exists()
}

/// Whether the resolved target is a regular file. Missing or unqueryable targets are false.
pub(crate) fn target_is_file(path: &Path) -> bool {
    path.is_file()
}

/// Whether the resolved target is a directory. Missing or unqueryable targets are false.
pub(crate) fn target_is_dir(path: &Path) -> bool {
    path.is_dir()
}

pub(crate) use artifactize_foundation::platform::paths::{
    PathInspection, canonical_target, resolve_target,
};

fn open_directory_no_links(path: &Path) -> io::Result<File> {
    let resolved = super::resolve_system_aliases(path)?;
    let (volume, names) =
        artifactize_tools::files::split_root(&resolved).ok_or(io::ErrorKind::InvalidInput)?;
    let dir = names
        .into_iter()
        .try_fold(super::open_directory(volume)?, |directory, name| {
            open_named(&directory, name)
        })?;
    if !dir.metadata()?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The path is not a directory.",
        ));
    }
    Ok(dir)
}

fn reusable_directory_handle(parent: &File, name: &str) -> io::Result<bool> {
    let name = OsStr::new(name);
    let wanted_case = case_key(name);
    let mut found = false;
    for entry in super::read_dir(parent)? {
        let entry = entry?;
        let actual = entry.file_name();
        if actual == name && entry.file_type()? == super::FileKind::Directory {
            found = true;
        } else if case_key(&actual) == wanted_case {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "The destination must be a real directory with the exact name.",
            ));
        }
    }
    Ok(found)
}

/// Whether a prospective directory can be reused, without following links or resolving
/// another spelling on case-insensitive filesystems. Refuse case variants on all volumes so
/// a project migrated on a case-sensitive volume can also run on a case-insensitive one.
pub(crate) fn reusable_directory(parent: &Path, name: &str) -> io::Result<bool> {
    reusable_directory_handle(&super::open_directory(parent)?, name)
}

fn ensure_directory_handle(parent: &File, name: &str) -> io::Result<File> {
    let os_name = OsStr::new(name);
    artifactize_foundation::platform::files::EntryName::new(os_name)
        .ok_or(io::ErrorKind::InvalidInput)?;
    if reusable_directory_handle(parent, name)? {
        return super::open_workspace_dir(parent, os_name);
    }
    let dir = super::open_workspace_dir(parent, os_name)?;
    if !reusable_directory_handle(parent, name)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "The destination must be a real directory with the exact name.",
        ));
    }
    Ok(dir)
}

/// Make `name` a directory in `parent` unless a real directory of that exact name is there.
pub(crate) fn ensure_directory(parent: &Path, name: &str) -> io::Result<()> {
    let parent = open_directory_no_links(parent)?;
    ensure_directory_handle(&parent, name).map(|_| ())
}

/// Create the missing directories of `path` beneath `root` one at a time, each a real
/// directory of the exact name, holding every checked parent handle across the creation.
pub(crate) fn create_dirs_beneath(root: &Path, path: &Path) -> io::Result<()> {
    let relative = path.strip_prefix(root).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "The directory must be inside the project.",
        )
    })?;
    let mut current = open_directory_no_links(root)?;
    for component in relative.components() {
        let name = match component {
            Component::Normal(name) => name.to_str().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "A directory name must be Unicode.",
                )
            })?,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "The directory must be a plain path inside the project.",
                ));
            }
        };
        current = ensure_directory_handle(&current, name)?;
    }
    Ok(())
}

/// Remove a regular file, refusing links and other special entries. The unlink itself never
/// follows the final component, including if the entry changes after the type probe.
pub(crate) fn remove_regular(path: &Path) -> io::Result<()> {
    match super::path_kind(path)? {
        super::FileKind::File => std::fs::remove_file(path),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        )),
    }
}

/// Open a regular file by name in a pinned directory, refusing links and reparse points.
pub(crate) fn open_regular_entry(directory: &File, name: &OsStr) -> io::Result<File> {
    let file = open_named(directory, name)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ))
    }
}

/// Open a file and its pinned parent within a trusted root. Resolve directory aliases for
/// containment, then walk from the physical filesystem root without following any links.
pub(crate) fn open_regular_beneath(root: &Path, path: &Path) -> io::Result<(File, File)> {
    let root = super::canonicalize(root)?;
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let parent = super::canonicalize(parent)?;
    let ancestor = parent
        .ancestors()
        .find(|ancestor| super::paths_equal(ancestor, &root))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Runtime log is outside saved Run output.",
            )
        })?;
    let relative = parent.strip_prefix(ancestor).expect("matching ancestor");
    let (volume, names) =
        artifactize_tools::files::split_root(&root).ok_or(io::ErrorKind::InvalidInput)?;
    let mut directory = names
        .into_iter()
        .try_fold(super::open_directory(volume)?, |directory, name| {
            open_named(&directory, name)
        })?;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        directory = open_named(&directory, name)?;
    }
    let file = open_regular_entry(&directory, name)?;
    Ok((directory, file))
}

/// Open a single native filename without following it.
pub(crate) fn open_named(directory: &File, name: &OsStr) -> io::Result<File> {
    let name = super::EntryName::new(name).ok_or(io::ErrorKind::InvalidInput)?;
    super::open_entry(directory, &name)
}

/// Why `absolute_without_links` refused a path.
#[derive(Debug)]
pub(crate) enum LinkedPath {
    /// The path climbs with `..`.
    ParentTraversal,
    /// This existing component is a link or another special entry.
    Link(PathBuf),
    Io(io::Error),
}

/// The absolute form of `path`, checked component by component below the system's root
/// (and on Windows the volume prefix): no `..`, and no existing component that is a link,
/// a reparse point or another special entry. Missing components are allowed.
pub(crate) fn absolute_without_links(path: &Path) -> Result<PathBuf, LinkedPath> {
    // Windows can fold away `..` while making an ordinary path absolute. Inspect the
    // caller's components first, as well as the resulting path below.
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(LinkedPath::ParentTraversal);
    }
    let absolute = std::path::absolute(path).map_err(LinkedPath::Io)?;
    let mut current = PathBuf::new();
    for component in absolute.components() {
        if component == Component::ParentDir {
            return Err(LinkedPath::ParentTraversal);
        }
        current.push(component);
        // A Windows prefix alone, such as `\\?\C:`, names the volume device, not a folder.
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        match super::path_kind(&current) {
            Ok(super::FileKind::Symlink | super::FileKind::Other) => {
                return Err(LinkedPath::Link(current));
            }
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(LinkedPath::Io(error));
            }
            _ => {}
        }
    }
    Ok(current)
}

/// Definition names are portable filenames even when authored on a permissive volume.
pub(crate) fn portable_stem(name: &str) -> Result<(), String> {
    let reserved = ["con", "prn", "aux", "nul", "clock$", "conin$", "conout$"]
        .iter()
        .any(|device| name.eq_ignore_ascii_case(device));
    let serial_port = name
        .split_at_checked("com".len())
        .is_some_and(|(prefix, number)| {
            (prefix.eq_ignore_ascii_case("com") || prefix.eq_ignore_ascii_case("lpt"))
                && matches!(
                    number,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
        });
    if reserved || serial_port {
        Err(format!("File stem {name:?} is a reserved device name."))
    } else {
        Ok(())
    }
}

fn case_key(name: &OsStr) -> String {
    // NTFS compares uppercased names; a lowercasing key misses pairs such as σ and ς.
    // Full Unicode casing is conservative on volumes that use narrower mappings.
    name.to_string_lossy().to_uppercase()
}

/// Compare portable relative paths component by component, ignoring case on every volume.
pub(crate) fn portable_path_key(path: &Path) -> Vec<String> {
    path.components()
        .map(|part| case_key(part.as_os_str()))
        .collect()
}

/// Reject a name already held by the destination even on case-sensitive volumes. Only an
/// explicitly permitted exact entry (a rename source or a file being converted) is skipped.
pub(crate) fn conflicting_entry(
    directory: &Path,
    wanted: &OsStr,
    permitted: Option<&OsStr>,
) -> io::Result<bool> {
    let wanted = case_key(wanted);
    let opened = super::open_directory(directory)?;
    for entry in super::read_dir(&opened)? {
        let name = entry?.file_name();
        if permitted != Some(&name) && wanted == case_key(&name) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a name denotes a regular entry spelled exactly as requested, never an alias.
/// Only genuine absence is a negative answer; a failed lookup must reach the caller.
pub(crate) fn exact_regular_file(directory: &Path, name: &OsStr) -> io::Result<bool> {
    let opened = match super::open_directory(directory) {
        Ok(opened) => opened,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    for entry in super::read_dir(&opened)? {
        let entry = entry?;
        if entry.file_name() == name {
            return Ok(entry.file_type()? == super::FileKind::File);
        }
    }
    Ok(false)
}

/// The checkout must be usable even on a volume with Windows filename restrictions.
pub(crate) fn portable_component(name: &OsStr) -> io::Result<()> {
    let invalid = |reason| io::Error::new(io::ErrorKind::InvalidInput, reason);
    let text = name
        .to_str()
        .ok_or_else(|| invalid("Filenames must be UTF-8."))?;
    if text.ends_with([' ', '.'])
        || text.chars().any(|ch| {
            ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
    {
        return Err(invalid("Filename is not portable."));
    }
    let stem = text.split_once('.').map_or(text, |(stem, _)| stem);
    portable_stem(stem.trim_end_matches(' '))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

/// Stage a package with portable filenames. Pin each source directory; do not copy a link
/// or a special entry, including one installed by a concurrent source edit.
pub(crate) fn copy_portable_tree(
    source: &File,
    target: &Path,
    skipped: &[&OsStr],
) -> io::Result<()> {
    std::fs::create_dir(target)?;
    let mut names = BTreeSet::new();
    for entry in super::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if skipped.contains(&name.as_os_str()) {
            continue;
        }
        portable_component(&name)?;
        if !names.insert(case_key(&name)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Package filenames collide ignoring case.",
            ));
        }
        let path = target.join(&name);
        match entry.file_type()? {
            super::FileKind::Directory => {
                copy_portable_tree(&open_named(source, &name)?, &path, &[])?;
            }
            super::FileKind::File => {
                let mut input = open_regular_entry(source, &name)?;
                io::copy(&mut input, &mut File::create_new(path)?)?;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Package folders cannot contain links or special files.",
                ));
            }
        }
    }
    Ok(())
}

/// Restore bytes through a pinned parent directory handle, refusing links and reparse points.
pub(crate) fn restore_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;

    let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "A restored file must have a parent folder and filename.",
        ));
    };
    let parent_handle = open_directory_no_links(parent)?;
    let mut file =
        artifactize_foundation::platform::private::open_workspace_file(&parent_handle, file_name)?;
    file.set_len(0)?;
    file.write_all(bytes)
}

/// Physical directory identity and a usable path for display and subsequent lookups.
pub(crate) fn directory_identity(path: &Path) -> io::Result<(super::FileIdentity, PathBuf)> {
    let canonical = super::canonicalize(path)?;
    let identity = super::file_identity(&super::open_directory(&canonical)?)?;
    Ok((identity, canonical))
}

/// Create and exclusively lock a stable sidecar until its handle is dropped.
pub(crate) fn lock_file(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = super::open_no_follow(
        super::private_options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false),
        path,
    )?;
    file.lock()?;
    Ok(file)
}

/// Acquire an exclusive native lock through the filesystem boundary.
pub(crate) fn lock(file: &std::fs::File) -> io::Result<()> {
    file.lock()
}

/// Try to acquire the lock without waiting for another owner.
pub(crate) fn try_lock(file: &std::fs::File) -> Result<(), std::fs::TryLockError> {
    file.try_lock()
}

/// Unlink a file even while readers or a lease holder still have it open. Windows
/// handles opened by this layer share deletion, just as Unix permits unlinking.
pub(crate) fn remove_open_file(path: &Path) -> io::Result<()> {
    std::fs::remove_file(path)
}

/// Move a staged file over `destination` while the staged file, or the old destination, may
/// still be open. Windows handles opened by this layer share deletion, so the rename works as
/// it does on Unix.
pub(crate) fn rename_open_file(staged: &Path, destination: &Path) -> io::Result<()> {
    std::fs::rename(staged, destination)
}

/// Publish a file snapshot while a reader may still hold the old file open.
/// On Windows std's rename supports that case, unlike tempfile's MoveFileEx persistence.
pub(crate) fn replace_open_file(
    file: tempfile::NamedTempFile,
    destination: &Path,
) -> io::Result<()> {
    let temporary = file.into_temp_path().keep().map_err(|error| error.error)?;
    if let Err(error) = std::fs::rename(&temporary, destination) {
        let _ = std::fs::remove_file(temporary);
        return Err(error);
    }
    Ok(())
}

/// Try creating and removing a directory at the closest existing state ancestor.
pub(crate) fn probe_writable(state: &Path) -> io::Result<()> {
    let parent = state
        .ancestors()
        .find_map(|path| match path.try_exists() {
            Ok(true) => Some(Ok(path)),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        })
        .ok_or_else(|| io::Error::other("No existing state directory ancestor."))??;
    if !std::fs::metadata(parent)?.is_dir() {
        return Err(io::Error::other(
            "State directory or its ancestor is not a directory.",
        ));
    }
    tempfile::Builder::new()
        .prefix(".artifactize-doctor-")
        .tempdir_in(parent)?
        .close()
}

/// Scan entry names without following them. Marker names are case-exact on every volume.
pub(crate) fn has_marked_entry(directory: &Path, names: &[&str], suffix: &str) -> io::Result<bool> {
    let directory = match super::open_directory(directory) {
        Ok(directory) => directory,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    for entry in super::read_dir(&directory)? {
        let name = entry?.file_name();
        if names.iter().any(|marker| name == *marker)
            || name.as_encoded_bytes().ends_with(suffix.as_bytes())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Stable namespace spelling even before the leaf exists. Resolve existing aliases first,
/// then normalize case on volumes which do not distinguish it.
pub(crate) fn ipc_identity(path: &Path) -> io::Result<Vec<u8>> {
    let path = canonical_target(path)?;
    let sensitive = path
        .ancestors()
        .find_map(|ancestor| {
            super::open_directory(ancestor)
                .ok()
                .filter(|file| file.metadata().is_ok_and(|metadata| metadata.is_dir()))
                .and_then(|file| artifactize_tools::files::case_sensitive(&file).ok())
        })
        .unwrap_or(!super::ENV_NAMES_IGNORE_CASE);
    let raw = path.as_os_str();
    Ok(if sensitive {
        raw.as_encoded_bytes().to_vec()
    } else {
        raw.as_encoded_bytes()
            .utf8_chunks()
            .flat_map(|chunk| {
                // Avoid expanding one character into several, which can merge distinct names.
                chunk
                    .valid()
                    .chars()
                    .map(|character| {
                        let mut upper = character.to_uppercase();
                        let first = upper.next().unwrap_or(character);
                        if upper.next().is_some() {
                            character
                        } else {
                            first
                        }
                    })
                    .collect::<String>()
                    .into_bytes()
                    .into_iter()
                    .chain(chunk.invalid().iter().copied())
            })
            .collect()
    })
}

/// Relative path below an ancestor, using volume identity for alias-equivalent ancestor names.
pub(crate) fn relative_beneath(path: &Path, root: &Path) -> Option<PathBuf> {
    let path = resolve_target(path).unwrap_or_else(|_| path.to_owned());
    let root = canonical_target(root).unwrap_or_else(|_| root.to_owned());
    let ancestor = path
        .ancestors()
        .find(|candidate| super::paths_equal(candidate, &root))?;
    path.strip_prefix(ancestor).ok().map(Path::to_owned)
}

#[cfg(test)]
mod tests;
