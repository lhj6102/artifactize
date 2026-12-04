use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};
use tokio::time::Instant;

use super::rpc;
use crate::wire::{QuestionAnswer, QuestionField, QuestionOption};

pub(super) const METHOD: &str = "item/tool/requestUserInput";
const APPROVAL_ID: &str = "mcp_tool_call_approval";
const OTHER: &str = "None of the above";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Input {
    thread_id: String,
    turn_id: String,
    pub item_id: String,
    pub questions: Vec<Question>,
    auto_resolution_ms: Option<u64>,
    pub is_blocking: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Question {
    pub id: String,
    header: String,
    pub question: String,
    #[serde(default)]
    is_secret: bool,
    #[serde(default)]
    is_other: bool,
    pub options: Option<Vec<QuestionOption>>,
}

impl Input {
    pub(super) fn parse(params: Value, thread: &str, turn: &str) -> Option<Self> {
        let input: Self = rpc::payload(params).ok()?;
        if input.thread_id != thread || input.turn_id != turn || input.item_id.is_empty() {
            return None;
        }
        let mut ids = BTreeSet::new();
        input
            .questions
            .iter()
            .all(|question| !question.id.is_empty() && ids.insert(&question.id))
            .then_some(input)
    }

    pub(super) fn is_legacy_approval(&self) -> bool {
        self.questions.len() == 1
            && self.questions[0]
                .id
                .strip_prefix(APPROVAL_ID)
                .and_then(|id| id.strip_prefix('_'))
                == Some(&self.item_id)
    }

    pub(super) fn expires_at(&self) -> Option<Instant> {
        Instant::now().checked_add(Duration::from_millis(self.auto_resolution_ms?))
    }

    pub(super) fn fields(&self) -> Vec<QuestionField> {
        self.questions
            .iter()
            .map(|question| {
                let options = question.options.clone().unwrap_or_default();
                QuestionField {
                    header: question.header.clone(),
                    question: question.question.clone(),
                    allows_text: question.is_other || options.is_empty(),
                    options,
                    multiple: false,
                    secret: question.is_secret,
                }
            })
            .collect()
    }

    pub(super) fn answer(&self, answers: Option<Vec<QuestionAnswer>>) -> Value {
        let answers = answers.into_iter().flatten();
        let answers: serde_json::Map<_, _> = self
            .questions
            .iter()
            .zip(answers)
            .map(|(question, answer)| {
                let mut values = Vec::new();
                if let Some(options) = question
                    .options
                    .as_ref()
                    .filter(|options| !options.is_empty())
                {
                    if let Some(&choice) = answer.choices.first() {
                        values.push(options[choice].label.clone());
                    } else {
                        values.push(OTHER.to_owned());
                    }
                    if !answer.text.trim().is_empty() {
                        values.push(format!("user_note: {}", answer.text.trim()));
                    }
                } else {
                    values.push(answer.text);
                }
                (question.id.clone(), json!({"answers": values}))
            })
            .collect();
        json!({"answers": answers})
    }
}
