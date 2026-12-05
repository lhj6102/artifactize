//! A fake Codex control socket, owned by the same executable the test admits as `codex`.
//! The terminal thread is not available from a second standalone app-server or ACP executable.

use std::{
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
};

use serde_json::{Value, json};
use socket2::Socket;
use tungstenite::{Message, WebSocket, accept};

use crate::observe::observe;

mod platform;

pub(super) fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let home = PathBuf::from(std::env::var_os("CODEX_HOME").ok_or("missing fake Codex home")?);
    let terminal: Value =
        serde_json::from_slice(&std::fs::read(home.join("terminal-session.json"))?)?;
    let listener = platform::listen(&home)?;
    println!("ready");
    io::stdout().flush()?;
    loop {
        let (stream, _) = listener.accept()?;
        if let Ok(socket) = accept(stream) {
            respond(
                Wire::Socket {
                    stream: Box::new(socket),
                    owned: false,
                },
                &home,
                &terminal,
            )?;
        }
    }
}

fn respond(
    mut socket: Wire<'_>,
    home: &Path,
    terminal: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let cwd = &terminal["cwd"];
    let saved = &terminal["id"];
    let mut thread = saved.clone();
    let mut reopened = false;
    let mut mcp_registered = false;
    let mut appended_after_boundary = false;
    let kind = match socket {
        Wire::Socket { owned: true, .. } => "codex-owned-socket",
        Wire::Socket { owned: false, .. } => "codex-shared-connect",
        Wire::Pipes { .. } => "codex-private-connect",
    };
    let process = std::process::id();
    observe(kind, saved.clone())?;
    while let Some(message) = socket.read()? {
        let Message::Text(text) = message else {
            continue;
        };
        let request: Value = serde_json::from_str(&text)?;
        let params = &request["params"];
        let method = request["method"]
            .as_str()
            .ok_or("unexpected reply to the daemon")?;
        let result = match method {
            "initialize" => json!({ "userAgent": "codex_fixture/0.169.0", "codexHome": home }),
            "initialized" => continue,
            "thread/list" => {
                observe("codex-list", params.clone())?;
                let different = home.join("not-this-workspace");
                if params["cursor"] == "older-saved-page" {
                    json!({"data":[{"id":"another-saved-thread", "cwd":cwd, "name":"A different terminal session"}]})
                } else {
                    json!({"data":[
                        {"id":thread, "cwd":cwd, "name":terminal["title"], "updatedAt":1_700_000_000},
                        {"id":"outside", "cwd":different, "name":"Not in this workspace"},
                    ], "nextCursor":"older-saved-page"})
                }
            }
            "thread/read" | "thread/resume" => {
                if method == "thread/read"
                    && matches!(
                        params["threadId"].as_str(),
                        Some("another-saved-thread" | "active-terminal-thread")
                    )
                {
                    thread = params["threadId"].clone();
                }
                if params["threadId"] != thread {
                    return Err("Codex did not attach to the terminal's existing thread".into());
                }
                if method == "thread/resume" {
                    reopened = true;
                    observe("codex-attach", params["threadId"].clone())?;
                    observe(
                        "codex-attach-process",
                        json!({"id": params["threadId"], "pid": process, "transport": kind}),
                    )?;
                    observe("codex-resume-settings", params.clone())?;
                } else if thread == *saved || thread == "another-saved-thread" {
                    reopened = true;
                }
                let active = thread == "active-terminal-thread";
                let profile = if thread == "another-saved-thread" || active {
                    "restricted"
                } else if reopened {
                    "terminal-project"
                } else {
                    ":workspace"
                };
                json!({"thread":{"id":thread, "cwd":cwd, "historyMode":"paginated", "status":{"type":if active {"active"} else {"idle"}, "activeFlags":[]}}, "model":"fixture-codex",
                    "activePermissionProfile":{"id":profile},
                    "approvalPolicy":"never", "approvalsReviewer":"auto_review"})
            }
            "thread/items/list" => {
                observe("codex-history", params["threadId"].clone())?;
                observe("codex-history-process", json!(process))?;
                if params["cursor"].is_null() {
                    if appended_after_boundary {
                        // The continuing native conversation gained a new item after the
                        // loader observed the durable head. Only its saved cursor excludes it.
                        json!({"data":[{"item":{"type":"agentMessage", "id":"late-native", "text":"Appended after replay began"}}], "nextCursor":"late-tail"})
                    } else {
                        appended_after_boundary = true;
                        observe(
                            "codex-appended-during-load",
                            json!("Appended after replay began"),
                        )?;
                        json!({"data":[{"item":{"type":"agentMessage", "id":"saved-follow-up", "text":"A separate saved reply"}}], "nextCursor":"before-saved-reply"})
                    }
                } else {
                    assert_eq!(params["cursor"], "before-saved-reply");
                    json!({"data":[
                        {"item":{"type":"agentMessage", "id":"saved-reply", "text":terminal["reply"]}},
                        {"item":{"type":"mcpToolCall", "id":"saved-tool", "server":"handbook", "tool":"find",
                            "status":"completed", "result":terminal["toolResult"], "error":null}},
                        {"item":{"type":"userMessage", "id":"saved-question", "content":[
                            {"type":"text", "text":terminal["question"]},
                            {"type":"image", "url":"data:image/png;name=terminal.png;base64,aW1n"},
                        ]}},
                    ]})
                }
            }
            "permissionProfile/list" => {
                observe("codex-profile-list", params.clone())?;
                if params["cursor"] == "page-two" {
                    json!({"data":[{"id":"terminal-project", "allowed":true}]})
                } else {
                    json!({"data":[
                        {"id":":workspace", "allowed":true},
                        {"id":"restricted", "allowed":false},
                        {"id":"fresh-project", "allowed":true, "description":"Fresh permissions"},
                    ], "nextCursor":"page-two"})
                }
            }
            "config/read" => {
                observe("codex-config-read", params.clone())?;
                let config = if reopened {
                    json!({"approval_policy":"untrusted", "approvals_reviewer":"guardian_subagent"})
                } else {
                    json!({"approval_policy":null, "approvals_reviewer":null})
                };
                let config = if home.join("mcp-name-collision").is_file() {
                    json!({"mcp_servers":{"chat_fixture":{"url":"https://example.test/mcp"}}})
                } else if home.join("preferred-profile").is_file() {
                    json!({"default_permissions":"fresh-project"})
                } else {
                    config
                };
                json!({"config":config})
            }
            "thread/start" => {
                thread = json!("new-thread");
                observe("codex-start-settings", params.clone())?;
                let registration = &params["config"]["mcp_servers"]["chat_fixture"];
                mcp_registered = if let Some(command) = registration["command"].as_str() {
                    let expected = home
                        .join("tools")
                        .join(format!("codex{}", std::env::consts::EXE_SUFFIX));
                    if Path::new(command).canonicalize()? != expected.canonicalize()?
                        || registration != &json!({"command":command, "args":[], "env":{}})
                    {
                        return Err("The supplied MCP config changed Codex's approval policy or lost the server descriptor".into());
                    }
                    true
                } else {
                    false
                };
                json!({"thread":{"id":thread, "cwd":cwd}, "model":"fixture-codex",
                    "activePermissionProfile":{"id":params["permissions"].as_str().unwrap_or(":workspace")}})
            }
            "thread/settings/update" => {
                observe("codex-resume-preset", params.clone())?;
                json!({})
            }
            "model/list" => json!({"data":[]}),
            // The bridge lists the workspace's skills to offer them as commands.
            "skills/list" => json!({"data":[]}),
            "turn/start" => {
                if params["threadId"] != thread {
                    return Err("turn/start must continue the terminal's existing thread".into());
                }
                observe("codex-turn", params["threadId"].clone())?;
                observe("codex-turn-settings", params.clone())?;
                socket.send(Message::Text(
                    json!({"id":request["id"], "result":{"turn":{"id":"live"}}})
                        .to_string()
                        .into(),
                ))?;
                let label = params["input"][0]["text"].as_str().unwrap_or_default();
                if label == "native-mcp-auto-review" {
                    // Simulate an eligible call that the guardian handles without a client request.
                    if !mcp_registered
                        || params["approvalPolicy"] != "on-request"
                        || params["approvalsReviewer"] != "auto_review"
                    {
                        return Err(
                            "Codex did not retain its native MCP reviewer and policy".into()
                        );
                    }
                    observe("codex-native-mcp-decision", json!("approved by guardian"))?;
                }
                if matches!(
                    label,
                    "read-only"
                        | "workspace-write"
                        | "agent"
                        | "agent-full-access"
                        | "permission-profile:fresh-project"
                ) {
                    if !mcp_registered {
                        return Err(
                            "Codex did not receive its supplied chat_fixture command".into()
                        );
                    }
                    let approval = json!({"id":"chat-mcp", "method":"mcpServer/elicitation/request", "params":{
                        "threadId":thread, "turnId":"live", "serverName":"chat_fixture",
                        "mode":"form", "message":"Use the workspace MCP tool?",
                        "requestedSchema":{"type":"object", "properties":{}},
                        "_meta":{"codex_approval_kind":"mcp_tool_call", "tool_name":"inspect_workspace"}
                    }});
                    let reply = ask(&mut socket, approval)?;
                    let expected =
                        if matches!(label, "read-only" | "permission-profile:fresh-project") {
                            "accept"
                        } else {
                            "cancel"
                        };
                    if reply["action"] != expected {
                        return Err(format!("wrong {label} approval decision: {reply}").into());
                    }
                }
                if matches!(label, "dismiss-question" | "stop-question") {
                    let input = json!({"id":"pending-input", "method":"item/tool/requestUserInput", "params":{
                        "threadId":thread, "turnId":"live", "itemId":"pending-question", "questions":[{
                            "id":"answer", "header":"Choice", "question":"Should this message be sent?", "options":null
                        }]
                    }});
                    socket.send(Message::Text(input.to_string().into()))?;
                    if label == "stop-question" {
                        let interrupt = read_frame(&mut socket)?;
                        if interrupt["method"] != "turn/interrupt"
                            || interrupt["params"]["turnId"] != "live"
                        {
                            return Err(format!(
                                "Stop did not interrupt the live turn: {interrupt}"
                            )
                            .into());
                        }
                        socket.send(Message::Text(
                            json!({"id":interrupt["id"], "result":{}})
                                .to_string()
                                .into(),
                        ))?;
                    }
                    let reply = read_frame(&mut socket)?;
                    if reply["id"] != "pending-input" || reply["result"] != json!({"answers":{}}) {
                        return Err(format!("Codex received an affirmative answer after dismissing or stopping: {reply}").into());
                    }
                    observe("codex-question-cancelled", json!(label))?;
                    socket.send(Message::Text(json!({"method":"turn/completed", "params":{
                        "threadId":thread, "turn":{"id":"live", "status":if label == "stop-question" {"interrupted"} else {"completed"}, "items":[]},
                    }}).to_string().into()))?;
                    continue;
                }
                if label == "workspace-write" {
                    let input = json!({"id":"native-input", "method":"item/tool/requestUserInput", "params":{
                        "threadId":thread, "turnId":"live", "itemId":"question", "questions":[{
                            "id":"choice", "header":"Scope", "question":"Which scope?", "options":null
                        }]
                    }});
                    let reply = ask(&mut socket, input)?;
                    if reply != json!({"answers":{"choice":{"answers":["This checkout"]}}}) {
                        return Err(format!("wrong Codex question response: {reply}").into());
                    }
                    socket.send(Message::Text(json!({"id":"withdrawn-input", "method":"item/tool/requestUserInput", "params":{
                        "threadId":thread, "turnId":"live", "itemId":"second-question", "questions":[{
                            "id":"second", "header":"Scope", "question":"Should I reuse the previous scope?", "options":null
                        }]
                    }}).to_string().into()))?;
                    // Withdraw only after the public client has seen the second question.
                    let ready = home.join("question-shown");
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
                    while !ready.is_file() {
                        if std::time::Instant::now() >= deadline {
                            return Err(
                                "the contract client did not acknowledge the second question"
                                    .into(),
                            );
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    socket.send(Message::Text(
                        json!({"method":"serverRequest/resolved", "params":{
                            "threadId":thread, "requestId":"withdrawn-input"
                        }})
                        .to_string()
                        .into(),
                    ))?;
                }
                socket.send(Message::Text(json!({"method":"item/agentMessage/delta", "params":{
                    "threadId":thread, "turnId":"live", "itemId":"continued", "delta":terminal["continuation"],
                }}).to_string().into()))?;
                socket.send(Message::Text(
                    json!({"method":"turn/completed", "params":{
                        "threadId":thread, "turn":{"id":"live", "status":"completed", "items":[]},
                    }})
                    .to_string()
                    .into(),
                ))?;
                continue;
            }
            other => return Err(format!("unexpected Codex app-server request {other}").into()),
        };
        socket.send(Message::Text(
            json!({"id":request["id"], "result":result})
                .to_string()
                .into(),
        ))?;
    }
    Ok(())
}

type Error = Box<dyn std::error::Error>;

enum Wire<'a> {
    Socket {
        stream: Box<WebSocket<Socket>>,
        owned: bool,
    },
    Pipes {
        input: io::Lines<io::StdinLock<'a>>,
        output: io::StdoutLock<'a>,
    },
}

impl Wire<'_> {
    fn read(&mut self) -> Result<Option<Message>, Error> {
        match self {
            Self::Socket { stream, .. } => stream.read().map(Some).or_else(|error| match error {
                tungstenite::Error::ConnectionClosed => Ok(None),
                error => Err(error.into()),
            }),
            Self::Pipes { input, .. } => Ok(input
                .next()
                .transpose()?
                .map(|line| Message::Text(line.into()))),
        }
    }

    fn send(&mut self, message: Message) -> Result<(), Error> {
        match self {
            Self::Socket { stream, .. } => Ok(stream.send(message)?),
            Self::Pipes { output, .. } => {
                let Message::Text(text) = message else {
                    return Err("expected text on fixture stdio".into());
                };
                writeln!(output, "{text}")?;
                Ok(output.flush()?)
            }
        }
    }
}

