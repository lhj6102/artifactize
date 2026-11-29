//! Durable MCP Task polling. No polling loop belongs to a UI, a provider call waiter or a
//! transient agent process. On reboot, polling resumes, never the originating turn.
use super::{EXCHANGE_LIMIT, Host, Turn, links, read_file, sanitize, save_file, string};
use crate::{agent::session::Kind, types::SessionId};
use artifactize_chat_client::{Task, TaskStatus, settings::Plugin};
use artifactize_foundation::platform::private::PinnedDir;
use rmcp::model::{
    self, CallToolResult, GetTaskParams, InputRequest, TaskPayload, UpdateTaskParams,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const DEFAULT_POLL: Duration = Duration::from_secs(1);
const MIN_POLL: Duration = Duration::from_millis(100);
const RETRY: Duration = Duration::from_secs(3);
const STORE: &str = "mcp-tasks";

#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    session: SessionId,
    send: usize,
    #[serde(with = "crate::platform::path_serde")]
    workspace: PathBuf,
    plugin: Plugin,
    native: model::Task,
    shown: Task,
}

pub(crate) async fn start(
    turn: &Turn,
    plugin: &Plugin,
    tool: &str,
    created: model::CreateTaskResult,
    host: Arc<Host>,
) -> Result<CallToolResult, String> {
    let inventory = crate::inventory(&turn.state);
    if inventory.contains(&created.task.task_id) {
        return Err("Plugin returned an unsafe Task identifier.".into());
    }
    let shown = sanitize(
        &inventory,
        Task {
            id: crate::agent::uuid()?,
            tool: tool.to_owned(),
            status: status(created.task.status),
            message: created.task.status_message.clone(),
            links: links(created.meta.as_ref(), &[]),
            result: None,
        },
    )?;
    let saved = Saved {
        session: turn.session.clone(),
        send: turn.send,
        workspace: turn.workspace.clone(),
        plugin: plugin.clone(),
        native: sanitize(&inventory, created.task)?,
        shown,
    };
    let directory = turn
        .owner
        .directory()
        .create_child(STORE.as_ref())
        .map_err(string)?;
    let name = OsString::from(format!("{}.json", saved.shown.id));
    save_file(&directory, &name, &saved).map_err(string)?;
    turn.append(Kind::Task(saved.shown.clone()))?;
    let turn = turn.clone();
    let active = turn.active.clone();
    active
        .spawn(poll(turn, directory, name, saved, Some(host)))
        .await
        .map_err(string)?
}

