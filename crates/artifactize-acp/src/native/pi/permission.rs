//! Translate Pi extensions' explicit UI decisions; Pi still owns its native tool policy.

use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub(super) struct PermissionRequest {
    id: String,
    title: Option<String>,
    message: Option<String>,
    #[serde(flatten)]
    method: Method,
}

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
enum Method {
    Confirm,
    Select {
        #[serde(default)]
        options: Vec<String>,
    },
    Input,
    Editor,
    Notify,
    #[serde(other)]
    Other,
}

impl PermissionRequest {
    pub fn is_decision(&self) -> bool {
        match &self.method {
            Method::Confirm => true,
            Method::Select { options } => !options.is_empty(),
            _ => false,
        }
    }

    pub fn card(&self) -> Option<(Value, Vec<Value>)> {
        let (method, options) = match &self.method {
            Method::Confirm => (
                "confirm",
                vec![
                    json!({"optionId":"yes", "name":"Yes", "kind":"allow_once"}),
                    json!({"optionId":"no", "name":"No", "kind":"reject_once"}),
                ],
            ),
            Method::Select { options } if !options.is_empty() => (
                "select",
                options
                    .iter()
                    .enumerate()
                    .map(|(i, label)| json!({"optionId":choice_id(i), "name":label, "kind":"allow_once"}))
                    .collect(),
            ),
            _ => return None,
        };
        let title = self
            .title
            .as_deref()
            .map_or_else(|| format!("Pi {method}"), str::to_owned);
        Some((
            json!({
                "toolCallId": format!("pi-ui-{}", self.id),
                "title": title,
                "kind": "other",
                "status": "pending",
                // ACP's display parser exposes `description`; these fields never grant permission.
                "rawInput": {"description": self.message},
            }),
            options,
        ))
    }

    pub fn response(&self, option_id: Option<&str>) -> Option<Value> {
        let mut response = json!({"type":"extension_ui_response", "id":self.id});
        match (&self.method, option_id) {
            (Method::Confirm, Some("yes")) => response["confirmed"] = json!(true),
            (Method::Confirm, Some("no")) => response["confirmed"] = json!(false),
            (Method::Select { options }, Some(selected)) => {
                if let Some((_, choice)) = options
                    .iter()
                    .enumerate()
                    .find(|(i, _)| choice_id(*i) == selected)
                {
                    response["value"] = json!(choice);
                } else {
                    response["cancelled"] = json!(true);
                }
            }
            (
                Method::Confirm
                | Method::Select { .. }
                | Method::Input
                | Method::Editor
                | Method::Other,
                _,
            ) => {
                response["cancelled"] = json!(true);
            }
            // Notifications are one-way; Pi discards unmatched responses to unknown methods.
            (Method::Notify, _) => return None,
        }
        Some(response)
    }

    pub fn cancel(&self) -> Option<Value> {
        self.response(None)
    }

    pub fn notice(&self) -> Option<String> {
        match self.method {
            Method::Notify => self.message.clone(),
            Method::Input => {
                Some("Pi requested text input, which this client cannot provide.".into())
            }
            Method::Editor => {
                Some("Pi requested an editor, which this client cannot provide.".into())
            }
            _ => None,
        }
    }
}

fn choice_id(index: usize) -> String {
    format!("choice-{index}")
}
