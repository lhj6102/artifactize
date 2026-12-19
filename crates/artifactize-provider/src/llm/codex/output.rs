//! Keep rig's Codex contract, restoring only its discarded final-answer format, and add
//! the backend's own context compaction ([`crate::llm::compaction`]).

use rig_core::{
    completion::CompletionRequest,
    error::EncodeError,
    operation::Completion,
    providers::openai,
    wire::{Body, Descriptor, Encoded, Mode, Wire, WireFrame},
};
use serde_json::json;

use crate::llm::compaction::{Compaction, ITEM_TYPE};

#[derive(Clone)]
pub(crate) struct Responses {
    pub wire: openai::responses_api::wire::Responses,
    /// The rendered tokens past which the backend compacts this request's context.
    pub compact_threshold: u64,
    /// The context compacted on an earlier turn, sent in place of what it stands for.
    pub compaction: Option<Compaction>,
}

impl Wire for Responses {
    type Op = Completion;
    type Payload = Encoded;
    type Frame = WireFrame;
    type Decoder<'id> = <openai::responses_api::wire::Responses as Wire>::Decoder<'id>;

    fn describe(&self) -> Descriptor<'_> {
        self.wire.describe()
    }

    fn encode(&self, mut request: CompletionRequest, mode: Mode) -> Result<Encoded, EncodeError> {
        let text = request
            .additional_params
            .as_ref()
            .and_then(|params| params.get("text"))
            .cloned();
        if let Some(compaction) = &self.compaction {
            compaction.apply(&mut request.chat_history);
        }
        let mut encoded = self.wire.encode(request, mode)?;
        let Body::Bytes(bytes) = encoded.request.body_mut() else {
            unreachable!("Responses encodes JSON bytes")
        };
        let mut body: serde_json::Value = serde_json::from_slice(bytes)?;
        if let Some(text) = text {
            // rig 0.43's ResponsesContract::Codex drops text unconditionally. Retain its
            // header, instructions, encrypted-replay and relaxed-SSE behavior, and add
            // just Responses text.format back after its encoder has applied that contract.
            body["text"] = text;
        }
        body["context_management"] =
            json!([{"type": ITEM_TYPE, "compact_threshold": self.compact_threshold}]);
        if let Some(compaction) = &self.compaction {
            let input = body["input"]
                .as_array_mut()
                .ok_or_else(|| EncodeError::request("Responses input is not an array"))?;
            compaction.place(input).map_err(EncodeError::request)?;
        }
        *bytes = serde_json::to_vec(&body)?;
        Ok(encoded)
    }

    fn decoder<'id>(&self) -> Self::Decoder<'id> {
        self.wire.decoder()
    }
}
