//! MCP is a bounded transport over the same core operations as the CLI.
mod resolver;
mod response;
mod tasks;
mod wire;

pub use resolver::Launch;

use artifactize_core::{
    auth::ManagedSecrets,
    runs,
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
use tasks::Tasks;

#[derive(Clone)]
pub struct Server {
    resolver: Resolver,
    tasks: Tasks,
}

impl Server {
    pub fn new(launch: Launch) -> Self {
        Self {
            resolver: Resolver::new(launch),
            tasks: Tasks::default(),
        }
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
        let result = call.execute(&context, transport.ct).await;
        match result {
            Ok(Output::Observation(observation)) if tasks_supported => Ok(CallToolResponse::Task(
                self.tasks.create(context, observation.run, secrets).await,
            )),
            Ok(Output::Observation(observation)) => {
                encode(Ok(json!({"run": observation.run})), secrets)
                    .map(|result| response::with_run_link(result, &observation.run).into())
            }
            result => encode(result, secrets).map(Into::into),
        }
    }
}

fn tools() -> Vec<Tool> {
    verify_tools::tools()
        .into_iter()
        .map(|tool| {
            let hints = tool.hints;
            Tool::new(tool.name, tool.description, tool.schema).with_annotations(
                ToolAnnotations::new()
                    .open_world(hints.open_world)
                    .read_only(hints.read_only)
                    .destructive(hints.destructive)
                    .idempotent(hints.idempotent),
            )
        })
        .collect()
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_tasks().build())
            .with_server_info(Implementation::new("artifactize", env!("CARGO_PKG_VERSION")))
            .with_instructions("Every tool takes an optional project, the absolute project folder. Use verify to submit a durable Run and keep its Run reference. Read it with run_show, optionally waiting a bounded number of seconds. Only run_cancel cancels a Run; disconnecting or cancelling an MCP Task leaves the Run active. Human sign-offs belong to people in Review. Inspection tools page the exact CLI JSON as UTF-8 text; append entries.text until next_cursor is null.")
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: tools(),
            ..Default::default()
        })
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools().into_iter().find(|tool| tool.name == name)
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
            let Ok(project_secrets) = self.resolver.project_secrets(&project) else {
                return inventory_refused();
            };
            secrets.merge(project_secrets);
        }
        let payload = serde_json::Value::Object(arguments.clone());
        if secrets.scrub_json(&mut payload.clone()) || secrets.contains(&request.name) {
            return refused(&secrets);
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
    let transport = wire::Wire {
        transport: AsyncRwTransport::new_server(reader, writer),
        resolver: resolver.clone(),
    };
    match server.serve(transport).await {
        Ok(service) => {
            service.waiting().await.map_err(ServeError::Task)?;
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
