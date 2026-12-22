//! The complete public tool surface; deliberately no credential or Human actions.
use super::{
    input::{MAX_WAIT_SECONDS, MIN_SCOPE_IDS, RUN_LIST_LIMIT, SCOPE_IDS},
    page::PAGE_ENTRIES,
    tool::{PluginTool, ReadTool, ToolId, VerifyTool},
};
use crate::{
    inspect::DEFAULT_LOG_TAIL_LINES, runs::RESULT_PAGE_SIZE, types::MAX_RUN_COMMENT_CHARS,
};
use serde_json::{Map, Value, json};
use std::borrow::Cow;

/// One tool's protocol-neutral wire contract, used for MCP discovery.
pub struct Tool {
    pub name: &'static str,
    /// The name a host shows a person.
    pub title: &'static str,
    pub description: Cow<'static, str>,
    pub schema: Map<String, Value>,
    /// The schema of a successful structured result; a failure carries `{code, message}`.
    pub output_schema: Map<String, Value>,
    pub hints: Hints,
}

pub struct Hints {
    pub open_world: bool,
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
}

/// Match core's ASCII RequestKey bound, keeping retry identities compact in stored receipts.
const REQUEST_KEY_CHARS: usize = 128;

/// Match the core log snapshot bound so one MCP response stays bounded.
const LOG_TAIL_LINES: usize = 200;
/// Match the core literal-search bound to limit scanning input per request.
const LOG_SEARCH_CHARS: usize = 2048;
/// Match core's identifier bound for a backend name, so a name no declaration can use is
/// refused before the provider lookup.
const BACKEND_NAME_CHARS: usize = 64;

// The outer object is typed; only each individual JSON Schema value needs `json!`.
macro_rules! object {
    ({$($key:literal : $value:tt),+ $(,)?}) => {
        Map::from_iter([$(($key.into(), json!($value))),+])
    };
}

