use super::*;

#[test]
fn literal_codec_prefix_round_trips() {
    let path = Path::new("native-path:/plain");
    assert_eq!(path_from_text(&native_path_text(path)).unwrap(), path);
}

// Only Unix paths can contain native bytes that are not UTF-8.
#[cfg(unix)]
#[test]
fn unrepresentable_unix_bytes_round_trip() {
    use std::os::unix::ffi::OsStringExt;
    let path = PathBuf::from(OsString::from_vec(b"dir/non-utf8-\xff".to_vec()));
    assert_eq!(
        path_from_text(&native_path_text(&path))
            .unwrap()
            .as_os_str(),
        path.as_os_str()
    );
}

// Windows has UTF-16 paths, which can contain an unpaired surrogate.
#[cfg(windows)]
#[test]
fn unpaired_windows_units_round_trip() {
    use std::os::windows::ffi::OsStringExt;
    let path = PathBuf::from(OsString::from_wide(&[u16::from(b'a'), 0xd800]));
    assert_eq!(
        path_from_text(&native_path_text(&path))
            .unwrap()
            .as_os_str(),
        path.as_os_str()
    );
}

// Only Windows has a verbatim namespace that preserves trailing dots.
#[cfg(windows)]
#[test]
fn verbatim_spelling_reopens_the_exact_entry() {
    let fixture = tempfile::tempdir().unwrap();
    let root = crate::platform::tests::verbatim_entries(fixture.path());
    let verbatim = root.join("literal.");
    let rendered = native_path_text(&verbatim);
    assert!(rendered.starts_with(VERBATIM));
    assert!(!rendered.contains('\\'));
    assert_eq!(
        std::fs::read(path_from_text(&rendered).unwrap()).unwrap(),
        b"verbatim"
    );
    assert_eq!(std::fs::read(root.join("literal")).unwrap(), b"ordinary");
}

// Only a Windows verbatim path can carry native extended path syntax.
#[cfg(windows)]
#[test]
fn verbatim_trailing_separator_survives_path_text() {
    let path = Path::new(r"\\?\C:\fixture\file.txt\");
    let rendered = native_path_text(path);
    assert!(!rendered.contains('\\'));
    assert_eq!(
        path_from_text(&rendered).unwrap().as_os_str(),
        path.as_os_str()
    );
}

// Only Windows has verbatim drive and UNC prefixes.
#[cfg(windows)]
#[test]
fn verbatim_drive_and_unc_prefixes_round_trip() {
    for (native, shown) in [
        (r"\\?\C:\input\name", "//?/C:/input/name"),
        (r"\\?\UNC\server\share\input", "//?/UNC/server/share/input"),
    ] {
        assert_eq!(native_path_text(Path::new(native)), shown);
        assert_eq!(path_from_text(shown).unwrap().as_os_str(), native);
    }
}
