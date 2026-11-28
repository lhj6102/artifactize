//! Transparent public-summary observation and normalized text delivery. The provider bytes,
//! errors, backpressure and retry decisions remain rig's; private reasoning never reaches UI.
#[cfg(test)]
mod tests;
use crate::secret::{ESCAPE_MARKERS, Inventory, StreamRedactor};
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
    collections::BTreeMap,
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
}
struct Summary {
    item: Option<crate::names::ItemId>,
    index: usize,
    text: String,
}
#[derive(Default)]
struct Buffer {
    inventory: Inventory,
    scrubber: Option<StreamRedactor>,
    pending: Vec<((DeliveryKind, Block), Pending)>,
    summaries: BTreeMap<Block, Summary>,
    live: Live,
}

#[derive(Default)]
enum Live {
    #[default]
    New,
    First((DeliveryKind, Block)),
    Second((DeliveryKind, Block)),
    Deferred,
}

impl Buffer {
    fn update_inventory(&mut self, current: Inventory) {
        let mut inventory = self.inventory.clone();
        inventory.merge(current);
        if inventory != self.inventory {
            if let Some(stream) = &mut self.scrubber {
                stream.update(&inventory.stream());
            }
            self.inventory = inventory;
        }
    }

    fn scrub_delta(&mut self, key: &(DeliveryKind, Block), text: &str) -> String {
        if matches!(self.live, Live::Deferred) {
            return String::new();
        }
        let stream = self.scrubber.get_or_insert_with(|| self.inventory.stream());
        match &self.live {
            Live::New => self.live = Live::First(key.clone()),
            Live::First(previous) | Live::Second(previous) if previous == key => {}
            // Only enter a second channel if there is no undecided suffix it could
            // complete. Do not resume a skipped block or an already departed channel.
            Live::First(previous) if previous.0 != key.0 && !stream.has_pending() => {
                self.live = Live::Second(key.clone());
            }
            _ => {
                self.live = Live::Deferred;
                return String::new();
            }
        }
        let text = if let Some((prefix, _)) = text.split_once(ESCAPE_MARKERS) {
            self.live = Live::Deferred;
            prefix
        } else {
            text
        };
        stream.push(text)
    }

