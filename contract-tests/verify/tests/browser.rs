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
use reqwest::{Client, RequestBuilder, Response, header};
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
use tokio_util::sync::CancellationToken;

const TAB: &str = "8e7831ec-263d-4d51-95ab-37431d065123";
const OTHER_TAB: &str = "43aff86e-669c-4936-b2e7-4d7c8e32b91d";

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

struct Session {
    cookie: String,
    proof: String,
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

    fn get(&self, path: &str) -> RequestBuilder {
        self.client
            .get(format!("{}{path}", self.origin))
            .header(header::ORIGIN, &self.origin)
    }

    fn post(&self, path: &str, body: Value) -> RequestBuilder {
        self.client
            .post(format!("{}{path}", self.origin))
            .header(header::ORIGIN, &self.origin)
            .header("X-Artifactize", "1")
            .header("X-Artifactize-Tab", TAB)
            .json(&body)
    }

    fn api(&self, session: &Session, command: &str, args: Value) -> RequestBuilder {
        self.post(&format!("/api/{command}"), args)
            .header(header::COOKIE, &session.cookie)
            .header("X-Artifactize-Proof", &session.proof)
    }

    async fn call(&self, session: &Session, command: &str, args: Value) -> Value {
        json_response(self.api(session, command, args)).await
    }

    async fn pair(&self, waiting: &Waiting) -> Session {
        self.exchange(&self.challenge(waiting).await).await
    }

    async fn challenge(&self, waiting: &Waiting) -> String {
        let discovery = json_response(
            self.get("/session")
                .header("X-Artifactize", "1")
                .header("X-Artifactize-Tab", TAB),
        )
        .await;
        assert_eq!(discovery["paired"], false, "LIB-WEB-SESSION");
        let file = platform::absolute_folder(discovery["codeFile"].as_str().unwrap()).unwrap();
        let file = fs::canonicalize(file).unwrap();
        assert!(
            platform::paths_equal(file.parent().unwrap(), &waiting.project.state),
            "only read the disposable state's own pairing file"
        );
        let contents = fs::read_to_string(file).unwrap();
        let code = contents.trim();
        assert!(
            !code.is_empty() && !discovery.to_string().contains(code),
            "LIB-WEB-SESSION"
        );
        code.to_owned()
    }

    async fn exchange(&self, code: &str) -> Session {
        let response = success(self.post("/pair", json!({"code": code}))).await;
        let set = response.headers()[header::SET_COOKIE].to_str().unwrap();
        let mut parts = set.split(';').map(str::trim);
        let cookie = parts.next().unwrap().to_owned();
        for required in ["HttpOnly", "SameSite=Strict"] {
            assert!(
                parts
                    .clone()
                    .any(|part| part.eq_ignore_ascii_case(required)),
                "LIB-WEB-SESSION: the cookie must be {required}"
            );
        }
        let body: Value = response.json().await.unwrap();
        let proof = body["proof"].as_str().unwrap().to_owned();
        Session { cookie, proof }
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
        "LIB-WEB-SESSION: expected refusal, got {status}"
    );
}

