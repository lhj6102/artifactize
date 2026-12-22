use super::*;
use serde_json::json;

fn tool(name: String) -> ToolDefinition {
    ToolDefinition {
        name,
        description: "Read a file.".into(),
        parameters: json!({"type": "object"}),
    }
}

#[test]
fn every_tool_is_offered_under_a_name_the_cli_passes_on() {
    let long = "x".repeat(100);
    let declared: Vec<String> = [
        "files_read_rules".into(),
        format!("files_read_{long}_a"),
        format!("files_read_{long}_b"),
        // The name the first long one would get.
        format!("files_read_{}_1", "x".repeat(37)),
    ]
    .into();
    let tools: Vec<ToolDefinition> = declared.iter().cloned().map(tool).collect();
    let names = Names::new(&tools);
    let offered: HashSet<&str> = names
        .offered
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(offered.len(), tools.len());
    for (tool, own) in names.offered.iter().zip(&declared) {
        let called = format!("mcp_{SERVER}_{}", tool.name);
        assert!(called.len() <= NAME_BYTES, "{called}");
        assert_eq!(names.called(&called), Some(own.as_str()));
        assert!(&tool.name == own || tool.description.contains(own.as_str()));
    }
}

#[test]
fn another_servers_tool_is_not_the_reviews() {
    let names = Names::new(&[tool("files_read_rules".into())]);
    assert_eq!(names.called("mcp_artifactize_files_read_rules"), None);
    assert_eq!(names.called("manage_task"), None);
}