    fn skip_delta(&mut self, text: &str) {
        if matches!(self.live, Live::Deferred) {
            return;
        }
        let stream = self.scrubber.get_or_insert_with(|| self.inventory.stream());
        // A private block name does not make the following public blocks private.
        // Skip its text, but only keep streaming if there is no held suffix on
        // either side of the gap and no ambiguity about the escaping.
        if stream.has_pending() || text.contains(ESCAPE_MARKERS) {
            self.live = Live::Deferred;
        } else {
            let _ = stream.push(text);
            if stream.has_pending() {
                self.live = Live::Deferred;
            }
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
        let key = (kind, block);
        if buffer
            .pending
            .iter()
            .map(|(_, entry)| entry.text.len())
            .sum::<usize>()
            .saturating_add(text.len())
            > PENDING_BYTES
        {
            buffer.live = Live::Deferred;
            return;
        }
        // Coalesce consecutive deltas only. Joining separate runs of a block would
        // move characters ahead of a kind switch before they could be scrubbed.
        if let Some((last_key, last)) = buffer.pending.last_mut()
            && *last_key == key
            && last.state == DeliveryState::Delta
        {
            last.text.push_str(text);
        } else if buffer.pending.len() < SUMMARY_PARTS {
            buffer.pending.push((
                key,
                Pending {
                    text: text.to_owned(),
                    state: DeliveryState::Delta,
                },
            ));
        } else {
            buffer.live = Live::Deferred;
        }
    }
    fn complete(&self, kind: DeliveryKind, block: Block, text: String) {
        let mut buffer = self.0.lock().unwrap();
        let key = (kind, block);
        let position = buffer
            .pending
            .iter()
            .position(|(pending, _)| *pending == key);
        buffer.pending.retain(|(pending, _)| *pending != key);
        let position = position.unwrap_or(buffer.pending.len());
        buffer.pending.insert(
            position,
            (
                key,
                Pending {
                    text,
                    state: DeliveryState::Complete,
                },
            ),
        );
    }
    pub fn ready(&self) -> bool {
        self.0
            .lock()
            .unwrap()
            .pending
            .iter()
            .map(|(_, entry)| entry.text.len())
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
        std::mem::take(&mut buffer.pending)
            .into_iter()
            .filter_map(|((kind, block), entry)| {
                let Some(public) = public_block(&block, &buffer.inventory) else {
                    if entry.state == DeliveryState::Delta {
                        buffer.skip_delta(&entry.text);
                    }
                    return None;
                };
                let text = match entry.state {
                    DeliveryState::Delta if !buffer.inventory.is_empty() => {
                        let text = buffer.scrub_delta(&(kind, block), &entry.text);
                        if text.is_empty() {
                            return None;
                        }
                        text
                    }
                    DeliveryState::Complete => buffer.inventory.scrub(&entry.text),
                    _ => entry.text,
                };
                Some(Delivery {
                    turn,
                    attempt,
                    block: public,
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
        after_wire_text: bool,
    ) {
        // The HTTP tap sees every frame in a chunk before rig normalizes any of its
        // text deltas. A summary after text can therefore overtake its credential
        // prefix at the sink. Wait for the joined final response in that case.
        if after_wire_text {
            self.0.lock().unwrap().live = Live::Deferred;
        }
        let Some(identity) = item
            .as_ref()
            .map(|id| format!("item-{id}"))
            .or_else(|| output.map(|index| format!("slot-{index}")))
        else {
            return;
        };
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
            }
        }
        self.push(DeliveryKind::Summary, block, &text);
    }
    fn final_summaries(&self, choice: &[AssistantContent], inventory: &Inventory, crossed: bool) {
        let mut entries = Vec::new();
        for (part, content) in choice.iter().enumerate() {
            let AssistantContent::Reasoning(sealed) = content else {
                continue;
            };
            let Some(reasoning) = sealed.open(sealed.issuer()) else {
                continue;
            };
            for (index, text) in reasoning
                .content
                .iter()
                .filter_map(|part| match part {
                    ReasoningContent::Summary(text) => Some(text),
                    _ => None,
                })
                .enumerate()
            {
                // Match the recorded item identity or the exact original text, before scrubbing.
                let block = self
                    .0
                    .lock()
                    .unwrap()
                    .summaries
                    .iter()
                    .find(|(_, entry)| {
                        entry.index == index
                            && (reasoning.id.as_ref().is_some_and(|id| {
                                entry.item.as_ref().is_some_and(|item| item == id)
                            }) || entry.text == *text)
                    })
                    .map(|(block, _)| block.clone())
                    .unwrap_or_else(|| Block::summary(&format!("final-{part}"), index));
                entries.push((block, text.clone()));
            }
        }
        // A model can spread a credential across reasoning items as well as their parts.
        // Complete the logical summary stream only after all items are available together.
        inventory.scrub_joined(&mut entries.iter_mut().map(|(_, text)| text).collect::<Vec<_>>());
        for (block, text) in entries {
            self.complete(
                DeliveryKind::Summary,
                block,
                if crossed { String::new() } else { text },
            );
        }
    }

    pub(super) fn normalized(&self, item: &Item<StreamEvent>) {
        // Reasoning deltas conflate raw thought and public summaries in rig 0.43.
        // Only the wire allowlist and joined typed Summary finalization are displayable.
        if let Item::Event(StreamEvent::Text { part, text }) = item {
            self.push(DeliveryKind::Text, Block::text(part.index()), text);
            #[cfg(test)]
            super::tests::delivery::text_buffered(text);
        }
    }

    pub(super) fn final_response(&self, choice: &[AssistantContent], inventory: &Inventory) {
        let crossed = match protection(choice, inventory) {
            Protection::RejectCall => return,
            Protection::WithholdDisplay => true,
            Protection::WithholdReasoning | Protection::ScrubSeparately => false,
        };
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
        for (index, text) in text.into_iter().enumerate() {
            if let Some(text) = text {
                self.complete(
                    DeliveryKind::Text,
                    Block::text(index),
                    if crossed { String::new() } else { text },
                );
            }
        }
        self.final_summaries(choice, inventory, crossed);
    }
}

fn public_block(block: &Block, inventory: &Inventory) -> Option<Block> {
    if inventory.is_empty() {
        return Some(block.clone());
    }
    let clean = match block {
        Block::Opaque(name) => Block::Opaque(inventory.scrub(name)),
        Block::Summary { item, index } => {
            if inventory.contains(&index.to_string()) {
                return None;
            }
            Block::summary(&inventory.scrub(item), *index)
        }
        Block::Text(index) if inventory.contains(&index.to_string()) => return None,
        block => block.clone(),
    };
    // The rendered block name combines the item's fields; checking them separately
    // would miss a credential whose spelling straddles the separator.
    (!inventory.contains(&clean.to_string())).then_some(clean)
}

/// Redacting each channel alone is insufficient when one credential spans them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Protection {
    ScrubSeparately,
    WithholdDisplay,
    WithholdReasoning,
    RejectCall,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    Text,
    Reasoning,
    Arguments,
}

/// Inspect the normalized response before any complete delivery, output event, transcript,
/// or tool invocation can expose pieces that are harmless when scrubbed separately.
pub(super) fn protection(choice: &[AssistantContent], inventory: &Inventory) -> Protection {
    use Channel::{Arguments, Reasoning, Text};
    if inventory.is_empty() {
        return Protection::ScrubSeparately;
    }
    let mut parts = Vec::new();
    for item in choice {
        let mut part = String::new();
        let channel = match item {
            AssistantContent::Text(text) => {
                parts.push((Text, std::borrow::Cow::Borrowed(text.text.as_str())));
                continue;
            }
            AssistantContent::Reasoning(sealed) => {
                if let Some(reasoning) = sealed.open(sealed.issuer()) {
                    for contents in &reasoning.content {
                        let text = match contents {
                            ReasoningContent::Summary(text)
                            | ReasoningContent::Text { text, .. } => text,
                            // The consumer receives the sealed replay payload too.
                            ReasoningContent::Encrypted(data)
                            | ReasoningContent::Redacted { data } => data,
                        };
                        part.push_str(text);
                    }
                }
                Reasoning
            }
            AssistantContent::ToolCall(call) => {
                crate::secret::append_scalar_values(&call.function.arguments, &mut part);
                Arguments
            }
            AssistantContent::Image(_) => continue,
        };
        parts.push((channel, std::borrow::Cow::Owned(part)));
    }
    let joined = |channels: &[Channel]| -> String {
        parts
            .iter()
            .filter(|(kind, _)| channels.contains(kind))
            .map(|(_, part)| part.as_ref())
            .collect()
    };
    let text = joined(&[Text]);
    let reasoning = joined(&[Reasoning]);
    let args = joined(&[Arguments]);
    let mixed = |a: &str, b: &str, channels: &[Channel]| {
        !a.is_empty()
            && !b.is_empty()
            && (inventory.contains(&joined(channels))
                || inventory.contains(&format!("{a}{b}"))
                || inventory.contains(&format!("{b}{a}")))
    };
    // Readers may preserve item order or collect each kind separately.
    let crosses_all = || {
        !text.is_empty()
            && !reasoning.is_empty()
            && (inventory.contains(&joined(&[Text, Reasoning, Arguments]))
                || [
                    [&text, &reasoning, &args],
                    [&text, &args, &reasoning],
                    [&reasoning, &text, &args],
                    [&reasoning, &args, &text],
                    [&args, &text, &reasoning],
                    [&args, &reasoning, &text],
                ]
                .into_iter()
                .any(|items| inventory.contains(&format!("{}{}{}", items[0], items[1], items[2]))))
    };
    if !args.is_empty()
        && (inventory.contains(&args)
            || mixed(&args, &text, &[Arguments, Text])
            || mixed(&args, &reasoning, &[Arguments, Reasoning])
            || crosses_all())
    {
        return Protection::RejectCall;
    }
    if mixed(&text, &reasoning, &[Text, Reasoning]) {
        Protection::WithholdDisplay
    } else if inventory.contains(&reasoning) {
        Protection::WithholdReasoning
    } else {
        Protection::ScrubSeparately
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
    saw_text: bool,
}
/// Tagged allowlist avoids even allocating unrelated raw thought/unknown payload fields.
#[derive(Deserialize)]
#[serde(tag = "type")]
enum DisplayFrame {
    #[serde(
        rename = "response.output_text.delta",
        alias = "response.refusal.delta"
    )]
    Text,
    #[serde(rename = "response.reasoning_summary_text.delta")]
    Summary {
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
                match serde_json::from_str(&frame.data) {
                    Ok(DisplayFrame::Text) => self.saw_text = true,
                    Ok(DisplayFrame::Summary {
                        output_index,
                        item_id,
                        summary_index,
                        delta,
                    }) => sink.summary(
                        item_id,
                        output_index,
                        summary_index.unwrap_or(0),
                        delta,
                        self.saw_text,
                    ),
                    _ => {}
                }
            }
            if self.framer.pending() > FRAME_BYTES {
                // We no longer know whether observed text and summaries are adjacent.
                sink.0.lock().unwrap().live = Live::Deferred;
                self.framer = SseFramer::new();
                self.discarding = true;
                self.previous = chunk.last().copied().unwrap_or_default();
            }
        }
    }
}
