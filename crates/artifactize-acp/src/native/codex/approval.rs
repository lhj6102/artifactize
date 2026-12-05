use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{events, question, rpc};

pub(super) const MCP: &str = "mcpServer/elicitation/request";
const COMMAND: &str = "item/commandExecution/requestApproval";
const FILES: &str = "item/fileChange/requestApproval";
const PERMISSIONS: &str = "item/permissions/requestApproval";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scoped<T> {
    thread_id: String,
    turn_id: String,
    item_id: String,
    reason: Option<String>,
    #[serde(flatten)]
    data: T,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Command {
    command: Option<String>,
    cwd: Option<String>,
    network_approval_context: Option<Network>,
    additional_permissions: Option<Profile>,
    available_decisions: Option<Vec<Value>>,
}

#[derive(Deserialize)]
struct Network {
    host: String,
    protocol: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Files {
    grant_root: Option<String>,
}

#[derive(Deserialize)]
struct Permissions {
    permissions: Profile,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Profile {
    #[serde(skip_serializing_if = "Option::is_none")]
    network: Option<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_system: Option<Map<String, Value>>,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Decision {
    Accept,
    AcceptForSession,
    Decline,
    Cancel,
}

impl Decision {
    fn parse(value: &Value) -> Option<Self> {
        match value.as_str()? {
            "accept" => Some(Self::Accept),
            "acceptForSession" => Some(Self::AcceptForSession),
            "decline" => Some(Self::Decline),
            "cancel" => Some(Self::Cancel),
            _ => None,
        }
    }

    fn option(self) -> OptionSpec {
        match self {
            Self::Accept => OptionSpec::new("allow_once", "Yes, proceed", "allow_once"),
            Self::AcceptForSession => OptionSpec::new(
                "allow_for_session",
                "Yes, allow for this session",
                "allow_always",
            ),
            Self::Decline => OptionSpec::new("decline", "No, continue without it", "reject_once"),
            Self::Cancel => OptionSpec::new("cancel", "No, cancel the request", "reject_once"),
        }
    }

    fn reply(self) -> Value {
        json!({ "decision": match self {
            Self::Accept => "accept", Self::AcceptForSession => "acceptForSession",
            Self::Decline => "decline", Self::Cancel => "cancel",
        } })
    }

    fn grants(self) -> bool {
        matches!(self, Self::Accept | Self::AcceptForSession)
    }
}

const ALLOW_TURN: OptionSpec = OptionSpec::new(
    "allow_permissions_turn",
    "Yes, grant for this turn",
    "allow_once",
);
const ALLOW_SESSION: OptionSpec = OptionSpec::new(
    "allow_permissions_session",
    "Yes, grant for this session",
    "allow_always",
);
const REJECT_PERMISSIONS: OptionSpec = OptionSpec::new(
    "reject_permissions",
    "No, continue without permissions",
    "reject_once",
);

struct OptionSpec {
    id: &'static str,
    name: &'static str,
    kind: &'static str,
}

impl OptionSpec {
    const fn new(id: &'static str, name: &'static str, kind: &'static str) -> Self {
        Self { id, name, kind }
    }

    fn json(self) -> Value {
        json!({ "optionId": self.id, "name": self.name, "kind": self.kind })
    }
}

enum Outcome {
    Decisions(Vec<Decision>),
    Profile(Profile),
    Mcp,
    LegacyMcp { question_id: String },
}

pub(super) struct Request {
    tool_call: Value,
    outcome: Outcome,
}

impl Request {
    pub(super) fn parse(
        method: &str,
        params: Value,
        thread: &str,
        turn: &str,
        events: &events::Events,
    ) -> Option<Self> {
        match method {
            COMMAND => Self::command(Self::scope(params, thread, turn)?, events),
            FILES => Some(Self::files(Self::scope(params, thread, turn)?, events)),
            PERMISSIONS => Some(Self::permissions(Self::scope(params, thread, turn)?)),
            _ => None,
        }
    }

    pub(super) fn mcp(params: &Value, rpc_id: &rpc::Id) -> Option<Self> {
        // Only the empty Codex approval form can be answered with a permission
        // choice. A form with fields (or URL/device proof) needs real user input.
        let schema = &params["requestedSchema"];
        if !matches!(
            params["mode"].as_str(),
            Some("form" | "openai/form" | "openaiForm")
        ) || params["_meta"]["codex_approval_kind"] != "mcp_tool_call"
            || params["_meta"]["codex_requires_user_input"] == true
            || schema["type"] != "object"
            || !schema["properties"].as_object().is_some_and(Map::is_empty)
        {
            return None;
        }
        let server = params["serverName"]
            .as_str()
            .filter(|name| !name.is_empty())?;
        let message = params["message"].as_str()?;
        let title = params["_meta"]["tool_name"]
            .as_str()
            .filter(|tool| !tool.is_empty())
            .map_or_else(
                || format!("Run MCP tool on {server}"),
                |tool| crate::native::tool_title::mcp(server, tool),
            );
        Some(Self {
            tool_call: call(
                &format!("codex-mcp-approval:{rpc_id:?}"),
                &title,
                "other",
                None,
                message.to_owned(),
            ),
            outcome: Outcome::Mcp,
        })
    }

    pub(super) fn legacy_mcp(input: question::Input) -> Option<Self> {
        let [question] = input.questions.as_slice() else {
            return None;
        };
        let options = question.options.as_ref()?;
        if !["Allow", "Cancel"]
            .into_iter()
            .all(|label| options.iter().any(|option| option.label == label))
        {
            return None;
        }
        Some(Self {
            tool_call: call(
                &input.item_id,
                "Run MCP tool",
                "other",
                None,
                question.question.clone(),
            ),
            outcome: Outcome::LegacyMcp {
                question_id: question.id.clone(),
            },
        })
    }

    fn scope<T: serde::de::DeserializeOwned>(
        params: Value,
        thread: &str,
        turn: &str,
    ) -> Option<Scoped<T>> {
        let request: Scoped<T> = rpc::payload(params).ok()?;
        (request.thread_id == thread && request.turn_id == turn && !request.item_id.is_empty())
            .then_some(request)
    }

    fn command(request: Scoped<Command>, events: &events::Events) -> Option<Self> {
        let command = request.data;
        let decisions = match command.available_decisions {
            Some(values) => values.iter().filter_map(Decision::parse).collect(),
            None if command.additional_permissions.is_some() => {
                vec![Decision::Accept, Decision::Cancel]
            }
            None => vec![
                Decision::Accept,
                Decision::AcceptForSession,
                Decision::Decline,
                Decision::Cancel,
            ],
        };
        // These are conversation-scoped decisions. Do not make permanent exec/network
        // policy changes; unsupported amendments are not turned into an approval.
        let distinct: HashSet<_> = decisions.iter().copied().collect();
        if distinct.len() != decisions.len()
            || !decisions.iter().any(|decision| decision.grants())
            || !decisions.iter().any(|decision| !decision.grants())
        {
            return None;
        }
        let previous = events.tool(&request.item_id);
        let net = command
            .network_approval_context
            .map(|net| format!("{} ({})", net.host, net.protocol));
        let title = if net.is_some() {
            "Allow network access"
        } else {
            "Run command"
        };
        let description = details([
            request.reason,
            command.command.map(|command| format!("Command: {command}")),
            command.cwd.map(|cwd| format!("Directory: {cwd}")),
            net.map(|net| format!("Network: {net}")),
            command
                .additional_permissions
                .map(|profile| format!("Requested permissions: {}", json!(profile))),
        ]);
        let tool_call = call(&request.item_id, title, "execute", previous, description);
        Some(Self {
            tool_call,
            outcome: Outcome::Decisions(decisions),
        })
    }

    fn files(request: Scoped<Files>, events: &events::Events) -> Self {
        let previous = events.tool(&request.item_id);
        let description = details([
            request.reason,
            request
                .data
                .grant_root
                .map(|path| format!("Requested write root: {path}")),
            previous
                .filter(|tool| !tool.locations.is_empty())
                .map(|tool| format!("Files: {}", tool.locations.join(", "))),
        ]);
        Self {
            tool_call: call(
                &request.item_id,
                previous.map_or("Edit files", |tool| tool.title.as_str()),
                previous.map_or("edit", |tool| tool.kind),
                previous,
                description,
            ),
            outcome: Outcome::Decisions(vec![
                Decision::Accept,
                Decision::AcceptForSession,
                Decision::Cancel,
            ]),
        }
    }

    fn permissions(request: Scoped<Permissions>) -> Self {
        let profile = request.data.permissions;
        let description = details([
            request.reason,
            Some(format!("Requested permissions: {}", json!(profile))),
        ]);
        Self {
            tool_call: call(
                &request.item_id,
                "Grant additional permissions",
                "other",
                None,
                description,
            ),
            outcome: Outcome::Profile(profile),
        }
    }

    pub(super) fn offer(&self) -> (Value, Vec<Value>) {
        let options = match &self.outcome {
            Outcome::Decisions(decisions) => decisions
                .iter()
                .map(|decision| decision.option().json())
                .collect(),
            Outcome::Mcp | Outcome::LegacyMcp { .. } => [
                OptionSpec::new("allow_once", "Allow once", "allow_once"),
                OptionSpec::new("reject_once", "Deny", "reject_once"),
            ]
            .into_iter()
            .map(OptionSpec::json)
            .collect(),
            Outcome::Profile(_) => [ALLOW_TURN, ALLOW_SESSION, REJECT_PERMISSIONS]
                .into_iter()
                .map(OptionSpec::json)
                .collect(),
        };
        (self.tool_call.clone(), options)
    }

    pub(super) fn answer(&self, selected: Option<&str>) -> Value {
        match &self.outcome {
            Outcome::Decisions(options) => options
                .iter()
                .copied()
                .find(|decision| Some(decision.option().id) == selected)
                .unwrap_or(Decision::Cancel)
                .reply(),
            Outcome::Mcp => match selected {
                Some("allow_once") => mcp_reply("accept", Value::Null),
                Some("reject_once") => mcp_reply(
                    "cancel",
                    json!({"codex_approval_cancellation_reason": "user"}),
                ),
                _ => mcp_reply("cancel", Value::Null),
            },
            Outcome::LegacyMcp { question_id } => {
                let label = match selected {
                    Some("allow_once") => "Allow",
                    Some("reject_once") => "Cancel",
                    _ => return json!({"answers": {}}),
                };
                json!({"answers": {question_id: {"answers": [label]}}})
            }
            Outcome::Profile(profile) => match selected {
                Some(value) if value == ALLOW_TURN.id => profile_reply(json!(profile), "turn"),
                Some(value) if value == ALLOW_SESSION.id => {
                    profile_reply(json!(profile), "session")
                }
                _ => profile_reply(json!({}), "turn"),
            },
        }
    }

    pub(super) fn cancelled(method: &str) -> Option<Value> {
        match method {
            COMMAND | FILES => Some(Decision::Cancel.reply()),
            PERMISSIONS => Some(profile_reply(json!({}), "turn")),
            question::METHOD => Some(json!({ "answers": {} })),
            MCP => Some(mcp_reply("cancel", Value::Null)),
            "item/tool/call" => Some(json!({ "success": false, "contentItems": [] })),
            _ => None,
        }
    }
}

pub(super) fn mcp_reply(action: &str, meta: Value) -> Value {
    json!({"action": action, "content": null, "_meta": meta})
}

fn profile_reply(profile: Value, scope: &str) -> Value {
    json!({ "permissions": profile, "scope": scope, "strictAutoReview": false })
}

fn details(lines: impl IntoIterator<Item = Option<String>>) -> String {
    lines.into_iter().flatten().collect::<Vec<_>>().join("\n")
}

fn call(
    id: &str,
    title: &str,
    kind: &str,
    previous: Option<&events::Tool>,
    detail: String,
) -> Value {
    let paths = previous.map_or(&[][..], |tool| tool.locations.as_slice());
    json!({
        "toolCallId": id, "kind": kind, "status": "pending", "title": title,
        "locations": events::locations(paths), "rawInput": { "description": detail },
    })
}
