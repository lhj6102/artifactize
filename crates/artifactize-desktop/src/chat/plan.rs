//! A plan card's estimate of the Artifacts a plan touches (J-CHAT-PLAN): the files and folders
//! the plan's text names, and the Artifact names it writes as code, matched against the
//! checkout's Current as the `@` index last read it. It only estimates: a plan may name what it
//! never changes and change what it never names, and the card says so.
use artifactize_core::{
    config::{ArtifactKind, Target},
    monitor::live::Current,
    types::ArtifactName,
};
use std::path::{Component, Path, PathBuf};

use crate::{App, Failure, browse::PathKey, ids::ArtifactKey};

/// The longest a word of a plan may be and still be read as a path: longer is not a path a
/// person wrote, and leaving it out bounds the work on a long plan.
const LONGEST_PATH: usize = 1024;
/// The most Artifacts a card names; past it the plan touches too much for a list to help.
const MOST_ARTIFACTS: usize = 12;

/// Estimate which Artifacts of `worktree`'s Current the plan `text` touches, best known first;
/// nothing when the Current cannot be read or the plan names nothing of it.
#[tauri::command]
#[specta::specta]
pub async fn chat_plan_artifacts(
    app: tauri::State<'_, App>,
    worktree: PathKey,
    text: String,
) -> Result<Vec<ArtifactKey>, Failure> {
    let given = worktree.to_path();
    let checkout = super::mention::checkout(&given)?;
    let Some(current) = app.mentions.current(&checkout).await? else {
        return Ok(Vec::new());
    };
    let named = named_paths(&text, &[checkout.as_path(), given.as_path()]);
    let quoted = quoted(&text);
    Ok(touched(&holdings(&current), &named, &quoted)
        .into_iter()
        .take(MOST_ARTIFACTS)
        .map(Into::into)
        .collect())
}

/// What one Artifact is made of, as paths from the project's root: a folder, a file or an
/// aspect's selected paths. A Live Artifact holds no path.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Holding {
    name: ArtifactName,
    roots: Vec<PathBuf>,
}

fn holdings(current: &Current) -> Vec<Holding> {
    current
        .artifacts
        .iter()
        .map(|artifact| Holding {
            name: artifact.name.clone(),
            roots: roots(&artifact.path),
        })
        .collect()
}

fn roots(target: &Target) -> Vec<PathBuf> {
    match (target.kind(), target.local()) {
        (ArtifactKind::Live, _) | (_, None) => Vec::new(),
        (ArtifactKind::Aspect, Some(folder)) if !target.select().is_empty() => target
            .select()
            .iter()
            .map(|selected| folder.join(selected.as_str()))
            .collect(),
        (_, Some(path)) => vec![path.to_owned()],
    }
}

/// The paths `text` names that lie in the checkout, from its root: each word that reads as a
/// path (it has a separator or a file's extension), relative or under one of `checkouts`, its
/// line number and surrounding punctuation left off. Separators are read alike on every OS.
fn named_paths(text: &str, checkouts: &[&Path]) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = words(text)
        .filter(|word| word.len() <= LONGEST_PATH && !word.contains("://"))
        .filter(|word| word.contains('/') || has_extension(word))
        .filter_map(|word| {
            let written = PathBuf::from(word.replace('\\', "/"));
            let relative = if written.is_absolute() {
                checkouts
                    .iter()
                    .find_map(|root| written.strip_prefix(root).ok())?
                    .to_owned()
            } else {
                written
            };
            let normal: PathBuf = relative
                .components()
                .filter(|part| *part != Component::CurDir)
                .collect();
            (normal.components().count() > 0
                && normal
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))))
            .then_some(normal)
        })
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

/// The words of `text` as a path may be written in it: split at spaces, quotes, brackets and
/// list punctuation, then without a leading `@` or `./`, a trailing `:line` or sentence mark.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|char: char| {
        char.is_whitespace()
            || matches!(
                char,
                '`' | '"'
                    | '\''
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '<'
                    | '>'
                    | '{'
                    | '}'
                    | ','
                    | ';'
                    | '*'
                    | '|'
            )
    })
    .map(|word| {
        let word = word.trim_start_matches('@');
        let word = word.trim_end_matches(['.', ':', '!', '?']);
        match word.rsplit_once(':') {
            Some((path, line))
                if !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit()) =>
            {
                path.rsplit_once(':')
                    .filter(|(_, column)| {
                        !column.is_empty() && column.bytes().all(|byte| byte.is_ascii_digit())
                    })
                    .map_or(path, |(path, _)| path)
            }
            _ => word,
        }
    })
    .filter(|word| !word.is_empty())
}

