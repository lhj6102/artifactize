//! The production runtime in a disposable state, seen by a loopback HTTP client.
use crate::support::{Project, WATCHDOG, until};
use artifactize_core::{
    config::plugins,
    inspect,
    limits::Limits,
    platform,
    project::{VerifyOptions, selection::Selection},
    review, runs,
    runtime::Verdict,
    types::{RequestId, RunId},
    web,
};
use reqwest::{Client, RequestBuilder, Response, StatusCode, header};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
use tokio_util::sync::CancellationToken;

const TAB: &str = "8e7831ec-263d-4d51-95ab-37431d065123";

struct Waiting {
    project: Project,
    run: RunId,
    id: RequestId,
}

impl Waiting {
    async fn new(declaration: &str) -> (Self, Site) {
        Self::start(Project::new(), declaration).await
    }

    async fn start(project: Project, declaration: &str) -> (Self, Site) {
        project.declare(declaration);
        Limits::set_signoff_idle_grace(&project.state, Duration::ZERO).unwrap();
        // Start the site *before* the Run ends; keep its original address throughout.
        let site = Site::start(&project).await;
        let context = project.context();
        let run = runs::start(&context, &Selection::All, &VerifyOptions::default(), None)
            .await
            .unwrap()
            .run;
        let outcome = runs::wait(&context, &run, Some(WATCHDOG), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(outcome.state, runs::State::Yellow, "VE-WEB-LIFETIME");
        let id = runs::view(&context, &run).await.unwrap().requests[0]
            .id
            .clone();
        (Self { project, run, id }, site)
    }

    // Only fixture control uses test-support, never observation of product state.
    async fn stop(&self) {
        web::shutdown(&self.project.state, self.project.executable())
            .await
            .unwrap();
    }
}

const REVIEW: &str = r#"
    artf app : files = {
        path = "content.txt"
        eval sign : human = { title = "Check the text"
            instruction = "Read the contract input." }
    }
"#;

struct Site {
    client: Client,
    origin: String,
}

impl Site {
    async fn start(project: &Project) -> Self {
        let origin = web::ensure(&project.state, project.executable())
            .await
            .unwrap();
        let url = url::Url::parse(&origin).unwrap();
        assert!(
            match url.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            },
            "VE-WEB-LIFETIME: the runtime advertises its own loopback listener"
        );
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(WATCHDOG)
            .build()
            .unwrap();
        Self { client, origin }
    }

    /// The server's Host under another name that resolves to the same loopback port.
    fn rebound(&self) -> String {
        let url = url::Url::parse(&self.origin).unwrap();
        format!("rebound.invalid:{}", url.port().unwrap())
    }

    /// A same-origin GET, as the page's own EventSource and frames send it: no Origin.
    fn get(&self, path: &str) -> RequestBuilder {
        self.client.get(format!("{}{path}", self.origin))
    }

    /// A command exactly as a fresh tab of the local page sends it, with no credential.
    fn api(&self, command: &str, args: Value) -> RequestBuilder {
        self.client
            .post(format!("{}/api/{command}", self.origin))
            .header(header::ORIGIN, &self.origin)
            .header("X-Artifactize", "1")
            .header("X-Artifactize-Tab", TAB)
            .json(&args)
    }

    async fn call(&self, command: &str, args: Value) -> Value {
        json_response(self.api(command, args)).await
    }
}

async fn success(request: RequestBuilder) -> Response {
    let response = request.send().await.unwrap();
    assert!(
        response.status().is_success(),
        "{}: {}",
        response.status(),
        response.text().await.unwrap()
    );
    response
}

async fn json_response(request: RequestBuilder) -> Value {
    success(request).await.json().await.unwrap()
}

async fn denied(request: RequestBuilder) {
    let status = request.send().await.unwrap().status();
    assert!(
        status.is_client_error(),
        "LIB-WEB-ACCESS: expected refusal, got {status}"
    );
}

