//! Generic stdio MCP relays for ACP hosts. The daemon remains the MCP client and owns
//! Task polling. Capabilities are single-turn and do not grant arbitrary plugin access.
use super::{EXCHANGE_LIMIT, Host, Turn, invoke, string};
use artifactize_acp::transport::McpServer;
use artifactize_chat_client::{
    Reply, Request,
    settings::Plugin,
    wire::{self, Hello, Welcome},
};
use rmcp::{RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};
use tokio_util::sync::CancellationToken;

static RELAYS: OnceLock<Mutex<BTreeMap<String, Route>>> = OnceLock::new();
fn routes() -> &'static Mutex<BTreeMap<String, Route>> {
    RELAYS.get_or_init(Mutex::default)
}

#[derive(Clone)]
struct Route {
    turn: Turn,
    plugin: Plugin,
    cancel: CancellationToken,
}
pub(crate) struct Relays {
    pub servers: Vec<McpServer>,
    tokens: Vec<String>,
    cancel: CancellationToken,
}
impl Relays {
    pub(crate) fn prepare(
        turn: &Turn,
        plugins: &[Plugin],
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        let mut this = Self {
            servers: Vec::new(),
            tokens: Vec::new(),
            cancel: cancel.child_token(),
        };
        if plugins.is_empty() {
            return Ok(this);
        }
        // ACP arguments are Unicode. Carry the reversible path encoding as data; the relay
        // decodes it back to the native path before it asks the OS for an endpoint.
        let state = artifactize_chat_client::platform::path_text(&turn.state);
        let command = artifactize_chat_client::platform::daemon_executable()?;
        for plugin in plugins {
            let token = crate::agent::uuid()?;
            routes().lock().expect("Chat plugin routes").insert(
                token.clone(),
                Route {
                    turn: turn.clone(),
                    plugin: plugin.clone(),
                    cancel: this.cancel.child_token(),
                },
            );
            this.servers.push(McpServer {
                name: plugin.name.clone(),
                command: command.clone(),
                args: vec!["__plugin".into(), state.clone(), token.clone()],
                env: Vec::new(),
            });
            this.tokens.push(token);
        }
        Ok(this)
    }
    pub(crate) fn secrets(&self) -> impl Iterator<Item = String> + '_ {
        self.tokens.iter().cloned()
    }
}
impl Drop for Relays {
    fn drop(&mut self) {
        self.cancel.cancel();
        let mut live = routes().lock().expect("Chat plugin routes");
        for token in &self.tokens {
            live.remove(token);
        }
    }
}

pub(crate) async fn serve(
    mut stream: artifactize_chat_client::platform::Stream,
    token: &str,
    shutdown: &CancellationToken,
) -> io::Result<()> {
    let route = routes()
        .lock()
        .expect("Chat plugin routes")
        .get(token)
        .cloned();
    let Some(route) = route.filter(|route| !route.cancel.is_cancelled()) else {
        return wire::write(
            &mut stream,
            &Reply::Failed("This ACP turn no longer admits MCP calls.".into()),
        )
        .await;
    };
    let connected = tokio::select! {
        connected = Host::connect(&route.turn, &route.plugin) => connected,
        _ = route.cancel.cancelled() => Err("This ACP turn no longer admits MCP calls.".into()),
        _ = shutdown.cancelled() => return Ok(()),
    };
    let host = match connected {
        Ok(host) => Arc::new(host),
        Err(error) => {
            return wire::write(
                &mut stream,
                &Reply::Failed(crate::inventory(&route.turn.state).scrub(&error)),
            )
            .await;
        }
    };
    tokio::select! {
        result = wire::write(&mut stream, &Reply::Accepted) => result?,
        _ = shutdown.cancelled() => return Ok(()),
    }
    // rmcp cancels its connection token on drop, not the turn or another plugin.
    let cancel = route.cancel.child_token();
    let route = Route {
        cancel: cancel.clone(),
        ..route
    };
    let (read, write) = tokio::io::split(stream);
    let service = tokio::select! {
        result = (Server { route, host }).serve_with_ct((read, write), cancel.clone()) => result.map_err(io::Error::other)?,
        _ = shutdown.cancelled() => return Ok(()),
    };
    let waiting = service.waiting();
    tokio::pin!(waiting);
    tokio::select! {
        result = &mut waiting => result.map_err(io::Error::other)?,
        _ = shutdown.cancelled() => {
            cancel.cancel();
            waiting.await.map_err(io::Error::other)?
        }
    };
    Ok(())
}

struct Server {
    route: Route,
    host: Arc<Host>,
}
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        let result = tokio::time::timeout(EXCHANGE_LIMIT, self.host.service.list_tools(request))
            .await
            .map_err(|_| rmcp::ErrorData::internal_error("MCP plugin listing timed out.", None))?
            .map_err(|_| {
                rmcp::ErrorData::internal_error("MCP plugin could not list its tools.", None)
            })?;
        super::sanitize(&crate::inventory(&self.route.turn.state), result).map_err(|_| {
            rmcp::ErrorData::internal_error("MCP plugin returned invalid tools.", None)
        })
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        let result = tokio::select! {
            result = invoke(&self.route.turn, self.host.clone(), &self.route.plugin, request) => result,
            _ = self.route.cancel.cancelled() => Err("This ACP turn no longer admits MCP calls.".into()),
        };
        Ok(CallToolResponse::Complete(result.unwrap_or_else(|error| {
            CallToolResult::error(vec![ContentBlock::text(
                crate::inventory(&self.route.turn.state).scrub(&error),
            )])
        })))
    }
}

pub(crate) async fn stdio(state: &Path, token: String) -> Result<(), String> {
    let endpoint = artifactize_chat_client::platform::Endpoint::for_state(state).map_err(string)?;
    let mut stream = endpoint.connect().await.map_err(string)?;
    wire::write(
        &mut stream,
        &Hello {
            minimum: wire::REVISION,
            maximum: wire::REVISION,
        },
    )
    .await
    .map_err(string)?;
    let negotiated: Welcome = wire::read(&mut stream).await.map_err(string)?;
    if negotiated.revision != Some(wire::REVISION) {
        return Err("ACP MCP relay version does not match its daemon.".into());
    }
    wire::write(&mut stream, &Request::PluginPipe { token })
        .await
        .map_err(string)?;
    match wire::read::<Reply>(&mut stream).await.map_err(string)? {
        Reply::Accepted => {}
        Reply::Failed(error) => return Err(error),
        _ => return Err("Unexpected Chat MCP relay reply.".into()),
    }
    let mut stdio = tokio::io::join(tokio::io::stdin(), tokio::io::stdout());
    tokio::io::copy_bidirectional(&mut stdio, &mut stream)
        .await
        .map_err(string)?;
    Ok(())
}
