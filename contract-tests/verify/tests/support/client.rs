#![expect(
    deprecated,
    reason = "the released MCP project seam still supports legacy host roots"
)]
use super::WATCHDOG;
use rmcp::{
    ClientHandler, ErrorData, RoleClient, ServiceExt,
    model::*,
    service::{RequestContext, RunningService},
    transport::TokioChildProcess,
};
use serde_json::Value;
use std::{
    path::Path,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) struct Host {
    pub peer: RunningService<RoleClient, Client>,
    pub pid: u32,
    roots: Arc<Mutex<Vec<Root>>>,
    elicited: Arc<AtomicBool>,
}

#[derive(Clone)]
pub(crate) struct Client {
    info: ClientConfig,
    roots: Arc<Mutex<Vec<Root>>>,
    elicited: Arc<AtomicBool>,
}

impl ClientHandler for Client {
    fn get_info(&self) -> ClientConfig {
        self.info.clone()
    }

    async fn create_elicitation(
        &self,
        _: ElicitRequestParams,
        _: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        self.elicited.store(true, Ordering::SeqCst);
        Ok(ElicitResult::new(ElicitationAction::Decline))
    }

    async fn list_roots(
        &self,
        _: RequestContext<RoleClient>,
    ) -> Result<ListRootsResult, ErrorData> {
        Ok(ListRootsResult::new(self.roots.lock().unwrap().clone()))
    }
}

impl Host {
    pub async fn start(command: Command, tasks: bool, roots: Option<&[&Path]>) -> Self {
        let capabilities = if tasks {
            serde_json::json!({"extensions": {TASKS_EXTENSION_ID: {}}})
        } else {
            serde_json::json!({})
        };
        Self::with_capabilities(command, capabilities, roots).await
    }

    pub async fn with_capabilities(
        mut command: Command,
        mut capabilities: Value,
        roots: Option<&[&Path]>,
    ) -> Self {
        command.arg("mcp");
        let transport = TokioChildProcess::new(tokio::process::Command::from(command))
            .expect("start stdio server");
        let pid = transport.id().expect("stdio host has a child process");
        let roots_uris = root_list(roots.unwrap_or_default());
        if roots.is_some() {
            capabilities["roots"] = serde_json::json!({"listChanged": true});
        }
        let capabilities = serde_json::from_value(capabilities).unwrap();
        let mut info = ClientConfig::new(
            capabilities,
            Implementation::new("verify-contract-host", "1"),
        );
        if roots.is_some() {
            info.protocol_version = ProtocolVersion::LATEST_WITH_INITIALIZE;
        }
        let roots = Arc::new(Mutex::new(roots_uris));
        let elicited = Arc::new(AtomicBool::new(false));
        let client = Client {
            info,
            roots: roots.clone(),
            elicited: elicited.clone(),
        };
        let peer = tokio::time::timeout(WATCHDOG, client.serve(transport))
            .await
            .unwrap()
            .expect("MCP-STANDARD: negotiate with an independent rmcp stdio client");
        Self {
            peer,
            pid,
            roots,
            elicited,
        }
    }

    pub fn asked_for_input(&self) -> bool {
        self.elicited.load(Ordering::SeqCst)
    }

    pub async fn change_roots(&self, paths: &[&Path]) {
        *self.roots.lock().unwrap() = root_list(paths);
        self.peer.notify_roots_list_changed().await.unwrap();
    }

    pub async fn close(self) {
        tokio::time::timeout(WATCHDOG, self.peer.cancel())
            .await
            .unwrap()
            .unwrap();
    }

    pub async fn call(&self, name: &str, args: Value) -> CallToolResponse {
        let arguments = args.as_object().expect("MCP tool argument map").clone();
        tokio::time::timeout(
            WATCHDOG,
            self.peer.call_tool_once(
                CallToolRequestParams::new(name.to_owned()).with_arguments(arguments),
            ),
        )
        .await
        .unwrap()
        .expect("MCP-STANDARD: tools/call round-trip")
    }

    pub async fn tool(&self, clause: &str, name: &str, args: Value) -> Value {
        let result = self.result(name, args).await;
        assert_ne!(result.is_error, Some(true), "{clause}: {name}: {result:?}");
        result
            .structured_content
            .expect("successful tool has structured content")
    }

    pub async fn result(&self, name: &str, args: Value) -> CallToolResult {
        match self.call(name, args).await {
            CallToolResponse::Complete(result) => result,
            other => panic!("MCP-TASK: {name} should have an ordinary result, got {other:?}"),
        }
    }

    pub async fn read(&self, clause: &str, name: &str, mut args: Value) -> Value {
        tokio::time::timeout(WATCHDOG, async {
            let mut text = String::new();
            loop {
                let page = self.tool(clause, name, args.clone()).await;
                for entry in page["entries"]
                    .as_array()
                    .expect("inspection pages contain entries")
                {
                    text.push_str(
                        entry["text"]
                            .as_str()
                            .expect("inspection returns CLI JSON text"),
                    );
                }
                if page["next_cursor"].is_null() {
                    return serde_json::from_str(&text)
                        .expect("CLI-JSON: all inspection pages form valid JSON");
                }
                assert_ne!(
                    args["cursor"], page["next_cursor"],
                    "CLI-JSON: an inspection cursor advances"
                );
                args["cursor"] = page["next_cursor"].clone();
            }
        })
        .await
        .expect("CLI-JSON: complete paged inspection finishes")
    }
}

fn root_list(paths: &[&Path]) -> Vec<Root> {
    paths
        .iter()
        .map(|path| {
            Root::new(
                url::Url::from_directory_path(path)
                    .expect("absolute fixture root")
                    .to_string(),
            )
        })
        .collect()
}
