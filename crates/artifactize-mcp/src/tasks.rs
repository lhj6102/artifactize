//! A stdio connection owns Task handles, never the Runs they refer to.
use crate::response::{self, encode};
use artifactize_core::{
    auth::{self, ManagedSecrets},
    runs::{
        self,
        links::{Linked, Links},
    },
    types::RunId,
    verify_tools::ActionWait,
};
use rmcp::{ErrorData, RoleServer, model::*, service::Peer};
use std::{collections::HashMap, sync::Arc, time::Duration};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{sync::Mutex, time::Instant};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

/// Retain a terminal presentation for follow-up polls without growing forever on live hosts.
const RETENTION: Duration = Duration::from_secs(60 * 60);
/// A host that needs faster Run updates can use the bounded `run_show` operation.
const POLL_INTERVAL_MS: u64 = 1_000;
/// Task metadata is separate from the standard SEP-2663 lifecycle fields.
const RUN_REFERENCE: &str = "dev.artifactize/run";

type Entry = Arc<Mutex<Binding>>;

#[derive(Clone, Default)]
pub(super) struct Tasks {
    entries: Arc<Mutex<HashMap<String, Entry>>>,
    shutdown: CancellationToken,
    observers: TaskTracker,
}

struct Binding {
    observation: Observation,
    run: RunId,
    task: Task,
    created: Instant,
    state: TaskState,
}

enum Observation {
    Settlement(runs::Context),
    Action(CancellationToken),
}

enum TaskState {
    Working,
    Terminal {
        payload: TaskPayload,
        expires: Instant,
    },
}

impl Tasks {
    pub(super) async fn create(
        &self,
        context: runs::Context,
        run: RunId,
        secrets: &ManagedSecrets,
    ) -> CreateTaskResult {
        let links = Links::current(&context, &run).await;
        self.insert(run, Observation::Settlement(context), secrets, links)
            .await
            .0
    }

    pub(super) async fn watch_action(
        &self,
        context: runs::Context,
        wait: ActionWait,
        secrets: &ManagedSecrets,
        peer: Peer<RoleServer>,
    ) -> CreateTaskResult {
        let run = wait.run.clone();
        let cancel = self.shutdown.child_token();
        let (handle, entry) = self
            .insert(
                run.clone(),
                Observation::Action(cancel.clone()),
                secrets,
                Links::current(&context, &run).await,
            )
            .await;
        self.observers.spawn(async move {
            let result = wait
                .wait(&context, runs::ActionWaitBound::Task, cancel.clone())
                .await;
            if cancel.is_cancelled() {
                return;
            }
            let payload = complete(&context, &run, result.map_err(|error| error.to_string()));
            let detail = {
                let mut binding = entry.lock().await;
                if !matches!(binding.state, TaskState::Working) {
                    return;
                }
                binding.finish(payload);
                binding.detail()
            };
            // tasks/get can retrieve the same payload even if the host doesn't consume notifications.
            let send = peer.send_notification(TaskStatusNotification::new(detail.into()).into());
            tokio::select! {
                _ = cancel.cancelled() => {},
                _ = send => {},
            }
        });
        handle
    }

    pub(super) fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    pub(super) async fn close(&self) {
        self.shutdown.cancel();
        self.observers.close();
        self.observers.wait().await;
    }

    async fn insert(
        &self,
        run: RunId,
        observation: Observation,
        secrets: &ManagedSecrets,
        links: Option<Links>,
    ) -> (CreateTaskResult, Entry) {
        let now = timestamp();
        let task = Task::new(
            uuid::Uuid::new_v4().to_string(),
            TaskStatus::Working,
            &now,
            &now,
        )
        .with_poll_interval_ms(POLL_INTERVAL_MS);
        let mut run_reference = serde_json::json!(Linked {
            value: serde_json::json!({RUN_REFERENCE: run, "links": [response::run_link(&run)]}),
            links: links.map(Links::preview),
        });
        secrets.scrub_json(&mut run_reference);
        let serde_json::Value::Object(meta) = run_reference else {
            unreachable!("Task metadata is an object")
        };
        let mut tasks = self.entries.lock().await;
        tasks.retain(|_, entry| entry.try_lock().map_or(true, |task| !task.expired()));
        let entry = Arc::new(Mutex::new(Binding {
            observation,
            run,
            task: task.clone(),
            created: Instant::now(),
            state: TaskState::Working,
        }));
        tasks.insert(task.task_id.clone(), entry.clone());
        (
            CreateTaskResult::new(task).with_meta(MetaObject(meta)),
            entry,
        )
    }

