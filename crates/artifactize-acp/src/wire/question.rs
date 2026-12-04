//! Private bundled-adapter interaction. ACP v1 clients need no experimental form support.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::redactor::StreamRedactor;

use super::bound_text;

pub(crate) const ASK: &str = "_artifactize/ask";
pub(crate) const WITHDRAW: &str = "_artifactize/withdrawQuestion";

/// Keep forms readable and bounded before surfacing untrusted agent output.
const MAX_FIELDS: usize = 16;
const MAX_OPTIONS: usize = 16;
/// Bound text in one reply so the questionnaire never acts as a file transfer.
const MAX_ANSWER_BYTES: usize = 4096;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionField {
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub multiple: bool,
    pub allows_text: bool,
    pub secret: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct QuestionAnswer {
    pub choices: Vec<usize>,
    pub text: String,
}

impl std::fmt::Debug for QuestionAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QuestionAnswer(…)")
    }
}

pub fn valid_question_fields(fields: &[QuestionField]) -> bool {
    (1..=MAX_FIELDS).contains(&fields.len())
        && fields.iter().all(|field| {
            !field.question.trim().is_empty()
                && field.options.len() <= MAX_OPTIONS
                && (field.allows_text || !field.options.is_empty())
                && field.options.iter().enumerate().all(|(index, option)| {
                    !option.label.trim().is_empty()
                        && field.options[..index]
                            .iter()
                            .all(|previous| previous.label != option.label)
                })
        })
}

pub fn valid_question_answers(fields: &[QuestionField], answers: &[QuestionAnswer]) -> bool {
    fields.len() == answers.len()
        && fields.iter().zip(answers).all(|(field, answer)| {
            let text = answer.text.trim();
            answer.text.len() <= MAX_ANSWER_BYTES
                && (text.is_empty() || field.allows_text)
                && (field.multiple || answer.choices.len() <= 1)
                && (!text.is_empty() || !answer.choices.is_empty())
                && answer.choices.iter().enumerate().all(|(index, choice)| {
                    *choice < field.options.len() && !answer.choices[..index].contains(choice)
                })
        })
}

/// Bound and redact display strings, never the indices that go back to the bridge.
pub(super) fn scrub(fields: &mut [QuestionField], redactor: &StreamRedactor) {
    let display = |text: &str, limit| bound_text(&redactor.redact_all(text), limit).0;
    for field in fields {
        field.header = display(&field.header, 256);
        field.question = display(&field.question, 2048);
        for option in &mut field.options {
            option.label = display(&option.label, 256);
            option.description = display(&option.description, 1024);
        }
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct QuestionId {
    pub(super) number: u64,
    pub(super) prompt: u64,
    pub(super) connection: u64,
}

#[derive(Debug)]
pub struct IncomingQuestion {
    pub id: QuestionId,
    pub fields: Vec<QuestionField>,
    pub blocking: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Request {
    pub session_id: String,
    pub fields: Vec<QuestionField>,
    pub blocking: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Withdrawal {
    pub session_id: String,
    pub request_id: u64,
}

pub(super) fn reply(id: u64, answers: Option<&[QuestionAnswer]>) -> Value {
    json!({"jsonrpc":"2.0", "id": id, "result": {"answers": answers}})
}
