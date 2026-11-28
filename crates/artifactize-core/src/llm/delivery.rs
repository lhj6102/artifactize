//! Map transport events into the saved review format.

use crate::agent::session::{Delivery, DeliveryKind, DeliveryState};
use artifactize_provider::llm::delivery as transport;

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
