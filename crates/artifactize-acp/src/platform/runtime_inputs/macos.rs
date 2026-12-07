//! Read just the Mach-O declarations that select bootstrap libraries, in file order.

use goblin::{
    container::Endian,
    mach::load_command::{CommandVariant, LoadCommand},
};
use std::{
    io::{self, Read},
    path::Path,
};

/// Match the kernel's bounded FAT32 architecture table used by native admission.
const FAT_TABLE_BYTES: u64 = 4096;
/// Bound the declared command table and the scratch space for any one command string.
const LOAD_COMMAND_BYTES: u32 = 1024 * 1024;
/// Mach-O header sizes, excluding the magic; command counts follow CPU type, subtype and file type.
const HEADER32_REST: usize = 24;
const HEADER64_REST: usize = 28;
const COMMAND_HEAD: u32 = 8;
const PATH_FIELD: u32 = 12;
const DYLIB_FIELDS: u32 = 24;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Search,
    Library,
    ImageId,
}

pub(super) fn inspect(
    reader: &mut dyn Read,
    mut check: impl FnMut(&Path, Source) -> io::Result<()>,
) -> io::Result<()> {
    let magic = bytes::<4>(reader)?;
    if magic != [0xca, 0xfe, 0xba, 0xbe] {
        return thin(reader, magic, u64::MAX, &mut check);
    }
    // Read the entire architecture table before any slice. It can name slices out of order.
    const FAT_HEADER: u64 = 8;
    const FAT_ENTRY: u64 = 20;
    let archs = u64::from(u32::from_be_bytes(bytes(reader)?));
    let mut position = FAT_HEADER + archs * FAT_ENTRY;
    if archs == 0 || position > FAT_TABLE_BYTES {
        return Err(invalid());
    }
    let mut slices = Vec::with_capacity(archs as usize);
    for _ in 0..archs {
        let entry = bytes::<{ FAT_ENTRY as usize }>(reader)?;
        let field = |offset| u64::from(u32::from_be_bytes(word(&entry, offset)));
        slices.push((field(8), field(12)));
    }
    slices.sort_unstable();
    for (offset, size) in slices {
        if offset < position || size < 4 {
            return Err(invalid());
        }
        skip(reader, offset - position)?;
        let mut slice = (&mut *reader).take(size);
        let magic = bytes(&mut slice)?;
        thin(&mut slice, magic, size, &mut check)?;
        let remaining = slice.limit();
        skip(&mut slice, remaining)?;
        position = offset + size;
    }
    Ok(())
}

fn thin(
    reader: &mut dyn Read,
    magic: [u8; 4],
    size: u64,
    check: &mut impl FnMut(&Path, Source) -> io::Result<()>,
) -> io::Result<()> {
    let (endian, rest) = match magic {
        [0xce, 0xfa, 0xed, 0xfe] => (Endian::Little, HEADER32_REST),
        [0xfe, 0xed, 0xfa, 0xce] => (Endian::Big, HEADER32_REST),
        [0xcf, 0xfa, 0xed, 0xfe] => (Endian::Little, HEADER64_REST),
        [0xfe, 0xed, 0xfa, 0xcf] => (Endian::Big, HEADER64_REST),
        _ => return Err(invalid()),
    };
    let number = |word| {
        if endian.is_little() {
            u32::from_le_bytes(word)
        } else {
            u32::from_be_bytes(word)
        }
    };
    let mut header = [0; HEADER64_REST];
    reader.read_exact(&mut header[..rest])?;
    let count = number(word(&header, 12));
    let mut remaining = number(word(&header, 16));
    if remaining > LOAD_COMMAND_BYTES
        || count > remaining / COMMAND_HEAD
        || 4 + rest as u64 + u64::from(remaining) > size
    {
        return Err(invalid());
    }
    let mut command = Vec::new();
    for _ in 0..count {
        if remaining < COMMAND_HEAD {
            return Err(invalid());
        }
        let header = bytes::<{ COMMAND_HEAD as usize }>(reader)?;
        let length = number(word(&header, 4));
        if !(COMMAND_HEAD..=remaining).contains(&length) {
            return Err(invalid());
        }
        remaining -= length;
        command.resize(length as usize, 0);
        command[..header.len()].copy_from_slice(&header);
        reader.read_exact(&mut command[header.len()..])?;
        let parsed = LoadCommand::parse(&command, &mut 0, endian).map_err(io::Error::other)?;
        let (start, fields, source) = match parsed.command {
            CommandVariant::Rpath(cmd) => (cmd.path, PATH_FIELD, Source::Search),
            CommandVariant::LoadDylib(cmd)
            | CommandVariant::LoadUpwardDylib(cmd)
            | CommandVariant::ReexportDylib(cmd)
            | CommandVariant::LoadWeakDylib(cmd)
            | CommandVariant::LazyLoadDylib(cmd) => (cmd.dylib.name, DYLIB_FIELDS, Source::Library),
            CommandVariant::IdDylib(cmd) => (cmd.dylib.name, DYLIB_FIELDS, Source::ImageId),
            _ => continue,
        };
        if !(fields..length).contains(&start) {
            return Err(invalid());
        }
        let text = &command[start as usize..];
        let end = text
            .iter()
            .position(|byte| *byte == 0)
            .ok_or_else(invalid)?;
        let name = std::str::from_utf8(&text[..end]).map_err(io::Error::other)?;
        // A dylib's own ID is not something dyld loads from this image.
        if source != Source::ImageId {
            check(Path::new(name), source)?;
        }
    }
    if remaining != 0 {
        return Err(invalid());
    }
    Ok(())
}

fn bytes<const N: usize>(reader: &mut dyn Read) -> io::Result<[u8; N]> {
    let mut data = [0; N];
    reader.read_exact(&mut data)?;
    Ok(data)
}

fn word(bytes: &[u8], offset: usize) -> [u8; 4] {
    bytes[offset..offset + 4].try_into().expect("Mach-O word")
}

fn skip(reader: &mut dyn Read, n: u64) -> io::Result<()> {
    if io::copy(&mut reader.take(n), &mut io::sink())? == n {
        Ok(())
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Mach-O bootstrap declarations",
    )
}

#[cfg(target_os = "macos")]
pub(super) fn check_path(path: &Path, source: Source) -> io::Result<()> {
    use super::{protected_path, refused};
    if source == Source::Search {
        return protected_path(path).map(|_| ());
    }
    if !path.is_absolute() {
        return Err(refused());
    }
    if super::super::entry_exists(path)? {
        protected_path(path)?;
    } else if path.starts_with("/System/Library") || path.starts_with("/usr/lib") {
        // Many system dylibs only exist in the OS's sealed dyld cache.
        let root = if path.starts_with("/System/Library") {
            "/System/Library"
        } else {
            "/usr/lib"
        };
        protected_path(Path::new(root))?;
    } else {
        return Err(refused());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
