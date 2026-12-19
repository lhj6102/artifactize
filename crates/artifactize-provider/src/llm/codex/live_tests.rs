//! The real Codex backend's compaction surface (#641). Ignored: they need a `codex login`
//! and spend ChatGPT usage. Run with
//! `cargo test -p artifactize-provider codex::live_tests -- --ignored --nocapture --test-threads 1`.
//! Every printed line is scrubbed of the credentials the tests sent.

use serde_json::{Value, json};

use super::{BASE_URL, CLIENT_VERSION, ORIGINATOR, auth, user_agent};
use crate::secret::Inventory;

/// A 240×60 grayscale PNG that reads "BADGE 4417".
const BADGE_PNG: &str = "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";
/// The model these tests ask; `ARTIFACTIZE_LIVE_MODEL` names another.
const MODEL: &str = "gpt-6-luna";
/// A bound for one request of these small conversations.
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);
/// Lines of filler around the one fact a conversation states: about 30 tokens each.
const FILLER_LINES: usize = 400;
/// A threshold below these conversations' size, so the backend compacts them.
const LOW_THRESHOLD: u64 = 4_000;
/// A compacted context is far smaller than what it stands for: at most this share.
const COMPACTED_SHARE: u64 = 10;
/// Shown of a body that is not an event stream.
const SHOWN_BODY_CHARS: usize = 1_500;

struct Live {
    token: auth::Token,
    http: reqwest::Client,
    inventory: Inventory,
    session: String,
    model: String,
    _state: tempfile::TempDir,
}

struct Reply {
    status: u16,
    events: Vec<Value>,
    body: String,
}

impl Reply {
    fn items(&self) -> Vec<&Value> {
        self.events
            .iter()
            .filter(|event| event["type"] == "response.output_item.done")
            .map(|event| &event["item"])
            .collect()
    }

    fn types(&self) -> Vec<&str> {
        self.items()
            .iter()
            .map(|item| item["type"].as_str().unwrap_or_default())
            .collect()
    }

    fn compaction(&self) -> Option<Value> {
        self.items()
            .into_iter()
            .find(|item| item["type"] == "compaction")
            .cloned()
    }

    fn input_tokens(&self) -> u64 {
        self.events
            .iter()
            .find(|event| event["type"] == "response.completed")
            .and_then(|event| event["response"]["usage"]["input_tokens"].as_u64())
            .unwrap_or_default()
    }

    fn text(&self) -> String {
        self.items()
            .iter()
            .filter(|item| item["type"] == "message")
            .flat_map(|item| item["content"].as_array().cloned().unwrap_or_default())
            .filter_map(|part| part["text"].as_str().map(str::to_owned))
            .collect()
    }

    fn error_code(&self) -> Option<String> {
        let body: Value = serde_json::from_str(&self.body).ok()?;
        body["error"]["code"].as_str().map(str::to_owned)
    }
}

impl Live {
    async fn new() -> Self {
        let state = tempfile::tempdir().unwrap();
        let namespace = state.path().join("profile");
        std::fs::create_dir_all(&namespace).unwrap();
        let location = crate::auth::Location::beside(&namespace).unwrap();
        let token = auth::access_token(Ok(&location))
            .await
            .unwrap_or_else(|error| panic!("{}", error.message));
        let mut inventory = Inventory::new([token.access_token.clone()]);
        if let Some(refresh) = &token.refresh_token {
            inventory.include(refresh.clone());
        }
        Self {
            token,
            http: crate::llm::http_client().unwrap(),
            inventory,
            session: format!("artifactize-live-{}", std::process::id()),
            model: std::env::var("ARTIFACTIZE_LIVE_MODEL").unwrap_or_else(|_| MODEL.into()),
            _state: state,
        }
    }

    fn say(&self, text: &str) {
        println!("{}", self.inventory.scrub(text));
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{BASE_URL}{path}"))
            .bearer_auth(&self.token.access_token)
            .header("ChatGPT-Account-Id", self.token.account_id.as_str())
            .header("originator", ORIGINATOR)
            .header(reqwest::header::USER_AGENT, user_agent())
            .header("OpenAI-Beta", "responses=experimental")
            .header("session-id", &self.session)
            .timeout(REQUEST_TIMEOUT)
    }

