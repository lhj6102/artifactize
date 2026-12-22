//! What to read before making an Artifact: the tips it declares, as written, with the names and
//! paths its graph's Artifacts have in this project.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{Artifact, ArtifactName, ConfigError, RepoConfig, discovery};
use crate::platform;

/// The file a skill's folder says what it is in.
const SKILL: &str = "SKILL.md";

/// The tips of one Artifact, with their text when it was asked for by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tips {
    pub artifact: ArtifactName,
    pub path: String,
    pub tips: Vec<Tip>,
    /// What the names inside its graph are in this project; empty outside a graph's call.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<Named>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tip {
    pub name: String,
    /// The file to read; the files it names lie beside it.
    #[serde(serialize_with = "platform::path_serde::serialize")]
    pub file: PathBuf,
    /// When to read it, as a skill's `description` says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// An Artifact as a graph names it, and as this project does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Named {
    pub name: String,
    pub artifact: ArtifactName,
    pub path: String,
}

/// The tips of `artifact` with their text, or every Artifact that has tips, without it.
pub fn read(repo: &Path, artifact: Option<&ArtifactName>) -> Result<Vec<Tips>, ConfigError> {
    let config = discovery::read_workspace_declarations(repo)?;
    match artifact {
        Some(name) => {
            let artifact = config
                .artifacts
                .get(name)
                .ok_or_else(|| ConfigError::new(repo, format!("Unknown Artifact {name}.")))?;
            Ok(vec![of(&config, artifact, true)?])
        }
        None => config
            .artifacts
            .values()
            .filter(|artifact| !artifact.tips.is_empty())
            .map(|artifact| of(&config, artifact, false))
            .collect(),
    }
}

fn of(config: &RepoConfig, artifact: &Artifact, whole: bool) -> Result<Tips, ConfigError> {
    let tips = artifact
        .tips
        .iter()
        .map(|(name, path)| tip(config, artifact, name, path, whole))
        .collect::<Result<_, _>>()?;
    // The call itself has the names of the Artifacts it makes, like each of them.
    let call = artifact
        .member
        .as_ref()
        .map_or(artifact.name.as_str(), |member| member.call.as_str());
    let names = config
        .artifacts
        .values()
        .filter(|_| whole)
        .filter_map(|other| {
            let member = other.member.as_ref().filter(|member| member.call == call)?;
            Some(Named {
                name: member.name.clone(),
                artifact: other.name.clone(),
                path: other.written_path(),
            })
        })
        .collect();
    Ok(Tips {
        artifact: artifact.name.clone(),
        path: artifact.written_path(),
        tips,
        names,
    })
}

fn tip(
    config: &RepoConfig,
    artifact: &Artifact,
    name: &str,
    path: &Path,
    whole: bool,
) -> Result<Tip, ConfigError> {
    let file = match platform::path_kind(&config.root.join(path)) {
        Ok(platform::FileKind::Directory) => path.join(SKILL),
        _ => path.to_owned(),
    };
    let shown = platform::path_text(&file);
    let text = crate::scope::open_scoped(&config.root, &shown)
        .map_err(|error| error.to_string())
        .and_then(super::plugins::read_document)
        .map_err(|error| {
            config.error_at(
                &artifact.name,
                &["tips", name],
                format!("Tip {name}: {shown}: {error}"),
            )
        })?;
    Ok(Tip {
        name: name.to_owned(),
        file,
        description: description(&text),
        text: whole.then_some(text),
    })
}

/// The `description` of a skill's front matter, folded onto one line.
fn description(text: &str) -> Option<String> {
    let (front, _) = text.strip_prefix("---")?.split_once("\n---")?;
    let mut lines = front.lines();
    let first = lines
        .find_map(|line| line.strip_prefix("description:"))?
        .trim();
    let words: Vec<_> = Some(first)
        .filter(|first| !matches!(*first, ">" | ">-" | "|" | "|-"))
        .into_iter()
        .chain(
            lines
                .take_while(|line| line.starts_with([' ', '\t']))
                .map(str::trim),
        )
        .collect();
    let joined = words.join(" ");
    let unquoted = ['"', '\'']
        .into_iter()
        .find_map(|quote| joined.strip_prefix(quote)?.strip_suffix(quote))
        .unwrap_or(&joined);
    (!unquoted.is_empty()).then(|| unquoted.to_owned())
}
