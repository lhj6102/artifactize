use super::*;
use goblin::mach::load_command::{
    LC_ID_DYLIB, LC_LAZY_LOAD_DYLIB, LC_LOAD_DYLIB, LC_LOAD_UPWARD_DYLIB, LC_LOAD_WEAK_DYLIB,
    LC_REEXPORT_DYLIB, LC_RPATH,
};

fn load(kind: u32, fields: u32, name: &str) -> Vec<u8> {
    let length = (fields + name.len() as u32 + 1).next_multiple_of(8);
    let mut command = vec![0; length as usize];
    command[..4].copy_from_slice(&kind.to_le_bytes());
    command[4..8].copy_from_slice(&length.to_le_bytes());
    command[8..12].copy_from_slice(&fields.to_le_bytes());
    command[fields as usize..fields as usize + name.len()].copy_from_slice(name.as_bytes());
    command
}

fn image<const N: usize>(commands: [Vec<u8>; N]) -> Vec<u8> {
    let mut header = vec![0; 32];
    header[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
    header[16..20].copy_from_slice(&(N as u32).to_le_bytes());
    let length = commands.iter().map(Vec::len).sum::<usize>() as u32;
    header[20..24].copy_from_slice(&length.to_le_bytes());
    header.extend(commands.into_iter().flatten());
    header
}

#[test]
fn checks_every_dependency_kind_and_search_path_but_not_the_image_id() {
    let mut image = image([
        load(LC_LOAD_DYLIB, DYLIB_FIELDS, "/one"),
        load(LC_LOAD_UPWARD_DYLIB, DYLIB_FIELDS, "/two"),
        load(LC_REEXPORT_DYLIB, DYLIB_FIELDS, "/three"),
        load(LC_LOAD_WEAK_DYLIB, DYLIB_FIELDS, "/four"),
        load(LC_LAZY_LOAD_DYLIB, DYLIB_FIELDS, "/five"),
        load(LC_ID_DYLIB, DYLIB_FIELDS, "image-id"),
        load(LC_RPATH, PATH_FIELD, "/search"),
    ]);
    image.extend(b"opaque executable body");
    let mut paths = Vec::new();
    let mut input = image.as_slice();
    inspect(&mut input, |path, is_search| {
        paths.push((path.to_owned(), is_search == Source::Search));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        paths,
        ["/one", "/two", "/three", "/four", "/five", "/search"]
            .map(|path| (Path::new(path).to_owned(), path == "/search"))
    );
    assert_eq!(input, b"opaque executable body");
}

#[test]
fn checks_all_fat_slices_in_stream_order_with_an_unsorted_table() {
    let first = image([load(LC_LOAD_DYLIB, DYLIB_FIELDS, "/first")]);
    let second = image([load(LC_RPATH, PATH_FIELD, "/second")]);
    let mut file = vec![0_u8; 4096 + second.len()];
    file[..4].copy_from_slice(&[0xca, 0xfe, 0xba, 0xbe]);
    file[4..8].copy_from_slice(&2_u32.to_be_bytes());
    for (index, (offset, image)) in [(4096_usize, &second), (2048, &first)]
        .into_iter()
        .enumerate()
    {
        let at = 8 + index * 20;
        file[at + 8..at + 12].copy_from_slice(&(offset as u32).to_be_bytes());
        file[at + 12..at + 16].copy_from_slice(&(image.len() as u32).to_be_bytes());
        file[offset..offset + image.len()].copy_from_slice(image);
    }
    let mut paths = Vec::new();
    let mut input = file.as_slice();
    inspect(&mut input, |path, _| {
        paths.push(path.to_owned());
        Ok(())
    })
    .unwrap();
    assert_eq!(paths, [Path::new("/first"), Path::new("/second")]);
    assert!(input.is_empty());
    let mut truncated = &file[..file.len() - 1];
    assert!(inspect(&mut truncated, |_, _| Ok(())).is_err());
}

#[test]
fn refuses_unbounded_tables_and_strings_crossing_command_boundaries() {
    let mut oversized = image([]);
    oversized[20..24].copy_from_slice(&(LOAD_COMMAND_BYTES + 1).to_le_bytes());
    let mut unterminated = load(LC_LOAD_DYLIB, DYLIB_FIELDS, "/bad");
    unterminated[DYLIB_FIELDS as usize..].fill(b'x');
    let crossing = image([unterminated, load(LC_RPATH, PATH_FIELD, "/good")]);
    for malformed in [&oversized, &crossing] {
        assert_eq!(
            inspect(&mut malformed.as_slice(), |_, _| panic!(
                "unvalidated command"
            ))
            .unwrap_err()
            .kind(),
            io::ErrorKind::InvalidData
        );
    }
}
