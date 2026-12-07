//! Run references in a conversation (DS-RUN-REFERENCE). The Chat daemon relays the links a
//! tool returns without reading them; recognising a link to an Artifactize Run is this app's
//! job, and the Run behind it is read through the Verify library.
use artifactize_chat_client::{self as client, Block};
use artifactize_core::types::RunId;
use serde_json::Value;
use std::path::Path;

use super::{ChatRun, ChatRunState, verify_tool};

/// How `artifactize mcp` names a Run in the links it returns.
const RUN_LINK: &str = "artifactize:run/";

/// The Run a link names, if it names one.
pub(super) fn linked(uri: &str) -> Option<RunId> {
    uri.strip_prefix(RUN_LINK)?.parse().ok()
}

/// The typed Run named by a Verify tool's request, even before the tool replies.
pub(super) fn requested_run(arguments: &str) -> Option<RunId> {
    #[derive(serde::Deserialize)]
    struct Arguments {
        run: RunId,
    }
    serde_json::from_str::<Arguments>(arguments)
        .ok()
        .map(|args| args.run)
}

/// The Runs `block` refers to, in order, from relayed links or an MCP result.
/// Verify sends a Run resource link in the Task's initial `_meta.links` and its completed
/// result's `content`. The Chat daemon relays both through `client::Task::links` (CD-TASKS),
/// so the desktop can show the Run before the Task completes without reading Verify metadata.
pub(super) fn runs(block: &Block) -> Vec<RunId> {
    let mut found = Vec::new();
    let mut add = |run| {
        if !found.contains(&run) {
            found.push(run);
        }
    };
    match block {
        Block::Task {
            task: client::Task { links, .. },
        }
        | Block::Links { links } => links
            .iter()
            .filter_map(|link| linked(&link.uri))
            .for_each(add),
        Block::Tool {
            plugin_name,
            tool_name,
            result,
            content,
            ..
        } => {
            // A structured resource link names itself. Only an attributed Verify tool
            // may supply a Run by its JSON output, which doesn't carry typed identity.
            let attributed = verify_tool(plugin_name.as_deref(), tool_name.as_deref()).is_some();
            if attributed && let Some(result) = result {
                add_result_runs(&result.output, &mut add);
            }
            for item in content {
                match item {
                    client::ToolContent::Content {
                        content: client::ContentBlock::ResourceLink(link),
                    } => {
                        if let Some(run) = linked(&link.uri) {
                            add(run);
                        }
                    }
                    client::ToolContent::Content {
                        content: client::ContentBlock::Text { text, .. },
                    } if attributed => {
                        add_result_runs(text, &mut add);
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    found
}

/// The Artifactize plugin can return a typed Run reference in a Verify tool's result.
/// A result without a usable typed reference can still link to Runs in its content.
fn add_result_runs(text: &str, add: &mut impl FnMut(RunId)) {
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
    fn a_run_is_recognised_in_task_links_but_not_unattributed_output() {
        let task = Task {
            id: "task".into(),
            tool: "verify".into(),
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
        };
        assert_eq!(runs(&Block::Task { task: task.clone() }), [run("run-live")]);
        let completed = Task {
            status: TaskStatus::Completed,
            result: Some(r#"{"structuredContent":{"run":"run-not-linked"}}"#.into()),
            ..task
        };
        assert_eq!(runs(&Block::Task { task: completed }), [run("run-live")]);
        assert!(
            runs(&Block::Text {
                text: "artifactize:run/run-text".into()
            })
            .is_empty()
        );
        assert_eq!(linked("artifactize:run/../escape"), None);
    }

    fn tool_result(plugin: Option<&str>, tool: &str, output: &str) -> Block {
        Block::Tool {
            call_id: None,
            name: "artifactize__verify".into(),
            plugin_name: plugin.map(str::to_owned),
            tool_name: Some(tool.into()),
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
            content: Vec::new(),
        }
    }

    #[test]
    fn a_relayed_verify_names_its_run_in_its_content() {
        let mut relayed = tool_result(Some("artifactize"), "verify", "");
        let Block::Tool {
            result, content, ..
        } = &mut relayed
        else {
            unreachable!()
        };
        *result = None;
        content.push(client::ToolContent::Content {
            content: client::ContentBlock::Text {
                text: r#"{"structuredContent":{"run":"run-relayed"}}"#.into(),
                truncated: false,
            },
        });
        assert_eq!(runs(&relayed), [run("run-relayed")]);
    }

    #[test]
    fn a_typed_tool_link_names_its_run_independently_of_the_adapter_title() {
        let mut call = tool_result(None, "verify", "");
        let Block::Tool { title, content, .. } = &mut call else {
            unreachable!()
        };
        *title = Some("Artifactize · verify".into());
        content.push(client::ToolContent::Content {
            content: client::ContentBlock::ResourceLink(Link {
                uri: "artifactize:run/run-typed-link".into(),
                label: None,
            }),
        });
        assert_eq!(runs(&call), [run("run-typed-link")]);
    }

    fn tool(output: &str) -> Block {
        tool_result(Some("artifactize"), "verify", output)
    }

    #[test]
    fn only_the_recorded_verify_tools_can_supply_a_typed_run() {
        let output = r#"{"structuredContent":{"run":"run-unrelated"}}"#;
        for (plugin, name) in [
            (Some("other"), "verify"),
            (Some("artifactize"), "status"),
            (None, "verify"),
        ] {
            assert!(runs(&tool_result(plugin, name, output)).is_empty());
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