    async fn post(&self, label: &str, path: &str, body: &Value) -> Reply {
        let response = self
            .request(reqwest::Method::POST, path)
            .header("accept", "text/event-stream")
            .json(body)
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        let events = body
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str(data.trim()).ok())
            .collect::<Vec<_>>();
        let reply = Reply {
            status,
            events,
            body,
        };
        let shown = if reply.events.is_empty() {
            reply.body.chars().take(SHOWN_BODY_CHARS).collect()
        } else {
            reply.text()
        };
        self.say(&format!(
            "[{label}] HTTP {status} items={:?} input_tokens={} {shown}",
            reply.types(),
            reply.input_tokens(),
        ));
        reply
    }

    /// A Responses request as the reviewer sends one, with a `read` tool.
    fn body(&self, input: Value) -> Value {
        json!({
            "model": self.model,
            "instructions": "You are a code reviewer. Answer briefly.",
            "input": input,
            "store": false,
            "stream": true,
            "include": ["reasoning.encrypted_content"],
            "reasoning": {"effort": "low", "summary": "auto"},
            "prompt_cache_key": self.session,
            "tools": [{"type":"function","name":"read","description":"Read a file.",
                "strict": false,
                "parameters":{"type":"object","properties":{"path":{"type":"string"}},
                    "required":["path"]}}],
            "tool_choice": "auto",
            "parallel_tool_calls": false,
        })
    }

    /// A question answered from the context alone.
    fn ask(&self, mut input: Vec<Value>, question: &str) -> Value {
        input.push(user(question));
        let mut body = self.body(json!(input));
        body["tool_choice"] = json!("none");
        body
    }

    async fn trigger(&self, label: &str, mut input: Vec<Value>) -> Value {
        input.push(json!({"type":"compaction_trigger"}));
        let reply = self
            .post(label, "/responses", &self.body(json!(input)))
            .await;
        assert_eq!(reply.types(), ["compaction"], "exactly one compaction item");
        reply.compaction().unwrap()
    }
}

fn user(text: &str) -> Value {
    json!({"type":"message","role":"user","content":[{"type":"input_text","text":text}]})
}

/// A conversation whose only copy of a fact is a tool result among filler, so a compacted
/// context that still knows it carried it in its compaction item.
fn conversation() -> Vec<Value> {
    let filler = (0..FILLER_LINES)
        .map(|n| format!("fn helper_{n}(x: u64) -> u64 {{ x.wrapping_mul({n}) ^ 0x5a5a }}"))
        .collect::<Vec<_>>()
        .join("\n");
    vec![
        user("Review src/lib.rs. Read it first."),
        json!({"type":"function_call","call_id":"call_live_1","name":"read",
            "arguments":"{\"path\":\"src/lib.rs\"}"}),
        json!({"type":"function_call_output","call_id":"call_live_1",
            "output": format!("// RELEASE CODENAME: HERON-7731\n{filler}\n")}),
    ]
}

const CODENAME: &str = "HERON-7731";
const ASK_CODENAME: &str =
    "Without tools: what release codename did src/lib.rs state? Reply with the codename only.";

#[tokio::test]
#[ignore = "real Codex backend: needs `codex login` and spends usage"]
async fn the_catalog_states_each_models_context_window() {
    let live = Live::new().await;
    let response = live
        .request(
            reqwest::Method::GET,
            &format!("/models?client_version={CLIENT_VERSION}"),
        )
        .send()
        .await
        .unwrap();
    let catalog: Value = response.json().await.unwrap();
    let models = catalog["models"].as_array().unwrap();
    for model in models {
        live.say(&format!(
            "{} visibility={} context_window={} max_context_window={} auto_compact_token_limit={}",
            model["slug"],
            model["visibility"],
            model["context_window"],
            model["max_context_window"],
            model["auto_compact_token_limit"],
        ));
    }
    assert!(
        models
            .iter()
            .all(|model| model["context_window"].as_u64() > Some(0))
    );
}

#[tokio::test]
#[ignore = "real Codex backend: needs `codex login` and spends usage"]
async fn a_triggered_compaction_stands_for_the_context_it_compacted() {
    let live = Live::new().await;
    let compaction = live.trigger("trigger", conversation()).await;
    let recalled = live
        .post(
            "reuse",
            "/responses",
            &live.ask(vec![compaction.clone()], ASK_CODENAME),
        )
        .await;
    assert!(recalled.text().contains(CODENAME), "{}", recalled.text());
    // Compacting the compacted context again, with one more fact.
    let again = live
        .trigger(
            "trigger again",
            vec![compaction, user("Note: the reviewer on duty is Ada.")],
        )
        .await;
    // Printed, not asserted: a second compaction may drop the first one's facts.
    live.post(
        "reuse again",
        "/responses",
        &live.ask(
            vec![again],
            "Without tools: name the release codename and the reviewer on duty, comma-separated.",
        ),
    )
    .await;
}

