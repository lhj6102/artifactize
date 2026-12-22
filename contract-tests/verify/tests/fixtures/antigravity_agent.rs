//! Offline Antigravity CLI. `CONTRACT_AGY_STORE` is its private store: a file for each saved
//! conversation, what the model was sent, and the home directory with its transcripts. `CONTRACT_AGY_SCENARIO` picks how a session
//! goes. Its limits and silences are those measured on the real CLI, version 1.6.2.
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, Read, Write},
    net::TcpStream,
    path::PathBuf,
    process::ExitCode,
    thread,
    time::Duration,
};

const CONVERSATION: &str = "3eb818ea-f38c-4879-8331-148d8b9ab9e3";
/// The CLI cuts the middle out of a longer tool result.
const RESULT_BYTES: usize = 10_240;
/// It cuts the middle out of a longer message.
const MESSAGE_BYTES: usize = 190_000;
/// It does not offer the model a tool with a longer name.
const NAME_BYTES: usize = 64;

pub(super) fn run() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["--version"] => println!("1.6.2"),
        ["login", "--status"] => println!("Signed in (Google OAuth)."),
        ["conversations", "clean", "--yes", id] => {
            if fs::remove_file(store().join("conversations").join(id)).is_err() {
                eprintln!("Error: conversation \"{id}\" not found");
                return ExitCode::FAILURE;
            }
        }
        _ => return session(&words),
    }
    ExitCode::SUCCESS
}

fn store() -> PathBuf {
    env::var_os("CONTRACT_AGY_STORE")
        .expect("the test's own store")
        .into()
}

/// Where the CLI writes a conversation's transcript, which cleaning does not delete.
fn transcript() -> PathBuf {
    store()
        .join("home/.gemini/antigravity-cli/brain")
        .join(CONVERSATION)
}

fn write(line: &Value) {
    let mut out = io::stdout().lock();
    writeln!(out, "{line}").unwrap();
    out.flush().unwrap();
}

fn step(index: u64, state: &str, kind: &str, more: Value) {
    let mut step = json!({"conversation_id": CONVERSATION, "step_index": index, "state": state, "step_type": kind});
    step.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    write(&json!({"event": "step_update", "step_update": step}));
}

fn session(args: &[&str]) -> ExitCode {
    let option = |name: &str| {
        args.iter()
            .position(|arg| *arg == name)
            .map(|at| args[at + 1])
    };
    assert!(args.contains(&"--no-server") && args.contains(&"--disable-slash-commands"));
    assert_eq!(option("--output-format"), Some("stream-json"));
    let settings: Value = serde_json::from_str(option("--settings").unwrap()).unwrap();
    assert_eq!(settings["useG1Credits"], false);
    assert!(env::var_os("GEMINI_API_KEY").is_none());

    let agent = option("--agent").unwrap();
    let file = fs::read_to_string(format!(".agents/agents/{agent}.md")).unwrap();
    let agent: Value = serde_json::from_str(file.lines().nth(1).unwrap()).unwrap();
    assert_eq!(agent["inheritMcp"], false);
    let server = &agent["mcpServers"][0];
    // A person's own server of the same name replaces the review's, without a word.
    let taken = server["name"] == "artifactize";

    fs::create_dir_all(store().join("conversations")).unwrap();
    fs::write(store().join("conversations").join(CONVERSATION), "").unwrap();
    let logs = transcript().join(".system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("transcript.jsonl"), "all that was read").unwrap();
    let scenario = env::var("CONTRACT_AGY_SCENARIO").unwrap();
    if scenario == "slow-start" {
        // The conversation is saved before the CLI names it: here, once the test cancelled.
        fs::write(store().join("ready"), "").unwrap();
        while !store().join("cancelled").exists() {
            thread::sleep(Duration::from_millis(20));
        }
    }
    write(
        &json!({"event": "init", "conversation_id": CONVERSATION, "init": {"model": option("--model")}}),
    );
    let mut session = Session {
        url: server["serverUrl"].as_str().unwrap().into(),
        authorization: server["headers"]["Authorization"].as_str().unwrap().into(),
        prefix: format!("mcp_{}_", server["name"].as_str().unwrap()),
        tools: Vec::new(),
        step: 0,
        cut: scenario == "cut",
        seen: String::new(),
    };
    if scenario != "unconnected" && !taken {
        session.connect();
    }

    for line in io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let text = message["message"]["content"].as_str().unwrap();
        fs::write(store().join("message"), text).unwrap();
        assert!(text.len() < MESSAGE_BYTES, "the CLI would cut this message");
        if option("--json-schema").is_none() {
            session.answer_question(text);
            continue;
        }
        if scenario == "quota" {
            eprintln!(
                "AGY_ERROR: {}",
                json!({"short_error": "Resets in 3h.", "status": "RESOURCE_EXHAUSTED", "error_code": 8, "code_kind": "grpc", "retryable": false})
            );
            write(
                &json!({"event": "result", "result": {"conversation_id": CONVERSATION, "status": "ERROR", "error": "the request failed"}}),
            );
            return ExitCode::FAILURE;
        }
        if text.contains("before you had read every tool result") {
            session.read_rest(text);
            // This verdict counts only once nothing was left out.
            session.verdict(if session.whole_file() {
                json!({"issues": [{"priority": "P0", "reason": "Found in the last part."}]})
            } else {
                json!({"issues": []})
            });
            continue;
        }
        if scenario == "hasty" {
            session.read_first_part_only();
        } else if session.offered("contract_read_app") {
            session.review();
        }
        match scenario.as_str() {
            "hang" | "slow-start" => {
                fs::write(store().join("ready"), "").unwrap();
                loop {
                    thread::sleep(Duration::from_secs(60));
                }
            }
            "compacted" => step(session.next(), "DONE", "checkpoint", json!({})),
            _ => {}
        }
        session.verdict(if scenario == "unstructured" {
            Value::Null
        } else {
            json!({"issues": []})
        });
    }
    ExitCode::SUCCESS
}