pub(crate) fn recover(chat: &crate::chat::Chat) -> io::Result<()> {
    let state = chat.state();
    let owner = chat.owner();
    let directory = match owner.directory().child(STORE.as_ref()) {
        Ok(handle) => handle,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut records = Vec::new();
    for name in directory.entries()? {
        if Path::new(&name).extension() != Some("json".as_ref()) {
            continue;
        }
        let Some(saved) = read_file::<Saved>(&directory, &name)? else {
            continue;
        };
        records.push((name, saved));
    }
    let mut pending = Vec::new();
    for (name, saved) in records {
        let turn = Turn {
            owner: owner.clone(),
            state: state.to_owned(),
            workspace: saved.workspace.clone(),
            session: saved.session.clone(),
            send: saved.send,
            change: chat.changed.clone(),
            active: chat.plugins_active.clone(),
            shutdown: chat.shutdown.clone(),
        };
        // Persist first, then replay the last durable observation. The conversation folds
        // by task id, so a crash between the two commits does not lose a Task status.
        let _ = turn.append(Kind::Task(saved.shown.clone()));
        if saved.native.status.is_terminal() {
            directory.remove(&name)?;
        } else {
            pending.push((turn, name, saved));
        }
    }
    for (turn, name, saved) in pending {
        let directory = directory.clone();
        chat.plugins_active.spawn(async move {
            let _ = poll(turn, directory, name, saved, None).await;
        });
    }
    Ok(())
}

async fn poll(
    turn: Turn,
    directory: PinnedDir,
    name: OsString,
    saved: Saved,
    host: Option<Arc<Host>>,
) -> Result<CallToolResult, String> {
    let stop = turn.shutdown.clone();
    tokio::select! {
        () = stop.cancelled() => Err("Chat daemon stopped; the next daemon will continue following the MCP Task.".into()),
        result = drive(turn, directory, name, saved, host) => result,
    }
}

async fn drive(
    turn: Turn,
    directory: PinnedDir,
    name: OsString,
    mut saved: Saved,
    mut host: Option<Arc<Host>>,
) -> Result<CallToolResult, String> {
    let mut answered = BTreeSet::new();
    let mut result = loop {
        let elapsed = saved
            .native
            .ttl_ms
            .map(Duration::from_millis)
            .and_then(|ttl| {
                let created = time::OffsetDateTime::parse(
                    &saved.native.created_at,
                    &time::format_description::well_known::Rfc3339,
                )
                .ok()?;
                Some(time::OffsetDateTime::now_utc() - created >= ttl)
            })
            .unwrap_or(false);
        if elapsed {
            break Err("The MCP Task expired on its server.".into());
        }
        let plugin = match &host {
            Some(host) => host.clone(),
            None => match Host::connect(&turn, &saved.plugin).await {
                Ok(connected) => {
                    let connected = Arc::new(connected);
                    host = Some(connected.clone());
                    connected
                }
                Err(_) => {
                    tokio::time::sleep(RETRY).await;
                    continue;
                }
            },
        };
        let interval = saved
            .native
            .poll_interval_ms
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_POLL)
            .max(MIN_POLL);
        tokio::time::sleep(interval).await;
        let reply = tokio::time::timeout(
            EXCHANGE_LIMIT,
            plugin
                .service
                .get_task(GetTaskParams::new(saved.native.task_id.clone())),
        )
        .await;
        let reply = match reply {
            Ok(Ok(reply)) => reply,
            Ok(Err(super::ServiceError::McpError(error))) => {
                break Err(format!("MCP Task unavailable: {}", error.message));
            }
            _ => {
                host = None;
                continue;
            }
        };
        if reply.task.task.task_id != saved.native.task_id {
            break Err("MCP returned another task's status.".into());
        }
        saved.native = sanitize(&crate::inventory(&turn.state), reply.task.task)?;
        let next = crate::inventory(&turn.state);
        let mut shown = saved.shown.clone();
        shown.status = status(saved.native.status);
        shown.message = saved.native.status_message.clone();
        for link in links(reply.meta.as_ref(), &[]) {
            if !shown.links.contains(&link) {
                shown.links.push(link);
            }
        }
        let finished = match reply.task.payload {
            TaskPayload::Working => None,
            TaskPayload::InputRequired { input_requests } => {
                let mut responses = model::InputResponses::new();
                for (id, request) in input_requests {
                    if answered.contains(&id) {
                        continue;
                    }
                    match request {
                        InputRequest::ListRoots(_) => {
                            let uri =
                                artifactize_chat_client::platform::directory_url(&turn.workspace)
                                    .ok_or("Invalid MCP workspace root.")?;
                            responses
                                .insert(id, serde_json::json!({"roots":[{"uri":uri.as_str()}]}));
                        }
                        InputRequest::Elicitation(_) => {
                            responses.insert(id, serde_json::json!({"action":"decline"}));
                        }
                        _ => {}
                    }
                }
                if !responses.is_empty() {
                    let keys: Vec<_> = responses.keys().cloned().collect();
                    if matches!(
                        tokio::time::timeout(
                            EXCHANGE_LIMIT,
                            plugin.service.update_task(UpdateTaskParams::new(
                                saved.native.task_id.clone(),
                                responses
                            ))
                        )
                        .await,
                        Ok(Ok(()))
                    ) {
                        answered.extend(keys);
                    }
                }
                None
            }
            TaskPayload::Completed { result } => Some(
                serde_json::from_value::<CallToolResult>(serde_json::Value::Object(result))
                    .map_err(string),
            ),
            TaskPayload::Failed { error } => Some(Err(error
                .get("message")
                .and_then(|message| message.as_str())
                .unwrap_or("The MCP Task failed.")
                .to_owned())),
            TaskPayload::Cancelled => Some(Err("The MCP server cancelled the Task.".into())),
            _ => Some(Err("Unrecognized MCP Task state.".into())),
        };
        if let Some(Ok(result)) = &finished {
            for link in links(result.meta.as_ref(), &result.content) {
                if !shown.links.contains(&link) {
                    shown.links.push(link);
                }
            }
            shown.result =
                Some(serde_json::to_string(&sanitize(&next, result.clone())?).map_err(string)?);
        }
        let shown = sanitize(&next, shown)?;
        if shown != saved.shown {
            saved.shown = shown;
            save_file(&directory, &name, &saved).map_err(string)?;
            turn.append(Kind::Task(saved.shown.clone()))?;
        }
        if let Some(finished) = finished {
            break finished;
        }
    };
    if !saved.native.status.is_terminal() {
        saved.native.status = model::TaskStatus::Failed;
        saved.shown.status = TaskStatus::Failed;
        saved.shown.message = result.as_ref().err().cloned();
        saved.shown = sanitize(&crate::inventory(&turn.state), saved.shown)?;
        save_file(&directory, &name, &saved).map_err(string)?;
        turn.append(Kind::Task(saved.shown.clone()))?;
    }
    directory.remove(&name).map_err(string)?;
    let inventory = crate::inventory(&turn.state);
    if let Err(error) = &mut result {
        *error = inventory.scrub(error);
    }
    result.and_then(|result| sanitize(&inventory, result))
}

fn status(status: model::TaskStatus) -> TaskStatus {
    match status {
        model::TaskStatus::Working => TaskStatus::Working,
        model::TaskStatus::InputRequired => TaskStatus::InputRequired,
        model::TaskStatus::Completed => TaskStatus::Completed,
        model::TaskStatus::Failed => TaskStatus::Failed,
        model::TaskStatus::Cancelled => TaskStatus::Cancelled,
        _ => TaskStatus::Failed,
    }
}