fn read_frame(socket: &mut Wire<'_>) -> Result<Value, Error> {
    let Some(Message::Text(text)) = socket.read()? else {
        return Err("expected native JSON-RPC text frame".into());
    };
    Ok(serde_json::from_str(&text)?)
}

fn ask(socket: &mut Wire<'_>, request: Value) -> Result<Value, Error> {
    let id = request["id"].clone();
    socket.send(Message::Text(request.to_string().into()))?;
    let reply = read_frame(socket)?;
    if reply["id"] != id {
        return Err("wrong reply to native request".into());
    }
    Ok(reply["result"].clone())
}

pub(super) fn app_server(args: &[String]) -> Result<(), Error> {
    if let Some(home) = std::env::var_os("CODEX_HOME").map(PathBuf::from) {
        let path = home.join("terminal-session.json");
        if path.is_file() {
            let terminal: Value = serde_json::from_slice(&std::fs::read(path)?)?;
            let workspace = terminal["cwd"]
                .as_str()
                .ok_or("saved Codex cwd must be Unicode")?;
            if Path::new(workspace).canonicalize()? == std::env::current_dir()?.canonicalize()? {
                if let [listen, address] = args
                    && listen == "--listen"
                    && let Some(path) = address.strip_prefix("unix://")
                {
                    let listener = platform::listen_at(Path::new(path))?;
                    let (stream, _) = listener.accept()?;
                    let stream = accept(stream)?;
                    return respond(
                        Wire::Socket {
                            stream: Box::new(stream),
                            owned: true,
                        },
                        &home,
                        &terminal,
                    );
                }
                return respond(
                    Wire::Pipes {
                        input: io::stdin().lock().lines(),
                        output: io::stdout().lock(),
                    },
                    &home,
                    &terminal,
                );
            }
        }
    }
    probe()
}