/// One request deviating from the page's own command in a single header.
const FORGERIES: [(&str, Forgery); 10] = [
    ("host", Forgery::Rebound),
    ("host", Forgery::Localhost),
    ("origin", Forgery::Remove),
    ("origin", Forgery::Set("https://other.invalid")),
    ("origin", Forgery::Set("http://127.0.0.1:1")),
    ("origin", Forgery::Set("null")),
    ("sec-fetch-site", Forgery::Set("cross-site")),
    ("sec-fetch-site", Forgery::Set("same-site")),
    ("x-artifactize", Forgery::Remove),
    ("content-type", Forgery::Set("text/plain")),
];

#[derive(Clone, Copy)]
enum Forgery {
    Rebound,
    Localhost,
    Remove,
    Set(&'static str),
}

impl Site {
    /// Every forgery of a command, and the command as a GET with its arguments in the query,
    /// is refused before it can act.
    async fn refuses_other_sites(&self, command: &str, args: &Value) {
        for (name, forgery) in FORGERIES {
            let mut request = self.api(command, args.clone()).build().unwrap();
            let headers = request.headers_mut();
            match forgery {
                Forgery::Rebound => headers.insert(name, self.rebound().parse().unwrap()),
                Forgery::Localhost => headers.insert(
                    name,
                    self.rebound()
                        .replace("rebound.invalid", "localhost")
                        .parse()
                        .unwrap(),
                ),
                Forgery::Remove => headers.remove(name),
                Forgery::Set(value) => headers.insert(name, value.parse().unwrap()),
            };
            // Forbidden at the edge, not a command's own refusal: a submit of an unclaimed
            // review would fail as a client error even if the request were admitted.
            let status = self.client.execute(request).await.unwrap().status();
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "LIB-WEB-ACCESS: {command} with invalid {name}"
            );
        }
        let query: Vec<(String, String)> = args
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| {
                (
                    key.clone(),
                    value.as_str().map_or(value.to_string(), str::to_owned),
                )
            })
            .collect();
        let mut get = self.api(command, args.clone()).build().unwrap();
        *get.method_mut() = reqwest::Method::GET;
        *get.body_mut() = None;
        get.url_mut()
            .query_pairs_mut()
            .extend_pairs(query.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        let status = self.client.execute(get).await.unwrap().status();
        assert!(
            status.is_client_error(),
            "LIB-WEB-ACCESS: a GET of {command} is refused, got {status}"
        );
    }
}

