//! The review's MCP server: Streamable HTTP on a loopback port, for the one CLI process that
//! was given this review's token. It answers the protocol itself and hands each tool call to
//! the conversation, which runs it.

use std::{
    net::Ipv4Addr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::post,
};
use rig_core::completion::ToolDefinition;
use serde_json::Value;
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
};
use tokio_util::task::AbortOnDropHandle;

use super::names::Names;
use crate::{
    error::{Code, Failure},
    mcp::{self, Answer, McpRequest, Rpc, RpcId},
};

/// 256 random bits: nothing else on the machine can guess a review's token.
const TOKEN_BYTES: usize = 32;
/// Calls wait here while an earlier one runs; the CLI makes a few at once.
const WAITING_CALLS: usize = 16;

/// A tool call the CLI waits for.
pub struct Call {
    pub id: RpcId,
    /// The name the tool was offered by.
    pub name: String,
    pub arguments: Value,
    pub reply: oneshot::Sender<Value>,
}

pub struct Server {
    pub url: String,
    /// The `Authorization` header every request must carry.
    pub authorization: String,
    pub calls: mpsc::Receiver<Call>,
    pub names: Names,
    listed: Arc<AtomicBool>,
    _serving: AbortOnDropHandle<()>,
}

struct Served {
    mcp: mcp::Server,
    authorization: String,
    listed: Arc<AtomicBool>,
    calls: mpsc::Sender<Call>,
}

impl Server {
    pub async fn start(tools: &[ToolDefinition]) -> Result<Self, Failure> {
        let unavailable = |error: &dyn std::fmt::Display| {
            Failure::new(
                Code::AgentError,
                format!("Cannot serve the review's tools on this computer: {error}."),
            )
        };
        let mut token = [0; TOKEN_BYTES];
        getrandom::fill(&mut token).map_err(|error| unavailable(&error))?;
        let token: String = token.iter().map(|byte| format!("{byte:02x}")).collect();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|error| unavailable(&error))?;
        let address = listener.local_addr().map_err(|error| unavailable(&error))?;
        let (sender, calls) = mpsc::channel(WAITING_CALLS);
        let names = Names::new(tools);
        let listed = Arc::new(AtomicBool::new(false));
        let authorization = format!("Bearer {token}");
        let router = Router::new()
            .route("/mcp", post(answer))
            .with_state(Arc::new(Served {
                mcp: mcp::Server::new(&names.offered),
                authorization: authorization.clone(),
                listed: listed.clone(),
                calls: sender,
            }));
        let serving = tokio::spawn(async move {
            // It ends with the review, which drops it.
            let _ = axum::serve(listener, router).await;
        });
        Ok(Self {
            url: format!("http://{address}/mcp"),
            authorization,
            calls,
            names,
            listed,
            _serving: AbortOnDropHandle::new(serving),
        })
    }

    /// Whether the CLI has asked this server for its tools.
    pub fn listed(&self) -> bool {
        self.listed.load(Ordering::Acquire)
    }
}

async fn answer(State(served): State<Arc<Served>>, headers: HeaderMap, body: Bytes) -> Response {
    if headers.get(AUTHORIZATION).map(|value| value.as_bytes())
        != Some(served.authorization.as_bytes())
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let message: Rpc = match serde_json::from_slice(&body) {
        Ok(message) => message,
        Err(_) => return StatusCode::BAD_REQUEST.into_response(),
    };
    match &message {
        // A notification has no answer.
        Rpc::Unknown { id: None, .. } => return StatusCode::ACCEPTED.into_response(),
        Rpc::Known(McpRequest::ToolsList { .. }) => served.listed.store(true, Ordering::Release),
        _ => {}
    }
    match served.mcp.answer(message) {
        Answer::Reply(reply) => Json(reply).into_response(),
        Answer::Call {
            id,
            name,
            arguments,
        } => {
            let (reply, answered) = oneshot::channel();
            let call = Call {
                id: id.clone(),
                name,
                arguments,
                reply,
            };
            let reply = match served.calls.send(call).await {
                Ok(()) => answered.await.ok(),
                Err(_) => None,
            };
            Json(reply.unwrap_or_else(|| mcp::call_error(&id, "The review has ended.")))
                .into_response()
        }
    }
}