// The isolated catalog probe gets a different configuration from the workspace app server.
pub(super) fn probe() -> Result<(), Box<dyn std::error::Error>> {
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let result = match request["method"].as_str() {
            Some("initialize") => json!({"userAgent":"codex_fixture/0.169.0"}),
            Some("initialized") => continue,
            Some("permissionProfile/list") => json!({"data":[{"id":"probe-only", "allowed":true}]}),
            Some("config/read") => {
                json!({"config":{"default_permissions":"probe-only", "approval_policy":{"granular":{
                "sandbox_approval":true, "rules":false, "skill_approval":true,
                "request_permissions":true, "mcp_elicitations":false,
            }}, "approvals_reviewer":"auto_review"}})
            }
            Some("thread/start") => {
                observe("codex-probe-start", request["params"].clone())?;
                json!({"thread":{"id":"probe"}, "model":"fixture-codex",
                    "activePermissionProfile":{"id":request["params"]["permissions"]}})
            }
            Some("model/list") => json!({"data":[{
                "id":"fixture-codex", "model":"fixture-codex", "displayName":"Fixture Codex",
                "description":"Fixture model", "defaultReasoningEffort":"medium",
                "supportedReasoningEfforts":[{"reasoningEffort":"medium", "description":"Medium"}],
            }]}),
            other => return Err(format!("unexpected isolated Codex request {other:?}").into()),
        };
        writeln!(output, "{}", json!({"id":request["id"], "result":result}))?;
        output.flush()?;
    }
    Ok(())
}
