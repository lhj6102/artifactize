use std::{fs, path::Path};

use sha2::{Digest, Sha256};

const DT_NULL: u64 = 0;
const DT_NEEDED: u64 = 1;
const DT_STRTAB: u64 = 5;
const DT_STRSZ: u64 = 10;
const DT_AUDIT: u64 = 0x6fff_fefc;
const DT_FLAGS_1: u64 = 0x6fff_fffb;
const DF_1_PIE: u64 = 0x0800_0000;

/// A loader-less ELF64 image (no PT_INTERP) with one PT_LOAD and a PT_DYNAMIC segment.
fn image_without_loader(entries: &[(u64, u64)]) -> Vec<u8> {
    const HEADER: usize = 64;
    const PROGRAM: usize = 56;
    let strings = b"\0libc.so.6\0";
    let strtab = HEADER + 2 * PROGRAM;
    let dynamic = strtab + strings.len().next_multiple_of(8);
    let dynamic_len = (entries.len() + 1) * 16;
    let len = (dynamic + dynamic_len) as u64;

    let mut image = vec![0; HEADER];
    image[..8].copy_from_slice(b"\x7fELF\x02\x01\x01\0");
    image[16..18].copy_from_slice(&3_u16.to_le_bytes()); // ET_DYN
    image[18..20].copy_from_slice(&62_u16.to_le_bytes());
    image[20..24].copy_from_slice(&1_u32.to_le_bytes());
    image[32..40].copy_from_slice(&(HEADER as u64).to_le_bytes());
    image[52..54].copy_from_slice(&(HEADER as u16).to_le_bytes());
    image[54..56].copy_from_slice(&(PROGRAM as u16).to_le_bytes());
    image[56..58].copy_from_slice(&2_u16.to_le_bytes());
    image[58..60].copy_from_slice(&64_u16.to_le_bytes());
    let mut program = |kind: u32, offset: u64, size: u64| {
        for field in [
            u64::from(kind) | (6 << 32),
            offset,
            offset,
            offset,
            size,
            size,
            8,
        ] {
            image.extend(field.to_le_bytes());
        }
    };
    program(1, 0, len); // PT_LOAD maps the file at its own offsets
    program(2, dynamic as u64, dynamic_len as u64); // PT_DYNAMIC
    image.extend(strings);
    image.resize(dynamic, 0);
    for (tag, value) in entries.iter().chain(&[(DT_NULL, 0)]) {
        image.extend(tag.to_le_bytes());
        image.extend(value.to_le_bytes());
    }
    assert_eq!(image.len() as u64, len);
    image
}

fn admit(directory: &Path, name: &str, image: &[u8]) -> std::io::Result<()> {
    let path = directory.join(name);
    fs::write(&path, image).unwrap();
    let digest = crate::trust::hex_digest(&Sha256::digest(image));
    crate::platform::runtime_inputs::native(&path, &digest)
}

#[test]
fn a_loader_less_image_is_admitted_only_without_loader_inputs() {
    let directory = crate::test_os::tempdir();
    let strtab = (64 + 2 * 56) as u64;
    let table = [(DT_STRTAB, strtab), (DT_STRSZ, 11)];

    // A static-pie keeps a dynamic segment only to relocate itself.
    admit(
        directory.path(),
        "static-pie",
        &image_without_loader(&[(DT_FLAGS_1, DF_1_PIE)]),
    )
    .expect("a static-pie image has no loader inputs");

    for (name, entry) in [("needs-library", DT_NEEDED), ("names-audit", DT_AUDIT)] {
        let image = image_without_loader(&[table[0], table[1], (entry, 1), (DT_FLAGS_1, DF_1_PIE)]);
        let error = admit(directory.path(), name, &image).expect_err(name);
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied, "{name}");
    }
}
