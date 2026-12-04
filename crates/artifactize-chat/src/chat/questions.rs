//! Live questionnaire replies. Only the prompt and its final status enter the conversation.

use std::{collections::HashMap, sync::Mutex};

use artifactize_acp::transport::{QuestionAnswer, QuestionField, valid_question_answers};
use artifactize_chat_client as client;
use tokio_util::sync::CancellationToken;

use crate::types::SessionId;

#[derive(Default)]
pub(crate) struct Questions {
    live: Mutex<HashMap<String, Entry>>,
}

struct Entry {
    session: SessionId,
    fields: Vec<QuestionField>,
    blocking: bool,
    stop: CancellationToken,
    response: Option<Response>,
}

pub(crate) enum Response {
    Answer(Vec<QuestionAnswer>),
    Cancel,
}

/// Dropping the question (including unwinding a failed turn) revokes the reply address.
pub(crate) struct Live<'a> {
    registry: &'a Questions,
    pub id: String,
}

impl Questions {
    pub(crate) fn open(
        &self,
        session: &SessionId,
        id: String,
        fields: Vec<QuestionField>,
        blocking: bool,
        stop: CancellationToken,
    ) -> Live<'_> {
        self.live.lock().expect("Chat question registry").insert(
            id.clone(),
            Entry {
                session: session.clone(),
                fields,
                blocking,
                stop,
                response: None,
            },
        );
        Live { registry: self, id }
    }

    pub(super) fn waiting_sessions(&self) -> std::collections::HashSet<SessionId> {
        self.live
            .lock()
            .expect("Chat question registry")
            .values()
            .filter(|entry| entry.blocking && !entry.stop.is_cancelled())
            .map(|entry| entry.session.clone())
            .collect()
    }

    pub(super) fn answer(
        &self,
        session: &SessionId,
        id: &str,
        answers: Option<Vec<client::QuestionAnswer>>,
    ) -> Result<bool, String> {
        let mut live = self.live.lock().expect("Chat question registry");
        let Some(entry) = live.get_mut(id).filter(|entry| {
            entry.session == *session && !entry.stop.is_cancelled() && entry.response.is_none()
        }) else {
            return Ok(false);
        };
        let response = match answers {
            Some(answers) => {
                let answers: Vec<_> = answers
                    .into_iter()
                    .map(|answer| QuestionAnswer {
                        choices: answer.choices,
                        text: answer.text,
                    })
                    .collect();
                if !valid_question_answers(&entry.fields, &answers) {
                    return Err("The answers do not match the questions the agent asked.".into());
                }
                Response::Answer(answers)
            }
            None => Response::Cancel,
        };
        entry.response = Some(response);
        Ok(true)
    }
}

impl Live<'_> {
    pub(crate) fn take_response(&self) -> Option<Response> {
        let mut live = self.registry.live.lock().expect("Chat question registry");
        if live.get(&self.id)?.response.is_some() {
            live.remove(&self.id)?.response
        } else {
            None
        }
    }
}

impl Drop for Live<'_> {
    fn drop(&mut self) {
        self.registry
            .live
            .lock()
            .expect("Chat question registry")
            .remove(&self.id);
    }
}