pub fn tools() -> Vec<Tool> {
    let scope = json!({"oneOf": [
        {"type":"object","properties":{"kind":{"const":"all"}},"required":["kind"],"additionalProperties":false},
        {"type":"object","properties":{"kind":{"const":"artifact"},"artifactId":{"type":"string"}},"required":["kind","artifactId"],"additionalProperties":false},
        {"type":"object","properties":{"kind":{"const":"eval"},"evalId":{"type":"string"}},"required":["kind","evalId"],"additionalProperties":false},
        {"type":"object","properties":{"kind":{"const":"artifacts"},"artifactIds":{"type":"array","items":{"type":"string"},"minItems":MIN_SCOPE_IDS,"maxItems":SCOPE_IDS}},"required":["kind","artifactIds"],"additionalProperties":false},
        {"type":"object","properties":{"kind":{"const":"evals"},"evalIds":{"type":"array","items":{"type":"string"},"minItems":MIN_SCOPE_IDS,"maxItems":SCOPE_IDS}},"required":["kind","evalIds"],"additionalProperties":false}
    ]});
    let string = json!({"type":"string"});
    vec![
        tool(
            ReadTool::Plugins,
            "List plugins",
            "List the built-in and installed plugins by namespace.",
            Map::new(),
            &[],
        ),
        tool(
            PluginTool::Add,
            "Add a plugin",
            "Install a plugin folder from an absolute path. Only run for a package the user trusts.",
            object!({"path":string}),
            &["path"],
        ),
        tool(
            PluginTool::Remove,
            "Remove a plugin",
            "Remove an installed plugin by its namespace.",
            object!({"namespace":string}),
            &["namespace"],
        ),
        tool(
            VerifyTool::Start,
            "Verify",
            "Submit a durable Run and return its reference; acceptance is not approval. A request key retries the same attempt in this project; different arguments for the same key are refused. Set profile_variables to override declared .artfprofiles match variables for this Run only; use null for a default branch. A comment, a short note on what you are working on, is shown to people with the Run and changes nothing it does. Speculation defaults off; ignore_gates runs evals without waiting on or being blocked by dependency gates (a sign-off still waits for its own Artifact's machine evals) and is independent of speculate; concurrency is unlimited unless jobs is explicitly given; backend limits still apply. Sign-offs the Run selected never hold up other evals (one outside the scope does, and the Run ends incomplete until the scope includes it): the Run stays waiting_human while one is claimed or its idle grace runs, then ends yellow when only sign-offs remain, which is not full approval.",
            object!({"scope":scope,"jobs":{"type":"integer","minimum":1,"maximum":u32::MAX},"request_key":{"type":"string","pattern":format!("^[A-Za-z0-9._:-]{{1,{REQUEST_KEY_CHARS}}}$")},"comment":{"type":"string","minLength":1,"maxLength":MAX_RUN_COMMENT_CHARS},"speculate":{"type":"boolean","default":false},"ignore_gates":{"type":"boolean","default":false},"profile_variables":{"type":"object","additionalProperties":{"type":["string","null"]}}}),
            &["scope"],
        ),
        tool(
            VerifyTool::Cancel,
            "Cancel a Run",
            "Explicitly request cancellation; committed evidence remains. Observe settlement for cleanup.",
            object!({"run":string}),
            &["run"],
        ),
        tool(
            ReadTool::Status,
            "Predict a verify",
            "Predict execute/reuse/wait using the CLI's status operation. May run trusted fingerprint commands.",
            object!({"scope":scope}),
            &[],
        ),
        tool(
            ReadTool::Graph,
            "Show the Artifact graph",
            "Discover static Artifacts, eval criteria, input/consumer relations and cycles without running commands. Scope selects required inputs; impact includes downstream consumers and their inputs, conservatively, not exact cache invalidation.",
            object!({"scope":scope,"impact":{"type":"boolean","default":false}}),
            &[],
        ),
        tool(
            ReadTool::Logs,
            "Read request logs",
            format!(
                "Inspect runtime stdout/stderr without the full request. Defaults to last {DEFAULT_LOG_TAIL_LINES} lines per stream; explicit evidence distinguishes full local capture, partial, saved audit and missing. Search is literal. Tail/range exclusive. next_start continues forward queries."
            ),
            object!({"id":string,"stream":{"enum":["stdout","stderr","both"],"default":"both"},"tail":{"type":"integer","minimum":1,"maximum":LOG_TAIL_LINES},"start":{"type":"integer","minimum":1},"end":{"type":"integer","minimum":1},"search":{"type":"string","minLength":1,"maxLength":LOG_SEARCH_CHARS}}),
            &["id"],
        ),
        tool(
            ReadTool::Config,
            "Check declarations",
            "Validate declarations, without hashing or executing project tools.",
            Map::new(),
            &[],
        ),
        tool(
            ReadTool::Expand,
            "Expand declarations",
            "Each Artifact's binding as written (file, line, macro) and the declaration it expands to, as .artf code with macros and toolsets filled in. One Artifact, or all.",
            object!({"artifact":string}),
            &[],
        ),
        tool(
            ReadTool::Symbols,
            "List symbols",
            "Every global binding of the project and its plugins: Artifacts, tools, profiles, macros with their parameters and defaults, and where each is declared. A macro that makes a graph also lists the inputs a call fills, with what each needs, and its outputs.",
            Map::new(),
            &[],
        ),
        tool(
            ReadTool::Tips,
            "Read an Artifact's tips",
            "How to make an Artifact well: the tips its author wrote, with their text and, for an Artifact of a graph, what the graph's names are in this project. Read them before making or changing an Artifact. Without one, lists every Artifact that has tips and when to read each. Tips are advice, not criteria.",
            object!({"artifact":string}),
            &[],
        ),
        tool(
            ReadTool::Runs,
            "List Runs",
            "List this repository's saved Runs, newest first. Offset selects older records.",
            object!({"limit":{"type":"integer","minimum":0,"maximum":RUN_LIST_LIMIT,"default":RUN_LIST_LIMIT},"offset":{"type":"integer","minimum":0}}),
            &[],
        ),
        tool(
            ReadTool::Run,
            "Show a Run",
            "Read the saved Run audit or, with summary, just the state, profile variables, request counts, requests needing action, waiting sign-offs and unmet obligations. With seconds greater than 0, wait for a change or settlement. Alternatively wait_for_action implies summary and waits until a failure, no machine work remains, or settlement. It returns a Task when supported; otherwise it returns the latest summary at the inline deadline. Cancelling the read never cancels the Run.",
            object!({"run":string,"seconds":{"type":"integer","minimum":0,"maximum":MAX_WAIT_SECONDS,"default":0},"summary":{"type":"boolean","default":false},"wait_for_action":{"type":"boolean","default":false}}),
            &["run"],
        ),
        tool(
            ReadTool::Requests,
            "List requests",
            "Read requests from this repository, optionally one Run. No sign-off authority.",
            object!({"run":string}),
            &[],
        ),
        tool(
            ReadTool::Request,
            "Show a request",
            "Read saved request audit and criteria. No claim or submit.",
            object!({"id":string}),
            &["id"],
        ),
        tool(
            ReadTool::Session,
            "Show an Agent session",
            "Read saved Agent conversation or summary. Never send a follow-up.",
            object!({"reference":string,"summary":{"type":"boolean","default":false}}),
            &["reference"],
        ),
        tool(
            ReadTool::Tools,
            "Check review tools",
            "Static preflight only; never execute tools or start sessions.",
            object!({"eval":string,"artifact":string,"audience":{"enum":["agent","human"]},"tool":string}),
            &[],
        ),
        tool(
            ReadTool::Doctor,
            "Check readiness",
            "Inspect backend and state readiness without changing credentials.",
            Map::new(),
            &[],
        ),
        tool(
            ReadTool::Models,
            "List models",
            "List models available from the named built-in or configured custom Verify backend.",
            object!({"provider":{"type":"string","pattern":format!("^[A-Za-z0-9][A-Za-z0-9_-]{{0,{}}}$", BACKEND_NAME_CHARS - 1)}}),
            &["provider"],
        ),
        tool(
            ReadTool::Remote,
            "Show the remote store",
            "Inspect the team review store, sign-in, team in use and reachability; never disclose the token.",
            Map::new(),
            &[],
        ),
        tool(
            ReadTool::Cache,
            "Show a cache record",
            "Read latest reusable record, or full history; never remove a record.",
            object!({"key":string,"history":{"type":"boolean","default":false}}),
            &["key"],
        ),
    ]
}
fn tool(
    id: impl Into<ToolId>,
    title: &'static str,
    description: impl Into<Cow<'static, str>>,
    mut properties: Map<String, Value>,
    required: &[&str],
) -> Tool {
    let id = id.into();
    let description = description.into();
    let description = if matches!(id, ToolId::Read(_)) {
        properties.insert("cursor".into(), json!({"type":"string"}));
        format!(
            "{description} Returns bounded JSON text pages: concatenate entries.text, following next_cursor, then parse JSON."
        ).into()
    } else {
        description
    };
    properties.insert(
        "project".into(),
        json!({"type":"string","description":"The absolute project folder; needed only when the host names no project."}),
    );
    let schema = object!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
    Tool {
        name: id.name(),
        title,
        description,
        schema,
        output_schema: output(id),
        hints: annotations(id),
    }
}

