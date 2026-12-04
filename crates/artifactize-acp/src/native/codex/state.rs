use serde::Deserialize;
use serde_json::{Value, json};

use super::rpc;

/// Keep session titles short enough for a single-line label, including any ellipsis.
const TITLE_CHARS: usize = 256;

#[derive(Default)]
pub(super) struct State {
    title: Option<String>,
    pub usage: Option<Usage>,
}

impl State {
    pub(super) fn new<'a>(titles: impl IntoIterator<Item = Option<&'a str>>) -> Self {
        Self {
            title: titles.into_iter().flatten().find_map(normalize_title),
            ..Self::default()
        }
    }

    pub(super) fn observe(&mut self, thread: &str, method: &str, params: Value) -> Option<Value> {
        match method {
            "thread/name/updated" => {
                let event: Scoped<NameNotice> = rpc::payload(params).ok()?;
                let name = event.data.thread_name.as_deref()?;
                if event.thread_id != thread {
                    return None;
                }
                self.rename(name)?;
                self.title_update()
            }
            "thread/tokenUsage/updated" => {
                let event: Scoped<UsageNotice> = rpc::payload(params).ok()?;
                if event.thread_id != thread {
                    return None;
                }
                self.usage = Some(event.data.token_usage);
                self.usage_update()
            }
            _ => None,
        }
    }

    pub(super) fn rename(&mut self, title: &str) -> Option<bool> {
        let title = normalize_title(title)?;
        let changed = self.title.as_deref() != Some(&title);
        self.title = Some(title);
        Some(changed)
    }

    pub(super) fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub(super) fn title_update(&self) -> Option<Value> {
        self.title
            .as_ref()
            .map(|title| json!({"sessionUpdate": "session_info_update", "title": title}))
    }

    pub(super) fn usage_update(&self) -> Option<Value> {
        let usage = self.usage.as_ref()?;
        let (used, size) = usage.context()?;
        Some(json!({"sessionUpdate": "usage_update", "used": used, "size": size}))
    }
}

fn normalize_title(title: &str) -> Option<String> {
    let mut words = title.split_whitespace();
    let first = words.next()?;
    let mut chars = first
        .chars()
        .chain(words.flat_map(|word| std::iter::once(' ').chain(word.chars())));
    let head: String = chars.by_ref().take(TITLE_CHARS - 1).collect();
    match chars.next() {
        None => Some(head),
        Some(last) if chars.next().is_none() => Some(format!("{head}{last}")),
        _ => Some(format!("{}…", head.trim_end())),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scoped<T> {
    thread_id: String,
    #[serde(flatten)]
    data: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NameNotice {
    thread_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageNotice {
    token_usage: Usage,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Usage {
    pub last: Count,
    pub total: Option<Count>,
    model_context_window: Option<i64>,
}

impl Usage {
    pub(super) fn context(&self) -> Option<(u64, i64)> {
        let size = self.model_context_window.filter(|size| *size > 0)?;
        Some((self.last.total_tokens, size))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Count {
    pub total_tokens: u64,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}
