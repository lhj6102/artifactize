//! A loopback, Gemini-compatible provider supplies independent tool choices.
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::Notify,
};

pub const SKILL_DESCRIPTION: &str = "Direct fixture skill index entry";
pub const SKILL_BODY: &str = "Contract instruction available to the direct model";
pub const ORIGINAL_NOTES: &str = "direct-private-notes-original";
pub const MOVED_NOTES: &str = "direct-private-notes-moved";
pub const ANSWER: &str = "both workspace and plugin tool results reached the direct model";

/// A separate control peer for catalogue discovery. It can hold any number of GETs open
/// and counts them independently of the Chat client that is creating a session.
pub struct Discovery {
    pub endpoint: String,
    requests: Arc<std::sync::atomic::AtomicUsize>,
    release: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl Discovery {
    pub async fn hold_models() -> Self {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (release, gate) = tokio::sync::watch::channel(false);
        let seen = requests.clone();
        let task = tokio::spawn(async move {
            let mut peers = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept() => {
                        let (mut stream, _) = result.unwrap();
                        let (seen, mut gate) = (seen.clone(), gate.clone());
                        peers.spawn(async move {
                            let mut input = BufReader::new(&mut stream);
                            let mut line = String::new();
                            input.read_line(&mut line).await.unwrap();
                            assert!(line.starts_with("GET "), "fixture expects model listing: {line:?}");
                            loop {
                                line.clear();
                                if input.read_line(&mut line).await.unwrap() == 0 { return; }
                                if line == "\r\n" { break; }
                            }
                            seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            if gate.wait_for(|released| *released).await.is_err() { return; }
                            let models = gemini_model_list();
                            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{models}", models.len());
                            let _ = stream.write_all(reply.as_bytes()).await;
                        });
                    }
                    Some(done) = peers.join_next() => done.unwrap(),
                }
            }
        });
        Self {
            endpoint,
            requests,
            release,
            task,
        }
    }

    pub fn requests(&self) -> usize {
        self.requests.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn release(&self) {
        self.release.send_replace(true);
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn gemini_model_list() -> String {
    json!({"models":[{"name":"models/gemini-2.5-flash","displayName":"Fixture model","supportedGenerationMethods":["generateContent"]}]}).to_string()
}

pub struct Provider {
    pub endpoint: String,
    controls: Arc<Controls>,
    task: tokio::task::JoinHandle<()>,
}
#[derive(Default)]
struct Controls {
    release: Notify,
    detached_read: Notify,
    prompts: Mutex<Vec<String>>,
}

impl Provider {
    pub async fn start() -> Self {
        Self::serve(workspace_reply).await
    }

    pub async fn start_for_store_audit() -> Self {
        Self::serve(|_| json!({"text":"Chat fixture reply"})).await
    }

    pub async fn start_for_task_recovery() -> Self {
        Self::serve(task_reply).await
    }

    pub async fn start_for_plugin_identity() -> Self {
        Self::serve(ordinary_plugin_reply).await
    }

    pub fn release(&self) {
        self.controls.release.notify_one();
    }

    pub async fn detached_response_read(&self) {
        tokio::time::timeout(super::LIMIT, self.controls.detached_read.notified())
            .await
            .expect(
                "CD-SURVIVES-CLIENTS: provider response connection closes before Chat reattaches",
            );
    }

    pub fn prompts(&self) -> Vec<String> {
        self.controls.prompts.lock().unwrap().clone()
    }

    async fn serve(reply: fn(&Value) -> Value) -> Self {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let controls = Arc::new(Controls::default());
        let shared = controls.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                respond(stream, reply, &shared).await;
            }
        });
        Self {
            endpoint,
            controls,
            task,
        }
    }
}
impl Drop for Provider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn respond(mut stream: TcpStream, reply: fn(&Value) -> Value, controls: &Controls) {
    let mut input = BufReader::new(&mut stream);
    let mut line = String::new();
    input.read_line(&mut line).await.unwrap();
    let get = line.starts_with("GET ");
    let mut length = 0;
    loop {
        line.clear();
        if input.read_line(&mut line).await.unwrap() == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body).await.unwrap();
    let (content_type, prefix, reply, held) = if get {
        (
            "application/json",
            String::new(),
            gemini_model_list(),
            false,
        )
    } else {
        let input: Value = serde_json::from_slice(&body).unwrap();
        super::scrubbed(&input.to_string());
        let prompt = last_prompt(&input);
        controls.prompts.lock().unwrap().push(prompt.into());
        let part = reply(&input);
        if prompt.ends_with("workspace-after")
            && part["functionCall"]["args"]["path"] == "notes.txt"
        {
            // Let a client move the already-running session before any tool starts.
            controls.release.notified().await;
        }
        let held = prompt.ends_with("held direct turn");
        let prefix = if held {
            format!(
                "data: {}\n\n",
                json!({"candidates":[{"content":{"role":"model","parts":[{"text":"visible direct progress. "}]},"index":0}]})
            )
        } else {
            String::new()
        };
        let response = json!({
            "candidates":[{"content":{"role":"model","parts":[part]},"finishReason":"STOP","index":0}],
            "usageMetadata":{"promptTokenCount":6,"candidatesTokenCount":4,"totalTokenCount":10},
            "modelVersion":"gemini-2.5-flash"
        });
        (
            "text/event-stream",
            prefix,
            format!("data: {response}\n\n"),
            held,
        )
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n",
        prefix.len() + reply.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    if held {
        stream.write_all(prefix.as_bytes()).await.unwrap();
        controls.release.notified().await;
    }
    // The recovery scenario may have killed the daemon that owned the HTTP stream.
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.shutdown().await;
    if held
        && controls
            .prompts
            .lock()
            .unwrap()
            .last()
            .is_some_and(|prompt| prompt.ends_with("detached held direct turn"))
    {
        // Wait for the caller to close after consuming the SSE response, not just for our write
        // to finish into a socket buffer. No Chat client may reconnect until then.
        if matches!(stream.read(&mut [0]).await, Ok(0)) {
            controls.detached_read.notify_one();
        }
    }
}

fn last_prompt(input: &Value) -> &str {
    input["contents"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .filter(|message| message["role"] == "user")
        .flat_map(|message| message["parts"].as_array().into_iter().flatten())
        .find_map(|part| part["text"].as_str())
        .unwrap_or_default()
}

fn tools(input: &Value) -> impl Iterator<Item = &Value> {
    input["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|group| {
            group["functionDeclarations"]
                .as_array()
                .into_iter()
                .flatten()
        })
}

fn call_fixture_plugin(input: &Value) -> Value {
    let name = tools(input)
        .find(|tool| tool["description"] == "Fixture Task")
        .and_then(|tool| tool["name"].as_str())
        .expect("configured MCP tool");
    json!({"functionCall":{"name":name,"args":{}}})
}

fn ordinary_plugin_reply(input: &Value) -> Value {
    let configured = if last_prompt(input).ends_with("artifactize plugin fixture") {
        "artifactize"
    } else {
        "fixture"
    };
    let instructions = format!("Fixture identity instructions for {configured}.");
    if !input.to_string().contains(&instructions) {
        return read_fixture_skill(input, configured, &format!("{configured}-identity-skill"));
    }
    if input["contents"].to_string().contains("ordinary result:") {
        json!({"text":"ordinary result: reached the direct model"})
    } else {
        call_fixture_plugin(input)
    }
}

fn task_reply(input: &Value) -> Value {
    if input.to_string().contains("durable tool result") {
        json!({"text":"durable tool result reached the direct model"})
    } else if last_prompt(input).ends_with("Continue on request.") {
        json!({"text":"No prior result reached the direct model"})
    } else {
        call_fixture_plugin(input)
    }
}

fn workspace_reply(input: &Value) -> Value {
    let system = input
        .get("systemInstruction")
        .or_else(|| input.get("system_instruction"))
        .map(Value::to_string)
        .unwrap_or_default();
    // Use only this turn's workspace result. The moved turn's request also carries
    // history from the original workspace and must not pass by reusing it.
    let messages = input["contents"].as_array().expect("provider contents");
    let (start, notes) = messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| {
            let prompt = message["parts"]
                .as_array()?
                .iter()
                .filter_map(|part| part["text"].as_str())
                .find(|text| {
                    text.ends_with("workspace-before") || text.ends_with("workspace-after")
                })?;
            let notes = if prompt.ends_with("workspace-after") {
                MOVED_NOTES
            } else {
                ORIGINAL_NOTES
            };
            Some((index, notes))
        })
        .expect("expected this turn's user prompt");
    let turn = serde_json::to_string(&messages[start..]).unwrap();
    if turn.contains("durable tool result") {
        assert!(
            turn.contains(notes) && (system.contains(SKILL_BODY) || turn.contains(SKILL_BODY)),
            "CD-PLUGINS / CD-SESSION-WORKSPACE"
        );
        let secret = super::spellings(super::GEMINI_SECRET).join(" ");
        json!({"text": format!("{secret}; {ANSWER}: {notes}")})
    } else if !turn.contains(notes) {
        let read = tools(input)
            .find(|tool| {
                tool["description"]
                    .as_str()
                    .is_some_and(|description| description.to_lowercase().contains("read"))
                    && tool["parameters"]["properties"]["path"].is_object()
            })
            .and_then(|tool| tool["name"].as_str())
            .expect("CD-TARGETS: a workspace file reading tool is advertised");
        json!({"functionCall":{"name":read,"args":{"path":"notes.txt"}}})
    } else if system.contains(SKILL_BODY) || turn.contains(SKILL_BODY) {
        let plugin_tool = tools(input)
            .find(|tool| tool["description"] == "Fixture Task")
            .and_then(|tool| tool["name"].as_str())
            .expect("configured MCP tool");
        json!({"functionCall":{"name":plugin_tool,"args":{}}})
    } else {
        read_fixture_skill(input, "fixture__server", "fixture-skill")
    }
}

fn read_fixture_skill(input: &Value, plugin: &str, skill: &str) -> Value {
    let skill_reader = tools(input)
        .find(|tool| {
            let properties = &tool["parameters"]["properties"];
            properties["plugin"].is_object() && properties["skill"].is_object()
        })
        .and_then(|tool| tool["name"].as_str())
        .expect("CD-PLUGINS: instructions or an advertised skill reader");
    json!({"functionCall":{"name":skill_reader,"args":{"plugin":plugin,"skill":skill}}})
}