/// What each tool's successful structured result conforms to. Every inspection returns a
/// page of JSON text: the schema bounds the page and the library owns the text.
fn output(id: ToolId) -> Map<String, Value> {
    let string = json!({"type":"string"});
    let mut schema = match id {
        ToolId::Read(_) => object!({
            "type":"object",
            "properties":{
                "encoding":{"const":"json"},
                "entries":{"type":"array","minItems":PAGE_ENTRIES,"maxItems":PAGE_ENTRIES,"items":{
                    "type":"object",
                    "properties":{"offset":{"type":"integer","minimum":0},"text":string},
                    "required":["offset","text"],
                    "additionalProperties":false
                }},
                "next_cursor":{"type":["string","null"]}
            },
            "required":["encoding","entries","next_cursor"],
            "additionalProperties":false
        }),
        // A plain result carries the Run reference; a Task's result adds the settled outcome.
        ToolId::Verify(VerifyTool::Start) => object!({
            "type":"object",
            "properties":{
                "run":string,
                "outcome":{"enum":["GREEN","RED","INCOMPLETE","YELLOW","ERROR","CANCELLED"]},
                "waiting_signoff_count":{"type":"integer","minimum":0},
                "waiting_signoffs":{"type":"array","maxItems":RESULT_PAGE_SIZE,"items":{
                    "type":"object",
                    "properties":{"request":string,"eval":string},
                    "required":["request","eval"],
                    "additionalProperties":false
                }}
            },
            "required":["run"],
            "dependentRequired":{"outcome":["waiting_signoff_count","waiting_signoffs"]},
            "additionalProperties":false
        }),
        ToolId::Verify(VerifyTool::Cancel) => object!({
            "type":"object",
            "properties":{
                "run":string,
                "state":{"enum":["preparing","running","waiting","waiting_human","cancelling","green","red","incomplete","yellow","error","cancelled"]},
                "cancellation_requested":{"type":"boolean"}
            },
            "required":["run","state","cancellation_requested"],
            "additionalProperties":false
        }),
        ToolId::Plugin(PluginTool::Add) => object!({
            "type":"object",
            "properties":{
                "action":{"const":"added"},
                "namespace":string,
                "title":string,
                "builtin":{"type":"boolean"},
                "viewer":{"type":"boolean"},
                "origin":{
                    "type":"object",
                    "description":"The Git repository it was added from.",
                    "properties":{"url":string,"commit":string,"path":string},
                    "required":["url"],
                    "additionalProperties":false
                }
            },
            "required":["action","namespace","title","builtin","viewer"],
            "additionalProperties":false
        }),
        ToolId::Plugin(PluginTool::Remove) => object!({
            "type":"object",
            "properties":{"action":{"const":"removed"},"namespace":string},
            "required":["action","namespace"],
            "additionalProperties":false
        }),
    };
    if matches!(id, ToolId::Verify(_) | ToolId::Read(ReadTool::Run)) {
        let properties = schema
            .get_mut("properties")
            .expect("every result schema declares properties");
        properties["verify_url"] =
            json!({"type":"string", "description":"Open this Run in the local browser."});
        properties["review_urls"] = json!({
            "type":"object", "additionalProperties": {"type":"string"},
            "description":"Review links by request ID. The paged Run document includes every waiting sign-off."
        });
    }
    schema
}

