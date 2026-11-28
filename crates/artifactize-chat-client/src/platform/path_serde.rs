//! Serde for paths saved or shown as text: written with `/` separators on every system
//! (`path_text`, with a reversible encoding for names that are not Unicode), read back as the
//! same native paths (`path_from_text`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serializer};

pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&super::path_text(path))
}

pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
    let text = String::deserialize(deserializer)?;
    artifactize_foundation::platform::files::path_from_text(&text).map_err(serde::de::Error::custom)
}

/// The same for an optional path.
pub mod option {
    use std::path::PathBuf;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        path: &Option<PathBuf>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match path {
            Some(path) => serializer.serialize_some(&super::super::path_text(path)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<PathBuf>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|text| {
                artifactize_foundation::platform::files::path_from_text(&text)
                    .map_err(serde::de::Error::custom)
            })
            .transpose()
    }
}

/// Display-only paths in the existing client model remain text, but the wire never leaks
/// the native separator spelling supplied by an external tool.
pub(crate) mod display {
    use serde::{Deserialize, Deserializer, Serializer};

    fn normalize(text: &str) -> std::io::Result<String> {
        let path = super::super::path_from_text(text)?;
        Ok(super::super::path_text(&path))
    }

    pub fn serialize<S: Serializer>(text: &str, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&normalize(text).map_err(serde::ser::Error::custom)?)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
        normalize(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// A path a started program uses as given: its native spelling, not `/` text. JSON carries only
/// Unicode, so a path that is not is refused rather than altered.
pub mod native {
    use std::path::{Path, PathBuf};

    use serde::{Serializer, ser::Error};

    pub fn serialize_path<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(text(path)?)
    }

    pub fn serialize<S: Serializer>(
        path: &Option<PathBuf>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match path {
            Some(path) => serializer.serialize_some(text(path)?),
            None => serializer.serialize_none(),
        }
    }

    fn text<E: Error>(path: &Path) -> Result<&str, E> {
        path.to_str()
            .ok_or_else(|| E::custom("A path given to a tool program must be Unicode text."))
    }
}
