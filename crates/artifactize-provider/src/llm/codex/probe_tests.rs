//! Probes of the real Codex backend's compaction surface (#641). Ignored: they need a
//! `codex login` and spend ChatGPT usage. Run with
//! `cargo test -p artifactize-provider codex::probe_tests -- --ignored --nocapture`.
//! Every printed line is scrubbed of the credentials the probe sent.

use serde_json::{Value, json};

use super::{BASE_URL, CLIENT_VERSION, ORIGINATOR, auth, user_agent};
use crate::secret::Inventory;

struct Probe {
    token: auth::Token,
    http: reqwest::Client,
    inventory: Inventory,
    session: String,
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

    fn completed(&self) -> Option<&Value> {
        self.events
            .iter()
            .find(|event| {
                matches!(
                    event["type"].as_str(),
                    Some("response.completed" | "response.incomplete" | "response.failed")
                )
            })
            .map(|event| &event["response"])
    }

    fn text(&self) -> String {
        self.items()
            .iter()
            .filter(|item| item["type"] == "message")
            .flat_map(|item| item["content"].as_array().cloned().unwrap_or_default())
            .filter_map(|part| part["text"].as_str().map(str::to_owned))
            .collect()
    }
}

impl Probe {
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
            session: format!("artifactize-probe-{}", std::process::id()),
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
            .timeout(std::time::Duration::from_secs(300))
    }

    async fn post(&self, path: &str, body: &Value) -> Reply {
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
            .collect();
        Reply {
            status,
            events,
            body,
        }
    }

    fn report(&self, label: &str, reply: &Reply) {
        let types = reply
            .items()
            .iter()
            .map(|item| item["type"].as_str().unwrap_or("?").to_owned())
            .collect::<Vec<_>>();
        let completed = reply.completed();
        self.say(&format!(
            "[{label}] HTTP {} items={types:?} status={} usage={}",
            reply.status,
            completed.map_or(Value::Null, |c| c["status"].clone()),
            completed.map_or(Value::Null, |c| c["usage"].clone()),
        ));
        if reply.events.is_empty() || reply.status >= 400 {
            let body: String = reply.body.chars().take(1500).collect();
            self.say(&format!("[{label}] body: {body}"));
        }
        for event in &reply.events {
            if matches!(event["type"].as_str(), Some("error" | "response.failed")) {
                self.say(&format!("[{label}] error event: {event}"));
            }
        }
        for item in reply.items() {
            if matches!(
                item["type"].as_str(),
                Some("compaction" | "context_compaction" | "compaction_summary")
            ) {
                let mut shown = item.clone();
                let size = item["encrypted_content"].as_str().map_or(0, str::len);
                shown["encrypted_content"] = json!(format!("<{size} bytes>"));
                self.say(&format!("[{label}] compaction item: {shown}"));
            }
        }
        let text = reply.text();
        if !text.is_empty() {
            self.say(&format!(
                "[{label}] text: {}",
                text.chars().take(400).collect::<String>()
            ));
        }
    }

    fn base(&self, model: &str, input: Value) -> Value {
        json!({
            "model": model,
            "instructions": "You are a code reviewer. Answer briefly.",
            "input": input,
            "store": false,
            "stream": true,
            "include": ["reasoning.encrypted_content"],
            "reasoning": {"effort": "low", "summary": "auto"},
            "prompt_cache_key": self.session,
            "tools": [{"type":"function","name":"read","description":"Read a file.",
                "strict": false,
                "parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}],
            "tool_choice": "auto",
            "parallel_tool_calls": false,
        })
    }
}

fn model() -> String {
    std::env::var("ARTIFACTIZE_PROBE_MODEL").unwrap_or_else(|_| "gpt-6-luna".into())
}

/// A conversation whose only copy of a fact is a tool result, plus filler, so a compacted
/// context that still knows the fact must have carried it in the compaction item.
fn conversation(filler_lines: usize) -> Value {
    let filler = (0..filler_lines)
        .map(|n| format!("fn helper_{n}(x: u64) -> u64 {{ x.wrapping_mul({n}) ^ 0x5a5a }}"))
        .collect::<Vec<_>>()
        .join("\n");
    json!([
        {"type":"message","role":"user","content":[{"type":"input_text",
            "text":"Review src/lib.rs. Read it first."}]},
        {"type":"function_call","call_id":"call_probe_1","name":"read",
            "arguments":"{\"path\":\"src/lib.rs\"}"},
        {"type":"function_call_output","call_id":"call_probe_1",
            "output": format!("// RELEASE CODENAME: HERON-7731\n{filler}\n")},
    ])
}

#[tokio::test]
#[ignore = "real Codex backend: needs `codex login` and spends usage"]
async fn catalog_context_windows() {
    let probe = Probe::new().await;
    let response = probe
        .request(
            reqwest::Method::GET,
            &format!("/models?client_version={CLIENT_VERSION}"),
        )
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_default();
    probe.say(&format!("[models] HTTP {status}"));
    for model in body["models"].as_array().into_iter().flatten() {
        let fields = [
            "slug",
            "visibility",
            "context_window",
            "max_context_window",
            "auto_compact_token_limit",
            "effective_context_window_percent",
            "truncation_policy",
            "supports_parallel_tool_calls",
            "input_modalities",
        ];
        let shown = fields
            .iter()
            .map(|field| format!("{field}={}", model[*field]))
            .collect::<Vec<_>>()
            .join(" ");
        probe.say(&format!("[models] {shown}"));
        let extra = model
            .as_object()
            .map(|object| {
                object
                    .keys()
                    .filter(|key| key.contains("compact") || key.contains("context"))
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if !extra.is_empty() {
            probe.say(&format!("[models]   compaction/context keys: {extra:?}"));
        }
    }
}

#[tokio::test]
#[ignore = "real Codex backend: needs `codex login` and spends usage"]
async fn compaction_surfaces() {
    let probe = Probe::new().await;
    let model = model();
    probe.say(&format!("model {model}"));

    // 1. Inline trigger: the whole history plus a request-only `compaction_trigger` item.
    let mut input = conversation(400);
    input
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"compaction_trigger"}));
    let triggered = probe.post("/responses", &probe.base(&model, input)).await;
    probe.report("compaction_trigger", &triggered);
    let compaction = triggered
        .items()
        .into_iter()
        .find(|item| {
            matches!(
                item["type"].as_str(),
                Some("compaction" | "context_compaction")
            )
        })
        .cloned();

    // 2. Reuse: only the compaction item and a new question. The codename appeared only in
    //    the dropped tool result.
    if let Some(compaction) = &compaction {
        let input = json!([compaction, {"type":"message","role":"user","content":[{"type":"input_text",
            "text":"Without calling tools: what release codename did the file you read state? Reply with the codename only."}]}]);
        let mut body = probe.base(&model, input);
        body["tool_choice"] = json!("none");
        let reused = probe.post("/responses", &body).await;
        probe.report("reuse", &reused);
        // A second compaction over a compacted context.
        let input = json!([compaction,
            {"type":"message","role":"user","content":[{"type":"input_text","text":"Note: the reviewer on duty is Ada."}]},
            {"type":"compaction_trigger"}]);
        let again = probe.post("/responses", &probe.base(&model, input)).await;
        probe.report("compaction_trigger x2", &again);
        if let Some(second) = again.items().into_iter().find(|item| {
            matches!(
                item["type"].as_str(),
                Some("compaction" | "context_compaction")
            )
        }) {
            let input = json!([second, {"type":"message","role":"user","content":[{"type":"input_text",
                "text":"Without calling tools: name the release codename and the reviewer on duty, comma-separated."}]}]);
            let mut body = probe.base(&model, input);
            body["tool_choice"] = json!("none");
            let reused = probe.post("/responses", &body).await;
            probe.report("reuse x2", &reused);
        }
    }

    // 3. Standalone endpoint, as Codex's v1 remote compaction called it.
    let compact = json!({
        "model": model,
        "instructions": "You are a code reviewer. Answer briefly.",
        "input": conversation(50),
    });
    let standalone = probe.post("/responses/compact", &compact).await;
    probe.report("/responses/compact", &standalone);

    // 4. Server-side automatic compaction parameter.
    for management in [
        json!([{"type":"compaction","compact_threshold":2000}]),
        json!({"compact_threshold":2000}),
    ] {
        let mut body = probe.base(&model, conversation(400));
        body["context_management"] = management.clone();
        let managed = probe.post("/responses", &body).await;
        probe.report(&format!("context_management {management}"), &managed);
    }
}

