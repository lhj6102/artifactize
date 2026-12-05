//! Generic stdio MCP relays for ACP hosts. The daemon remains the MCP client and owns
//! Task polling. Capabilities are single-turn and do not grant arbitrary plugin access.
use super::{EXCHANGE_LIMIT, Host, Skills, Turn, invoke, skills, string};
use artifactize_acp::transport::McpServer;
use artifactize_chat_client::{
    Reply, Request,
    settings::Plugin,
    wire::{self, Hello, Welcome},
};
use rmcp::{RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use std::{
    collections::BTreeMap,
    future::Future,
    io,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

static RELAYS: OnceLock<Mutex<BTreeMap<String, Route>>> = OnceLock::new();
fn routes() -> &'static Mutex<BTreeMap<String, Route>> {
    RELAYS.get_or_init(Mutex::default)
}

#[derive(Clone)]
struct Route {
    turn: Turn,
    source: Source,
    cancel: CancellationToken,
    admitted: Arc<OnceLock<CancellationToken>>,
}
#[derive(Clone)]
enum Source {
    Plugin(Plugin),
    Skills(Skills),
}

pub(crate) struct Relays {
    pub servers: Vec<McpServer>,
    tokens: Vec<String>,
    admitted: Arc<OnceLock<CancellationToken>>,
    cancel: CancellationToken,
}
impl Relays {
    pub(crate) fn prepare(
        turn: &Turn,
        plugins: &[Plugin],
        skills: &Skills,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        let mut this = Self {
            servers: Vec::new(),
            tokens: Vec::new(),
            admitted: Arc::default(),
            cancel: cancel.child_token(),
        };
        if plugins.is_empty() && skills.is_empty() {
            return Ok(this);
        }
        // ACP arguments are Unicode. Carry the reversible path encoding as data; the relay
        // decodes it back to the native path before it asks the OS for an endpoint.
        let state = artifactize_chat_client::platform::path_text(&turn.state);
        let command = artifactize_chat_client::platform::daemon_executable()?;
        let sources = plugins
            .iter()
            .map(|plugin| (plugin.name.clone(), Source::Plugin(plugin.clone())))
            .chain(
                (!skills.is_empty())
                    .then(|| (skills::SERVER.into(), Source::Skills(skills.clone()))),
            );
        for (name, source) in sources {
            let token = crate::agent::uuid()?;
            routes().lock().expect("Chat plugin routes").insert(
                token.clone(),
                Route {
                    turn: turn.clone(),
                    source,
                    cancel: this.cancel.child_token(),
                    admitted: this.admitted.clone(),
                },
            );
            this.servers.push(McpServer {
                name,
                command: command.clone(),
                args: vec!["__plugin".into(), state.clone(), token.clone()],
                env: Vec::new(),
            });
            this.tokens.push(token);
        }
        Ok(this)
    }
    /// A prepared session may connect and discover tool schemas, but only a durable prompt
    /// owns calls and transcript writes. Admit them immediately before sending that prompt.
    pub(crate) fn admit(&self, cancel: &CancellationToken) {
        self.admitted
            .set(cancel.clone())
            .expect("ACP relays admitted once");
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
    caller: &artifactize_chat_client::platform::Caller,
    token: &str,
    shutdown: &CancellationToken,
) -> io::Result<()> {
    let route = routes()
        .lock()
        .expect("Chat plugin routes")
        .get(token)
        .cloned();
    let Some(route) = route
        .filter(|route| !route.cancel.is_cancelled() && route.turn.owner.authorize(caller).is_ok())
    else {
        return wire::write(
            &mut stream,
            &Reply::Failed("This ACP turn no longer admits MCP calls.".into()),
        )
        .await;
    };
    let tools = match &route.source {
        Source::Skills(skills) => Tools::Skills(skills.clone()),
        Source::Plugin(plugin) => {
            let connected = tokio::select! {
                connected = Host::connect(&route.turn, plugin) => connected,
                _ = route.cancel.cancelled() => Err("This ACP turn no longer admits MCP calls.".into()),
                _ = shutdown.cancelled() => return Ok(()),
            };
            match connected {
                Ok(host) => Tools::Plugin {
                    plugin: plugin.clone(),
                    host: Arc::new(host),
                },
                Err(error) => {
                    return wire::write(
                        &mut stream,
                        &Reply::Failed(crate::inventory(&route.turn.state).scrub(&error)),
                    )
                    .await;
                }
            }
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
        result = (Server { route, tools }).serve_with_ct((read, write), cancel.clone()) => result.map_err(io::Error::other)?,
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
    tools: Tools,
}
enum Tools {
    Plugin { plugin: Plugin, host: Arc<Host> },
    Skills(Skills),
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
        let host = match &self.tools {
            Tools::Skills(skills) => {
                return Ok(ListToolsResult::with_all_items(
                    skills.definition().into_iter().collect(),
                ));
            }
            Tools::Plugin { host, .. } => host,
        };
        let result = tokio::time::timeout(EXCHANGE_LIMIT, host.service.list_tools(request))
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
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        let turn = &self.route.turn;
        let inventory = crate::inventory(&turn.state);
        let Some(cancel) = self
            .route
            .admitted
            .get()
            .filter(|cancel| !cancel.is_cancelled() && !self.route.cancel.is_cancelled())
        else {
            return Ok(CallToolResponse::Complete(CallToolResult::error(vec![
                ContentBlock::text("This ACP session has no active prompt."),
            ])));
        };
        let result = match &self.tools {
            Tools::Skills(skills) if request.name == super::LOAD_SKILL => {
                Ok(skills.call(request.arguments, &inventory))
            }
            Tools::Plugin { plugin, host } => tokio::select! {
                result = with_progress(context, invoke_plugin(turn, host.clone(), plugin, request)) => result,
                _ = self.route.cancel.cancelled() => Err("This ACP turn no longer admits MCP calls.".into()),
                _ = cancel.cancelled() => Err("This ACP turn no longer admits MCP calls.".into()),
            },
            _ => Err("No such Chat skill tool is available.".into()),
        };
        Ok(CallToolResponse::Complete(result.unwrap_or_else(|error| {
            CallToolResult::error(vec![ContentBlock::text(inventory.scrub(&error))])
        })))
    }
}

/// Report that a relay request is still waiting, including while the daemon follows a Task.
/// Pi and other MCP clients with inactivity timeouts keep waiting when they receive progress.
async fn with_progress<T>(context: RequestContext<RoleServer>, call: impl Future<Output = T>) -> T {
    let Some(token) = context.meta.get_progress_token() else {
        return call.await;
    };
    // Leave headroom before Pi's default one-minute inactivity timeout.
    const HEARTBEAT: Duration = Duration::from_secs(15);
    let start = tokio::time::Instant::now();
    let report = async {
        let mut intervals = tokio::time::interval_at(start + HEARTBEAT, HEARTBEAT);
        intervals.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            intervals.tick().await;
            let update =
                ProgressNotificationParam::new(token.clone(), start.elapsed().as_secs_f64())
                    .with_message("Waiting for the MCP plugin result.");
            if context.peer.notify_progress(update).await.is_err() {
                break;
            }
        }
    };
    tokio::pin!(call);
    tokio::select! {
        result = &mut call => result,
        () = report => call.await,
    }
}

// ACP tool-call titles are opaque and do not reliably identify the MCP server. The daemon
// records identity at the actual relay call instead of trying to correlate human labels.
async fn invoke_plugin(
    turn: &Turn,
    host: Arc<Host>,
    plugin: &Plugin,
    request: CallToolRequestParams,
) -> Result<CallToolResult, String> {
    use crate::{
        acp::ToolStatus,
        agent::session::{AcpToolCallEvent, AcpToolUpdateEvent, Kind},
        chat::ToolKind,
    };
    let call_id = crate::agent::uuid()?;
    let name = request.name.to_string();
    let combined = format!("{}__{name}", plugin.name);
    turn.append(Kind::AcpToolCall(AcpToolCallEvent {
        call_id: call_id.clone(),
        name: combined.clone(),
        plugin_name: Some(plugin.name.clone()),
        tool_name: Some(name.clone()),
        title: String::new(),
        tool_kind: ToolKind::Other,
        status: ToolStatus::Running,
        summary: combined,
        arguments: serde_json::to_string(&request.arguments).map_err(string)?,
        locations: Vec::new(),
        content: Vec::new(),
        exit_code: None,
        legacy: Default::default(),
    }))?;
    let result = invoke(turn, host, plugin, request).await;
    let (failed, output) = match &result {
        Ok(result) => (
            result.is_error == Some(true),
            serde_json::to_string(result).map_err(string)?,
        ),
        Err(error) => (true, error.clone()),
    };
    let (output, output_truncated) = artifactize_acp::transport::bound_text(
        &output,
        artifactize_acp::transport::TOOL_OUTPUT_BYTES,
    );
    turn.append(Kind::AcpToolUpdate(AcpToolUpdateEvent {
        call_id,
        status: Some(if failed {
            ToolStatus::Failed
        } else {
            ToolStatus::Completed
        }),
        content: Some(vec![artifactize_chat_client::ToolContent::Content {
            content: artifactize_chat_client::ContentBlock::Text {
                text: output,
                truncated: output_truncated,
            },
        }]),
        failed: Some(failed),
        ..Default::default()
    }))?;
    result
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
