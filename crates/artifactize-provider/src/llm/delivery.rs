//! Transparent public-summary observation and normalized text delivery. The provider bytes,
//! errors, backpressure and retry decisions remain rig's; private reasoning never reaches UI.
#[cfg(test)]
mod tests;
use crate::secret::{Inventory, StreamRedactor};
use bytes::Bytes;
use futures_util::StreamExt;
use rig_core::{
    http_client::{
        HttpClientExt, LazyBody, MultipartForm, Request, Response, Result as HttpResult,
        StreamingResponse, framing::SseFramer,
    },
    message::{AssistantContent, ReasoningContent},
    streaming::{Item, StreamEvent},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

/// Flush display updates at ten frames per second, independently of transport polling.
pub const CADENCE: Duration = Duration::from_millis(100);
/// Observer-only framing cap. Oversized frames degrade observation, never the original stream.
const FRAME_BYTES: usize = 256 * 1024;
/// Bound coalesced deltas until the consuming task drains them.
const PENDING_BYTES: usize = 64 * 1024;
/// Ask for a drain once half the bound is pending, so the consumer catches up before
/// further deltas would be dropped at the full bound.
const READY_BYTES: usize = PENDING_BYTES / 2;
/// Framing slices bound allocations even when the transport yields a very large chunk.
const FRAME_SLICE: usize = 4096;
/// Bound pathological empty summary parts and provider item identities independently.
const SUMMARY_PARTS: usize = 256;
/// The logical block of display text, independent of a caller's transcript format.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Block {
    Attempt,
    Opaque(String),
    Text(usize),
    Summary { item: String, index: usize },
}
impl Block {
    pub fn text(part: usize) -> Self {
        Self::Text(part)
    }
    pub fn summary(item: &str, index: usize) -> Self {
        Self::Summary {
            item: item.to_owned(),
            index,
        }
    }
}
impl std::fmt::Display for Block {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Attempt => f.write_str("attempt"),
            Self::Opaque(block) => f.write_str(block),
            Self::Text(part) => write!(f, "text-{part}"),
            Self::Summary { item, index } => write!(f, "summary-{item}-{index}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DeliveryKind {
    Text,
    Summary,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryState {
    Delta,
    Complete,
    Interrupted,
}
#[derive(Debug, Clone)]
pub struct Delivery {
    pub turn: usize,
    pub attempt: usize,
    pub block: Block,
    pub kind: DeliveryKind,
    pub text: String,
    pub state: DeliveryState,
}

struct Pending {
    text: String,
    state: DeliveryState,
    order: usize,
}
struct Summary {
    item: Option<crate::names::ItemId>,
    index: usize,
    text: String,
}
#[derive(Default)]
struct Buffer {
    inventory: Inventory,
    scrubbers: BTreeMap<(DeliveryKind, Block), StreamRedactor>,
    pending: BTreeMap<(DeliveryKind, Block), Pending>,
    summaries: BTreeMap<Block, Summary>,
    ended_summaries: BTreeSet<usize>,
    live_text: Option<Block>,
    live_summary: Option<Block>,
    dropped: bool,
    ordinal: usize,
}
impl Buffer {
    fn update_inventory(&mut self, current: Inventory) {
        let mut inventory = self.inventory.clone();
        inventory.merge(current);
        if inventory != self.inventory {
            let pattern = inventory.stream();
            for stream in self.scrubbers.values_mut() {
                stream.update(&pattern);
            }
            self.inventory = inventory;
        }
    }
}

#[derive(Clone, Default)]
pub struct Sink(Arc<Mutex<Buffer>>);
tokio::task_local! { static ACTIVE: Sink; }
pub(super) fn register(inventory: Inventory) {
    let _ = ACTIVE.try_with(|sink| sink.0.lock().unwrap().update_inventory(inventory));
}

impl Sink {
    pub(super) fn with_inventory(inventory: Inventory) -> Self {
        Self(Arc::new(Mutex::new(Buffer {
            inventory,
            ..Buffer::default()
        })))
    }

    pub async fn scope<F: std::future::Future>(&self, future: F) -> F::Output {
        ACTIVE.scope(self.clone(), future).await
    }
    fn push(&self, kind: DeliveryKind, block: Block, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut buffer = self.0.lock().unwrap();
        // The first answer block can stream as usual. Other blocks wait for the
        // joined final scrub: emitting the head of a new block independently could
        // disclose the continuation of a credential started in a previous block.
        if kind == DeliveryKind::Text
            && !buffer.inventory.is_empty()
            && buffer.live_text.get_or_insert_with(|| block.clone()) != &block
        {
            return;
        }
        if buffer
            .pending
            .values()
            .map(|entry| entry.text.len())
            .sum::<usize>()
            .saturating_add(text.len())
            > PENDING_BYTES
        {
            buffer.dropped = true;
            return;
        }
        if buffer.pending.len() >= SUMMARY_PARTS
            && !buffer.pending.contains_key(&(kind, block.clone()))
        {
            buffer.dropped = true;
            return;
        }
        let order = buffer.ordinal;
        buffer.ordinal = buffer.ordinal.saturating_add(1);
        let entry = buffer.pending.entry((kind, block)).or_insert(Pending {
            text: String::new(),
            state: DeliveryState::Delta,
            order,
        });
        entry.text.push_str(text);
    }
    fn complete(&self, kind: DeliveryKind, block: Block, text: String) {
        let mut buffer = self.0.lock().unwrap();
        let order = buffer
            .pending
            .get(&(kind, block.clone()))
            .map_or(buffer.ordinal, |entry| entry.order);
        buffer.ordinal = buffer.ordinal.saturating_add(1);
        buffer.pending.insert(
            (kind, block),
            Pending {
                text,
                state: DeliveryState::Complete,
                order,
            },
        );
    }
    pub fn ready(&self) -> bool {
        self.0
            .lock()
            .unwrap()
            .pending
            .values()
            .map(|entry| entry.text.len())
            .sum::<usize>()
            >= READY_BYTES
    }
    /// Part of a block's text, for a backend that streams blocks itself.
    pub fn delta(&self, kind: DeliveryKind, block: Block, text: &str) {
        self.push(kind, block, text);
    }
    /// A block's whole text, once it ended, for a backend that streams blocks itself.
    pub fn finished(&self, kind: DeliveryKind, block: Block, text: String) {
        self.complete(kind, block, text);
    }
    pub fn take(&self, turn: usize, attempt: usize) -> Vec<Delivery> {
        self.take_using(turn, attempt, Inventory::default)
    }

    pub(super) fn take_using(
        &self,
        turn: usize,
        attempt: usize,
        current: impl FnOnce() -> Inventory,
    ) -> Vec<Delivery> {
        if self.0.lock().unwrap().pending.is_empty() {
            return Vec::new();
        }
        let inventory = current();
        let mut buffer = self.0.lock().unwrap();
        buffer.update_inventory(inventory);
        let pending = std::mem::take(&mut buffer.pending);
        let mut ordered = pending.into_iter().collect::<Vec<_>>();
        ordered.sort_by_key(|(_, entry)| entry.order);
        ordered
            .into_iter()
            .filter_map(|((kind, block), entry)| {
                let text = match entry.state {
                    DeliveryState::Delta if !buffer.inventory.is_empty() => {
                        let live = match kind {
                            DeliveryKind::Text => &mut buffer.live_text,
                            DeliveryKind::Summary => &mut buffer.live_summary,
                        };
                        if live.get_or_insert_with(|| block.clone()) != &block {
                            return None;
                        }
                        let key = (kind, block.clone());
                        if !buffer.scrubbers.contains_key(&key) {
                            if buffer.scrubbers.len() >= SUMMARY_PARTS {
                                return None;
                            }
                            let pattern = buffer.inventory.stream();
                            buffer.scrubbers.insert(key.clone(), pattern);
                        }
                        let text = buffer
                            .scrubbers
                            .get_mut(&key)
                            .expect("registered stream")
                            .push(&entry.text);
                        if text.is_empty() {
                            return None;
                        }
                        text
                    }
                    DeliveryState::Complete => {
                        buffer.scrubbers.remove(&(kind, block.clone()));
                        buffer.inventory.scrub(&entry.text)
                    }
                    _ => entry.text,
                };
                let block = match block {
                    Block::Opaque(name) => Block::Opaque(buffer.inventory.scrub(&name)),
                    Block::Summary { item, index } => {
                        Block::summary(&buffer.inventory.scrub(&item), index)
                    }
                    block => block,
                };
                Some(Delivery {
                    turn,
                    attempt,
                    block,
                    kind,
                    text,
                    state: entry.state,
                })
            })
            .collect()
    }
    fn summary(
        &self,
        item: Option<crate::names::ItemId>,
        output: Option<usize>,
        index: usize,
        text: String,
    ) {
        let Some(identity) = item
            .as_ref()
            .map(|id| format!("item-{id}"))
            .or_else(|| output.map(|index| format!("slot-{index}")))
        else {
            return;
        };
        let identity = self.0.lock().unwrap().inventory.scrub(&identity);
        let block = Block::summary(&identity, index);
        {
            let mut buffer = self.0.lock().unwrap();
            let observed = buffer
                .summaries
                .values()
                .map(|entry| entry.text.len())
                .sum::<usize>();
            if buffer.summaries.len() < SUMMARY_PARTS
                && observed.saturating_add(text.len()) <= PENDING_BYTES
            {
                buffer
                    .summaries
                    .entry(block.clone())
                    .or_insert(Summary {
                        item,
                        index,
                        text: String::new(),
                    })
                    .text
                    .push_str(&text);
            } else {
                buffer.dropped = true;
            }
        }
        self.push(DeliveryKind::Summary, block, &text);
    }
    fn final_summary(&self, part: usize, content: &AssistantContent, inventory: &Inventory) {
        let AssistantContent::Reasoning(sealed) = content else {
            return;
        };
        let Some(reasoning) = sealed.open(sealed.issuer()) else {
            return;
        };
        let mut summaries = reasoning
            .content
            .iter()
            .filter_map(|part| match part {
                ReasoningContent::Summary(text) => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        inventory.scrub_joined(&mut summaries.iter_mut().collect::<Vec<_>>());
        for (index, text) in summaries.into_iter().enumerate() {
            // Prefer recorded item identity+summary index. Equality is a safe fallback for
            // providers omitting item identity; never join a summary to "the latest" block.
            let block = {
                let buffer = self.0.lock().unwrap();
                buffer
                    .summaries
                    .iter()
                    .find(|(_, entry)| {
                        entry.index == index
                            && (reasoning.id.as_ref().is_some_and(|id| {
                                entry.item.as_ref().is_some_and(|item| item == id)
                            }) || entry.text == text)
                    })
                    .map(|(block, _)| block.clone())
            };
            self.complete(
                DeliveryKind::Summary,
                block.unwrap_or_else(|| Block::summary(&format!("final-{part}"), index)),
                text,
            );
        }
    }
    pub(super) fn normalized(
        &self,
        item: &Item<StreamEvent>,
        inventory: impl FnOnce() -> Inventory,
    ) {
        match item {
            Item::Event(StreamEvent::Text { part, text }) => {
                self.push(DeliveryKind::Text, Block::text(part.index()), text);
                #[cfg(test)]
                super::tests::delivery::text_buffered(text);
            }
            Item::Event(StreamEvent::End { part, content })
                if matches!(content, AssistantContent::Reasoning(_)) =>
            {
                self.final_summary(part.index(), content, &inventory());
                self.0.lock().unwrap().ended_summaries.insert(part.index());
            }
            // Reasoning deltas conflate raw thought and public summaries in rig 0.43.
            // Only the wire allowlist and typed Summary finalization are displayable.
            _ => {}
        }
    }
    pub(super) fn final_response(&self, choice: &[AssistantContent], inventory: &Inventory) {
        let mut text = choice
            .iter()
            .map(|content| match content {
                AssistantContent::Text(text) => Some(text.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        inventory.scrub_joined(
            &mut text
                .iter_mut()
                .filter_map(Option::as_mut)
                .collect::<Vec<_>>(),
        );
        for (index, (content, text)) in choice.iter().zip(text).enumerate() {
            match (content, text) {
                (AssistantContent::Text(_), Some(text)) => {
                    self.complete(DeliveryKind::Text, Block::text(index), text);
                }
                (AssistantContent::Reasoning(_), _) => {
                    let ended = self.0.lock().unwrap().ended_summaries.contains(&index);
                    if !ended {
                        self.final_summary(index, content, inventory);
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Tap(rig_reqwest::ReqwestClient);
impl Tap {
    pub fn new(client: reqwest::Client) -> Self {
        Self(rig_reqwest::ReqwestClient::from(client))
    }
}
impl HttpClientExt for Tap {
    fn send<T, U>(
        &self,
        request: Request<T>,
    ) -> impl std::future::Future<Output = HttpResult<Response<LazyBody<U>>>> + Send + 'static
    where
        T: Into<Bytes> + Send,
        U: From<Bytes> + Send + 'static,
    {
        self.0.send(request)
    }
    fn send_multipart<U>(
        &self,
        request: Request<MultipartForm>,
    ) -> impl std::future::Future<Output = HttpResult<Response<LazyBody<U>>>> + Send + 'static
    where
        U: From<Bytes> + Send + 'static,
    {
        self.0.send_multipart(request)
    }
    async fn send_streaming<T>(&self, request: Request<T>) -> HttpResult<StreamingResponse>
    where
        T: Into<Bytes> + Send,
    {
        let sink = ACTIVE.try_with(Clone::clone).ok();
        let response = self.0.send_streaming(request).await?;
        let (parts, body) = response.into_parts();
        let mut observer = Observer::default();
        let stream = body.inspect(move |chunk| {
            if let (Some(sink), Ok(bytes)) = (&sink, chunk) {
                observer.push(bytes, sink);
            }
        });
        Ok(Response::from_parts(parts, Box::pin(stream)))
    }
}

#[derive(Default)]
struct Observer {
    framer: SseFramer,
    discarding: bool,
    previous: u8,
}
/// Tagged allowlist avoids even allocating unrelated raw thought/unknown payload fields.
#[derive(Deserialize)]
#[serde(tag = "type")]
enum SummaryFrame {
    #[serde(rename = "response.reasoning_summary_text.delta")]
    Delta {
        output_index: Option<usize>,
        item_id: Option<crate::names::ItemId>,
        summary_index: Option<usize>,
        delta: String,
    },
    #[serde(other)]
    Other,
}
impl Observer {
    fn push(&mut self, bytes: &[u8], sink: &Sink) {
        for chunk in bytes.chunks(FRAME_SLICE) {
            if self.discarding {
                let mut resume = None;
                for (index, &byte) in chunk.iter().enumerate() {
                    if byte == b'\n' && self.previous == b'\n' {
                        self.discarding = false;
                        self.framer = SseFramer::new();
                        resume = Some(index + 1);
                        break;
                    }
                    if byte != b'\r' {
                        self.previous = byte;
                    }
                }
                if let Some(index) = resume {
                    self.push(&chunk[index..], sink);
                }
                continue;
            }
            for frame in self.framer.push(chunk) {
                if let Ok(SummaryFrame::Delta {
                    output_index,
                    item_id,
                    summary_index,
                    delta,
                }) = serde_json::from_str(&frame.data)
                {
                    sink.summary(item_id, output_index, summary_index.unwrap_or(0), delta);
                }
            }
            if self.framer.pending() > FRAME_BYTES {
                self.framer = SseFramer::new();
                self.discarding = true;
                self.previous = chunk.last().copied().unwrap_or_default();
            }
        }
    }
}
