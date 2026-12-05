//! ELF loader inputs are read as data before admission. Do not run `ldd` on an input image.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use super::{protected_path, read_image, refused};

/// Keep only a small number of recent image manifests, never native image bytes.
const CACHED_MANIFESTS: usize = 32;

#[derive(Clone)]
struct Manifest {
    interpreter: PathBuf,
    dependencies: Vec<String>,
    search: Vec<PathBuf>,
}

pub(super) fn check(executable: &Path, expected: &str) -> io::Result<()> {
    let Some(manifest) = manifest(executable, expected)? else {
        return Ok(());
    };
    protected_path(&manifest.interpreter)?;
    let search: Vec<_> = manifest
        .search
        .iter()
        .map(|path| protected_path(path))
        .collect::<io::Result<_>>()?;
    let cache = system_cache()?;
    for library in &manifest.dependencies {
        let mut found = false;
        for path in search
            .iter()
            .map(|directory| directory.join(library))
            .chain(cache.get(library).into_iter().flatten().cloned())
        {
            if super::super::entry_exists(&path)? {
                protected_path(&path)?;
                found = true;
            }
        }
        if !found {
            return Err(refused());
        }
    }
    Ok(())
}

fn manifest(executable: &Path, expected: &str) -> io::Result<Option<Manifest>> {
    static IMAGES: OnceLock<Mutex<BTreeMap<String, Option<Manifest>>>> = OnceLock::new();
    let cache = IMAGES.get_or_init(Mutex::default);
    if let Some(found) = cache
        .lock()
        .expect("native loader manifest cache")
        .get(expected)
        .cloned()
    {
        return Ok(found);
    }
    let image = read_image(executable, expected)?;
    let elf = goblin::elf::Elf::parse(&image).map_err(io::Error::other)?;
    let result = if let Some(interpreter) = elf.interpreter {
        let interpreter = PathBuf::from(interpreter);
        if !interpreter.is_absolute()
            || elf.dynamic.as_ref().is_some_and(|dynamic| {
                dynamic.dyns.iter().any(|entry| {
                    use goblin::elf::dynamic::{DT_AUDIT, DT_DEPAUDIT};
                    // An audit/filter/auxiliary object is selected outside ordinary dependencies.
                    const DT_AUXILIARY: u64 = 0x7fff_fffd;
                    const DT_FILTER: u64 = 0x7fff_ffff;
                    matches!(
                        entry.d_tag,
                        DT_AUDIT | DT_DEPAUDIT | DT_AUXILIARY | DT_FILTER
                    )
                })
            })
        {
            return Err(refused());
        }
        let search = elf
            .rpaths
            .iter()
            .chain(&elf.runpaths)
            .flat_map(|list| list.split(':'))
            .map(|entry| {
                let path = PathBuf::from(entry);
                if !path.is_absolute() || entry.contains('$') {
                    return Err(refused());
                }
                Ok(path)
            })
            .collect::<io::Result<_>>()?;
        let dependencies = elf
            .libraries
            .into_iter()
            .map(|name| {
                if name.is_empty()
                    || !matches!(
                        Path::new(name).components().next(),
                        Some(std::path::Component::Normal(_))
                    )
                    || name.contains('/')
                {
                    return Err(refused());
                }
                Ok(name.to_owned())
            })
            .collect::<io::Result<_>>()?;
        Some(Manifest {
            interpreter,
            dependencies,
            search,
        })
    } else if elf.dynamic.is_some() || !elf.libraries.is_empty() {
        return Err(refused());
    } else {
        None
    };
    let mut cache = cache.lock().expect("native loader manifest cache");
    if cache.len() >= CACHED_MANIFESTS {
        cache.clear();
    }
    cache.insert(expected.to_owned(), result.clone());
    Ok(result)
}

fn system_cache() -> io::Result<BTreeMap<String, Vec<PathBuf>>> {
    // The chosen cache and the platform's loader are managed by the OS administrator.
    // No declared agent or its search PATH gets to select the cache-reading program.
    const CACHE: &str = "/etc/ld.so.cache";
    let ldconfig = ["/usr/sbin/ldconfig", "/sbin/ldconfig"]
        .into_iter()
        .map(Path::new)
        .find_map(|path| protected_path(path).ok())
        .ok_or_else(refused)?;
    protected_path(Path::new(CACHE))?;
    let output = std::process::Command::new(ldconfig)
        .arg("-p")
        .env_clear()
        .output()?;
    if !output.status.success() {
        return Err(refused());
    }
    let mut catalog = BTreeMap::<String, Vec<PathBuf>>::new();
    let mut roots = BTreeSet::new();
    for line in String::from_utf8(output.stdout)
        .map_err(io::Error::other)?
        .lines()
        .skip(1)
    {
        let line = line.trim();
        if line.starts_with("Cache generated by: ldconfig") {
            continue;
        }
        let (label, path) = line.split_once(" => ").ok_or_else(refused)?;
        let library = label.split_ascii_whitespace().next().ok_or_else(refused)?;
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Err(refused());
        }
        let parent = path.parent().ok_or_else(refused)?;
        if roots.insert(parent.to_owned()) {
            protected_path(parent)?;
        }
        catalog.entry(library.into()).or_default().push(path);
    }
    let preload = Path::new("/etc/ld.so.preload");
    if super::super::entry_exists(preload)? {
        protected_path(preload)?;
        for line in fs::read_to_string(preload)?.lines() {
            for library in line
                .split('#')
                .next()
                .unwrap_or("")
                .split_ascii_whitespace()
            {
                let path = Path::new(library);
                if !path.is_absolute() {
                    return Err(refused());
                }
                protected_path(path)?;
            }
        }
    }
    Ok(catalog)
}