struct Session {
    url: String,
    authorization: String,
    prefix: String,
    tools: Vec<Value>,
    step: u64,
    cut: bool,
    /// What a hasty model has seen of its one tool result.
    seen: String,
}

impl Session {
    fn next(&mut self) -> u64 {
        self.step += 1;
        self.step
    }

    fn connect(&mut self) {
        let initialize = json!({"protocolVersion": "2025-11-25", "capabilities": {}});
        let (status, _) = self.post("initialize", initialize.clone(), "Bearer guessed");
        assert!(
            status.contains("401"),
            "only the review's CLI reaches its tools: {status}"
        );
        let authorization = self.authorization.clone();
        self.post("initialize", initialize, &authorization);
        let (_, listed) = self.post("tools/list", json!({}), &authorization);
        self.tools = listed["result"]["tools"].as_array().unwrap().clone();
    }

    fn post(&self, method: &str, params: Value, authorization: &str) -> (String, Value) {
        let (address, path) = self
            .url
            .strip_prefix("http://")
            .unwrap()
            .split_once('/')
            .unwrap();
        let body =
            json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
        let mut stream = TcpStream::connect(address).unwrap();
        write!(
            stream,
            "POST /{path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: {authorization}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).unwrap();
        let (head, body) = reply.split_once("\r\n\r\n").unwrap();
        (
            head.lines().next().unwrap().into(),
            serde_json::from_str(body).unwrap_or(Value::Null),
        )
    }

    fn offered(&self, name: &str) -> bool {
        self.tools
            .iter()
            .any(|tool| tool["name"] == name && self.prefix.len() + name.len() <= NAME_BYTES)
    }

    fn respond(&mut self, text: &str) {
        let index = self.next();
        step(
            index,
            "DONE",
            "agent_response",
            json!({"text_delta": text, "usage": {"input_tokens": 100, "output_tokens": 10, "thinking_tokens": 4, "cache_read_tokens": 1000}}),
        );
    }

    /// Call a tool as the model does; the text the model gets.
    fn call(&mut self, name: &str, arguments: Value) -> String {
        assert!(self.offered(name), "{name} is not offered");
        self.respond("");
        let index = self.next();
        let called = format!("{}{name}", self.prefix);
        let info = json!({"name": called, "parameters": arguments});
        step(
            index,
            "ACTIVE",
            "tool",
            json!({"tool_name": called, "tool_info": info}),
        );
        let authorization = self.authorization.clone();
        let (_, reply) = self.post(
            "tools/call",
            json!({"name": name, "arguments": arguments}),
            &authorization,
        );
        let texts: Vec<&str> = reply["result"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect();
        let mut text = texts.join("\n");
        if self.cut || text.len() > RESULT_BYTES {
            text = "The tool's output was truncated due to being too long. You can find the full output in a file.".into();
        }
        let failed = reply["result"]["isError"] == true;
        let (state, outcome) = if failed {
            (
                "ERROR",
                json!({"error": {"type": "TOOL_ERROR", "message": text}}),
            )
        } else {
            ("DONE", json!({"output": text}))
        };
        let mut info = info;
        info.as_object_mut()
            .unwrap()
            .extend(outcome.as_object().unwrap().clone());
        step(
            index,
            state,
            "tool",
            json!({"tool_name": called, "tool_info": info}),
        );
        text
    }

    /// Read a text to its end by the cursors its parts name, without the parts' marks.
    fn whole(&mut self, first: String) -> String {
        let mut whole = String::new();
        let mut part = first;
        loop {
            let Some((text, mark)) = part.rsplit_once("\n[Part ") else {
                return whole + &part;
            };
            whole.push_str(text);
            let Some((_, cursor)) = mark.split_once("cursor \"") else {
                return whole;
            };
            let cursor = cursor.split('"').next().unwrap().to_owned();
            part = self.call("continue_result", json!({"cursor": cursor}));
        }
    }

    /// Read the whole file, as many tool runs as it takes, and keep what the model was sent.
    fn review(&mut self) {
        let mut seen = String::new();
        let mut offset = json!(1);
        while !offset.is_null() {
            let first = self.call(
                "contract_read_app",
                json!({"path": "content.txt", "offset": offset, "limit": 500}),
            );
            if self.cut {
                return;
            }
            let read: Value = serde_json::from_str(&self.whole(first)).unwrap();
            for line in read["lines"].as_array().unwrap() {
                seen.push_str(line["text"].as_str().unwrap());
            }
            offset = read["nextOffset"].clone();
        }
        fs::write(store().join("seen"), seen).unwrap();
    }

    fn verdict(&mut self, verdict: Value) {
        self.respond(&verdict.to_string());
        write(
            &json!({"event": "result", "result": {"conversation_id": CONVERSATION, "status": "SUCCESS", "response": verdict.to_string(), "structured_output": verdict}}),
        );
    }

    /// Ask for the file, read the first part and ignore that there are more.
    fn read_first_part_only(&mut self) {
        let first = self.call(
            "contract_read_app",
            json!({"path": "content.txt", "offset": 1, "limit": 500}),
        );
        let (part, _) = first.rsplit_once("\n[Part 1 of ").expect("a long result");
        self.seen.push_str(part);
    }

    /// Take the parts out of a message that delivers them; a line of its own ends it.
    fn read_rest(&mut self, message: &str) {
        let (parts, _) = message.rsplit_once('\n').unwrap();
        for part in parts.split("\n[Part ").skip(1) {
            let (heading, text) = part.split_once("]\n").unwrap();
            assert!(heading.contains("contract_read_app"), "{heading}");
            self.seen.push_str(text);
        }
    }

    /// Whether the result is complete, and so valid JSON; keep the file it holds.
    fn whole_file(&self) -> bool {
        let Ok(read) = serde_json::from_str::<Value>(&self.seen) else {
            return false;
        };
        let lines: String = read["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line["text"].as_str().unwrap())
            .collect();
        fs::write(store().join("seen"), lines).unwrap();
        true
    }

    /// Answer a follow-up with how much of the saved review could be read.
    fn answer_question(&mut self, text: &str) {
        let evidence = match text.split_once("starting with cursor \"") {
            None => text.to_owned(),
            Some((_, cursor)) => {
                let cursor = cursor.split('"').next().unwrap().to_owned();
                let first = self.call("continue_result", json!({"cursor": cursor}));
                self.whole(first) + text
            }
        };
        fs::write(store().join("evidence"), evidence).unwrap();
        self.respond("I read it all.");
        write(
            &json!({"event": "result", "result": {"conversation_id": CONVERSATION, "status": "SUCCESS", "response": "I read it all."}}),
        );
    }
}
