//! A stdio connection owns Task handles, never the Runs they refer to.
use crate::response::{self, encode};
use artifactize_core::{
    auth::{self, ManagedSecrets},
    runs,
    types::RunId,
};
use rmcp::{ErrorData, model::*};
use std::{collections::HashMap, sync::Arc, time::Duration};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{sync::Mutex, time::Instant};

/// Retain a terminal presentation for follow-up polls without growing forever on live hosts.
const RETENTION: Duration = Duration::from_secs(60 * 60);
/// A host that needs faster Run updates can use the bounded `run_show` operation.
const POLL_INTERVAL_MS: u64 = 1_000;
/// Task metadata is separate from the standard SEP-2663 lifecycle fields.
const RUN_REFERENCE: &str = "dev.artifactize/run";

type Entry = Arc<Mutex<Binding>>;

#[derive(Clone, Default)]
pub(super) struct Tasks(Arc<Mutex<HashMap<String, Entry>>>);

struct Binding {
    context: runs::Context,
    run: RunId,
    task: Task,
    created: Instant,
    state: TaskState,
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
        let now = timestamp();
        let task = Task::new(
            uuid::Uuid::new_v4().to_string(),
            TaskStatus::Working,
            &now,
            &now,
        )
        .with_poll_interval_ms(POLL_INTERVAL_MS);
        let mut run_reference =
            serde_json::json!({RUN_REFERENCE: run, "links": [response::run_link(&run)]});
        secrets.scrub_json(&mut run_reference);
        let serde_json::Value::Object(meta) = run_reference else {
            unreachable!("Task metadata is an object")
        };
        let mut tasks = self.0.lock().await;
        tasks.retain(|_, entry| entry.try_lock().map_or(true, |task| !task.expired()));
        tasks.insert(
            task.task_id.clone(),
            Arc::new(Mutex::new(Binding {
                context,
                run,
                task: task.clone(),
                created: Instant::now(),
                state: TaskState::Working,
            })),
        );
        CreateTaskResult::new(task).with_meta(MetaObject(meta))
    }

    async fn find(&self, id: &str) -> Result<Entry, ErrorData> {
        let mut tasks = self.0.lock().await;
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
        let Some(completion) = runs::completion(&self.context, &self.run).await.transpose() else {
            return;
        };
        let result = auth::managed_secrets(Some(self.context.state()), Some(self.context.repo()))
            .map_err(response::credential_inventory_error)
            .and_then(|secrets| match completion {
                Ok(outcome) => encode(Ok(outcome), &secrets)
                    .map(|result| response::with_run_link(result, &self.run))
                    .and_then(response::object),
                Err(error) => Err(ErrorData::internal_error(
                    secrets.diagnostic(&error, response::ERROR_CHARS),
                    None,
                )),
            });
        let payload = match result {
            Ok(result) => TaskPayload::Completed { result },
            Err(error) => TaskPayload::Failed {
                error: response::object(error).expect("JSON-RPC errors are objects"),
            },
        };
        self.finish(payload);
    }

    fn detail(&self) -> DetailedTask {
        let payload = match &self.state {
            TaskState::Working => TaskPayload::Working,
            TaskState::Terminal { payload, .. } => payload.clone(),
        };
        DetailedTask::new(self.task.clone(), payload)
    }
}

fn timestamp() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .expect("the current time is RFC 3339")
}
