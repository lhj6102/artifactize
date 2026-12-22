//! How the Antigravity CLI is started: its arguments, its environment, and the agent file
//! that is all its working directory holds. The agent gets none of the user's rules,
//! skills or MCP servers. Its tools are the ones artifactize serves, the CLI's own that
//! returns the structured verdict, and a few the CLI gives every agent, which reach nothing.

use std::{
    ffi::OsString,
    io::{self, Write},
    path::Path,
};

use artifactize_foundation::platform::private::{create_private_dir_all, create_private_file};
use artifactize_provider::agents::{ANTIGRAVITY_ALTERNATE_AUTH, ANTIGRAVITY_ENVIRONMENT};
use rig_core::completion::ToolDefinition;
use serde_json::{Map, Value, json};

use super::{names::SERVER, server::Server};
use crate::{
    cli::Cli,
    platform::{self, Environment},
};

/// The CLI's executable, found on `PATH`.
pub const PROGRAM: &str = "agy";
pub(super) const CLI: Cli = Cli {
    program: PROGRAM,
    name: "The Antigravity CLI",
    environment,
};
/// The agent the CLI runs a review as.
const AGENT: &str = "artifactize-reviewer";
pub(super) struct Launch<'a> {
    pub model: &'a str,
    pub effort: Option<&'a str>,
    /// The JSON Schema the final answer must match.
    pub schema: Option<&'a Value>,
}

impl Launch<'_> {
    pub fn args(&self) -> Vec<OsString> {
        let mut args: Vec<String> = [
            "--no-server",
            "--disable-slash-commands",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--agent",
            AGENT,
            "--settings",
            &settings().to_string(),
            "--model",
            self.model,
        ]
        .map(str::to_owned)
        .into();
        if let Some(effort) = self.effort {
            args.extend(["--effort".into(), effort.into()]);
        }
        if let Some(schema) = self.schema {
            args.extend(["--json-schema".into(), schema.to_string()]);
        }
        args.into_iter().map(OsString::from).collect()
    }
}

/// Settings of this session only. Only the review's server may be called, everything else
/// the CLI can be denied is, and a review never spends the AI credits a person bought.
fn settings() -> Value {
    json!({
        "permissions": {
            "allow": [format!("mcp({SERVER}/*)")],
            "deny": ["command(*)", "read_file(*)", "write_file(*)", "read_url(*)", "execute_url(*)"],
        },
        "useG1Credits": false,
    })
}

/// Write the review's agent into the empty private `directory` the CLI starts in.
pub(super) fn write_agent(
    directory: &Path,
    system: &str,
    server: &Server,
    schema: Option<&Value>,
) -> io::Result<()> {
    let agents = directory.join(".agents").join("agents");
    create_private_dir_all(&agents)?;
    create_private_file(&agents.join(format!("{AGENT}.md")))?.write_all(
        agent(
            system,
            &server.names.offered,
            &server.url,
            &server.authorization,
            schema.is_some(),
        )
        .as_bytes(),
    )
}

/// The agent file: its settings as JSON, which YAML reads, then the system prompt.
fn agent(
    system: &str,
    tools: &[ToolDefinition],
    url: &str,
    authorization: &str,
    structured: bool,
) -> String {
    // The schema applies only to an answer given with `finish`.
    let own: &[&str] = if structured { &["finish"] } else { &[] };
    // A tool that is not eager is not offered to the model at all, only described in a file.
    let eager: Map<String, Value> = tools
        .iter()
        .map(|tool| (tool.name.clone(), json!({"eager": true})))
        .collect();
    let settings = json!({
        "name": AGENT,
        "description": "Reviews one Artifact for artifactize.",
        "tools": own,
        "excludeDefaultComponents": true,
        "inheritMcp": false,
        "mainAgent": true,
        "subagent": false,
        "commandExecutionPolicy": "off",
        "mcpServers": [{
            "name": SERVER,
            "serverUrl": url,
            "headers": {"Authorization": authorization},
            // The review's own deadline applies; a tool has none of its own.
            "timeoutSeconds": -1,
            "tools": eager,
        }],
    });
    format!("---\n{settings}\n---\n{system}\n")
}

/// The CLI's environment: the user's own, as for any command, without other Google
/// credentials, which would replace its sign-in.
fn environment(mut inherited: Environment) -> Environment {
    for name in ANTIGRAVITY_ALTERNATE_AUTH {
        platform::remove(&mut inherited, name.as_ref());
    }
    for (name, value) in ANTIGRAVITY_ENVIRONMENT {
        platform::set(&mut inherited, name, *value);
    }
    inherited
}
