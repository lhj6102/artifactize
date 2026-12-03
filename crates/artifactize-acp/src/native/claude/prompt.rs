//! ACP content and MCP stream configuration translated to the installed Claude CLI.

use std::{collections::BTreeMap, path::PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};

use super::Result;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Content {
    Text {
        text: String,
    },
    Image {
        #[serde(rename = "mimeType")]
        mime: String,
        #[serde(default)]
        data: String,
        uri: Option<String>,
    },
    ResourceLink {
        uri: String,
    },
    Resource {
        resource: Resource,
    },
    #[serde(other)]
    Unsupported,
}

#[derive(Deserialize)]
struct Resource {
    uri: String,
    #[serde(rename = "mimeType")]
    mime: Option<String>,
    #[serde(flatten)]
    body: ResourceBody,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ResourceBody {
    Text { text: String },
    Blob { blob: String },
}

pub(super) fn convert(blocks: Vec<Value>) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut context = Vec::new();
    let mut first_text = true;
    for block in blocks {
        match serde_json::from_value(block)
            .map_err(|_| "Claude Code received invalid prompt content.")?
        {
            Content::Text { text } => {
                let text = if std::mem::take(&mut first_text) {
                    mcp_command(text)
                } else {
                    text
                };
                out.push(text_block(text));
            }
            Content::Image { mime, data, uri } => {
                if !data.is_empty() {
                    out.push(blob_block("image", &mime, &data));
                } else if let Some(url) =
                    uri.filter(|uri| uri.starts_with("https://") || uri.starts_with("http://"))
                {
                    out.push(json!({"type": "image", "source": {"type": "url", "url": url}}));
                }
            }
            Content::ResourceLink { uri } => out.push(text_block(link(&uri))),
            Content::Resource { resource } => {
                let Resource { uri, mime, body } = resource;
                let text = match body {
                    ResourceBody::Text { text } => text,
                    ResourceBody::Blob { blob } => match mime.as_deref() {
                        Some(
                            mime @ ("image/jpeg" | "image/png" | "image/gif" | "image/webp"
                            | "application/pdf"),
                        ) => {
                            let kind = if mime == "application/pdf" {
                                "document"
                            } else {
                                "image"
                            };
                            out.push(text_block(link(&uri)));
                            out.push(blob_block(kind, mime, &blob));
                            continue;
                        }
                        Some(mime)
                            if mime.starts_with("text/")
                                || matches!(mime, "application/json" | "application/xml") =>
                        {
                            let bytes = STANDARD.decode(blob).map_err(
                                |_| "A Claude Code prompt resource is not valid base64.",
                            )?;
                            String::from_utf8(bytes)
                                .map_err(|_| "A Claude Code prompt resource is not valid UTF-8.")?
                        }
                        _ => continue,
                    },
                };
                out.push(text_block(link(&uri)));
                context.push(text_block(format!(
                    "\n<context ref=\"{uri}\">\n{text}\n</context>"
                )));
            }
            Content::Unsupported => {}
        }
    }
    out.extend(context);
    if out.is_empty() {
        return Err("This prompt has no content Claude Code can read.".into());
    }
    Ok(out)
}

fn link(uri: &str) -> String {
    if let Some(path) = uri
        .strip_prefix("file://")
        .or_else(|| uri.strip_prefix("zed://"))
    {
        let name = path.rsplit_once('/').map_or(path, |(_, name)| name);
        return format!("[@{}]({uri})", if name.is_empty() { path } else { name });
    }
    uri.into()
}

fn mcp_command(text: String) -> String {
    let Some((server, command)) = text
        .strip_prefix("/mcp:")
        .and_then(|text| text.split_once(':'))
    else {
        return text;
    };
    let (command, args) = command
        .split_once(char::is_whitespace)
        .unwrap_or((command, ""));
    if server.is_empty() || server.contains(char::is_whitespace) || command.is_empty() {
        return text;
    }
    let args = args.trim_start();
    if args.is_empty() {
        format!("/{server}:{command} (MCP)")
    } else {
        format!("/{server}:{command} (MCP) {args}")
    }
}

fn text_block(text: String) -> Value {
    json!({"type": "text", "text": text})
}

fn blob_block(kind: &str, mime: &str, data: &str) -> Value {
    json!({"type": kind, "source": {"type": "base64", "data": data, "media_type": mime}})
}

#[derive(Deserialize)]
struct McpServer {
    name: String,
    #[serde(flatten)]
    transport: Transport,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Transport {
    Stdio {
        command: PathBuf,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: Vec<Variable>,
    },
    Remote {
        #[serde(rename = "type")]
        transport: HttpTransport,
        url: String,
        #[serde(default)]
        headers: Vec<Variable>,
    },
}

#[derive(serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum HttpTransport {
    Http,
    Sse,
}

#[derive(Deserialize)]
struct Variable {
    name: String,
    value: String,
}

pub(super) fn mcp_servers(servers: &[Value]) -> Result<BTreeMap<String, Value>> {
    let mut mapped = BTreeMap::new();
    for raw in servers {
        let McpServer { name, transport } = serde_json::from_value(raw.clone())
            .map_err(|_| "Invalid Claude Code MCP server configuration.")?;
        let descriptor = match transport {
            Transport::Stdio { command, args, env } => json!({
                "type": "stdio", "command": command, "args": args, "env": variables(env),
            }),
            Transport::Remote {
                transport,
                url,
                headers,
            } => json!({
                "type": transport, "url": url, "headers": variables(headers),
            }),
        };
        if mapped.insert(name, descriptor).is_some() {
            return Err("Duplicate Claude Code MCP server name.".into());
        }
    }
    Ok(mapped)
}

fn variables(values: Vec<Variable>) -> BTreeMap<String, String> {
    values
        .into_iter()
        .map(|Variable { name, value }| (name, value))
        .collect()
}
