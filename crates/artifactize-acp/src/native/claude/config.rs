//! Claude's SDK model/mode/effort controls exposed as ACP v1 config options.

use artifactize_provider::claude_stream::{Initialized, Model};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Result;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Manual,
    AcceptEdits,
    Plan,
}

impl Mode {
    const OPTIONS: [Self; 3] = [Self::Manual, Self::AcceptEdits, Self::Plan];

    fn parse(id: &str) -> Option<Self> {
        match id {
            "default" | "manual" => Some(Self::Manual),
            "acceptEdits" => Some(Self::AcceptEdits),
            "plan" => Some(Self::Plan),
            _ => None,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Manual => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
        }
    }

    fn option(self) -> Value {
        let (name, description) = match self {
            Self::Manual => ("Manual", "Ask before making changes"),
            Self::AcceptEdits => ("Accept edits", "Automatically accept file edits"),
            Self::Plan => ("Plan", "Create a plan before making changes"),
        };
        json!({"value": self.id(), "name": name, "description": description})
    }
}

pub(super) enum Setting {
    Mode(Mode),
    Model(String),
    Effort(String),
}

impl Setting {
    pub(super) fn request(&self) -> Value {
        match self {
            Self::Mode(mode) => json!({"subtype": "set_permission_mode", "mode": mode.id()}),
            Self::Model(model) => {
                json!({"subtype": "set_model", "model": (model != "default").then_some(model)})
            }
            Self::Effort(effort) => {
                json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": (effort != "default").then_some(effort)}})
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Config {
    mode: Mode,
    model: Option<String>,
    models: Vec<Model>,
    effort: Option<String>,
}

#[derive(Default, Deserialize)]
struct Settings {
    #[serde(default)]
    effective: Effective,
    #[serde(default)]
    applied: Applied,
}

#[derive(Default, Deserialize)]
struct Effective {
    model: Option<String>,
}

#[derive(Default, Deserialize)]
struct Applied {
    model: Option<String>,
    effort: Option<String>,
}

#[derive(Deserialize)]
struct ModeReply {
    mode: Option<String>,
}

impl Config {
    pub(super) fn new(initialized: Initialized, settings: Option<Value>) -> Self {
        let settings: Settings = settings
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        let mode = initialized
            .current_permission_mode
            .as_deref()
            .and_then(Mode::parse)
            .unwrap_or_default();
        let mut models = initialized.models;
        let model = settings
            .effective
            .model
            .as_deref()
            .and_then(|id| {
                if id.is_empty() || id == "default" {
                    return None;
                }
                if let Some(model) = models
                    .iter()
                    .find(|model| model.value == id || model.resolved_model.as_deref() == Some(id))
                {
                    return Some(model.value.clone());
                }
                models.push(Model {
                    value: id.into(),
                    display_name: None,
                    resolved_model: None,
                    supports_effort: None,
                    supported_effort_levels: None,
                    default_effort: None,
                });
                Some(id.into())
            })
            .or_else(|| {
                models
                    .iter()
                    .find(|model| model.value == "default")
                    .or_else(|| {
                        let actual = settings.applied.model.as_deref()?;
                        models.iter().find(|model| {
                            model.value == actual || model.resolved_model.as_deref() == Some(actual)
                        })
                    })
                    .or_else(|| models.first())
                    .map(|model| model.value.clone())
            });
        Self {
            mode,
            model,
            models,
            effort: settings.applied.effort,
        }
    }

    fn efforts(&self) -> &[String] {
        self.models
            .iter()
            .find(|model| self.model.as_ref() == Some(&model.value))
            .filter(|model| model.supports_effort == Some(true))
            .and_then(|model| model.supported_effort_levels.as_deref())
            .unwrap_or_default()
    }

    pub(super) fn options(&self) -> Vec<Value> {
        let mut options = Vec::new();
        if let Some(model) = &self.model {
            options.push(choice("model", "Model", "model", model, self.models.iter().map(|model| {
                json!({"value": model.value, "name": model.display_name.as_ref().unwrap_or(&model.value)})
            }).collect()));
        }
        options.push(choice(
            "mode",
            "Mode",
            "mode",
            self.mode.id(),
            Mode::OPTIONS.into_iter().map(Mode::option).collect(),
        ));
        let levels = self.efforts();
        if !levels.is_empty() {
            let effective = self
                .effort
                .as_ref()
                .filter(|level| levels.contains(level))
                .map_or("default", String::as_str);
            let values = [json!({"value": "default", "name": "Default"})]
                .into_iter()
                .chain(
                    levels
                        .iter()
                        .filter(|level| level.as_str() != "default")
                        .map(|level| {
                            let mut chars = level.chars();
                            let name = chars.next().map_or_else(String::new, |letter| {
                                format!("{}{}", letter.to_uppercase(), chars.as_str())
                            });
                            json!({"value": level, "name": name})
                        }),
                )
                .collect();
            options.push(choice(
                "effort",
                "Effort",
                "thought_level",
                effective,
                values,
            ));
        }
        options
    }

    pub(super) fn select(&self, id: &str, value: &str) -> Result<Setting> {
        match id {
            "mode" => Mode::parse(value)
                .map(Setting::Mode)
                .ok_or_else(|| "This Claude Code permission mode is not available.".into()),
            "model" if self.models.iter().any(|model| model.value == value) => {
                Ok(Setting::Model(value.into()))
            }
            "effort"
                if !self.efforts().is_empty()
                    && (value == "default"
                        || self.efforts().iter().any(|level| level == value)) =>
            {
                Ok(Setting::Effort(value.into()))
            }
            _ => Err("This Claude Code session option is not available.".into()),
        }
    }

    pub(super) fn apply(&mut self, setting: Setting, reply: &Value) -> Result<()> {
        match setting {
            Setting::Mode(requested) => {
                let reported = serde_json::from_value::<ModeReply>(reply.clone())
                    .ok()
                    .and_then(|reply| reply.mode);
                self.mode = match reported {
                    Some(mode) => Mode::parse(&mode)
                        .ok_or("Claude Code returned an unavailable permission mode.")?,
                    None => requested,
                };
            }
            Setting::Model(model) => {
                self.model = Some(model);
                // An effort no longer offered by this model is not an ACP selection.
                if self
                    .effort
                    .as_ref()
                    .is_some_and(|effort| !self.efforts().contains(effort))
                {
                    self.effort = None;
                }
            }
            Setting::Effort(effort) => self.effort = Some(effort),
        }
        Ok(())
    }

    pub(super) fn observe_mode(&mut self, id: &str) -> bool {
        let Some(mode) = Mode::parse(id) else {
            return false;
        };
        let old = std::mem::replace(&mut self.mode, mode);
        old != mode
    }
}

fn choice(id: &str, name: &str, category: &str, current: &str, options: Vec<Value>) -> Value {
    json!({"id": id, "name": name, "category": category, "type": "select", "currentValue": current, "options": options})
}
