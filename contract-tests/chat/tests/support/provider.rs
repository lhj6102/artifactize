//! A loopback, Gemini-compatible provider supplies independent tool choices.
use serde_json::{Value, json};
use std::sync::Arc;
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

pub struct Provider {
    pub endpoint: String,
    moved_answer: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}
impl Provider {
    pub async fn start() -> Self {
        Self::serve(workspace_reply).await
    }

    pub async fn start_for_store_audit() -> Self {
        Self::serve(|_| json!({"text":"Chat fixture reply"})).await
    }

    pub fn release_moved_answer(&self) {
        self.moved_answer.notify_one();
    }

    async fn serve(reply: fn(&Value) -> Value) -> Self {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let moved_answer = Arc::new(Notify::new());
        let gate = moved_answer.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                respond(stream, reply, &gate).await;
            }
        });
        Self {
            endpoint,
            moved_answer,
            task,
        }
    }
}
impl Drop for Provider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn respond(mut stream: TcpStream, reply: fn(&Value) -> Value, moved_answer: &Notify) {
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
    let (content_type, reply) = if get {
        ("application/json", json!({"models":[{"name":"models/gemini-2.5-flash","displayName":"Fixture model","supportedGenerationMethods":["generateContent"]}]}).to_string())
    } else {
        let input: Value = serde_json::from_slice(&body).unwrap();
        super::scrubbed(&input.to_string());
        let part = reply(&input);
        if part["text"]
            .as_str()
            .is_some_and(|text| text.ends_with(MOVED_NOTES))
        {
            // Keep the turn running until the attachment has observed its live state.
            moved_answer.notified().await;
        }
        let response = json!({
            "candidates":[{"content":{"role":"model","parts":[part]},"finishReason":"STOP","index":0}],
            "usageMetadata":{"promptTokenCount":6,"candidatesTokenCount":4,"totalTokenCount":10},
            "modelVersion":"gemini-2.5-flash"
        });
        ("text/event-stream", format!("data: {response}\n\n"))
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n",
        reply.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(reply.as_bytes()).await.unwrap();
    stream.shutdown().await.unwrap();
}

fn workspace_reply(input: &Value) -> Value {
    let system = input
        .get("systemInstruction")
        .or_else(|| input.get("system_instruction"))
        .map(Value::to_string)
        .unwrap_or_default();
    let tools: Vec<_> = input["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|group| {
            group["functionDeclarations"]
                .as_array()
                .into_iter()
                .flatten()
        })
        .collect();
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
        json!({"functionCall":{"name":"read","args":{"path":"notes.txt"}}})
    } else if system.contains(SKILL_BODY) || turn.contains(SKILL_BODY) {
        let plugin_tool = tools
            .iter()
            .find(|tool| tool["description"] == "Fixture Task")
            .and_then(|tool| tool["name"].as_str())
            .expect("configured MCP tool");
        json!({"functionCall":{"name":plugin_tool,"args":{}}})
    } else {
        let skill_reader = tools
            .iter()
            .find(|tool| {
                let properties = &tool["parameters"]["properties"];
                properties["plugin"].is_object() && properties["skill"].is_object()
            })
            .and_then(|tool| tool["name"].as_str())
            .expect("CD-PLUGINS: instructions or an advertised skill reader");
        json!({"functionCall":{"name":skill_reader,"args":{"plugin":"fixture__server","skill":"fixture-skill"}}})
    }
}
