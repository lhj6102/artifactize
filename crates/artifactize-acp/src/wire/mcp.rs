//! Only pass admitted, outside-workspace MCP launch configuration to an agent.

use std::path::Path;

use crate::{Problem, launcher::Sources, task::blocking};

use super::{Connection, McpServer};

impl Connection {
    pub(super) async fn checked_mcp_servers(
        &mut self,
        cwd: &Path,
        servers: &[McpServer],
    ) -> Result<Vec<McpServer>, Problem> {
        if servers.is_empty() {
            return Ok(Vec::new());
        }
        let cwd = cwd.to_owned();
        let mut servers = servers.to_vec();
        let failed = |error: &dyn std::fmt::Display| {
            Problem::Failed(self.redactor.redact_all(&error.to_string()))
        };
        blocking(move || {
            let sources = Sources::discover(Some(&cwd))?;
            for server in &mut servers {
                let McpServer::Stdio {
                    command, args, env, ..
                } = server
                else {
                    check_remote(server)?;
                    continue;
                };
                if !command.is_absolute() {
                    return Err("An ACP MCP command must be an absolute installed path.".into());
                }
                *command = sources.resolve(command)?;
                for arg in args {
                    sources.check_operands(&cwd, arg)?;
                }
                for env in env {
                    sources.check_environment(&cwd, &env.name, &env.value)?;
                }
            }
            Ok::<_, crate::LaunchError>(servers)
        })
        .await
        .map_err(|error| failed(&error))?
        .map_err(|error| failed(&error))
    }
}

fn check_remote(server: &McpServer) -> Result<(), crate::LaunchError> {
    use reqwest::header::{HeaderName, HeaderValue};
    let McpServer::Remote { url, headers, .. } = server else {
        unreachable!("only remote MCP servers have endpoints")
    };
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "An ACP MCP endpoint must be HTTP or HTTPS without userinfo or a fragment.".into(),
        );
    }
    if headers.iter().any(|entry| {
        HeaderName::from_bytes(entry.name.as_bytes()).is_err()
            || HeaderValue::from_str(&entry.value).is_err()
    }) {
        return Err("Invalid ACP MCP HTTP header.".into());
    }
    Ok(())
}
