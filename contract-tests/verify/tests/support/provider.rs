//! Loopback-only OpenAI Responses fixture. No test needs a real model or credential.
use axum::{
    Json, Router,
    extract::State,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::{net::TcpListener, task::JoinHandle};

#[derive(Clone)]
struct Script {
    requests: Arc<Mutex<Vec<Value>>>,
    replies: Arc<Vec<Value>>,
}

pub(crate) struct Provider {
    pub url: String,
    server: JoinHandle<()>,
    script: Script,
}

impl Provider {
    pub async fn start(replies: Vec<Value>) -> Self {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let script = Script {
            requests: Arc::default(),
            replies: Arc::new(replies),
        };
        let app = Router::new()
            .route("/v1/responses", post(respond))
            .route("/v1/models", get(async || Json(json!({"object":"list","data":[{"id":"contract-model","object":"model","created":1,"owned_by":"fixture"}]}))))
            .with_state(script.clone());
        let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        Self {
            url,
            server,
            script,
        }
    }

    pub fn requests(&self) -> Vec<Value> {
        self.script.requests.lock().unwrap().clone()
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn respond(State(script): State<Script>, Json(request): Json<Value>) -> Response {
    let mut requests = script.requests.lock().unwrap();
    let response = script.replies.get(requests.len());
    requests.push(request.clone());
    let Some(item) = response else {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            "model was called past fixture script",
        )
            .into_response();
    };
    let mut events = Vec::new();
    if item["type"] == "function_call" {
        for kind in ["response.output_item.added", "response.output_item.done"] {
            events.push(json!({"type":kind,"output_index":0,"item":item}));
        }
    }
    events.push(json!({"type":"response.completed","response":{
        "id":"resp_contract","object":"response","created_at":1,"model":request["model"],"status":"completed","output":[item],
        "usage":{"input_tokens":4,"output_tokens":3,"total_tokens":7,"input_tokens_details":{"cached_tokens":0},"output_tokens_details":{"reasoning_tokens":0}}
    }}));
    let body: String = events
        .into_iter()
        .enumerate()
        .map(|(index, mut event)| {
            event["sequence_number"] = json!(index);
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect();
    (
        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
        body,
    )
        .into_response()
}

pub(crate) fn message(text: &str) -> Value {
    json!({"type":"message","id":"msg_contract","role":"assistant","status":"completed","content":[{"type":"output_text","text":text,"annotations":[]}]})
}

pub(crate) fn call(id: &str) -> Value {
    json!({"type":"function_call","id":format!("fc_{id}"),"call_id":id,"name":"contract_read_app","arguments":"{\"path\":\"content.txt\"}","status":"completed"})
}