#[tokio::test]
#[ignore = "real Codex backend: needs `codex login` and spends usage"]
async fn the_backend_compacts_past_the_threshold_and_the_tool_loop_continues() {
    let live = Live::new().await;
    let full = live
        .post(
            "uncompacted",
            "/responses",
            &live.body(json!(conversation())),
        )
        .await;
    let mut body = live.body(json!(conversation()));
    body["context_management"] = json!([{"type":"compaction","compact_threshold":LOW_THRESHOLD}]);
    let compacted = live.post("compacted", "/responses", &body).await;
    let compaction = compacted.compaction().expect("a compaction item");
    assert_eq!(
        compacted.types()[0],
        "compaction",
        "{:?}",
        compacted.types()
    );
    // Continue with the item instead of the read, keeping the user's message before it.
    let mut next = vec![conversation()[0].clone(), compaction];
    next.extend(compacted.items().into_iter().skip(1).cloned());
    if let Some(call) = compacted
        .items()
        .iter()
        .find(|item| item["type"] == "function_call")
    {
        next.push(
            json!({"type":"function_call_output","call_id":call["call_id"],
            "output":"(no further content)"}),
        );
    }
    let continued = live
        .post("continued", "/responses", &live.ask(next, ASK_CODENAME))
        .await;
    assert!(continued.input_tokens() * COMPACTED_SHARE < full.input_tokens());
    live.say(&format!(
        "recall after server-side compaction: {}",
        continued.text()
    ));
}

#[tokio::test]
#[ignore = "real Codex backend: needs `codex login` and spends usage"]
async fn user_messages_before_a_compaction_item_are_kept() {
    let live = Live::new().await;
    let compaction = live.trigger("trigger", conversation()).await;
    let fact = user("Remember this: the duty reviewer's badge is TEAL-58.");
    let mut body = live.ask(
        vec![fact, compaction],
        "Without tools: what is the duty reviewer's badge? Reply with the badge only.",
    );
    body["context_management"] = json!([{"type":"compaction","compact_threshold":200_000}]);
    let reply = live
        .post("user message before the item", "/responses", &body)
        .await;
    assert!(reply.text().contains("TEAL-58"), "{}", reply.text());
}

#[tokio::test]
#[ignore = "real Codex backend: needs `codex login` and spends usage"]
async fn an_image_result_is_compacted_and_a_forged_item_is_refused() {
    let live = Live::new().await;
    let mut input = conversation();
    input.push(
        json!({"type":"function_call","call_id":"call_live_2","name":"read",
        "arguments":"{\"path\":\"badge.png\"}"}),
    );
    input.push(
        json!({"type":"function_call_output","call_id":"call_live_2","output":[
        {"type":"input_text","text":"badge.png:"},
        {"type":"input_image","image_url":format!("data:image/png;base64,{BADGE_PNG}")}]}),
    );
    let compaction = live.trigger("trigger with an image", input).await;
    // Printed, not asserted: what of an image a compaction keeps is the model's choice.
    live.post(
        "recall the image",
        "/responses",
        &live.ask(
            vec![compaction.clone()],
            "Without tools: what number did badge.png show? Reply with the number only.",
        ),
    )
    .await;
    let mut forged = compaction;
    let content = forged["encrypted_content"].as_str().unwrap();
    let middle = content.len() / 2;
    let flipped = if content.as_bytes()[middle] == b'A' {
        "B"
    } else {
        "A"
    };
    forged["encrypted_content"] = json!(format!(
        "{}{flipped}{}",
        &content[..middle],
        &content[middle + 1..]
    ));
    let refused = live
        .post(
            "forged item",
            "/responses",
            &live.ask(vec![forged], "Say ok."),
        )
        .await;
    assert_eq!(refused.status, 400);
    assert_eq!(
        refused.error_code().as_deref(),
        Some("invalid_encrypted_content")
    );
}

#[tokio::test]
#[ignore = "real Codex backend: needs `codex login` and spends usage"]
async fn the_standalone_compact_endpoint_is_not_served() {
    let live = Live::new().await;
    let reply = live
        .post(
            "/responses/compact",
            "/responses/compact",
            &json!({"model": live.model, "instructions": "Answer briefly.", "input": conversation()}),
        )
        .await;
    assert_eq!(reply.status, 404);
}
