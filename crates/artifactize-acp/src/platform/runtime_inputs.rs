//! Only trust un-staged bootstrap code when its installation is OS-managed.

use std::{
    collections::BTreeSet,
    fs::File,
    io,
    path::{Path, PathBuf},
};

use artifactize_foundation::platform::executable::Executable;

#[cfg(any(target_os = "linux", windows))]
use std::io::Read;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod macos;

/// Allow large native provider CLIs, but bound untrusted native image metadata reads.
const IMAGE_BYTES: u64 = 512 * 1024 * 1024;

#[cfg(any(target_os = "linux", windows))]
fn read_image(executable: &Path, expected: &str) -> io::Result<Vec<u8>> {
    use sha2::{Digest, Sha256};
    let mut image = Vec::new();
    super::launch_source::open_absolute(executable)?
        .take(IMAGE_BYTES + 1)
        .read_to_end(&mut image)?;
    if image.len() as u64 > IMAGE_BYTES
        || crate::trust::hex_digest(&Sha256::digest(&image)) != expected
    {
        return Err(refused());
    }
    Ok(image)
}

/// A malformed or unusually large runtime layout must not turn admission into a crawl.
const STARTUP_FILES: usize = 50_000;

pub(super) fn refused() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "Cannot verify mutable bootstrap libraries. Use a system-managed installation of this runtime.",
    )
}

/// A named bootstrap input must be immutable, and each ancestor must keep its name bound.
#[derive(Clone, Copy)]
pub(super) enum RuntimePath {
    VolumeAncestor,
    Input,
}

#[cfg(unix)]
fn protected(path: &Path, _kind: RuntimePath) -> io::Result<File> {
    use std::os::unix::fs::MetadataExt;
    let file = super::launch_source::open_absolute(path)?;
    let metadata = file.metadata()?;
    const SYSTEM_OWNER: u32 = 0;
    const NON_OWNER_WRITE: u32 = 0o022;
    if metadata.uid() != SYSTEM_OWNER || metadata.mode() & NON_OWNER_WRITE != 0 {
        return Err(refused());
    }
    Ok(file)
}

#[cfg(windows)]
fn protected(path: &Path, kind: RuntimePath) -> io::Result<File> {
    let file = super::launch_source::open_absolute(path)?;
    super::script_parent::verify_runtime(&file, kind)?;
    Ok(file)
}

fn protected_path(path: &Path) -> io::Result<PathBuf> {
    let path = super::canonicalize(path)?;
    for entry in path.ancestors() {
        // On Windows the volume root may allow people to create their own directories.
        // That is safe only when opening a deeper input: keep the immediate parent
        // protected too, since a runtime can discover new bootstrap files there.
        let kind =
            if entry.parent().is_none() && path.parent().is_some_and(|parent| parent != entry) {
                RuntimePath::VolumeAncestor
            } else {
                RuntimePath::Input
            };
        protected(entry, kind)?;
    }
    Ok(path)
}

/// The installed interpreter imports its encoding package before executing any `-c`
/// program. Refuse a user-modifiable standard library instead of trusting a check run
/// by the very code it is supposed to attest.
pub(crate) fn python(executable: &Path) -> io::Result<()> {
    let executable = protected_path(executable)?;
    let roots = python_roots(&executable)?;
    if roots.is_empty() {
        return Err(refused());
    }
    let mut remaining = STARTUP_FILES;
    let mut seen = BTreeSet::new();
    for root in roots {
        check_tree(&protected_path(&root)?, &mut remaining, &mut seen)?;
    }
    Ok(())
}