fn compaction_of(reply: &Reply) -> Option<Value> {
    reply
        .items()
        .into_iter()
        .find(|item| item["type"] == "compaction")
        .cloned()
}

fn user(text: &str) -> Value {
    json!({"type":"message","role":"user","content":[{"type":"input_text","text":text}]})
}

/// The review's own shape: a JSON-schema answer.
fn schema(body: &mut Value) {
    body["text"] = json!({"format":{"type":"json_schema","name":"issues","strict":true,
        "schema":{"type":"object","additionalProperties":false,"required":["issues"],
            "properties":{"issues":{"type":"array","items":{"type":"object","additionalProperties":false,
                "required":["title","evidence"],
                "properties":{"title":{"type":"string"},"evidence":{"type":"string"}}}}}}}});
}

#[tokio::test]
#[ignore = "real Codex backend: needs `codex login` and spends usage"]
async fn server_side_compaction_in_a_tool_loop() {
    let probe = Probe::new().await;
    let model = model();
    let prompt = user(
        "Review the crate. Read src/lib.rs and then src/main.rs before answering. \
         Report each finding with the exact line it quotes as evidence.",
    );
    let filler = conversation(400);
    let mut input = vec![prompt.clone()];
    input.extend(filler.as_array().unwrap()[1..].iter().cloned());

    // (c) baseline usage without context_management, same input.
    let mut body = probe.base(&model, json!(input));
    schema(&mut body);
    let baseline = probe.post("/responses", &body).await;
    probe.report("baseline", &baseline);

    // (a) above the threshold mid-loop: the model should still call `read` for main.rs.
    let mut body = probe.base(&model, json!(input));
    schema(&mut body);
    body["context_management"] = json!([{"type":"compaction","compact_threshold":4000}]);
    let compacted = probe.post("/responses", &body).await;
    probe.report("server compaction", &compacted);
    let Some(compaction) = compaction_of(&compacted) else {
        return;
    };
    let after: Vec<Value> = compacted
        .items()
        .into_iter()
        .skip_while(|item| item["type"] != "compaction")
        .skip(1)
        .cloned()
        .collect();
    let call = after.iter().find(|item| item["type"] == "function_call");
    probe.say(&format!(
        "after compaction: {:?}",
        after
            .iter()
            .map(|item| item["type"].as_str().unwrap_or("?"))
            .collect::<Vec<_>>()
    ));

    // (d) keep the review prompt before the compaction item, then continue the loop.
    let mut next = vec![prompt.clone(), compaction.clone()];
    next.extend(after.iter().cloned());
    if let Some(call) = call {
        next.push(
            json!({"type":"function_call_output","call_id":call["call_id"],
            "output":"fn main() { let x: Vec<u8> = Vec::new(); x[0]; }\n"}),
        );
    }
    let mut body = probe.base(&model, json!(next));
    schema(&mut body);
    body["context_management"] = json!([{"type":"compaction","compact_threshold":4000}]);
    body["tool_choice"] = json!("none");
    let answer = probe.post("/responses", &body).await;
    probe.report("continue after compaction (prompt kept)", &answer);

    // (b) does the server prune the items before the compaction item itself?
    let mut unpruned = input.clone();
    unpruned.push(compaction.clone());
    unpruned.extend(after.iter().cloned());
    if let Some(call) = call {
        unpruned.push(
            json!({"type":"function_call_output","call_id":call["call_id"],
            "output":"fn main() { let x: Vec<u8> = Vec::new(); x[0]; }\n"}),
        );
    }
    let mut body = probe.base(&model, json!(unpruned));
    schema(&mut body);
    body["context_management"] = json!([{"type":"compaction","compact_threshold":200000}]);
    body["tool_choice"] = json!("none");
    let full = probe.post("/responses", &body).await;
    probe.report("unpruned history + compaction item", &full);

    // Reuse check: a fact only the dropped tool output held.
    let question = json!([
        prompt,
        compaction,
        user(
            "Without tools: what release codename did src/lib.rs state? Reply with the codename only."
        )
    ]);
    let mut body = probe.base(&model, question);
    body["tool_choice"] = json!("none");
    let recalled = probe.post("/responses", &body).await;
    probe.report("recall after server compaction", &recalled);
}

