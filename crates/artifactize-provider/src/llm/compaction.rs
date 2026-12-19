//! Provider-native context compaction (#641, experimental).
//!
//! The Codex backend compacts a request's context itself once its rendered tokens cross
//! the request's `context_management` threshold, and streams the result as one opaque,
//! encrypted `compaction` output item before it continues the turn. rig 0.43 models that
//! item only on its Responses wire types: a completion stream surfaces it as an unknown
//! item, and a [`Message`] cannot carry it. artifactize therefore keeps it beside the
//! conversation. The history stays whole, as the transcript records it and as the state
//! to fall back to; each later request sends the item in place of the messages it
//! compacted, keeping their system and plain user messages, as Codex itself retains the
//! user's messages around its compaction item (and the backend keeps them too).

use rig_core::message::{Message, UserContent};
use serde_json::{Map, Value};

/// The Responses item type of a compacted context.
pub(crate) const ITEM_TYPE: &str = "compaction";
/// The usage counter that marks the attempt whose response compacted its context.
pub(crate) const COUNTER: &str = "compactions";
/// The backend's items are a few kilobytes; a larger one is not kept.
const MAX_ITEM_BYTES: usize = 1 << 20;
/// Stands in for the item while rig encodes the remaining history; never sent.
const PLACEHOLDER: &str = "\u{0}artifactize-compaction-placeholder\u{0}";

/// A compacted context: the provider's opaque item and how many leading messages of the
/// conversation it stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct Compaction {
    item: Map<String, Value>,
    replaces: usize,
}

impl Compaction {
    /// A streamed output `item`, when it is a compaction item, standing for the `replaces`
    /// messages the request that produced it sent.
    pub(crate) fn from_item(item: &Value, replaces: usize) -> Option<Self> {
        let object = item.as_object()?;
        if object.get("type")?.as_str()? != ITEM_TYPE {
            return None;
        }
        object.get("encrypted_content")?.as_str()?;
        if serde_json::to_vec(item).ok()?.len() > MAX_ITEM_BYTES {
            return None;
        }
        Some(Self {
            item: object.clone(),
            replaces,
        })
    }

    /// The leading messages of the conversation this item stands for.
    pub fn replaces(&self) -> usize {
        self.replaces
    }

    /// The provider's item id, which its errors name.
    pub(crate) fn id(&self) -> Option<&str> {
        self.item.get("id")?.as_str()
    }

    /// The messages a request sends in place of `history`: the system and plain user
    /// messages of the compacted part, a placeholder for the item, then the rest.
    pub(crate) fn apply(&self, history: &mut Vec<Message>) {
        let tail = history.split_off(self.replaces.min(history.len()));
        history.retain(|message| match message {
            Message::System { .. } => true,
            Message::User { content } => content
                .iter()
                .all(|part| !matches!(part, UserContent::ToolResult(_))),
            Message::Assistant { .. } => false,
        });
        history.push(Message::user(PLACEHOLDER));
        history.extend(tail);
    }

    /// Put the item where [`Self::apply`] left its placeholder in an encoded `input` array.
    pub(crate) fn place(&self, input: &mut [Value]) -> Result<(), &'static str> {
        let mut places = input.iter_mut().filter(|item| {
            item["type"] == "message"
                && item["content"]
                    .as_array()
                    .is_some_and(|parts| parts.len() == 1 && parts[0]["text"] == PLACEHOLDER)
        });
        let (Some(place), None) = (places.next(), places.next()) else {
            return Err("the compacted context's place in the request was not found");
        };
        *place = Value::Object(self.item.clone());
        Ok(())
    }
}
