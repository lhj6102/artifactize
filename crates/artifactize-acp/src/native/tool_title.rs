//! Labels are display text, never tool identity or a source of permissions.

/// Claude and Pi qualify MCP calls in their native tool names.
pub(super) fn qualified_mcp(name: &str) -> Option<String> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then(|| mcp(server, tool))
}

/// Codex already reports the server and tool separately. Keep the tool name as the server
/// advertises it, but make its namespace read like a label.
pub(super) fn mcp(server: &str, tool: &str) -> String {
    let server = server
        .split(|ch: char| ch.is_whitespace() || ch == '-' || ch == '_')
        .filter_map(|word| {
            let mut chars = word.chars();
            let first = chars.next()?;
            Some(format!("{}{}", first.to_uppercase(), chars.as_str()))
        })
        .collect::<Vec<_>>()
        .join(" ");
    let server = if server.is_empty() { "MCP" } else { &server };
    format!("{server} · {tool}")
}
