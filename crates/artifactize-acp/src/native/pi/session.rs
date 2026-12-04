//! Pi selectable native model and reasoning settings.

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{
    Result,
    rpc::{Command, Rpc},
};

pub(super) const MODEL: &str = "model";
pub(super) const THINKING: &str = "thought_level";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct State {
    pub session_id: String,
    pub session_file: Option<String>,
    model: Option<Model>,
    thinking_level: String,
}

#[derive(Deserialize)]
pub(super) struct Model {
    pub provider: String,
    pub id: String,
    name: Option<String>,
}

impl Model {
    fn value(&self) -> String {
        format!("{}/{}", self.provider, self.id)
    }

    fn display(&self) -> String {
        format!(
            "{}/{}",
            self.provider,
            self.name.as_deref().unwrap_or(&self.id)
        )
    }
}

#[derive(Deserialize)]
struct Models {
    models: Vec<Model>,
}

#[derive(Deserialize)]
struct Levels {
    levels: Vec<String>,
}

pub(super) struct Settings {
    models: Vec<Model>,
    model: String,
    levels: Vec<String>,
    level: String,
}

impl Settings {
    pub async fn read<W: AsyncWrite + Unpin, R: AsyncRead + Unpin>(
        rpc: &mut Rpc<W, R>,
        state: State,
    ) -> Result<Self> {
        let Models { models } = rpc.request(Command::GetAvailableModels, json!({})).await?;
        let models: Vec<_> = models
            .into_iter()
            .filter(|model| !model.provider.is_empty() && !model.id.is_empty())
            .collect();
        if models.is_empty() {
            return Err(crate::native::Error::known(
                "Pi authentication required: no models are available. Sign in with /login in Pi or configure a model in Pi, then try again.",
                "auth_required",
            ));
        }
        let model = state
            .model
            .as_ref()
            .map(Model::value)
            .filter(|value| models.iter().any(|model| model.value() == *value))
            .ok_or_else(|| {
                "Pi has no active available model. Select a model in Pi, then try again.".to_owned()
            })?;
        let Levels { levels } = rpc
            .request(Command::GetAvailableThinkingLevels, json!({}))
            .await?;
        if !levels.contains(&state.thinking_level) {
            return Err(
                "Pi reported a reasoning level that its current model does not offer.".into(),
            );
        }
        Ok(Self {
            models,
            model,
            levels,
            level: state.thinking_level,
        })
    }

    pub fn as_config(&self) -> Vec<Value> {
        let models: Vec<_> = self
            .models
            .iter()
            .map(|model| json!({"value":model.value(), "name":model.display()}))
            .collect();
        let levels: Vec<_> = self
            .levels
            .iter()
            .map(|level| json!({"value":level, "name":format!("Thinking: {level}")}))
            .collect();
        vec![
            json!({"type":"select", "id":MODEL, "category":"model", "name":"Model", "description":"Select the model for this session", "currentValue":self.model, "options":models}),
            json!({"type":"select", "id":THINKING, "category":"thought_level", "name":"Thinking", "description":"Set the reasoning effort for this session", "currentValue":self.level, "options":levels}),
        ]
    }

    pub fn model(&self, requested: &str) -> Option<&Model> {
        self.models
            .iter()
            .find(|model| model.value() == requested)
            .or_else(|| {
                let mut same_name = self.models.iter().filter(|model| model.id == requested);
                let first = same_name.next()?;
                same_name.next().is_none().then_some(first)
            })
    }

    pub fn supports_level(&self, level: &str) -> bool {
        self.levels.iter().any(|candidate| candidate == level)
    }
}