#[tokio::test]
async fn a_fresh_browser_opens_the_review_but_other_sites_cannot_read_or_act() {
    let program = json!(platform::path_text(Path::new(env!(
        "CARGO_BIN_EXE_verify-contract-fixture"
    ))));
    let (waiting, site) = Waiting::new(&format!(
        r#"
        tool contract = {{
            human write = command(command = {program}, args = ["mark", "written"], kind = "output", description = "Record this invocation.")
        }}
        artf app : files & contract = {{
            path = "content.txt"
            eval sign : human = {{ title = "Check the text"
                instruction = "Read the contract input." }}
        }}
    "#
    ))
    .await;
    let id = &waiting.id;
    let repo = &waiting.project.repo;
    // A link clicked in a conversation on another site is a cross-site top-level navigation.
    let navigate = |path: &str| {
        site.get(path)
            .header("Sec-Fetch-Site", "cross-site")
            .header("Sec-Fetch-Mode", "navigate")
            .header("Sec-Fetch-Dest", "document")
    };
    for path in [format!("/?run={}", waiting.run), format!("/?request={id}")] {
        let page = success(navigate(&path)).await;
        assert!(!page.headers().contains_key(header::SET_COOKIE));
        assert!(
            page.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
        let html = page.text().await.unwrap();
        assert!(
            !html.contains("Read the contract input."),
            "LIB-WEB-ACCESS: the page itself carries no review data"
        );
        denied(navigate(&path).header(header::HOST, site.rebound())).await;
    }
    let open = json!({"id":id, "reload":true});
    let view = site.call("human_open", open.clone()).await;
    assert_eq!(view["id"], id.as_str());
    assert_eq!(
        view["stage"], "claim",
        "LIB-WEB-REVIEW: read without claiming"
    );
    assert!(
        view["instruction"]
            .to_string()
            .contains("Read the contract input."),
        "LIB-WEB-ACCESS: a fresh browser reads the review without pairing"
    );
    let claim = json!({"id":id,"job":1});
    let run = json!({"id":id,"tool":"contract_write_app","job":2});
    let verdict = json!({"id":id,"change":{"kind":"verdict","verdict":"GREEN"}});
    let submit = json!({"id":id,"job":3});
    for (command, args) in [
        ("human_open", &open),
        ("human_claim", &claim),
        ("human_run", &run),
        ("human_draft_edit", &verdict),
        ("human_draft_submit", &submit),
    ] {
        site.refuses_other_sites(command, args).await;
    }
    for request in [
        site.get(&format!("/events?tab={TAB}"))
            .header(header::ORIGIN, "https://other.invalid"),
        site.get(&format!("/events?tab={TAB}"))
            .header("Sec-Fetch-Site", "cross-site"),
        site.get(&format!("/events?tab={TAB}"))
            .header(header::HOST, site.rebound()),
    ] {
        denied(request).await;
    }
    let read = review::read(&waiting.project.state, id).await.unwrap();
    assert!(
        read.owner.claim.is_none(),
        "LIB-WEB-ACCESS: nothing claimed"
    );
    // The reviewer's own page claims and chooses GREEN; another site still cannot act on it.
    site.call("human_claim", claim).await;
    site.call("human_draft_edit", verdict).await;
    for (command, args) in [("human_run", &run), ("human_draft_submit", &submit)] {
        site.refuses_other_sites(command, args).await;
    }
    assert!(
        !repo.join("written").exists(),
        "LIB-WEB-ACCESS: no forged request ran the tool"
    );
    let read = review::read(&waiting.project.state, id).await.unwrap();
    assert!(
        read.owner.request.status().is_human_wait(),
        "LIB-WEB-ACCESS: the verdict stays pending"
    );
    waiting.stop().await;
}

#[tokio::test]
async fn the_same_graph_and_saved_review_reopen_after_yellow_and_server_exit() {
    let (waiting, site) = Waiting::new(REVIEW).await;
    let Waiting { project, run, id } = &waiting;
    assert_eq!(
        web::ensure(&project.state, project.executable())
            .await
            .unwrap(),
        site.origin,
        "VE-WEB-LIFETIME: rediscover the live server"
    );
    let pane = site
        .call(
            "browse",
            json!({"navigate":{
                "run":{"kind":"reference","id":run}, "query":null, "older":null, "star":null,
                "full":true, "resync":true
            }}),
        )
        .await;
    assert_eq!(pane["run"]["id"], run.as_str());
    assert_eq!(pane["run"]["mark"]["status"], "YELLOW");
    let graph = site
        .call(
            "graph",
            json!({"source":{"kind":"run","run":run},"known":null}),
        )
        .await;
    assert!(
        graph["update"]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| node["name"] == "app"),
        "LIB-WEB-REVIEW: the selected Run's graph"
    );
    let view = site
        .call("human_open", json!({"id":id,"reload":true}))
        .await;
    assert_eq!(view["target"]["run"], run.as_str());
    assert_eq!(view["artifact"], "app");
    assert!(
        view["instruction"]
            .to_string()
            .contains("Read the contract input.")
    );
    site.call("human_claim", json!({"id":id,"job":1})).await;
    let claim = review::read(&project.state, id)
        .await
        .unwrap()
        .owner
        .claim
        .unwrap();
    assert_eq!(claim.reviewer.as_str(), view["reviewer"].as_str().unwrap());
    const ISSUE: &str = "Include the missing paragraph.";
    for change in [
        json!({"kind":"addIssue","text":ISSUE}),
        json!({"kind":"verdict","verdict":"RED"}),
    ] {
        site.call("human_draft_edit", json!({"id":id,"change":change}))
            .await;
    }
    let saved = review::read_draft(&project.state, id, &claim.reviewer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.verdict, Some(Verdict::Red));
    assert_eq!(saved.issues, [ISSUE]);
    waiting.stop().await;
    let site = Site::start(project).await;
    let restored = site.call("human_draft", json!({"id":id})).await;
    assert_eq!(restored["verdict"], "RED");
    assert_eq!(restored["issues"], json!([ISSUE]));
    let read = review::read(&project.state, id).await.unwrap();
    assert!(
        read.owner.request.status().is_human_wait(),
        "LIB-WEB-REVIEW: saving is not submitting"
    );
    if read.owner.claim.is_none() {
        site.call("human_claim", json!({"id":id,"job":1})).await;
    }
    site.call("human_draft_submit", json!({"id":id,"job":2}))
        .await;
    let submitted = inspect::request_show(&project.state, id, time::OffsetDateTime::UNIX_EPOCH)
        .await
        .unwrap();
    assert_eq!(
        submitted["result"],
        json!({"kind":"human","verdict":"RED","issues":[{"reason":ISSUE}]}),
        "LIB-WEB-REVIEW: the library sees the submitted draft"
    );
    waiting.stop().await;
}