#[tokio::test]
#[ignore = "real Codex backend: needs `codex login` and spends usage"]
async fn compaction_with_an_image_and_a_forged_item() {
    let probe = Probe::new().await;
    let model = model();
    let image = std::fs::read_to_string(
        std::env::var("ARTIFACTIZE_PROBE_IMAGE_B64").expect("ARTIFACTIZE_PROBE_IMAGE_B64"),
    )
    .unwrap();
    let mut input = conversation(200).as_array().unwrap().clone();
    input.push(
        json!({"type":"function_call","call_id":"call_probe_2","name":"read",
        "arguments":"{\"path\":\"badge.png\"}"}),
    );
    input.push(
        json!({"type":"function_call_output","call_id":"call_probe_2","output":[
        {"type":"input_text","text":"badge.png:"},
        {"type":"input_image","image_url":format!("data:image/png;base64,{}", image.trim())}]}),
    );
    input.push(json!({"type":"compaction_trigger"}));
    let triggered = probe
        .post("/responses", &probe.base(&model, json!(input)))
        .await;
    probe.report("trigger with image", &triggered);
    if let Some(compaction) = compaction_of(&triggered) {
        let mut body = probe.base(&model, json!([compaction.clone(), user(
            "Without tools: what number did badge.png show, and what release codename did src/lib.rs state? Answer as 'number, codename'.")]));
        body["tool_choice"] = json!("none");
        let recalled = probe.post("/responses", &body).await;
        probe.report("recall image after compaction", &recalled);

        // (h) a forged compaction item: how does the backend refuse it?
        let mut forged = compaction.clone();
        let content = forged["encrypted_content"].as_str().unwrap().to_owned();
        let flipped: String = content
            .char_indices()
            .map(|(n, c)| {
                if n == content.len() / 2 {
                    if c == 'A' { 'B' } else { 'A' }
                } else {
                    c
                }
            })
            .collect();
        forged["encrypted_content"] = json!(flipped);
        let body = probe.base(&model, json!([forged, user("Say ok.")]));
        let refused = probe.post("/responses", &body).await;
        probe.report("forged compaction item", &refused);
        // Another model's compaction item.
        let mut body = probe.base("gpt-6-astra", json!([compaction, user("Say ok.")]));
        body["reasoning"] = json!({"effort":"low"});
        let other = probe.post("/responses", &body).await;
        probe.report("compaction item on another model", &other);
    }
}

#[tokio::test]
#[ignore = "real Codex backend: needs `codex login` and spends usage"]
async fn what_survives_before_and_after_a_compaction_item() {
    let probe = Probe::new().await;
    let model = model();
    let mut input = conversation(200).as_array().unwrap().clone();
    input.push(json!({"type":"compaction_trigger"}));
    let triggered = probe
        .post("/responses", &probe.base(&model, json!(input)))
        .await;
    let Some(compaction) = compaction_of(&triggered) else {
        probe.report("trigger", &triggered);
        return;
    };
    let fact = user("Remember this: the duty reviewer's badge is TEAL-58.");
    let question =
        user("Without tools: what is the duty reviewer's badge? Reply with the badge only.");
    for (label, input, managed) in [
        (
            "before, unmanaged",
            json!([fact, compaction, question]),
            false,
        ),
        ("before, managed", json!([fact, compaction, question]), true),
        ("after, managed", json!([compaction, fact, question]), true),
    ] {
        let mut body = probe.base(&model, input);
        body["tool_choice"] = json!("none");
        if managed {
            body["context_management"] = json!([{"type":"compaction","compact_threshold":200000}]);
        }
        let reply = probe.post("/responses", &body).await;
        probe.report(label, &reply);
    }
}
