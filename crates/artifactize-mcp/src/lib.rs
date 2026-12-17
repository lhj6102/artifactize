//! MCP is a bounded transport over the same core operations as the CLI.
mod resolver;
mod response;
mod tasks;
mod wire;

pub use resolver::{Launch, Projects, Repo, Tools};

use artifactize_core::{
    auth::ManagedSecrets,
    runs::{
        self,
        links::{Linked, Links},
    },
    verify_tools::{self, Call, Error, Output},
};
use resolver::Resolver;
use response::encode;
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    model::*,
    service::{NotificationContext, RequestContext, ServerInitializeError},
    transport::async_rw::AsyncRwTransport,
};
use serde_json::json;
use std::sync::Arc;
use tasks::Tasks;

#[derive(Clone)]
pub struct Server {
    resolver: Resolver,
    tasks: Tasks,
    tools: Tools,
}

impl Server {
    pub fn new(launch: Launch) -> Self {
        Self {
            tools: launch.tools,
            resolver: Resolver::new(launch),
            tasks: Tasks::default(),
        }
    }

    /// The tools this server lists and accepts.
    fn tools(&self) -> Vec<Tool> {
        verify_tools::tools()
            .into_iter()
            .filter(|tool| matches!(self.tools, Tools::All) || tool.hints.read_only)
            .map(|tool| {
                let hints = tool.hints;
                Tool::new(tool.name, tool.description, tool.schema)
                    .with_title(tool.title)
                    .with_raw_output_schema(Arc::new(tool.output_schema))
                    .with_annotations(
                        ToolAnnotations::new()
                            .open_world(hints.open_world)
                            .read_only(hints.read_only)
                            .destructive(hints.destructive)
                            .idempotent(hints.idempotent),
                    )
            })
            .collect()
    }

    /// The Run a `artifactize:run/<id>` link names, as `run_show` reads it without waiting.
    async fn run_resource(
        &self,
        uri: &str,
        transport: &RequestContext<RoleServer>,
    ) -> Result<ReadResourceResult, ErrorData> {
        let run = response::run_reference(uri).ok_or_else(|| {
            ErrorData::invalid_params(
                "Unknown resource: this server serves only artifactize:run/<id> links.",
                None,
            )
        })?;
        let context = self
            .resolver
            .context(transport, None)
            .await
            .map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        let secrets =
            artifactize_core::auth::managed_secrets(Some(context.state()), Some(context.repo()))
                .map_err(response::credential_inventory_error)?;
        let text = match verify_tools::run_json(&context, &run).await {
            Ok(text) => text,
            Err(Error::CredentialInventory) => {
                return Err(response::credential_inventory_error(String::new()));
            }
            Err(error) => {
                return Err(ErrorData::invalid_params(
                    secrets.diagnostic(&error.to_string(), response::ERROR_CHARS),
                    None,
                ));
            }
        };
        response::resource(uri, text)
    }

    async fn invoke(
        &self,
        call: Call,
        transport: RequestContext<RoleServer>,
        arguments: &serde_json::Value,
        secrets: &mut ManagedSecrets,
    ) -> Result<CallToolResponse, ErrorData> {
        let bound = self
            .resolver
            .context(&transport, call.project.as_deref())
            .await;
        let context = match bound {
            Ok(context) => context.with_origin(runs::Origin::Mcp),
            Err(error) => {
                return encode::<Output>(Err(Error::Operation(error.to_string())), secrets)
                    .map(Into::into);
            }
        };
        let Ok(project_secrets) =
            artifactize_core::auth::managed_secrets(Some(context.state()), Some(context.repo()))
        else {
            return inventory_refused();
        };
        secrets.merge(project_secrets);
        if secrets.scrub_json(&mut arguments.clone()) {
            return refused(secrets);
        }
        let tasks_supported = transport
            .client_capabilities()
            .is_some_and(|caps| caps.supports_tasks());
        if tasks_supported && let Some(wait) = call.action_wait() {
            return Ok(CallToolResponse::Task(
                self.tasks
                    .watch_action(context, wait, secrets, transport.peer)
                    .await,
            ));
        }
        let named = call.run().cloned();
        let result = call.execute(&context, transport.ct).await;
        match result {
            Ok(Output::Observation(observation)) if tasks_supported => Ok(CallToolResponse::Task(
                self.tasks.create(context, observation.run, secrets).await,
            )),
            Ok(Output::Observation(observation)) => {
                linked_result(
                    &context,
                    &observation.run,
                    json!({"run": observation.run}),
                    secrets,
                )
                .await
            }
            Ok(Output::Cancellation(value)) => {
                linked_result(&context, &value.run, &value, secrets).await
            }
            // A Run read links to it as `verify` does; a failed call names no Run.
            result => encode(result, secrets).map(|result| {
                match named.filter(|_| result.is_error != Some(true)) {
                    Some(run) => response::with_run_link(result, &run),
                    None => result,
                }
                .into()
            }),
        }
    }
}