fn install_viewer(project: &Project) {
    let package = project.sibling("viewer");
    fs::write(
        package.join("plugin.toml"),
        "namespace = \"fixture\"\ntitle = \"Contract viewer\"\n[viewer]\nentry = \"viewer.html\"\n",
    )
    .unwrap();
    fs::write(
        package.join("fixture.artf"),
        r#"tool fixture = { human view = viewer(description = "View the input.") }"#,
    )
    .unwrap();
    fs::write(
        package.join("viewer.html"),
        "<!doctype html><title>Contract plugin page</title>",
    )
    .unwrap();
    plugins::add(&project.repo, &package).unwrap();
}

async fn refused(request: RequestBuilder) {
    let response = request.send().await.unwrap();
    if !response.status().is_client_error() {
        let notice: Value = response.json().await.unwrap();
        assert_eq!(
            notice["error"], true,
            "LIB-WEB-TOOLS: expected refusal, got {notice}"
        );
    }
}

/// Wait until the Tool log named `key` holds a run that `shows` accepts.
async fn wait_for_log(mut events: Response, key: &Value, shows: impl Fn(&Value) -> bool) {
    let mut buffer = Vec::new();
    while let Some(chunk) = events.chunk().await.unwrap() {
        buffer.extend_from_slice(&chunk);
        while let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<_> = buffer.drain(..=end).collect();
            let Some(data) = line.strip_prefix(b"data:") else {
                continue;
            };
            let event: Value = serde_json::from_slice(data).unwrap();
            if event["event"] == "human-tool-log"
                && event["payload"]["logs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|log| {
                        &log["key"] == key && log["entries"].as_array().unwrap().iter().any(&shows)
                    })
            {
                return;
            }
        }
    }
    panic!("LIB-WEB-TOOLS: the event stream ended before it delivered the run's log");
}

