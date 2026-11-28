//! Map transport events into the saved review format.

use crate::{
    agent::session::{Delivery, DeliveryKind, DeliveryState},
    types::DeliveryBlock,
};
use artifactize_provider::llm::delivery as transport;

pub(crate) use transport::CADENCE;

impl From<transport::Delivery> for Delivery {
    fn from(event: transport::Delivery) -> Self {
        let kind = match event.kind {
            transport::DeliveryKind::Text => DeliveryKind::Text,
            transport::DeliveryKind::Summary => DeliveryKind::Summary,
        };
        let state = match event.state {
            transport::DeliveryState::Delta => DeliveryState::Delta,
            transport::DeliveryState::Complete => DeliveryState::Complete,
            transport::DeliveryState::Interrupted => DeliveryState::Interrupted,
        };
        let text = if state == DeliveryState::Interrupted {
            match event.text.as_str() {
                "Provider request was cancelled." => {
                    crate::agent::error::Failure::cancelled().message
                }
                "Provider request timed out." => crate::agent::error::Failure::timeout().message,
                _ => event.text,
            }
        } else {
            event.text
        };
        Self {
            turn: event.turn,
            attempt: event.attempt,
            block: event
                .block
                .to_string()
                .parse()
                .expect("transport block has a stable identity"),
            kind,
            text,
            state,
        }
    }
}

#[derive(Default)]
pub(crate) struct Sink(transport::Sink);

impl Sink {
    pub(crate) fn delta(&self, kind: DeliveryKind, block: DeliveryBlock, text: &str) {
        self.0.delta(
            kind.into(),
            transport::Block::Opaque(block.to_string()),
            text,
        );
    }
    pub(crate) fn finished(&self, kind: DeliveryKind, block: DeliveryBlock, text: String) {
        self.0.finished(
            kind.into(),
            transport::Block::Opaque(block.to_string()),
            text,
        );
    }
    pub(crate) fn take(&self, turn: usize, attempt: usize) -> Vec<Delivery> {
        self.0
            .take(turn, attempt)
            .into_iter()
            .map(Delivery::from)
            .collect()
    }
}

impl From<DeliveryKind> for transport::DeliveryKind {
    fn from(kind: DeliveryKind) -> Self {
        match kind {
            DeliveryKind::Text => Self::Text,
            DeliveryKind::Summary => Self::Summary,
        }
    }
}
