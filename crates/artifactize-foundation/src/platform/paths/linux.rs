use std::{
    ffi::{OsStr, OsString},
    io,
    path::Path,
};

use icu_casemap::CaseMapper;
use icu_normalizer::DecomposingNormalizer;
use icu_properties::{CodePointSetData, props::DefaultIgnorableCodePoint};

pub(super) fn case_sensitive(path: &Path) -> io::Result<bool> {
    use super::super::files;

    match files::open_directory(path) {
        Ok(directory) => Ok(files::native_case_sensitive(&directory)?.unwrap_or(true)),
        // A searchable directory need not be readable. Don't infer a fold from an
        // unobservable policy, and don't reject an otherwise usable path.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Ok(true),
        Err(error) => Err(error),
    }
}

pub(super) fn fold(name: &OsStr) -> OsString {
    let Some(name) = name.to_str() else {
        // Linux casefold lookup compares invalid UTF-8 as opaque bytes.
        return name.to_owned();
    };
    // ext4 and f2fs casefold lookup uses canonical decomposition, default Unicode
    // case folding and removal of default-ignorable code points.
    let nfd = DecomposingNormalizer::new_nfd();
    let decomposed = nfd.normalize(name);
    let folded = CaseMapper::new().fold_string(&decomposed);
    let ignorable = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    let key = nfd
        .normalize_iter(folded.chars().filter(|&ch| !ignorable.contains(ch)))
        .collect::<String>();
    key.into()
}
