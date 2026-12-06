//! An index is cheap enough to pass with each prompt. Skill bodies cross the model/agent
//! boundary only in response to a tool call to the daemon's configured skill catalog.
use artifactize_chat_client::settings::Plugin;
use artifactize_provider::secret::Inventory;
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) const SERVER: &str = "chat-skills";
pub(crate) const TOOL: &str = "load_skill";

#[derive(Clone, Default)]
pub(crate) struct Skills(BTreeMap<String, BTreeMap<String, Skill>>);
#[derive(Clone)]
struct Skill {
    description: String,
    body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    plugin: String,
    skill: String,
}

impl Skills {
    pub(crate) fn new(plugins: &[Plugin]) -> Self {
        Self(
            plugins
                .iter()
                .filter(|plugin| !plugin.skills.is_empty())
                .map(|plugin| {
                    let skills = plugin
                        .skills
                        .iter()
                        .map(|skill| {
                            let (description, body) = document(&skill.instructions);
                            (
                                skill.name.clone(),
                                Skill {
                                    description: description.unwrap_or_else(|| skill.name.clone()),
                                    body: body.to_owned(),
                                },
                            )
                        })
                        .collect();
                    (plugin.name.clone(), skills)
                })
                .collect(),
        )
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn index(&self, inventory: &Inventory) -> String {
        if self.is_empty() {
            return String::new();
        }
        let entries = self
            .0
            .iter()
            .flat_map(|(plugin, skills)| {
                skills.iter().map(move |(name, skill)| {
                    format!(
                        "\n- plugin {plugin:?}, skill {name:?}: {}",
                        skill.description
                    )
                })
            })
            .collect::<String>();
        inventory.scrub(&format!("\n\nAvailable Chat skills (use {TOOL} with the plugin and skill names to read the instructions):{entries}"))
    }

    pub(crate) fn definition(&self) -> Option<Tool> {
        if self.is_empty() {
            return None;
        }
        let schema = json!({ "type":"object", "properties":{
            "plugin":{"type":"string"},"skill":{"type":"string"}
        },"required":["plugin","skill"],"additionalProperties":false });
        Some(Tool::new(
            TOOL,
            "Load instructions for a configured Chat skill by its plugin and skill names.",
            Arc::new(schema.as_object().expect("skill argument schema").clone()),
        ))
    }

    pub(crate) fn load(&self, args: Value, inventory: &Inventory) -> Result<String, String> {
        let key: Selection =
            serde_json::from_value(args).map_err(|_| "Expected plugin and skill names.")?;
        let skill = self
            .0
            .get(&key.plugin)
            .and_then(|skills| skills.get(&key.skill))
            .ok_or("No configured Chat skill with those names.")?;
        Ok(inventory.scrub(&skill.body))
    }

    pub(super) fn call(&self, args: Option<JsonObject>, inventory: &Inventory) -> CallToolResult {
        match self.load(Value::Object(args.unwrap_or_default()), inventory) {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error)]),
        }
    }
}

fn document(text: &str) -> (Option<String>, &str) {
    let Some((first, rest)) = text.split_once('\n') else {
        return (None, text);
    };
    if first.trim_end() != "---" {
        return (None, text);
    }
    let mut lines = rest.split_inclusive('\n');
    let mut description = None;
    let mut consumed = 0;
    while let Some(line) = lines.next() {
        consumed += line.len();
        if line.trim_end() == "---" {
            return (description, &rest[consumed..]);
        }
        if let Some(value) = line.strip_prefix("description:") {
            let value = value.trim();
            if value.starts_with(['>', '|']) {
                let mut folded = Vec::new();
                while let Some(line) = lines
                    .clone()
                    .next()
                    .filter(|line| line.starts_with([' ', '\t']))
                {
                    lines.next();
                    consumed += line.len();
                    folded.push(line.trim());
                }
                description = Some(folded.join(" ")).filter(|text| !text.is_empty());
            } else {
                let value = value.trim_matches(['\'', '"']);
                description = (!value.is_empty()).then(|| value.to_owned());
            }
        }
    }
    (None, text)
}
