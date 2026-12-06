//! The native Mach-O dependency graph must stay in Apple's managed library roots.
use std::{io, path::Path};

use super::{protected_path, read_image, refused};

pub(super) fn check(executable: &Path, expected: &str) -> io::Result<()> {
    use goblin::mach::{Mach, SingleArch};
    let image = read_image(executable, expected)?;
    let validate = |image: goblin::mach::MachO<'_>| -> io::Result<()> {
        for root in image.rpaths {
            protected_path(Path::new(root))?;
        }
        for name in image.libs.into_iter().skip(1) {
            let path = Path::new(name);
            if !path.is_absolute() {
                return Err(refused());
            }
            if super::super::entry_exists(path)? {
                protected_path(path)?;
            } else if path.starts_with("/System/Library") || path.starts_with("/usr/lib") {
                // On current macOS many system dylibs only exist in the sealed dyld cache.
                let root = if path.starts_with("/System/Library") {
                    "/System/Library"
                } else {
                    "/usr/lib"
                };
                protected_path(Path::new(root))?;
            } else {
                return Err(refused());
            }
        }
        Ok(())
    };
    match Mach::parse(&image).map_err(io::Error::other)? {
        Mach::Binary(binary) => validate(binary),
        Mach::Fat(multi) => {
            for index in 0..multi.narches {
                match multi.get(index).map_err(io::Error::other)? {
                    SingleArch::MachO(file) => validate(file)?,
                    SingleArch::Archive(_) => return Err(refused()),
                }
            }
            Ok(())
        }
    }
}