enum Effect {
    ReadOnly,
    Mutating(Mutation),
}

enum Mutation {
    NonIdempotent,
    IdempotentDestructive,
}

enum Reach {
    Closed,
    Open,
}

fn annotations(id: ToolId) -> Hints {
    use ReadTool as Read;
    use VerifyTool as Verify;
    let (effect, reach) = match id {
        ToolId::Verify(Verify::Start) => (Effect::Mutating(Mutation::NonIdempotent), Reach::Open),
        ToolId::Verify(Verify::Cancel) => (
            Effect::Mutating(Mutation::IdempotentDestructive),
            Reach::Closed,
        ),
        ToolId::Plugin(PluginTool::Add) => {
            (Effect::Mutating(Mutation::NonIdempotent), Reach::Closed)
        }
        ToolId::Plugin(PluginTool::Remove) => (
            Effect::Mutating(Mutation::IdempotentDestructive),
            Reach::Closed,
        ),
        ToolId::Read(Read::Status) => (Effect::Mutating(Mutation::NonIdempotent), Reach::Closed),
        ToolId::Read(Read::Models | Read::Remote) => (Effect::ReadOnly, Reach::Open),
        ToolId::Read(
            Read::Graph
            | Read::Logs
            | Read::Config
            | Read::Expand
            | Read::Symbols
            | Read::Tips
            | Read::Runs
            | Read::Run
            | Read::Requests
            | Read::Request
            | Read::Session
            | Read::Tools
            | Read::Doctor
            | Read::Cache
            | Read::Plugins,
        ) => (Effect::ReadOnly, Reach::Closed),
    };
    Hints {
        open_world: matches!(reach, Reach::Open),
        read_only: matches!(effect, Effect::ReadOnly),
        destructive: matches!(effect, Effect::Mutating(Mutation::IdempotentDestructive)),
        idempotent: !matches!(effect, Effect::Mutating(Mutation::NonIdempotent)),
    }
}
