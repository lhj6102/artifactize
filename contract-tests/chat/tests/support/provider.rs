//! A loopback, Gemini-compatible provider supplies independent tool choices.
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

pub struct Provider {
    pub endpoint: String,
    task: tokio::task::JoinHandle<()>,
}
impl Provider {
    pub async fn start() -> Self {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                respond(stream).await;
            }
        });
        Self { endpoint, task }
    }
}
impl Drop for Provider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn respond(mut stream: TcpStream) {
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
        let serialized = input.to_string();
        let part = if serialized.contains("direct-private-notes")
            && serialized.contains("durable tool result")
        {
            json!({"text": "both workspace and plugin tool results reached the direct model"})
        } else if serialized.contains("direct-private-notes") {
            let plugin_tool = input["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|group| {
                    group["functionDeclarations"]
                        .as_array()
                        .into_iter()
                        .flatten()
                })
                .find(|tool| tool["description"] == "Fixture Task")
                .and_then(|tool| tool["name"].as_str())
                .expect("CD-PLUGINS: configured MCP tool available to the direct model");
            assert!(
                serialized.contains("Contract instruction available to the direct model"),
                "CD-PLUGINS: configured skill injected into the model turn"
            );
            json!({"functionCall":{"name":plugin_tool,"args":{}}})
        } else {
            json!({"functionCall":{"name":"read","args":{"path":"notes.txt"}}})
        };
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
