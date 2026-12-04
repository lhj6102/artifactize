use std::collections::HashMap;

use artifactize_provider::claude_stream::ClaudeToolUseId;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::wire::{QuestionAnswer, QuestionField, QuestionOption, TURN_DISPLAY_EVENTS};

pub(super) const TOOL: &str = "AskUserQuestion";

/// Only a native tool-use block can identify a questionnaire. A later control callback
/// cannot give its own tool ID that meaning, and an ID can be used for at most one answer.
#[derive(Default)]
pub(super) struct Calls(HashMap<ClaudeToolUseId, bool>);

impl Calls {
    pub(super) fn observe(&mut self, id: &ClaudeToolUseId, name: &str) {
        let question = name == TOOL;
        if let Some(candidate) = self.0.get_mut(id) {
            *candidate &= question;
        } else if self.0.len() < TURN_DISPLAY_EVENTS {
            self.0.insert(id.clone(), question);
        }
    }

    pub(super) fn take(&mut self, id: &ClaudeToolUseId) -> bool {
        self.0.get_mut(id).is_some_and(std::mem::take)
    }
}

#[derive(Deserialize)]
struct Form {
    questions: Vec<Question>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Question {
    header: String,
    question: String,
    options: Vec<QuestionOption>,
    #[serde(default)]
    multi_select: bool,
}

pub(super) fn fields(input: &Value) -> Option<Vec<QuestionField>> {
    let form: Form = serde_json::from_value(input.clone()).ok()?;
    let mut seen = std::collections::BTreeSet::new();
    form.questions
        .into_iter()
        .map(|question| {
            if question.options.is_empty() || !seen.insert(question.question.clone()) {
                return None;
            }
            Some(QuestionField {
                header: question.header,
                question: question.question,
                options: question.options,
                multiple: question.multi_select,
                allows_text: true,
                secret: false,
            })
        })
        .collect()
}

pub(super) fn answered(
    mut input: Value,
    fields: Vec<QuestionField>,
    answers: Vec<QuestionAnswer>,
) -> Value {
    let mut selections = Map::new();
    let mut annotations = Map::new();
    for (field, answer) in fields.into_iter().zip(answers) {
        let mut labels = answer
            .choices
            .into_iter()
            .map(|index| field.options[index].label.clone())
            .collect::<Vec<_>>();
        let text = answer.text.trim();
        if !text.is_empty() {
            if field.multiple || labels.is_empty() {
                labels.push(text.to_owned());
            } else {
                annotations.insert(field.question.clone(), json!({"notes": text}));
            }
        }
        if field.multiple {
            for label in &mut labels {
                if label.contains([',', '"']) {
                    *label = json!(*label).to_string();
                }
            }
        }
        selections.insert(field.question, json!(labels.join(", ")));
    }
    input["answers"] = Value::Object(selections);
    input
        .as_object_mut()
        .expect("validated questionnaire input")
        .remove("annotations");
    if !annotations.is_empty() {
        input["annotations"] = Value::Object(annotations);
    }
    input
}