#[tokio::test]
async fn only_an_admitted_tool_runs_and_its_output_arrives_before_exit() {
    let program = json!(platform::path_text(Path::new(env!(
        "CARGO_BIN_EXE_verify-contract-fixture"
    ))));
    let project = Project::new();
    fs::write(project.repo.join("other.txt"), "not reviewed").unwrap();
    let (waiting, site) = Waiting::start(project, &format!(r#"
        tool contract = {{
            human start = command(command = {program}, args = ["mark", "launched"], kind = "launch", description = "Start the fixture.")
            human write = command(command = {program}, args = ["mark", "written"], kind = "output", description = "Record this invocation.")
            human show = command(command = {program}, args = ["gate-output"], kind = "output", description = "Show live output.")
        }}
        artf other : files & contract = {{ path = "other.txt"
            basis = true }}
        artf app : files & contract = {{
            path = "content.txt"
            eval sign : human = {{ title = "Check the text"
                instruction = "Read the contract input." }}
        }}
    "#)).await;
    let id = &waiting.id;
    let open = site
        .call("human_open", json!({"id":id,"reload":true}))
        .await;
    assert!(
        open["tools"].as_array().unwrap().iter().any(|tool| {
            tool["name"] == "contract_show_app"
                && tool["action"].as_str().unwrap().contains("gate-output")
        }),
        "LIB-WEB-REVIEW: read the resolved action without claiming"
    );
    let tool = |name: &str, job: u32| site.api("human_run", json!({"id":id,"tool":name,"job":job}));
    refused(tool("contract_write_app", 1)).await;
    site.call("human_claim", json!({"id":id,"job":2})).await;
    // Declared and runnable, but not admitted to this request.
    refused(tool("contract_write_other", 3)).await;
    refused(site.api(
        "human_run",
        json!({"id":id, "tool":"contract_write_app", "job":4,
        "command":program,"args":["mark","override"]}),
    ))
    .await;
    let repo = &waiting.project.repo;
    assert!(!repo.join("written").exists() && !repo.join("override").exists());
    let write = json_response(tool("contract_write_app", 5)).await;
    assert_eq!(write["error"], false, "LIB-WEB-TOOLS: {write}");
    assert_eq!(fs::read_to_string(repo.join("written")).unwrap(), "ran");
    let events = success(site.get(&format!("/events?tab={TAB}"))).await;
    assert!(
        events.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let (notice, ()) = tokio::join!(json_response(tool("contract_show_app", 6)), async {
        wait_for_log(events, &json!({"kind":"review","request":id}), |entry| {
            let mut lines = entry["lines"].as_array().unwrap().iter();
            lines.any(|line| line["text"] == "review output before release")
        })
        .await;
        waiting.project.release();
    });
    assert_eq!(notice["error"], false, "LIB-WEB-TOOLS: {notice}");
    let launch = json_response(tool("contract_start_app", 7)).await;
    assert_eq!(launch["error"], false, "LIB-WEB-TOOLS: {launch}");
    until(|| async {
        fs::read_to_string(repo.join("launched"))
            .is_ok_and(|text| text == "ran")
            .then_some(())
    })
    .await;
    fs::write(repo.join("content.txt"), "no longer the admitted input").unwrap();
    fs::remove_file(repo.join("written")).unwrap();
    refused(tool("contract_write_app", 8)).await;
    assert!(
        !repo.join("written").exists(),
        "LIB-WEB-TOOLS: admission is rechecked"
    );
    waiting.stop().await;
}

#[tokio::test]
async fn an_artifacts_own_tool_runs_in_its_worktree_without_a_claim_or_an_override() {
    let program = json!(platform::path_text(Path::new(env!(
        "CARGO_BIN_EXE_verify-contract-fixture"
    ))));
    let (waiting, site) = Waiting::new(&format!(
        r#"
        tool contract = {{
            human write = command(command = {program}, args = ["mark", "written"], kind = "output", description = "Record this invocation.")
        }}
        artf other : files = {{ path = "content.txt"
            basis = true }}
        artf app : files & contract = {{
            path = "content.txt"
            eval sign : human = {{ title = "Check the text"
                instruction = "Read the contract input." }}
        }}
    "#
    ))
    .await;
    let id = &waiting.id;
    let repo = &waiting.project.repo;
    let page = site
        .call(
            "browse",
            json!({"navigate":{"run":{"kind":"reference","id":waiting.run},"query":null,"older":null,"star":null,"full":true,"resync":false}}),
        )
        .await;
    let branch = &page["run"]["branch"];
    let tools = site
        .call("artifact_tools", json!({"branch":branch,"artifact":"app"}))
        .await;
    assert!(
        tools
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "contract_write_app"),
        "{tools}"
    );
    let run = json!({"branch":branch,"artifact":"app","tool":"contract_write_app","job":1});
    site.refuses_other_sites("artifact_tool_run", &run).await;
    let with = |key: &str, value: Value| {
        let mut args = run.clone();
        args[key] = value;
        site.api("artifact_tool_run", args)
    };
    refused(with("command", program.clone())).await;
    refused(with("args", json!(["mark", "override"]))).await;
    // Declared, but composed by another Artifact.
    refused(with("artifact", json!("other"))).await;
    assert!(
        !repo.join("written").exists() && !repo.join("override").exists(),
        "LIB-WEB-TOOLS: the page only names a declared tool"
    );
    let events = success(site.get(&format!("/events?tab={TAB}"))).await;
    let notice = site.call("artifact_tool_run", run.clone()).await;
    assert_eq!(notice["error"], false, "LIB-WEB-TOOLS: {notice}");
    // The log is named by the worktree exactly as the page lists it.
    let mut listed = page["branches"].as_array().unwrap().iter();
    let workspace = &listed.find(|each| &each["key"] == branch).unwrap()["workspace"];
    let log = json!({"kind":"artifact","workspace":workspace,"branch":branch,"artifact":"app"});
    let ended = wait_for_log(events, &log, |entry| entry["end"]["error"] == false);
    tokio::time::timeout(Duration::from_secs(10), ended)
        .await
        .expect("LIB-WEB-TOOLS: the page's Artifact receives its Tool log");
    assert_eq!(fs::read_to_string(repo.join("written")).unwrap(), "ran");
    let review = site
        .call("human_open", json!({"id":id,"reload":true}))
        .await;
    assert_eq!(review["claim"], Value::Null, "the review stays unclaimed");
    waiting.stop().await;
}

#[tokio::test]
async fn viewer_reads_are_scoped_and_plugin_pages_are_sandboxed() {
    let project = Project::new();
    install_viewer(&project);
    let (waiting, site) =
        Waiting::start(project, &REVIEW.replace(": files", ": files & fixture")).await;
    let id = &waiting.id;
    fs::write(waiting.project.repo.join("sibling.txt"), "not reviewed").unwrap();
    site.call("human_claim", json!({"id":id,"job":1})).await;
    for (job, tool) in [(2, "files_view_app"), (3, "fixture_view_app")] {
        let notice = site
            .call("human_run", json!({"id":id,"tool":tool,"job":job}))
            .await;
        let viewer = &notice["viewer"];
        let number = viewer["session"]
            .as_u64()
            .unwrap_or_else(|| panic!("LIB-WEB-TOOLS: {notice}"));
        site.call("viewer_window", viewer.clone()).await;
        let read = |path: &str| {
            site.api("viewer_read_text", json!({"session":number,"path":path}))
                .header("X-Artifactize-Viewer", number)
        };
        assert_eq!(
            json_response(read("content.txt")).await,
            "original fingerprint input"
        );
        denied(read("sibling.txt")).await;
        if tool == "fixture_view_app" {
            let plugin = |site_header: &str| {
                site.get(&format!("/plugin/{number}"))
                    .header("Sec-Fetch-Dest", "iframe")
                    .header("Sec-Fetch-Site", site_header)
            };
            // Only the local page's own frame loads a plugin page, never a visit or another site.
            denied(site.get(&format!("/plugin/{number}"))).await;
            denied(plugin("cross-site")).await;
            let page = success(plugin("same-origin")).await;
            let policy = page.headers()[header::CONTENT_SECURITY_POLICY]
                .to_str()
                .unwrap();
            assert!(
                policy.split(';').any(|rule| {
                    let mut words = rule.split_whitespace();
                    words.next() == Some("sandbox")
                        && !words.any(|word| word == "allow-same-origin")
                }),
                "LIB-WEB-TOOLS: the plugin does not inherit the local site's origin"
            );
            assert!(page.text().await.unwrap().contains("Contract plugin page"));
        }
    }
    waiting.stop().await;
}
