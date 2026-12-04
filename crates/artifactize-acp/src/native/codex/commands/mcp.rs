use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use super::{Client, rpc};

/// Ask for compact pages of tool inventories, not full resource catalogs.
const PAGE_SIZE: usize = 25;
/// Bound time and output even if the server produces unending distinct cursors.
const MAX_PAGES: usize = 8;
/// Only a brief diagnostic belongs in the list; full server errors can be large.
const ERROR_CHARS: usize = 160;

pub(super) async fn read<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    client: &mut Client<'_, R, W>,
) -> rpc::Result<String> {
    let mut servers = Vec::new();
    let mut cursor = None;
    let mut seen = HashSet::new();
    for _ in 0..MAX_PAGES {
        let page: Page = client.call("mcpServerStatus/list", json!({
            "threadId": client.session.id, "detail": "toolsAndAuthOnly", "cursor": cursor, "limit": PAGE_SIZE,
        })).await?;
        let remaining = MAX_PAGES * PAGE_SIZE - servers.len();
        let page_truncated = page.data.len() > remaining;
        servers.extend(page.data.into_iter().take(remaining));
        if page_truncated {
            break;
        }
        let Some(next) = page.next_cursor.filter(|next| seen.insert(next.clone())) else {
            return Ok(format_servers(&servers));
        };
        cursor = Some(next);
    }
    Ok(format!(
        "{}\n\nMore servers may be configured.",
        format_servers(&servers)
    ))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    data: Vec<Server>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Server {
    name: String,
    #[serde(default)]
    runtime_status: Option<Connection>,
    #[serde(default)]
    tools: serde_json::Map<String, Value>,
    tools_error: Option<String>,
    auth_status: Option<String>,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Connection {
    Connected,
    Starting,
    NotStarted,
    AuthenticationRequired,
    Failed,
    Cancelled,
    Disabled,
    #[default]
    #[serde(other)]
    Unknown,
}

impl Connection {
    fn label(self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::Starting => "Connecting",
            Self::NotStarted => "Not started",
            Self::AuthenticationRequired => "Needs authentication",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Disabled => "Disabled",
            Self::Unknown => "Unknown",
        }
    }
}

fn format_servers(servers: &[Server]) -> String {
    if servers.is_empty() {
        return "No MCP servers are configured.".into();
    }
    use Connection::*;
    let groups = [
        Connected,
        Starting,
        NotStarted,
        AuthenticationRequired,
        Failed,
        Cancelled,
        Disabled,
        Unknown,
    ]
    .map(|status| {
        (
            status,
            servers
                .iter()
                .filter(|s| s.runtime_status.unwrap_or_default() == status)
                .collect::<Vec<_>>(),
        )
    });
    let counts: Vec<_> = groups
        .iter()
        .filter(|(_, group)| !group.is_empty())
        .map(|(status, group)| format!("{} {}", group.len(), status.label().to_lowercase()))
        .collect();
    let mut lines = vec![format!(
        "**MCP servers:** {} ({})",
        servers.len(),
        counts.join(", ")
    )];
    for (status, group) in groups.into_iter().filter(|(_, group)| !group.is_empty()) {
        lines.push(String::new());
        lines.push(format!("**{}**", status.label()));
        lines.extend(group.into_iter().map(|server| server.line(status)));
    }
    lines.join("\n")
}

impl Server {
    fn line(&self, status: Connection) -> String {
        let name = self.name.split_whitespace().collect::<Vec<_>>().join(" ");
        let fence = "`".repeat(name.split(|c| c != '`').map(str::len).max().unwrap_or(0) + 1);
        let pad = if name.starts_with('`') || name.ends_with('`') {
            " "
        } else {
            ""
        };
        let mut line = format!("- {fence}{pad}{name}{pad}{fence}");
        let mut detail = Vec::new();
        let count = self.tools.len();
        if status == Connection::Connected || count > 0 {
            let unit = if count == 1 { "tool" } else { "tools" };
            detail.push(format!("{count} {unit}"));
        }
        if status == Connection::AuthenticationRequired
            || self.auth_status.as_deref() == Some("notLoggedIn") && status != Connection::Disabled
        {
            detail.push("not signed in".to_owned());
        }
        if let Some(error) = &self.tools_error {
            let error: String = error
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(ERROR_CHARS)
                .collect();
            if !error.is_empty() {
                detail.push(escape_markdown(&error));
            }
        }
        if !detail.is_empty() {
            line.push_str(": ");
            line.push_str(&detail.join("; "));
        }
        line
    }
}

fn escape_markdown(text: &str) -> String {
    let mut escaped = String::new();
    for c in text.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '~') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}