    async fn find(&self, id: &str) -> Result<Entry, ErrorData> {
        let mut tasks = self.entries.lock().await;
        tasks.retain(|_, entry| entry.try_lock().map_or(true, |task| !task.expired()));
        tasks
            .get(id)
            .cloned()
            .ok_or_else(|| ErrorData::invalid_params("Task not found in this connection.", None))
    }

    pub(super) async fn get(&self, id: &str) -> Result<GetTaskResult, ErrorData> {
        let entry = self.find(id).await?;
        let mut task = entry.lock().await;
        task.refresh().await;
        Ok(GetTaskResult::new(task.detail()))
    }

    pub(super) async fn cancel(&self, id: &str) -> Result<(), ErrorData> {
        let entry = self.find(id).await?;
        let mut task = entry.lock().await;
        task.refresh().await;
        if matches!(task.state, TaskState::Working) {
            if let Observation::Action(cancel) = &task.observation {
                cancel.cancel();
            }
            task.finish(TaskPayload::Cancelled);
        }
        Ok(())
    }

    pub(super) async fn update(&self, id: &str) -> Result<(), ErrorData> {
        // There is no in-Task input. The extension ignores unknown response keys.
        self.find(id).await.map(|_| ())
    }
}

impl Binding {
    fn expired(&self) -> bool {
        matches!(self.state, TaskState::Terminal { expires, .. } if expires <= Instant::now())
    }

    fn finish(&mut self, payload: TaskPayload) {
        let now = Instant::now();
        let expires = now + RETENTION;
        self.task.last_updated_at = timestamp();
        self.task.ttl_ms = u64::try_from((expires - self.created).as_millis()).ok();
        self.task.poll_interval_ms = None;
        self.state = TaskState::Terminal { payload, expires };
    }

    async fn refresh(&mut self) {
        if !matches!(self.state, TaskState::Working) {
            return;
        }
        let Observation::Settlement(context) = &self.observation else {
            return;
        };
        let Some(completion) = runs::completion(context, &self.run).await.transpose() else {
            return;
        };
        let links = Links::current(context, &self.run).await.map(Links::preview);
        self.finish(complete(
            context,
            &self.run,
            completion.map(|value| Linked { value, links }),
        ));
    }

    fn detail(&self) -> DetailedTask {
        let payload = match &self.state {
            TaskState::Working => TaskPayload::Working,
            TaskState::Terminal { payload, .. } => payload.clone(),
        };
        DetailedTask::new(self.task.clone(), payload)
    }
}

fn complete<T: serde::Serialize>(
    context: &runs::Context,
    run: &RunId,
    operation: Result<T, String>,
) -> TaskPayload {
    let result = auth::managed_secrets(Some(context.state()), Some(context.repo()))
        .map_err(response::credential_inventory_error)
        .and_then(|secrets| match operation {
            Ok(output) => encode(Ok(output), &secrets)
                .map(|result| response::with_run_link(result, run))
                .and_then(response::object),
            Err(error) => Err(ErrorData::internal_error(
                secrets.diagnostic(&error, response::ERROR_CHARS),
                None,
            )),
        });
    match result {
        Ok(result) => TaskPayload::Completed { result },
        Err(error) => TaskPayload::Failed {
            error: response::object(error).expect("JSON-RPC errors are objects"),
        },
    }
}

fn timestamp() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .expect("the current time is RFC 3339")
}
