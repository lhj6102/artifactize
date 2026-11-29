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

/// The Runs `block` refers to, in order, from relayed links or an MCP result.
pub(super) fn runs(block: &Block) -> Vec<RunId> {
    let mut found = Vec::new();
    let mut add = |run| {
        if !found.contains(&run) {
            found.push(run);
        }
    };
    match block {
        Block::Task { task } => {
            task.links
                .iter()
                .filter_map(|link| linked(&link.uri))
                .for_each(&mut add);
            if let Some(result) = &task.result {
                add_result_runs(result, add);
            }
        }
        Block::Links { links } => links
            .iter()
            .filter_map(|link| linked(&link.uri))
            .for_each(add),
        Block::Tool {
            result: Some(result),
            ..
        } => add_result_runs(&result.output, add),
        _ => {}
    }
    found
}

/// A Task's result and an ordinary tool result carry the same typed Run reference.
/// A result without a usable typed reference can still link to Runs in its content.
fn add_result_runs(text: &str, mut add: impl FnMut(RunId)) {
    let Ok(result) = serde_json::from_str::<Value>(text) else {
        return;
    };
    if let Some(run) = result["structuredContent"]["run"]
        .as_str()
        .and_then(|run| run.parse().ok())
    {
        add(run);
        return;
    }
    result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "resource_link")
        .filter_map(|block| linked(block["uri"].as_str()?))
        .for_each(add);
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
    fn a_run_is_recognised_in_task_links_and_results_but_not_conversation_text() {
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
        assert!(
            runs(&Block::Text {
                text: "artifactize:run/run-text".into()
            })
            .is_empty()
        );
        assert_eq!(linked("artifactize:run/../escape"), None);
    }

    fn tool(output: &str) -> Block {
        Block::Tool {
            call_id: None,
            name: "artifactize__verify".into(),
            plugin_name: Some("artifactize".into()),
            tool_name: Some("verify".into()),
            title: None,
            arguments: "{}".into(),
            result: Some(ToolResult {
                output: output.into(),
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
        }
    }

    #[test]
    fn an_ordinary_verify_result_needs_only_the_typed_run() {
        let result = tool(r#"{"structuredContent":{"run":"run-tool"}}"#);
        assert_eq!(runs(&result), [run("run-tool")]);
    }

    #[test]
    fn result_resource_links_are_a_fallback_for_the_typed_run() {
        let mut result = serde_json::json!({
            "content": [{"type": "resource_link", "uri": "artifactize:run/run-link", "name": "run-link"}]
        });
        assert_eq!(runs(&tool(&result.to_string())), [run("run-link")]);
        result["structuredContent"] = serde_json::json!({"run": "run-typed"});
        assert_eq!(runs(&tool(&result.to_string())), [run("run-typed")]);
        result["structuredContent"]["run"] = serde_json::json!("../escape");
        assert_eq!(runs(&tool(&result.to_string())), [run("run-link")]);
    }
}