/// Small acknowledgements have no inspection page but carry both kinds of link too.
async fn linked_result<T: serde::Serialize>(
    context: &runs::Context,
    run: &artifactize_core::types::RunId,
    value: T,
    secrets: &ManagedSecrets,
) -> Result<CallToolResponse, ErrorData> {
    let links = Links::current(context, run).await.map(Links::preview);
    let result = encode(Ok(Linked { value, links }), secrets)?;
    Ok(response::with_run_link(result, run).into())
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_tasks()
                .build(),
        )
            .with_server_info(Implementation::new("artifactize", env!("CARGO_PKG_VERSION")))
            .with_instructions("Every tool takes an optional project, the absolute project folder. Use verify to submit a durable Run and keep its Run reference. Read it with run_show. Use summary for the state and requests that need action; wait_for_action returns that summary when a request fails, machine work is done, or the Run settles. Only run_cancel cancels a Run; disconnecting or cancelling an MCP Task leaves the Run active. Post verify_url and the review_urls for waiting requests in the conversation. They open on this computer. Only a person signs off in Review. For all links read the paged Run summary. Inspection tools page JSON as UTF-8 text; append entries.text until next_cursor is null. A Run link (artifactize:run/<id>) a tool returns reads with resources/read.")
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: self.tools(),
            ..Default::default()
        })
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools().into_iter().find(|tool| tool.name == name)
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        self.run_resource(&request.uri, &context)
            .await
            .map(Into::into)
    }

    async fn on_roots_list_changed(&self, _: NotificationContext<RoleServer>) {
        self.resolver.roots_changed().await;
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let Ok(mut secrets) = self.resolver.secrets() else {
            return inventory_refused();
        };
        let arguments = request.arguments.unwrap_or_default();
        if let Some(project) = arguments
            .get("project")
            .and_then(serde_json::Value::as_str)
            .and_then(artifactize_core::platform::absolute_folder)
        {
            if let Err(error) = self.resolver.admit(&project) {
                return encode::<Output>(Err(Error::Operation(error.to_string())), &secrets)
                    .map(Into::into);
            }
            let Ok(project_secrets) = self.resolver.project_secrets(&project) else {
                return inventory_refused();
            };
            secrets.merge(project_secrets);
        }
        let payload = serde_json::Value::Object(arguments.clone());
        if secrets.scrub_json(&mut payload.clone()) || secrets.contains(&request.name) {
            return refused(&secrets);
        }
        if verify_tools::is_tool(&request.name) && self.get_tool(&request.name).is_none() {
            return encode::<Output>(
                Err(Error::Operation(format!(
                    "{} is not served: this server was started with --read-only.",
                    request.name
                ))),
                &secrets,
            )
            .map(Into::into);
        }
        match Call::parse(&request.name, arguments, time::OffsetDateTime::now_utc()) {
            Ok(call) => self.invoke(call, context, &payload, &mut secrets).await,
            Err(error) => encode::<Output>(Err(Error::Arguments(error)), &secrets).map(Into::into),
        }
    }

    async fn get_task(
        &self,
        request: GetTaskParams,
        _: RequestContext<RoleServer>,
    ) -> Result<GetTaskResult, ErrorData> {
        self.tasks.get(&request.task_id).await
    }

    async fn cancel_task(
        &self,
        request: CancelTaskParams,
        _: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.tasks.cancel(&request.task_id).await
    }

    async fn update_task(
        &self,
        request: UpdateTaskParams,
        _: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.tasks.update(&request.task_id).await
    }
}

fn inventory_refused() -> Result<CallToolResponse, ErrorData> {
    // Only the static refusal crosses this boundary; no arguments, paths or output do.
    encode::<Output>(Err(Error::CredentialInventory), &ManagedSecrets::default()).map(Into::into)
}

fn refused(secrets: &ManagedSecrets) -> Result<CallToolResponse, ErrorData> {
    encode::<Output>(
        Err(Error::Operation(
            "MCP arguments contained a protected credential.".into(),
        )),
        secrets,
    )
    .map(Into::into)
}

/// A failure to initialize the stdio server or join its service task.
#[derive(Debug)]
pub enum ServeError {
    Initialize {
        source: Box<ServerInitializeError>,
        diagnostic: String,
    },
    Task(tokio::task::JoinError),
}

impl std::fmt::Display for ServeError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Initialize { diagnostic, .. } => out.write_str(diagnostic),
            Self::Task(error) => error.fmt(out),
        }
    }
}

impl std::error::Error for ServeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(match self {
            Self::Initialize { source, .. } => source.as_ref(),
            Self::Task(error) => error,
        })
    }
}

/// Only rmcp writes stdout; detached Run workers own their own diagnostics.
pub async fn serve(launch: Launch) -> Result<(), ServeError> {
    let (reader, writer) = rmcp::transport::stdio();
    serve_io(launch, reader, writer).await
}

/// Serve one MCP connection over an owned byte-stream transport.
pub async fn serve_io(
    launch: Launch,
    reader: impl tokio::io::AsyncRead + Unpin + Send + 'static,
    writer: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
) -> Result<(), ServeError> {
    let server = Server::new(launch);
    let resolver = server.resolver.clone();
    let tasks = server.tasks.clone();
    let _shutdown = tasks.shutdown_token().drop_guard();
    let transport = wire::Wire {
        transport: AsyncRwTransport::new_server(reader, writer),
        resolver: resolver.clone(),
    };
    match server.serve(transport).await {
        Ok(service) => {
            let closed = service.waiting().await.map_err(ServeError::Task);
            tasks.close().await;
            closed?;
            Ok(())
        }
        // A modern discovery probe can finish without opening an inline session.
        Err(ServerInitializeError::ConnectionClosed(_)) => Ok(()),
        Err(error) => Err(ServeError::Initialize {
            diagnostic: resolver.secrets().map_or_else(
                |_| Error::CredentialInventory.to_string(),
                |secrets| secrets.diagnostic(&error.to_string(), response::ERROR_CHARS),
            ),
            source: Box::new(error),
        }),
    }
}
