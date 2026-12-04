//! Register the host's admitted stdio relays with Pi's built-in MCP extension.

use std::{collections::BTreeMap, io::Write, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    launcher::Sources,
    platform::{self, script_stage},
    wire::McpEnv,
};

use super::super::{Invocation, Result};

pub(super) const REGISTERED: &str = "Artifactize Chat MCP relays registered";
pub(super) const UNAVAILABLE: &str = "Chat plugins are unavailable in this Pi session. Update Pi and enable its built-in MCP extension.";

// `session_start` runs after the command registry and RPC notification channel are bound. The
// notice is only a compatibility diagnostic; it does not authorize the agent or any tool call.
const EXTENSION: &str = r#"
export default function (pi) {
    if (typeof pi.registerMcpServer !== "function") return;
    for (const [name, config] of configEntries) pi.registerMcpServer(name, config);
    pi.on("session_start", (_event, ctx) => {
        if (pi.getCommands().some((command) => command.sourceInfo?.path === "builtin:mcp")) {
            ctx.ui.notify(registered, "info");
        }
    });
}
"#;

#[derive(Deserialize)]
struct Server {
    name: String,
    #[serde(deserialize_with = "platform::path_serde::deserialize_external")]
    command: std::path::PathBuf,
    args: Vec<String>,
    env: Vec<McpEnv>,
}

#[derive(Serialize)]
struct Stdio<'a> {
    command: &'a str,
    args: &'a [String],
    env: BTreeMap<&'a str, String>,
    exposure: &'static str,
}

fn entry<'a>(server: &'a Server, namespace: &str, index: usize) -> Result<(String, Stdio<'a>)> {
    let command = platform::os_unicode(server.command.as_os_str())
        .filter(|_| server.command.is_absolute())
        .ok_or("Pi MCP commands require absolute Unicode paths.")?;
    // Pi expands home shorthand in argv. The host admitted literal arguments, not a
    // second configuration lookup in the agent's environment.
    if server.args.iter().any(|arg| arg.starts_with('~')) {
        return Err("Pi MCP arguments cannot use home directory shorthand.".into());
    }
    // Pi lets a file-configured MCP server override one with the same name. Keep managed
    // registrations in a fresh namespace so native configuration cannot shadow the relays.
    let label: String = server
        .name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let name = format!("{label}_{namespace}_{index}");
    let env = server
        .env
        .iter()
        .map(|env| {
            // Escape Pi's environment and shell substitution syntax; ACP values are literals.
            let mut value = env.value.replace('$', "$$");
            if value.starts_with('!') {
                value.insert(0, '$');
            }
            (env.name.as_str(), value)
        })
        .collect();
    Ok((
        name,
        Stdio {
            command,
            args: &server.args,
            env,
            exposure: "direct",
        },
    ))
}

pub(in crate::native) async fn stage(
    mut invocation: Invocation,
    cwd: &Path,
    descriptors: &[Value],
) -> Result<Invocation> {
    if descriptors.is_empty() {
        return Ok(invocation);
    }
    let servers: Vec<Server> = descriptors
        .iter()
        .map(|descriptor| serde_json::from_value(descriptor.clone()))
        .collect::<serde_json::Result<_>>()
        .map_err(|_| "Invalid admitted Pi MCP server configuration.")?;
    let cwd = cwd.to_owned();
    let (path, stage) = crate::task::blocking(move || stage_script(&cwd, &servers))
        .await
        .map_err(|error| error.to_string())??;
    invocation
        .args
        .extend(["--extension".into(), path.into_os_string()]);
    invocation.stage = Some(stage);
    Ok(invocation)
}

fn stage_script(
    cwd: &Path,
    servers: &[Server],
) -> Result<(std::path::PathBuf, script_stage::Stage)> {
    // A short random suffix keeps room for recognizable server and tool names in Pi's
    // provider tool names, which Pi limits to 64 characters.
    const NAMESPACE_CHARS: usize = 12;
    let namespace = uuid::Uuid::new_v4().simple().to_string();
    let entries: Vec<_> = servers
        .iter()
        .enumerate()
        .map(|(index, server)| entry(server, &namespace[..NAMESPACE_CHARS], index))
        .collect::<Result<_>>()?;
    let data = serde_json::to_string(&entries).map_err(|error| error.to_string())?;
    // Parse a JSON string rather than interpreting configuration fields as JS object keys.
    let data = serde_json::to_string(&data).map_err(|error| error.to_string())?;
    let source = format!(
        "const configEntries = JSON.parse({data});\nconst registered = {REGISTERED:?};\n{EXTENSION}"
    );
    let mut draft = script_stage::Draft::new(cwd)?;
    let target = Path::new("chat-plugins.mjs");
    draft
        .create(target, false)
        .and_then(|mut file| file.write_all(source.as_bytes()))
        .map_err(|error| format!("Cannot stage Pi's Chat plugins: {error}"))?;
    draft.record(
        target,
        Sha256::digest(&source).into(),
        source.len() as u64,
        false,
    );
    let stage = draft.finish().map_err(|error| error.to_string())?;
    let path = stage.path().join(target);
    Sources::discover(Some(cwd))
        .map_err(|error| error.to_string())?
        .check(&path)
        .map_err(|error| error.to_string())?;
    Ok((path, stage))
}