#[tokio::test]
async fn the_link_and_the_cookie_alone_give_no_authority() {
    let (waiting, site) = Waiting::new(REVIEW).await;
    let id = &waiting.id;
    let open = json!({"id":id, "reload":true});
    let code = site.challenge(&waiting).await;
    for path in [format!("/?run={}", waiting.run), format!("/?request={id}")] {
        let page = success(site.get(&path)).await;
        assert!(!page.headers().contains_key(header::SET_COOKIE));
        assert!(
            page.headers()[header::CONTENT_TYPE]
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
        let html = page.text().await.unwrap();
        assert!(
            !html.contains(&code) && !html.contains("Read the contract input."),
            "LIB-WEB-SESSION: links reveal neither the code nor the review"
        );
    }
    denied(site.post("/api/human_open", open.clone())).await;
    denied(site.post("/pair", json!({"code":"not-the-pairing-code"}))).await;
    let session = site.exchange(&code).await;
    denied(site.post("/pair", json!({"code":code}))).await;
    let view = site.call(&session, "human_open", open.clone()).await;
    assert_eq!(view["id"], id.as_str());
    assert_eq!(
        view["stage"], "claim",
        "LIB-WEB-REVIEW: read without claiming"
    );
    let mut get = site
        .api(&session, "human_open", open.clone())
        .build()
        .unwrap();
    *get.method_mut() = reqwest::Method::GET;
    assert!(
        site.client
            .execute(get)
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    for (name, replacement) in [
        ("cookie", None),
        ("cookie", Some("unpaired=browser")),
        ("x-artifactize-proof", None),
        ("x-artifactize-proof", Some("unpaired")),
        ("x-artifactize", None),
        ("origin", None),
        ("origin", Some("https://other.invalid")),
        ("host", Some("other.invalid")),
        ("content-type", Some("text/plain")),
    ] {
        let mut request = site
            .api(&session, "human_open", open.clone())
            .build()
            .unwrap();
        if let Some(value) = replacement {
            request.headers_mut().insert(name, value.parse().unwrap());
        } else {
            request.headers_mut().remove(name);
        }
        let status = site.client.execute(request).await.unwrap().status();
        assert!(
            status.is_client_error(),
            "LIB-WEB-SESSION: invalid {name} accepted: {status}"
        );
    }
    denied(site.get(&format!("/events?tab={TAB}"))).await;
    denied(
        site.get(&format!("/events?tab={OTHER_TAB}"))
            .header(header::COOKIE, &session.cookie),
    )
    .await;
    assert!(
        review::read(&waiting.project.state, id)
            .await
            .unwrap()
            .owner
            .claim
            .is_none()
    );
    waiting.stop().await;
}

#[tokio::test]
async fn the_same_graph_and_saved_review_reopen_after_yellow_and_server_exit() {
    let (waiting, site) = Waiting::new(REVIEW).await;
    let Waiting { project, run, id } = &waiting;
    let old = site.pair(&waiting).await;
    assert_eq!(
        web::ensure(&project.state, project.executable())
            .await
            .unwrap(),
        site.origin,
        "VE-WEB-LIFETIME: rediscover the live server"
    );
    let pane = site
        .call(
            &old,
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
            &old,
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
        .call(&old, "human_open", json!({"id":id,"reload":true}))
        .await;
    assert_eq!(view["target"]["run"], run.as_str());
    assert_eq!(view["artifact"], "app");
    assert!(
        view["instruction"]
            .to_string()
            .contains("Read the contract input.")
    );
    site.call(&old, "human_claim", json!({"id":id,"job":1}))
        .await;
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
        site.call(&old, "human_draft_edit", json!({"id":id,"change":change}))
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
    denied(site.api(&old, "human_draft", json!({"id":id}))).await;
    let session = site.pair(&waiting).await;
    let restored = site.call(&session, "human_draft", json!({"id":id})).await;
    assert_eq!(restored["verdict"], "RED");
    assert_eq!(restored["issues"], json!([ISSUE]));
    let read = review::read(&project.state, id).await.unwrap();
    assert!(
        read.owner.request.status().is_human_wait(),
        "LIB-WEB-REVIEW: saving is not submitting"
    );
    if read.owner.claim.is_none() {
        site.call(&session, "human_claim", json!({"id":id,"job":1}))
            .await;
    }
    site.call(&session, "human_draft_submit", json!({"id":id,"job":2}))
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

async fn wait_for_output(mut events: Response, id: &RequestId) {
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
                        log["key"]["request"] == id.as_str()
                            && log["entries"].as_array().unwrap().iter().any(|entry| {
                                entry["lines"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .any(|line| line["text"] == "review output before release")
                            })
                    })
            {
                return;
            }
        }
    }
    panic!("LIB-WEB-TOOLS: the event stream ended before it delivered live output");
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
    let session = site.pair(&waiting).await;
    let open = site
        .call(&session, "human_open", json!({"id":id,"reload":true}))
        .await;
    assert!(
        open["tools"].as_array().unwrap().iter().any(|tool| {
            tool["name"] == "contract_show_app"
                && tool["action"].as_str().unwrap().contains("gate-output")
        }),
        "LIB-WEB-REVIEW: show the resolved action before running"
    );
    let tool = |name: &str, job: u32| {
        site.api(
            &session,
            "human_run",
            json!({"id":id,"tool":name,"job":job}),
        )
    };
    refused(tool("contract_write_app", 1)).await;
    site.call(&session, "human_claim", json!({"id":id,"job":2}))
        .await;
    // Declared and runnable, but not admitted to this request.
    refused(tool("contract_write_other", 3)).await;
    refused(site.api(
        &session,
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
    let events = success(
        site.get(&format!("/events?tab={TAB}"))
            .header(header::COOKIE, &session.cookie),
    )
    .await;
    assert!(
        events.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let (notice, ()) = tokio::join!(json_response(tool("contract_show_app", 6)), async {
        wait_for_output(events, id).await;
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
async fn viewer_reads_are_scoped_and_plugin_pages_are_sandboxed() {
    let project = Project::new();
    install_viewer(&project);
    let (waiting, site) =
        Waiting::start(project, &REVIEW.replace(": files", ": files & fixture")).await;
    let id = &waiting.id;
    let session = site.pair(&waiting).await;
    fs::write(waiting.project.repo.join("sibling.txt"), "not reviewed").unwrap();
    site.call(&session, "human_claim", json!({"id":id,"job":1}))
        .await;
    for (job, tool) in [(2, "files_view_app"), (3, "fixture_view_app")] {
        let notice = site
            .call(
                &session,
                "human_run",
                json!({"id":id,"tool":tool,"job":job}),
            )
            .await;
        let viewer = &notice["viewer"];
        let number = viewer["session"]
            .as_u64()
            .unwrap_or_else(|| panic!("LIB-WEB-TOOLS: {notice}"));
        site.call(&session, "viewer_window", viewer.clone()).await;
        let read = |path: &str| {
            site.api(
                &session,
                "viewer_read_text",
                json!({"session":number,"path":path}),
            )
            .header("X-Artifactize-Viewer", number)
        };
        assert_eq!(
            json_response(read("content.txt")).await,
            "original fingerprint input"
        );
        denied(read("sibling.txt")).await;
        if tool == "fixture_view_app" {
            let plugin = |tab: &str| {
                site.get(&format!("/plugin/{number}?tab={tab}"))
                    .header("Sec-Fetch-Dest", "iframe")
                    .header("Sec-Fetch-Site", "same-origin")
            };
            denied(plugin(TAB)).await;
            denied(plugin(OTHER_TAB).header(header::COOKIE, &session.cookie)).await;
            let page = success(plugin(TAB).header(header::COOKIE, &session.cookie)).await;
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
