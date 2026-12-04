use super::*;
use crate::{
    acp::{PermissionOption, PermissionOptionKind, PermissionStatus},
    chat::{ToolKind, ToolResult, TurnState},
};

#[test]
fn handoff_includes_prose_and_completed_tool_summaries_but_excludes_thoughts_diffs_and_permissions()
{
    let turns = vec![Turn {
        attachments: Vec::new(),
        user: "Fix checkout rounding".into(),
        blocks: vec![
            Block::Thought {
                text: "secret internal thought".into(),
            },
            Block::Tool {
                call_id: Some("c1".into()),
                plugin_name: None,
                tool_name: None,
                name: "edit".into(),
                title: Some("Edit total.ts".into()),
                arguments: "{\"raw\":\"huge\"}".into(),
                result: Some(ToolResult {
                    output: "raw verbose output".into(),
                    failed: Some(false),
                    exit_code: Some(0),
                    omitted_lines: 0,
                    output_truncated: false,
                }),
                tool_kind: ToolKind::Edit,
                status: ToolStatus::Completed,
                summary: "Edited checkout/total.ts +2 -1".into(),
                locations: Vec::new(),
                content: vec![artifactize_chat_client::ToolContent::Diff(
                    artifactize_chat_client::ToolDiff {
                        path: "checkout/total.ts".into(),
                        old_text: Some("old diff secret".into()),
                        new_text: "new diff secret".into(),
                        truncated: false,
                    },
                )],
            },
            Block::Permission {
                permission_id: "p1".into(),
                title: "Allow shell".into(),
                tool_kind: ToolKind::Command,
                summary: "rm -rf".into(),
                detail: Some("perm detail".into()),
                options: vec![PermissionOption {
                    option_id: "allow".into(),
                    name: "Allow once".into(),
                    kind: PermissionOptionKind::AllowOnce,
                    persists_in_agent_settings: false,
                }],
                status: PermissionStatus::Delivered,
                selected_option_id: Some("allow".into()),
                call_id: None,
                content: Vec::new(),
            },
            Block::Text {
                text: "Moved rounding after discount.".into(),
            },
        ],
        state: TurnState::Completed,
    }];

    let handoff = build_handoff(&turns, None, Path::new("/repo")).unwrap();
    assert!(handoff.contains("Fix checkout rounding"));
    assert!(handoff.contains("Edited checkout/total.ts +2 -1"));
    assert!(handoff.contains("Moved rounding after discount."));
    assert!(!handoff.contains("secret internal thought"));
    assert!(!handoff.contains("raw verbose output"));
    assert!(!handoff.contains("old diff secret"));
    assert!(!handoff.contains("perm detail"));
    assert!(handoff.len() <= HANDOFF_MAX_BYTES);
}

#[test]
fn handoff_respects_128_kib_cap_keeping_newest_turns() {
    let large_text = "x".repeat(40 * 1024);
    let turns: Vec<Turn> = (1..=6)
        .map(|i| Turn {
            attachments: Vec::new(),
            user: format!("Prompt {i}"),
            blocks: vec![Block::Text {
                text: format!("Answer {i}: {large_text}"),
            }],
            state: TurnState::Completed,
        })
        .collect();
    let handoff = build_handoff(&turns, None, Path::new("/repo")).unwrap();
    assert!(handoff.len() <= HANDOFF_MAX_BYTES);
    assert!(handoff.contains("Prompt 6"));
    assert!(!handoff.contains("Prompt 1"));
}

#[test]
fn single_oversized_turn_is_truncated_and_preserved_within_128_kib() {
    let huge = "y".repeat(200 * 1024);
    let turns = vec![Turn {
        attachments: Vec::new(),
        user: "Explain the diff".into(),
        blocks: vec![Block::Text { text: huge }],
        state: TurnState::Completed,
    }];
    let handoff = build_handoff(&turns, None, Path::new("/repo")).unwrap();
    assert!(handoff.len() <= HANDOFF_MAX_BYTES);
    assert!(handoff.contains("Explain the diff"), "{handoff}");
    assert!(handoff.contains("yyy"));
}