fn check_tree(path: &Path, remaining: &mut usize, seen: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    *remaining = remaining.checked_sub(1).ok_or_else(refused)?;
    let file = match protected(path, RuntimePath::Input) {
        Ok(file) => file,
        Err(error) if super::files::is_link_refusal(&error) => {
            let target = protected_path(path)?;
            return check_tree(&target, remaining, seen);
        }
        Err(error) => return Err(error),
    };
    if file.metadata()?.is_dir() && seen.insert(path.to_owned()) {
        for entry in super::read_dir(&file)? {
            let entry = entry?;
            // -I -S leaves third-party site directories to the separately verified stage.
            if !matches!(
                entry.file_name().to_str(),
                Some("site-packages" | "dist-packages")
            ) {
                check_tree(&path.join(entry.file_name()), remaining, seen)?;
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn python_roots(executable: &Path) -> io::Result<Vec<PathBuf>> {
    let prefix = executable
        .parent()
        .and_then(Path::parent)
        .ok_or_else(refused)?;
    let name = executable
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(refused)?;
    let digits = name.strip_prefix("python").ok_or_else(refused)?;
    let (major, minor) = digits.split_once('.').ok_or_else(refused)?;
    if major.is_empty()
        || minor.is_empty()
        || !major
            .bytes()
            .chain(minor.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(refused());
    }
    let mut roots = Vec::new();
    for base in [prefix.join("lib"), prefix.join("lib64")] {
        if !super::entry_exists(&base)? {
            continue;
        }
        protected_path(&base)?;
        for path in [
            base.join(name),
            base.join(format!("python{major}{minor}.zip")),
        ] {
            if super::entry_exists(&path)? {
                roots.push(path);
            }
        }
    }
    Ok(roots)
}

#[cfg(windows)]
fn python_roots(executable: &Path) -> io::Result<Vec<PathBuf>> {
    let prefix = executable.parent().ok_or_else(refused)?;
    let mut roots = Vec::new();
    for entry in std::fs::read_dir(prefix)? {
        let path = entry?.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                let name = name.to_ascii_lowercase();
                name == "lib" || name.starts_with("python") && name.ends_with(".zip")
            })
        {
            roots.push(path);
        }
    }
    Ok(roots)
}

/// Windows searches the executable's directory before falling back to system DLLs.
/// Reject unprotected app-local DLLs; a lease on the executable alone is not sufficient.
#[cfg(windows)]
pub(crate) fn native(executable: &Path, expected: &str) -> io::Result<()> {
    let image = read_image(executable, expected)?;
    let image = goblin::pe::PE::parse(&image).map_err(io::Error::other)?;
    let system =
        PathBuf::from(super::environment::var("SystemRoot").ok_or_else(refused)?).join("System32");
    let system = protected_path(&system)?;
    for library in image.libraries {
        if library.is_empty() || library.contains(['/', '\\', ':']) {
            return Err(refused());
        }
        let label = library.to_ascii_lowercase();
        if label.starts_with("api-ms-win-") || label.starts_with("ext-ms-win-") {
            // Windows resolves these names through its system-managed API-set schema.
            continue;
        }
        protected_path(&system.join(library))?;
    }
    let parent = executable.parent().ok_or_else(refused)?;
    for entry in std::fs::read_dir(parent)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("dll"))
        {
            protected_path(&path)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn native(path: &Path, expected: &str) -> io::Result<()> {
    linux::check(path, expected)
}

/// Darwin reads only bounded Mach-O declarations while streaming the image digest.
/// If this plan launches a child, the proof is taken directly from its one private stage.
#[cfg(target_os = "macos")]
pub(crate) fn snapshot(path: &Path, file: File, stage: bool) -> io::Result<Executable> {
    let observe = |stream: &mut dyn std::io::Read| macos::inspect(stream, macos::check_path);
    let (executable, ()) = if stage {
        Executable::inspect_for_spawn(path, file, IMAGE_BYTES, observe)?
    } else {
        Executable::inspect(path, file, IMAGE_BYTES, observe)?
    };
    Ok(executable)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn snapshot(path: &Path, file: File, _stage: bool) -> io::Result<Executable> {
    let executable = Executable::from_file(path, file)?;
    native(path, &executable.sha256())?;
    Ok(executable)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
pub(crate) fn native(_: &Path, _: &str) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
