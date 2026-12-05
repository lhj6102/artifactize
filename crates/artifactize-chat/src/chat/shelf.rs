//! How sessions stand among each other: a name a person gives one, pinned first in its project,
//! or archived out of the list. Pure decisions; the store keeps them and `Chat` applies them.
use serde::{Deserialize, Serialize};

use super::TITLE_CHARS;

/// Where a session stands among the others (`T-ILLEGAL-STATES`: archiving unpins).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Shelf {
    #[default]
    Listed,
    /// Listed first in its project.
    Pinned,
    /// Out of the list, its agent's session closed, until it is unarchived.
    Archived,
}

impl Shelf {
    pub(crate) fn is_listed(&self) -> bool {
        *self == Self::Listed
    }
}

/// A session search: words its name, project or branch holds, and at most one `is:` term.
///
/// | Term | Lists |
/// |---|---|
/// | none | the sessions that are not archived |
/// | `is:pinned` | the pinned sessions |
/// | `is:archived` | the archived sessions only |
///
/// Any other word, `key:value` included, is text: names often hold a colon (`fix: rounding`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    words: Vec<String>,
    shelf: Option<Shelf>,
}

/// The `is:` values a search takes, by the shelf each lists.
const IS: [(&str, Shelf); 2] = [("pinned", Shelf::Pinned), ("archived", Shelf::Archived)];

impl std::str::FromStr for Query {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let mut query = Self::default();
        for word in text.split_whitespace() {
            let Some(value) = word
                .split_once(':')
                .filter(|(key, _)| key.eq_ignore_ascii_case("is"))
                .map(|(_, value)| value.to_lowercase())
            else {
                query.words.push(word.to_lowercase());
                continue;
            };
            let shelf = IS
                .iter()
                .find(|(name, _)| *name == value)
                .map(|(_, shelf)| *shelf)
                .ok_or_else(|| format!("Unknown `is:{value}`; use is:pinned or is:archived."))?;
            if query
                .shelf
                .replace(shelf)
                .is_some_and(|before| before != shelf)
            {
                return Err("Use one is: term.".into());
            }
        }
        Ok(query)
    }
}

impl Query {
    /// Whether a session on `shelf` whose name, project and branch are `fields` is listed;
    /// `with_archived` lists archived sessions too when the search names no shelf.
    pub(crate) fn admits(&self, shelf: Shelf, fields: &[&str], with_archived: bool) -> bool {
        let shelved = match self.shelf {
            Some(wanted) => wanted == shelf,
            None => with_archived || shelf != Shelf::Archived,
        };
        shelved
            && self.words.iter().all(|word| {
                fields
                    .iter()
                    .any(|field| field.to_lowercase().contains(word))
            })
    }
}

/// Keep the list's order, but put each project's pinned sessions before its others. Projects
/// stay in the order of their first session, as the Pane groups them.
pub(crate) fn pinned_first<T>(items: Vec<T>, key: impl Fn(&T) -> (String, bool)) -> Vec<T> {
    let mut projects: Vec<String> = Vec::new();
    let mut ranked: Vec<(usize, bool, usize, T)> = items
        .into_iter()
        .enumerate()
        .map(|(at, item)| {
            let (project, pinned) = key(&item);
            let rank = projects
                .iter()
                .position(|known| *known == project)
                .unwrap_or_else(|| {
                    projects.push(project);
                    projects.len() - 1
                });
            (rank, !pinned, at, item)
        })
        .collect();
    ranked.sort_by_key(|(rank, unpinned, at, _)| (*rank, *unpinned, *at));
    ranked.into_iter().map(|(_, _, _, item)| item).collect()
}

/// The name a person typed, as a session keeps it: its first line that holds text, trimmed and
/// cut to a title's length; `None` for nothing typed, which gives the session its own title back.
pub(crate) fn name(typed: Option<&str>) -> Option<String> {
    typed?
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(TITLE_CHARS).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(text: &str) -> Query {
        text.parse().expect("a valid search")
    }

    #[test]
    fn a_search_without_is_leaves_archived_sessions_out() {
        let plain = query("rounding");
        assert!(plain.admits(Shelf::Listed, &["Fix Rounding", "shop", "main"], false));
        assert!(plain.admits(Shelf::Pinned, &["fix rounding", "shop", "main"], false));
        assert!(!plain.admits(Shelf::Archived, &["fix rounding", "shop", "main"], false));
        assert!(plain.admits(Shelf::Archived, &["fix rounding", "shop", "main"], true));
        assert!(!plain.admits(Shelf::Listed, &["other", "shop", "main"], false));
    }

    #[test]
    fn is_archived_lists_only_archived_sessions_and_is_pinned_only_pinned_ones() {
        let archived = query("IS:Archived shop");
        assert!(archived.admits(Shelf::Archived, &["a", "shop", "main"], false));
        assert!(!archived.admits(Shelf::Listed, &["a", "shop", "main"], true));
        assert!(!archived.admits(Shelf::Archived, &["a", "other", "main"], false));
        let pinned = query("is:pinned");
        assert!(pinned.admits(Shelf::Pinned, &["a", "shop", "main"], false));
        assert!(!pinned.admits(Shelf::Listed, &["a", "shop", "main"], false));
        assert!(!pinned.admits(Shelf::Archived, &["a", "shop", "main"], true));
    }

    #[test]
    fn other_keys_are_text_and_an_unknown_or_second_is_term_is_refused() {
        assert!(query("fix:").admits(Shelf::Listed, &["fix: rounding", "shop", "main"], false));
        assert_eq!(
            "is:gone".parse::<Query>(),
            Err("Unknown `is:gone`; use is:pinned or is:archived.".into())
        );
        assert_eq!(
            "is:pinned is:archived".parse::<Query>(),
            Err("Use one is: term.".into())
        );
        assert_eq!(query("is:pinned is:pinned"), query("is:pinned"));
    }

    #[test]
    fn pinned_sessions_lead_their_project_which_keeps_its_place() {
        let listed = vec![
            ("b", false, "b-new"),
            ("a", false, "a-new"),
            ("b", true, "b-old-pinned"),
            ("a", true, "a-older-pinned"),
            ("b", false, "b-oldest"),
        ];
        let ordered = pinned_first(listed, |(project, pinned, _)| {
            ((*project).to_owned(), *pinned)
        });
        let names: Vec<_> = ordered.iter().map(|(_, _, name)| *name).collect();
        assert_eq!(
            names,
            [
                "b-old-pinned",
                "b-new",
                "b-oldest",
                "a-older-pinned",
                "a-new"
            ]
        );
    }

    #[test]
    fn a_name_is_its_first_line_of_text_and_nothing_typed_clears_it() {
        assert_eq!(
            name(Some("  \n  Checkout rounding \n more")),
            Some("Checkout rounding".into())
        );
        assert_eq!(name(Some("   ")), None);
        assert_eq!(name(None), None);
        let long = "x".repeat(TITLE_CHARS + 10);
        assert_eq!(
            name(Some(&long)).map(|kept| kept.chars().count()),
            Some(TITLE_CHARS)
        );
    }
}
