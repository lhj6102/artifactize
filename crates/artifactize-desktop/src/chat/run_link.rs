//! Run references in a conversation (DS-RUN-REFERENCE). The Chat daemon relays the links a
//! tool returns without reading them; recognising a link to an Artifactize Run is this app's
//! job, and the Run behind it is read through the Verify library.
use artifactize_chat_client::Block;
use artifactize_core::types::RunId;
use serde_json::Value;
use std::path::Path;

use super::{ChatRun, ChatRunState};

/// How `artifactize mcp` names a Run in the links it returns.
const RUN_LINK: &str = "artifactize:run/";

/// The Run a link names, if it names one.
pub(super) fn linked(uri: &str) -> Option<RunId> {
    uri.strip_prefix(RUN_LINK)?.parse().ok()
}

/// The Runs `block` refers to, in its order: the links of a Task or of a tool's result, and
/// the `{run}` a completed Task's result carries.
pub(super) fn runs(block: &Block) -> Vec<RunId> {
    let mut found = Vec::new();
    let mut add = |run: Option<RunId>| {
        if let Some(run) = run
            && !found.contains(&run)
        {
            found.push(run);
        }
    };
    match block {
        Block::Task { task } => {
            for link in &task.links {
                add(linked(&link.uri));
            }
            if let Some(result) = task.result.as_deref().and_then(json) {
                for uri in resource_links(&result) {
                    add(linked(uri));
                }
                add(result["structuredContent"]["run"]
                    .as_str()
                    .and_then(|run| run.parse().ok()));
            }
        }
        Block::Links { links } => {
            for link in links {
                add(linked(&link.uri));
            }
        }
        Block::Tool {
            result: Some(result),
            ..
        } => {
            if let Some(output) = json(&result.output) {
                for uri in resource_links(&output) {
                    add(linked(uri));
                }
            }
        }
        _ => {}
    }
    found
}

fn json(text: &str) -> Option<Value> {
    serde_json::from_str(text).ok()
}

/// The URIs of an MCP tool result's `resource_link` content.
fn resource_links(result: &Value) -> impl Iterator<Item = &str> {
    result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "resource_link")
        .filter_map(|block| block["uri"].as_str())
}

/// The Run `run` of the Verify state `state` as its reference shows it; a Run this state
/// cannot read shows its ID alone.
pub(super) async fn card(state: &Path, run: RunId) -> ChatRun {
    match artifactize_core::runs::reference(state, &run).await {
        Ok(reference) => ChatRun {
            id: run.into(),
            state: Some(reference.state.into()),
            failed: reference.failed.iter().map(ToString::to_string).collect(),
            waiting: reference.waiting.iter().map(ToString::to_string).collect(),
        },
        Err(_) => ChatRun {
            id: run.into(),
            state: None::<ChatRunState>,
            failed: Vec::new(),
            waiting: Vec::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use artifactize_chat_client::{Link, Task, TaskStatus, ToolKind, ToolResult, ToolStatus};

    fn run(id: &str) -> RunId {
        id.parse().unwrap()
    }

    #[test]
    fn a_run_is_recognised_in_task_links_results_and_tool_results_but_not_elsewhere() {
        let working = Block::Task {
            task: Task {
                id: "task".into(),
                tool: "artifactize__verify".into(),
                status: TaskStatus::Working,
                message: None,
                links: vec![
                    Link {
                        uri: "https://example.test/run/elsewhere".into(),
                        label: None,
                    },
                    Link {
                        uri: "artifactize:run/run-live".into(),
                        label: Some("Run run-live".into()),
                    },
                ],
                result: None,
            },
        };
        assert_eq!(runs(&working), [run("run-live")]);
        let completed = Block::Task {
            task: Task {
                status: TaskStatus::Completed,
                links: Vec::new(),
                result: Some(
                    r#"{"structuredContent":{"run":"run-done","outcome":"GREEN"}}"#.into(),
                ),
                ..match working {
                    Block::Task { task } => task,
                    _ => unreachable!(),
                }
            },
        };
        assert_eq!(runs(&completed), [run("run-done")]);
        let tool = Block::Tool {
            call_id: None,
            name: "artifactize__verify".into(),
            plugin_name: Some("artifactize".into()),
            tool_name: Some("verify".into()),
            title: None,
            arguments: "{}".into(),
            result: Some(ToolResult {
                output: r#"{"content":[{"type":"resource_link","uri":"artifactize:run/run-tool","name":"run-tool"}]}"#.into(),
                failed: Some(false),
                exit_code: None,
                omitted_lines: 0,
                output_truncated: false,
            }),
            tool_kind: ToolKind::Other,
            status: ToolStatus::Completed,
            summary: String::new(),
            locations: Vec::new(),
            diff: None,
        };
        assert_eq!(runs(&tool), [run("run-tool")]);
        assert!(
            runs(&Block::Text {
                text: "artifactize:run/run-text".into()
            })
            .is_empty()
        );
        assert_eq!(linked("artifactize:run/../escape"), None);
    }
}
