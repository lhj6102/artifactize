//! Refuse an ELF interpreter lookup through shared or user-untrusted locations.

use std::{
    ffi::OsStr,
    fs::File,
    io,
    os::unix::{ffi::OsStrExt, fs::FileExt},
    path::Path,
};

/// Program-header type for the path to the runtime loader, from the ELF ABI.
const PT_INTERP: u32 = 3;
/// The kernel bounds the interpreter name including its NUL to PATH_MAX.
const MAX_LOADER_NAME: u64 = libc::PATH_MAX as u64;
/// Every supported ELF header fits; the 32-bit header is shorter than the 64-bit one.
const ELF_HEADER: usize = 64;
/// The largest native ELF32 or ELF64 program header occupies 56 bytes.
const PROGRAM_HEADER: usize = 56;

pub(in super::super) fn validate(file: &File) -> io::Result<()> {
    let mut header = [0; ELF_HEADER];
    let size = file.read_at(&mut header, 0)?;
    if header[..size].get(..4) != Some(b"\x7fELF") {
        // Do not hand a verified image to ambient binfmt handlers by accident.
        return Err(invalid());
    }
    let (class, endian) = match &header[4..6] {
        [1, 1] => (Class::Elf32, Endian::Little),
        [1, 2] => (Class::Elf32, Endian::Big),
        [2, 1] => (Class::Elf64, Endian::Little),
        [2, 2] => (Class::Elf64, Endian::Big),
        _ => return Err(invalid()),
    };
    // e_phoff, e_phentsize, and e_phnum from the kernel's ELF32/ELF64 header layouts.
    let (table, size, count, expected) = match class {
        Class::Elf32 => (
            u64::from(endian.u32(&header[28..32])),
            endian.u16(&header[42..44]),
            endian.u16(&header[44..46]),
            32,
        ),
        Class::Elf64 => (
            endian.u64(&header[32..40]),
            endian.u16(&header[54..56]),
            endian.u16(&header[56..58]),
            PROGRAM_HEADER as u16,
        ),
    };
    // Linux rejects a zero, oversized, or extended-size table before it opens any loader.
    const MAX_TABLE_BYTES: u64 = 65_536;
    if size != expected || count == 0 || u64::from(size) * u64::from(count) > MAX_TABLE_BYTES {
        return Err(invalid());
    }
    let mut entry = [0; PROGRAM_HEADER];
    for index in 0..count {
        let offset = table
            .checked_add(u64::from(index) * u64::from(size))
            .ok_or_else(invalid)?;
        file.read_exact_at(&mut entry[..usize::from(size)], offset)?;
        if endian.u32(&entry[..4]) != PT_INTERP {
            continue;
        }
        // p_offset and p_filesz are 32-bit fields in ELF32, 64-bit in ELF64.
        let (start, length) = match class {
            Class::Elf32 => (
                u64::from(endian.u32(&entry[4..8])),
                u64::from(endian.u32(&entry[16..20])),
            ),
            Class::Elf64 => (endian.u64(&entry[8..16]), endian.u64(&entry[32..40])),
        };
        if !(2..=MAX_LOADER_NAME).contains(&length) {
            return Err(invalid());
        }
        let mut name = vec![0; length as usize];
        file.read_exact_at(&mut name, start)?;
        let raw = name
            .strip_suffix(&[0])
            .filter(|name| !name.contains(&0))
            .ok_or_else(invalid)?;
        super::trusted(Path::new(OsStr::from_bytes(raw)))?;
    }
    Ok(())
}

enum Class {
    Elf32,
    Elf64,
}

enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(&self, bytes: &[u8]) -> u16 {
        let bytes = bytes.try_into().expect("ELF halfword layout");
        match self {
            Self::Little => u16::from_le_bytes(bytes),
            Self::Big => u16::from_be_bytes(bytes),
        }
    }
    fn u32(&self, bytes: &[u8]) -> u32 {
        let bytes = bytes.try_into().expect("ELF word layout");
        match self {
            Self::Little => u32::from_le_bytes(bytes),
            Self::Big => u32::from_be_bytes(bytes),
        }
    }
    fn u64(&self, bytes: &[u8]) -> u64 {
        let bytes = bytes.try_into().expect("ELF doubleword layout");
        match self {
            Self::Little => u64::from_le_bytes(bytes),
            Self::Big => u64::from_be_bytes(bytes),
        }
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "unsupported verified ELF image")
}
