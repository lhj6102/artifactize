//! Chat's default plugin (DS-DEFAULT-PLUGIN): the Artifactize MCP server of the bundled
//! `artifactize` command and the Artifactize skills, configured through the client's plugin
//! configuration as any plugin is. Chat knows nothing else about Artifactize.
use artifactize_chat_client::settings::{Plugin, Skill};
use std::path::Path;

/// The plugin's name; the agent sees its tools as `artifactize__verify` and so on.
pub(crate) const NAME: &str = "artifactize";

/// The skills the agent plugin ships, as the app was built with them.
const SKILLS: [(&str, &str); 2] = [
    (
        "hey-arti",
        include_str!("../../../../agent-plugin/skills/hey-arti/SKILL.md"),
    ),
    (
        "focus-then-sweep",
        include_str!("../../../../agent-plugin/skills/focus-then-sweep/SKILL.md"),
    ),
];

/// The plugin that serves `artifactize mcp` from `cli` on the Verify state `state`, the one
/// this app shows, so a Run a Chat session starts appears in Verify.
pub(crate) fn artifactize(cli: &Path, state: &Path) -> Result<Plugin, String> {
    let state = state.to_str().ok_or_else(|| {
        format!(
            "Chat cannot pass the state folder {} to the Artifactize MCP server: it is not Unicode.",
            artifactize_tools::files::path_text(state)
        )
    })?;
    Ok(Plugin {
        name: NAME.into(),
        command: cli.to_owned(),
        args: vec!["--state-dir".into(), state.into(), "mcp".into()],
        env: Default::default(),
        skills: SKILLS
            .iter()
            .map(|(name, instructions)| Skill {
                name: (*name).into(),
                instructions: (*instructions).into(),
            })
            .collect(),
    })
}

/// `configured` with `plugin` in place of any plugin of the same name, or `None` when it is
/// already configured exactly so. Other plugins stay as the person configured them.
pub(crate) fn merged(configured: &[Plugin], plugin: Plugin) -> Option<Vec<Plugin>> {
    let same = |left: &Plugin, right: &Plugin| {
        serde_json::to_value(left).ok() == serde_json::to_value(right).ok()
    };
    if let Some(first) = configured.first()
        && first.name == plugin.name
        && same(first, &plugin)
        && configured[1..]
            .iter()
            .all(|other| other.name != plugin.name)
    {
        return None;
    }
    let plugins = std::iter::once(plugin.clone())
        .chain(
            configured
                .iter()
                .filter(|existing| existing.name != plugin.name)
                .cloned(),
        )
        .collect();
    Some(plugins)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_plugin_replaces_only_its_own_entry_and_only_when_it_changed() {
        let ours = artifactize(Path::new("/opt/artifactize"), Path::new("/state")).unwrap();
        assert_eq!(ours.args, ["--state-dir", "/state", "mcp"]);
        assert!(
            ours.skills
                .iter()
                .all(|skill| !skill.instructions.is_empty())
        );
        let other = Plugin {
            name: "other".into(),
            command: "/opt/other".into(),
            args: Vec::new(),
            env: Default::default(),
            skills: Vec::new(),
        };
        let stale = Plugin {
            args: vec!["mcp".into()],
            ..ours.clone()
        };
        let updated = merged(&[other.clone(), stale], ours.clone()).unwrap();
        assert_eq!(
            updated.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            [NAME, "other"]
        );
        let reversed = [updated[1].clone(), updated[0].clone()];
        assert!(merged(&reversed, ours.clone()).is_some());
        assert!(merged(&updated, ours).is_none());
    }
}
