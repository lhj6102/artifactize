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
                if !server.command.is_absolute() {
                    return Err("An ACP MCP command must be an absolute installed path.".into());
                }
                server.command = sources.resolve(&server.command)?;
                for arg in &server.args {
                    sources.check_operands(&cwd, arg)?;
                }
                for env in &server.env {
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
