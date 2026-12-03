//! Both the older TodoWrite checklist and the newer headless Task tools become ACP plans.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};

use super::tool::ToolResult;
use crate::wire::{PERMISSION_DETAIL_BYTES, TURN_DISPLAY_EVENTS};

#[derive(Default)]
pub(crate) struct Plans {
    tasks: BTreeMap<String, Entry>,
}

pub(super) fn todo_write(name: &str, input: &Value) -> Option<Value> {
    if name != "TodoWrite" {
        return None;
    }
    let items = input.get("todos")?.as_array()?;
    let entries = items
        .iter()
        .take(TURN_DISPLAY_EVENTS)
        .filter_map(|item| {
            let content = item.get("content")?.as_str()?;
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending");
            Some(
                Entry {
                    content: bounded(content),
                    status: Status::parse(status),
                }
                .wire(),
            )
        })
        .collect::<Vec<_>>();
    Some(json!({"sessionUpdate": "plan", "entries": entries}))
}

#[derive(Clone, Copy)]
enum Status {
    Pending,
    InProgress,
    Completed,
}

impl Status {
    fn parse(status: &str) -> Self {
        match status {
            "in_progress" => Self::InProgress,
            "completed" => Self::Completed,
            _ => Self::Pending,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }
}

struct Entry {
    content: String,
    status: Status,
}

impl Entry {
    fn wire(&self) -> Value {
        json!({"content": self.content, "priority": "medium", "status": self.status.id()})
    }
}

pub(super) fn is_task(name: &str) -> bool {
    matches!(name, "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet")
}

pub(super) enum TaskChange {
    Create {
        subject: String,
    },
    Update {
        id: String,
        subject: Option<String>,
        status: Option<String>,
    },
    List,
    Other,
}

impl TaskChange {
    pub(super) fn new(name: &str, input: &Value) -> Self {
        let text = |field| input.get(field).and_then(Value::as_str).map(bounded);
        match name {
            "TaskCreate" => Self::Create {
                subject: text("subject").unwrap_or_default(),
            },
            "TaskUpdate" => text("taskId").map_or(Self::Other, |id| Self::Update {
                id,
                subject: text("subject"),
                status: text("status"),
            }),
            "TaskList" => Self::List,
            _ => Self::Other,
        }
    }
}

#[derive(Deserialize)]
struct Created {
    task: Task,
}

#[derive(Deserialize)]
struct Listed {
    tasks: Vec<Task>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Updated {
    success: bool,
    task_id: String,
}

#[derive(Deserialize)]
struct Task {
    id: String,
    subject: Option<String>,
    status: Option<String>,
}

impl Plans {
    pub(super) fn apply(
        &mut self,
        change: &TaskChange,
        result: &ToolResult,
        sidecar: Option<&Value>,
    ) -> Option<Value> {
        if result.failed {
            return None;
        }
        match change {
            TaskChange::Create { subject } => {
                let task = decoded::<Created>(sidecar, &result.text)
                    .map(|created| created.task)
                    .or_else(|| {
                        let (id, subject) = result
                            .text
                            .trim()
                            .strip_prefix("Task #")?
                            .split_once(" created successfully: ")?;
                        Some(Task {
                            id: id.into(),
                            subject: Some(subject.into()),
                            status: None,
                        })
                    })?;
                if self.tasks.len() >= TURN_DISPLAY_EVENTS {
                    return None;
                }
                self.tasks.insert(
                    bounded(&task.id),
                    Entry {
                        content: task
                            .subject
                            .as_deref()
                            .map_or_else(|| subject.clone(), bounded),
                        status: Status::Pending,
                    },
                );
            }
            TaskChange::Update {
                id,
                subject,
                status,
            } => {
                if decoded::<Updated>(sidecar, &result.text)
                    .is_some_and(|reply| !reply.success || reply.task_id != *id)
                {
                    return None;
                }
                if status.as_deref() == Some("deleted") {
                    self.tasks.remove(id)?;
                } else {
                    let entry = self.tasks.get_mut(id)?;
                    if let Some(subject) = subject {
                        entry.content.clone_from(subject);
                    }
                    if let Some(status) = status {
                        entry.status = Status::parse(status);
                    }
                }
            }
            TaskChange::List => {
                let Listed { tasks } = decoded(sidecar, &result.text)?;
                self.tasks = tasks
                    .into_iter()
                    .take(TURN_DISPLAY_EVENTS)
                    .filter_map(|task| {
                        Some((
                            bounded(&task.id),
                            Entry {
                                content: bounded(task.subject.as_deref()?),
                                status: Status::parse(task.status.as_deref().unwrap_or("pending")),
                            },
                        ))
                    })
                    .collect();
            }
            TaskChange::Other => return None,
        }
        let entries: Vec<_> = self.tasks.values().map(Entry::wire).collect();
        Some(json!({"sessionUpdate": "plan", "entries": entries}))
    }
}

fn decoded<T: serde::de::DeserializeOwned>(sidecar: Option<&Value>, text: &str) -> Option<T> {
    sidecar
        .and_then(|value| T::deserialize(value).ok())
        .or_else(|| serde_json::from_str(text).ok())
}

fn bounded(text: &str) -> String {
    // Plans may hold more than one entry. Bound retained labels separately from the
    // permission detail limit to keep a full snapshot within one ACP frame.
    const LABEL_BYTES: usize = PERMISSION_DETAIL_BYTES / 16;
    text[..text.floor_char_boundary(LABEL_BYTES)].to_owned()
}