/// A file name with an extension: letters or digits after its last dot, and a name before it.
fn has_extension(word: &str) -> bool {
    word.rsplit_once('.').is_some_and(|(name, extension)| {
        !name.is_empty()
            && !extension.is_empty()
            && extension.chars().all(|char| char.is_ascii_alphanumeric())
            && extension.chars().any(|char| char.is_ascii_alphabetic())
    })
}

/// What `text` writes as inline code (`` `name` ``), each once.
fn quoted(text: &str) -> Vec<&str> {
    let mut quoted: Vec<&str> = text
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .collect();
    quoted.sort_unstable();
    quoted.dedup();
    quoted
}

/// The Artifacts the plan touches, in the Current's order: for each named path, the Artifacts
/// inside it, or else the nearest one around it (a folder Artifact holding a file only when no
/// Artifact deeper in that folder holds it too); and each Artifact named as code.
fn touched(holdings: &[Holding], named: &[PathBuf], quoted: &[&str]) -> Vec<ArtifactName> {
    let depth = |root: &Path| root.components().count();
    let at = |path: &Path| -> Vec<&ArtifactName> {
        let holds = |test: &dyn Fn(&Path) -> bool| {
            holdings
                .iter()
                .filter(|holding| holding.roots.iter().any(|root| test(root)))
                .map(|holding| &holding.name)
                .collect::<Vec<_>>()
        };
        let inside = holds(&|root| root.starts_with(path) && root != path);
        if !inside.is_empty() {
            return inside;
        }
        let nearest = holdings
            .iter()
            .flat_map(|holding| &holding.roots)
            .filter(|root| path.starts_with(root))
            .map(|root| depth(root))
            .max();
        holds(&|root| path.starts_with(root) && Some(depth(root)) == nearest)
    };
    let by_path: Vec<&ArtifactName> = named.iter().flat_map(|path| at(path)).collect();
    holdings
        .iter()
        .map(|holding| &holding.name)
        .filter(|name| by_path.contains(name) || quoted.contains(&name.as_str()))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holding(name: &str, roots: &[&str]) -> Holding {
        Holding {
            name: name.parse().unwrap(),
            roots: roots.iter().map(PathBuf::from).collect(),
        }
    }

    fn names(found: Vec<ArtifactName>) -> Vec<String> {
        found.into_iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_plan_names_paths_as_it_writes_them() {
        let checkout = artifactize_tools::files::current_directory()
            .unwrap()
            .join("shop");
        let notes = artifactize_tools::files::path_text(&checkout.join("release").join("notes.md"));
        let elsewhere = artifactize_tools::files::path_text(&checkout.with_file_name("x.rs"));
        let text = format!(
            "1. Edit `src/checkout/total.ts:42` and ./README.md.\n\
             2. Update {notes} (and @docs/guide/), not https://example.com/a.md\n\
             3. Leave {elsewhere}, ../outside.rs and plain words alone."
        );
        assert_eq!(
            named_paths(&text, &[checkout.as_path()]),
            [
                "README.md",
                "docs/guide",
                "release/notes.md",
                "src/checkout/total.ts"
            ]
            .map(PathBuf::from)
        );
        assert_eq!(
            named_paths(r"Fix src\lib.rs:3:9 too", &[checkout.as_path()]),
            [PathBuf::from("src/lib.rs")]
        );
    }

    #[test]
    fn inline_code_is_read_once_each() {
        assert_eq!(
            quoted("Run `ship` then `ship` and ` docs `; `"),
            ["docs", "ship"]
        );
    }

    #[test]
    fn the_nearest_artifact_around_a_path_and_every_one_inside_it_are_touched() {
        let holdings = [
            holding("app", &[""]),
            holding("docs", &["docs"]),
            holding("guide", &["docs/guide.md"]),
            holding("notes", &["release/notes.md"]),
            holding("ship", &["release/ship", "release/checklist.md"]),
            holding("live", &[]),
        ];
        let touched_by = |paths: &[&str], quoted: &[&str]| {
            names(touched(
                &holdings,
                &paths.iter().map(PathBuf::from).collect::<Vec<_>>(),
                quoted,
            ))
        };
        assert_eq!(touched_by(&["docs/guide.md"], &[]), ["guide"]);
        assert_eq!(touched_by(&["docs/other.md"], &[]), ["docs"]);
        assert_eq!(touched_by(&["release"], &[]), ["notes", "ship"]);
        assert_eq!(touched_by(&["release/checklist.md"], &[]), ["ship"]);
        assert_eq!(touched_by(&["src/main.rs"], &[]), ["app"]);
        assert_eq!(touched_by(&[], &["live", "unknown"]), ["live"]);
        assert!(touched_by(&[], &[]).is_empty());
    }
}
