use std::{fs, path::Path};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;
use crate::config::{parse_declaration, read_workspace_config};
use crate::test_os::printf_program;

struct Fixture {
    directory: TempDir,
    repo: PathBuf,
    output: PathBuf,
}

impl Fixture {
    fn new(tool: Value) -> Self {
        let directory = crate::test_os::tempdir();
        let repo = directory.path().join("repo");
        let output = directory.path().join("output");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&output).unwrap();
        // The paths tools see, which on Windows are long and without `\\?\`.
        let repo = crate::platform::canonicalize(&repo).unwrap();
        fs::write(
            crate::test_declaration::source_path(output.join("retained")),
            "caller-owned",
        )
        .unwrap();
        write_artifact(&(repo), &repo, "a", json!({"inspect":tool}), "Review a.");
        Self {
            directory,
            repo,
            output,
        }
    }

    fn script(&self, code: &str) {
        crate::test_os::write_python_script(&self.repo.join("tool.py"), code);
    }

    async fn call(&self, args: Value) -> ToolResult {
        let config = read_workspace_config(&self.repo).unwrap();
        let registry = Registry::new(&config, &"a/review".parse().unwrap()).unwrap();
        let result = registry
            .call(
                "a-tools_inspect_a",
                args,
                &self.output,
                CancellationToken::new(),
            )
            .await;
        assert_eq!(self.output_entries(), [self.output.join("retained")]);
        result
    }

    fn output_entries(&self) -> Vec<PathBuf> {
        fs::read_dir(&self.output)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    }
}

fn write_artifact(root: &Path, path: &Path, name: &str, tools: Value, instruction: &str) {
    fs::create_dir_all(path).unwrap();
    crate::test_declaration::write(
        root,
        path.join("index.artf"),
        json!({
            "name":name,
            "views":{"agent_tools":tools},
            "evals":[
                {
                    "id":"review",
                    "title":"Review",
                    "profile":{"kind":"agent","backend":"openai","model":"test","reasoning":"high"},
                    "payload":{"instruction":instruction},
                },
            ],
        })
        .to_string(),
    )
    .unwrap();
}

fn command() -> Value {
    json!({
        "description":"Inspect {artifactName}",
        "protocol":"json",
        "command":crate::test_os::python_program(),
        "args":["tool.py"],
    })
}

/// A call of `inspect_a` that owns what it needs, to run as a task, and the token that
/// cancels it.
fn owned_call(
    fixture: &Fixture,
) -> (
    CancellationToken,
    impl std::future::Future<Output = ToolResult> + Send + 'static,
) {
    owned_call_with_cleanup(fixture, crate::platform::PrivateTempDir::close)
}

fn owned_call_with_cleanup(
    fixture: &Fixture,
    cleanup: impl FnOnce(crate::platform::PrivateTempDir) -> std::io::Result<()> + Send + 'static,
) -> (
    CancellationToken,
    impl Future<Output = ToolResult> + Send + 'static,
) {
    let config = read_workspace_config(&fixture.repo).unwrap();
    let output = fixture.output.clone();
    let cancellation = CancellationToken::new();
    let token = cancellation.clone();
    let work = async move {
        let registry = Registry::new(&config, &"a/review".parse().unwrap()).unwrap();
        registry
            .call_with_cleanup("a-tools_inspect_a", json!({}), &output, token, cleanup)
            .await
    };
    (cancellation, work)
}

fn text(result: &ToolResult) -> &str {
    let [Content::Text { text }] = result.content() else {
        panic!("expected text: {result:?}")
    };
    text
}

#[test]
fn flat_declarations_validate_strictly_and_inertly() {
    let parse = |tool| {
        parse_declaration(
            &crate::test_declaration::to_artf(
                json!({"name":"a","views":{"agent_tools":{"inspect":tool}}}),
            )
            .expect("Test builder must be TOML-compatible; use raw TOML for invalid syntax."),
        )
    };
    assert!(parse(command()).is_ok());
    for builtin in ["read", "list", "glob", "grep", "view_image"] {
        assert!(parse(json!({"builtin":builtin})).is_ok());
    }
    for invalid in [
        json!({"builtin":"unknown"}),
        json!({"builtin":"read","command":crate::test_os::cat_program()}),
        json!({"builtin":"read","description":"   "}),
        json!({"metadata":{"description":"Old"},"script":{"command":crate::test_os::cat_program(),"args":[]}}),
    ] {
        assert!(parse(invalid.clone()).is_err(), "{invalid}");
    }
    for (key, value) in [
        ("description", json!("")),
        ("description", json!("x".repeat(4001))),
        ("input_schema", json!({"type":"string"})),
        (
            "input_schema",
            json!({"type":"object","properties":{"n":{"minimum":"no"}}}),
        ),
        (
            "input_schema",
            json!({"type":"object","$ref":"https://example.invalid/schema"}),
        ),
        (
            "input_schema",
            json!({"type":"object","$ref":format!("file://{}", crate::test_os::unix_system_file())}),
        ),
        ("timeout_ms", json!(0)),
        ("timeout_ms", json!(2_147_483_648u64)),
        ("execution_paths", json!(["../outside"])),
        ("execution_paths", json!(["same", "same"])),
        ("protocol", json!("shell")),
        ("observation", json!("content")),
        ("command", json!("{command}")),
    ] {
        let mut tool = command();
        tool[key] = value;
        assert!(parse(tool.clone()).is_err(), "{tool}");
    }
    let mut tool = command();
    tool["protocol"] = json!("plain");
    tool["args"] = json!(["--q={query}"]);
    assert!(parse(tool.clone()).is_err());
    tool["input_schema"] =
        json!({"type":"object","properties":{"query":{"type":["string","null"]}}});
    assert!(parse(tool).is_ok());
}

#[tokio::test]
async fn argument_validation_precedes_spawn_and_output_creation() {
    let mut tool = command();
    tool["input_schema"] = json!({
        "type":"object","$defs":{"positive":{"type":"integer","minimum":1}},
        "properties":{"n":{"$ref":"#/$defs/positive"}},"required":["n"],"additionalProperties":false
    });
    let fixture = Fixture::new(tool);
    fixture.script(
        "open('spawned', 'w').write('yes')\nprint('{\"content\":[{\"type\":\"text\",\"text\":\"ran\"}]}')",
    );
    let config = read_workspace_config(&fixture.repo).unwrap();
    let registry = Registry::new(&config, &"a/review".parse().unwrap()).unwrap();
    for args in [
        json!([]),
        json!({}),
        json!({"n":0}),
        json!({"n":"secret-input"}),
        json!({"n":1,"extra":"x".repeat(65536)}),
    ] {
        let result = registry
            .call(
                "a-tools_inspect_a",
                args,
                &fixture.repo.join("must-not-create"),
                CancellationToken::new(),
            )
            .await;
        assert!(result.is_error());
        assert!(text(&result).contains("Tool arguments"));
        assert!(!text(&result).contains("secret-input"));
        assert!(text(&result).len() < 4096);
        assert!(!fixture.repo.join("spawned").exists());
        assert!(!fixture.repo.join("must-not-create").exists());
    }
    assert!(!fixture.call(json!({"n":1})).await.is_error());
    assert!(fixture.repo.join("spawned").exists());
}

#[tokio::test]
async fn json_context_has_private_paths_declared_material_and_owner_cwd() {
    let mut tool = command();
    tool["execution_paths"] = json!(["shared.txt"]);
    let fixture = Fixture::new(tool);
    fs::write(
        crate::test_declaration::source_path(fixture.repo.join("shared.txt")),
        "material",
    )
    .unwrap();
    fixture.script(
        &r#"import json, os, sys
request = json.load(sys.stdin)
context = request['context']
assert request['version'] == 1 and request['args'] == {}
assert type(request['version']) is int
assert os.path.samefile(os.getcwd(), context['artifactPath'])
{PRIVATE_ENVIRONMENT}
print(json.dumps({'content':[{'type':'text','text':'ok'},{'type':'json','data':context}]}))
"#
        .replace(
            "{PRIVATE_ENVIRONMENT}",
            &crate::test_os::python_authors_environment(),
        ),
    );
    let result = fixture.call(json!({})).await;
    assert!(!result.is_error(), "{result:?}");
    let Content::Json { data } = &result.content()[1] else {
        panic!()
    };
    assert_eq!(data["artifactId"], "a");
    assert_eq!(
        data["artifactPath"],
        json!(crate::test_os::native_path_text(&fixture.repo))
    );
    assert_eq!(
        data["scope"]["a"]["path"],
        json!(crate::test_os::native_path_text(&fixture.repo))
    );
    assert_eq!(data["scope"]["a"]["nested"], json!({}));
    assert_eq!(
        data["executionPaths"]["shared.txt"],
        json!(crate::test_os::native_path_text(
            &fixture.repo.join("shared.txt")
        ))
    );
    assert!(!Path::new(data["outputDir"].as_str().unwrap()).exists());
}

#[tokio::test]
async fn json_success_authored_error_and_credential_safe_failures() {
    let fixture = Fixture::new(command());
    fixture.script(
        "print('{\"isError\":true,\"content\":[{\"type\":\"text\",\"text\":\"Choose a smaller range.\"}]}')",
    );
    let result = fixture.call(json!({})).await;
    assert!(result.is_error());
    assert_eq!(text(&result), "Choose a smaller range.");
    fixture.script(
        "import sys\nprint('secret-output')\nprint('secret-stderr',file=sys.stderr)\nsys.exit(2)",
    );
    assert_eq!(
        text(&fixture.call(json!({})).await),
        "Agent tool execution failed."
    );
    fixture.script(&crate::test_os::self_terminating_python());
    assert_eq!(
        text(&fixture.call(json!({})).await),
        "Agent tool execution failed."
    );
    fixture.script("print('malformed secret-output')");
    assert_eq!(
        text(&fixture.call(json!({})).await),
        "Agent tool returned invalid output."
    );
    fixture.script(
        "import sys\nprint('secret-stderr',file=sys.stderr)\nprint('{\"content\":[{\"type\":\"text\",\"text\":\"safe\"}]}')",
    );
    assert_eq!(text(&fixture.call(json!({})).await), "safe");
}

#[test]
fn json_result_limits_and_strict_shapes() {
    let output = crate::test_os::tempdir();
    let parse = |value: Value| result::parse(&serde_json::to_vec(&value).unwrap(), output.path());
    let block = json!({"type":"text","text":"ok"});
    for invalid in [
        json!({"content":[]}),
        json!({"content":vec![block.clone();33]}),
        json!({"content":[{"type":"text","text":"x".repeat(65537)}]}),
        json!({"content":[{"type":"json","data":"x".repeat(524287)}]}),
        json!({"content":[block.clone()],"observation":{"kind":"content"}}),
        json!({"content":[{"type":"image","data":""}]}),
        json!({"content":[{"type":"json"}]}),
        json!({"content":[{"type":"text","text":"ok","extra":1}]}),
        json!({"isError":true,"content":[block.clone(),block.clone()]}),
        json!({"isError":true,"content":[{"type":"json","data":{}}]}),
        json!({"isError":true,"content":[{"type":"text","text":" \n"}]}),
        json!({"isError":"true","content":[block.clone()]}),
    ] {
        assert!(parse(invalid.clone()).is_err(), "{invalid}");
    }
    assert!(parse(json!({"content":[{"type":"text","text":"x".repeat(65536)}]})).is_ok());
    assert!(parse(json!({"content":[{"type":"json","data":"x".repeat(524286)}]})).is_ok());
    assert!(parse(json!({"content":vec![block;32],"isError":false})).is_ok());
    assert!(
        result::parse(
            b"{\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]} {}",
            output.path()
        )
        .is_err()
    );
}

#[tokio::test]
async fn json_capture_supports_large_blocks_but_rejects_truncation() {
    let fixture = Fixture::new(command());
    fixture
        .script("import json\nprint(json.dumps({'content':[{'type':'json','data':'x'*524286}]}))");
    assert!(!fixture.call(json!({})).await.is_error());
    fixture.script("print('x'*(16*1024*1024+1))");
    assert_eq!(
        text(&fixture.call(json!({})).await),
        "Agent tool returned invalid output."
    );
}

#[tokio::test]
async fn json_images_are_embedded_before_output_cleanup_and_invalid_files_are_tool_errors() {
    let fixture = Fixture::new(command());
    for (mime, bytes) in image::tests::fixtures() {
        let encoded = STANDARD.encode(&bytes);
        fixture.script(&crate::test_os::portable_path_probe(&format!(
            r#"import base64, json, os, pathlib, sys
PATH_TEXT_FUNCTION
request = json.load(sys.stdin)
root = request['context']['outputDir']
os.mkdir(os.path.join(root, 'nested'))
path = os.path.join(root, 'nested', 'image')
open(path, 'wb').write(base64.b64decode('{encoded}'))
print(json.dumps({{'content':[
    {{'type':'image','path':path_text(path),'mimeType':'{mime}'}},
    {{'type':'image','path':'nested/image','mimeType':'{mime}'}},
    {{'type':'image','data':'{encoded}','mimeType':'{mime}'}}
]}}))
"#
        )));
        let result = fixture.call(json!({})).await;
        assert!(!result.is_error(), "{result:?}");
        assert_eq!(
            result.content(),
            vec![
                Content::Image {
                    data: encoded,
                    mime_type: mime.parse().unwrap()
                };
                3
            ]
        );
    }
    fs::write(
        crate::test_declaration::source_path(fixture.repo.join("source")),
        &image::tests::fixtures()[0].1,
    )
    .unwrap();
    let (file_link, directory_link) = crate::test_os::python_output_links();
    for setup in [
        "path = request['context']['artifactPath'] + '/source'",
        "path = '../tmp/image'; shutil.copy('source', os.path.join(root, path))",
        file_link,
        directory_link,
        "path = 'image'; open(os.path.join(root,path), 'wb').write(b'not a PNG')",
        "path = 'image'; open(os.path.join(root,path), 'wb').truncate(4*1024*1024+1)",
    ] {
        fixture.script(&format!(
            "import json, os, shutil, sys\nrequest = json.load(sys.stdin)\nroot = request['context']['outputDir']\n{setup}\nprint(json.dumps({{'content':[{{'type':'image','path':path,'mimeType':'image/png'}}]}}))"
        ));
        let result = fixture.call(json!({})).await;
        assert!(result.is_error(), "{setup}");
        assert_eq!(text(&result), "Agent tool returned invalid output.");
    }
}

#[tokio::test]
async fn plain_substitution_is_literal_single_pass_and_handles_escaping() {
    let mut tool = command();
    tool["protocol"] = json!("plain");
    tool["args"] = json!([
        "tool.py",
        "{query}",
        "--query={query}",
        "{n}",
        "{items}",
        "{{query}}",
        "{{\"literal\":true}}"
    ]);
    tool["input_schema"] = json!({
        "type":"object",
        "properties":{"query":{"type":"string"},"n":{"type":"integer"},"items":{"type":"array"}},
        "required":["query","n","items"],
    });
    let fixture = Fixture::new(tool);
    fixture
        .script("import json, sys\nassert sys.stdin.read() == ''\nprint(json.dumps(sys.argv[1:]))");
    let query = format!(
        "a b ' \" ; $(touch injected)\n{{n}} \\ {}",
        crate::test_os::home_expression()
    );
    let result = fixture
        .call(json!({"query":query,"n":42,"items":[1,true]}))
        .await;
    assert!(!result.is_error());
    let argv: Value = serde_json::from_str(text(&result)).unwrap();
    assert_eq!(
        argv,
        json!([
            query,
            format!("--query={query}"),
            "42",
            "[1,true]",
            "{query}",
            "{\"literal\":true}"
        ])
    );
    assert!(!fixture.repo.join("injected").exists());
    assert!(
        fixture
            .call(json!({"query":"\u{0}","n":42,"items":[]}))
            .await
            .is_error()
    );
}

#[tokio::test]
async fn plain_output_is_clean_bounded_and_nonzero_is_error() {
    let mut tool = command();
    tool["protocol"] = json!("plain");
    let fixture = Fixture::new(tool);
    fixture.script(
        "import sys\nsys.stdout.buffer.write(b'\\x1b[31mhello\\x1b[0m\\x00\\t\\n')\nprint('stderr-secret',file=sys.stderr)",
    );
    assert_eq!(text(&fixture.call(json!({})).await), "hello\t\n");
    fixture.script(
        "import sys\nprint('domain detail')\nprint('stderr-secret',file=sys.stderr)\nsys.exit(3)",
    );
    let result = fixture.call(json!({})).await;
    assert!(result.is_error());
    assert!(text(&result).contains("domain detail"));
    assert!(!text(&result).contains("stderr-secret"));
    fixture.script("print('界'*100000)");
    let result = fixture.call(json!({})).await;
    assert!(!result.is_error());
    assert!(text(&result).len() <= 65536);
    assert!(text(&result).ends_with("[output truncated]"));
}

#[tokio::test]
async fn executables_use_path_or_owner_relative_paths_not_implicit_local_search() {
    let mut tool = command();
    tool["command"] = json!("unique-artifactize-tool-not-on-path");
    tool["args"] = json!([]);
    tool["protocol"] = json!("plain");
    let fixture = Fixture::new(tool.clone());
    let script = fixture.repo.join("unique-artifactize-tool-not-on-path");
    crate::test_os::output_script(&script, "owner executable");
    assert!(fixture.call(json!({})).await.is_error());
    tool["command"] = json!("./unique-artifactize-tool-not-on-path");
    write_artifact(
        &(fixture.repo),
        &fixture.repo,
        "a",
        json!({"inspect":tool.clone()}),
        "Review.",
    );
    assert_eq!(text(&fixture.call(json!({})).await), "owner executable");
    let (program, args) = crate::test_os::path_output("from PATH");
    tool["command"] = json!(program);
    tool["args"] = json!(args);
    write_artifact(
        &(fixture.repo),
        &fixture.repo,
        "a",
        json!({"inspect":tool.clone()}),
        "Review.",
    );
    assert_eq!(text(&fixture.call(json!({})).await), "from PATH");
    tool["command"] = json!(printf_program());
    tool["args"] = json!(["%s", "from PATH"]);
    write_artifact(
        &(fixture.repo),
        &fixture.repo,
        "a",
        json!({"inspect":tool}),
        "Review.",
    );
    assert_eq!(text(&fixture.call(json!({})).await), "from PATH");
}

#[tokio::test]
async fn path_preparation_rejects_scope_and_workspace_escapes() {
    let fixture = Fixture::new(command());
    fixture.script("open('spawned','w').write('yes')\n");
    crate::test_os::link_dir(fixture.directory.path(), &fixture.repo.join("link"));
    for (key, value) in [
        ("command", json!("../outside")),
        ("command", json!("link/outside")),
        ("execution_paths", json!(["link"])),
        ("execution_paths", json!(["missing"])),
        ("args", json!(["tool.py", "{outside}"])),
        ("args", json!(["tool.py", "{a}/../escape"])),
        ("args", json!(["tool.py", "{a}/link"])),
    ] {
        let mut tool = command();
        tool[key] = value;
        write_artifact(
            &(fixture.repo),
            &fixture.repo,
            "a",
            json!({"inspect":tool}),
            "Review.",
        );
        if let Ok(config) = read_workspace_config(&fixture.repo) {
            let registry = Registry::new(&config, &"a/review".parse().unwrap()).unwrap();
            assert!(
                registry
                    .call(
                        "a-tools_inspect_a",
                        json!({}),
                        &fixture.output,
                        CancellationToken::new()
                    )
                    .await
                    .is_error()
            );
        }
        assert!(!fixture.repo.join("spawned").exists());
    }
    write_artifact(
        &(fixture.repo),
        &fixture.repo,
        "a",
        json!({"inspect":command()}),
        "Review.",
    );
    let config = read_workspace_config(&fixture.repo).unwrap();
    let registry = Registry::new(&config, &"a/review".parse().unwrap()).unwrap();
    let result = registry
        .call(
            "a-tools_inspect_a",
            json!({}),
            &fixture.repo.join("output"),
            CancellationToken::new(),
        )
        .await;
    assert!(result.is_error());
    assert!(!fixture.repo.join("output").exists());
}

#[tokio::test]
async fn registry_admits_only_eval_scope_and_agent_audience() {
    let fixture = Fixture::new(command());
    write_artifact(
        &(fixture.repo),
        &fixture.repo,
        "root",
        json!({}),
        "Review root.",
    );
    write_artifact(
        &(fixture.repo),
        &fixture.repo.join("a"),
        "a",
        json!({"inspect":command()}),
        "Inspect {b}.",
    );
    write_artifact(
        &(fixture.repo),
        &fixture.repo.join("b"),
        "b",
        json!({"read":{"builtin":"read"}}),
        "Depends on {c}.",
    );
    write_artifact(
        &(fixture.repo),
        &fixture.repo.join("b/child"),
        "child",
        json!({"list":{"builtin":"list"}}),
        "Review child.",
    );
    write_artifact(
        &(fixture.repo),
        &fixture.repo.join("c"),
        "c",
        json!({"grep":{"builtin":"grep"}}),
        "Review c.",
    );
    fs::write(
        crate::test_declaration::source_path(fixture.repo.join("b/notes.md")),
        "notes",
    )
    .unwrap();
    let config = read_workspace_config(&fixture.repo).unwrap();
    let registry = Registry::new(&config, &"a/review".parse().unwrap()).unwrap();
    assert_eq!(
        registry
            .list()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        // b's nested folder Artifact is not b's, so a's eval does not see its tools.
        ["a-tools_inspect_a", "b-tools_read_b"]
    );
    assert_eq!(registry.list().next().unwrap().description, "Inspect a");
    assert!(
        !registry
            .call(
                "b-tools_read_b",
                json!({"path":"notes.md"}),
                &fixture.output,
                CancellationToken::new()
            )
            .await
            .is_error()
    );
    assert!(
        text(
            &registry
                .call(
                    "c-tools_grep_c",
                    json!({}),
                    &fixture.output,
                    CancellationToken::new()
                )
                .await
        )
        .contains("Unknown")
    );
    assert!(Registry::new(&config, &"a/missing".parse().unwrap()).is_err());
}

#[test]
fn published_tool_name_collisions_are_rejected_when_definitions_are_read() {
    let fixture = Fixture::new(command());
    let file = fixture.repo.join(".artifactize/collide.artf");
    let read = |text: &str| {
        fs::write(&file, text).unwrap();
        read_workspace_config(&fixture.repo)
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    // `x.y_z` of `p` and `x.y` of `z_p` are both offered as `x_y_z_p`.
    let error = read(
        r#"tool x = {
  agent y_z = builtin(op = "read")
  agent y = builtin(op = "read")
}
artf p : x = { path = "./" }
artf z_p : x = { path = "./" }
"#,
    )
    .unwrap_err();
    assert!(error.contains("both offered as x_y_z_p"), "{error}");
    // On one Artifact: `x.y_z` and `x_y.z`.
    let error = read(
        r#"tool x = { agent y_z = builtin(op = "read") }
tool x_y = { agent z = builtin(op = "read") }
artf p : x & x_y = { path = "./" }
"#,
    )
    .unwrap_err();
    assert!(error.contains("both offered as x_y_z_p"), "{error}");
    // Human tools are named apart from Agent tools.
    assert!(
        read(
            r#"tool x = {
  agent y = builtin(op = "read")
  human y = builtin(op = "open", args = ["@{path self}"])
}
artf p : x = { path = "./" }
"#,
        )
        .is_ok()
    );
}

#[tokio::test(start_paused = true)]
async fn timeouts_and_cancelled_calls_cleanup_owned_directories() {
    // The declared budget is crossed explicitly, never by waiting for wall-clock expiry.
    const TIMEOUT: std::time::Duration = std::time::Duration::from_millis(50);
    let mut tool = command();
    tool["timeout_ms"] = json!(TIMEOUT.as_millis());
    let fixture = Fixture::new(tool);
    let listener = crate::test_os::tcp::async_loopback_listener();
    fixture.script(&crate::test_os::tcp::tool_ready_script(
        listener.local_addr().unwrap(),
        true,
    ));
    let config = read_workspace_config(&fixture.repo).unwrap();
    let (cancellation, work) = owned_call(&fixture);
    crate::test_os::scoped(cancellation, work, async |call| {
        let ready = async {
            use tokio::io::AsyncReadExt;
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut pid = String::new();
            socket.read_to_string(&mut pid).await.unwrap();
            pid.parse::<u32>().unwrap()
        };
        tokio::pin!(ready);
        // Keep the runtime runnable so its paused clock cannot auto-advance while
        // the OS admits the child and the child acknowledges receiving its input.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let pid = loop {
            tokio::select! {
                result = &mut *call => panic!("tool completed before readiness: {result:?}"),
                pid = &mut ready => break pid,
                _ = tokio::task::yield_now() => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "tool fixture did not become ready before watchdog"
                    );
                }
            }
        };
        tokio::time::advance(TIMEOUT).await;
        // Cleanup also waits for OS I/O; do not auto-advance its independent deadline.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let result = loop {
            tokio::select! {
                result = &mut *call => break result.unwrap(),
                _ = tokio::task::yield_now() => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "timed-out tool did not finish cleanup before watchdog"
                    );
                }
            }
        };
        assert!(result.is_error());
        assert_eq!(text(&result), "Agent tool timed out.");
        assert!(crate::test_os::gone(pid));
    })
    .await;
    let registry = Registry::new(&config, &"a/review".parse().unwrap()).unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(
        text(
            &registry
                .call("a-tools_inspect_a", json!({}), &fixture.output, cancel)
                .await
        )
        .contains("cancelled")
    );
    assert_eq!(fixture.output_entries(), [fixture.output.join("retained")]);
}

#[tokio::test]
async fn json_scope_contains_only_paths_kinds_and_nested_folders() {
    let fixture = Fixture::new(command());
    let mut root: Value = crate::test_declaration::read(
        crate::test_declaration::read_file(fixture.repo.join("index.artf")).unwrap(),
    )
    .unwrap();
    root["views"]["human_tools"] = json!({
        "humanOnly":{"description":"Human only","kind":"output","command":"missing","args":[]},
    });
    root["parts"] = json!(["leaf"]);
    root["evals"][0]["payload"]["instruction"] = json!("Review {leaf} and {part}.");
    crate::test_declaration::write(
        &(fixture.repo),
        fixture.repo.join("index.artf"),
        root.to_string(),
    )
    .unwrap();
    fs::create_dir_all(fixture.repo.join("cases")).unwrap();
    fs::create_dir_all(fixture.repo.join("parts")).unwrap();
    fs::write(
        crate::test_declaration::source_path(fixture.repo.join("parts/one.txt")),
        "one",
    )
    .unwrap();
    crate::test_declaration::write(
        &(fixture.repo),
        fixture.repo.join("part.artf"),
        json!({"name":"part","select":["parts/one.txt"]}).to_string(),
    )
    .unwrap();
    crate::test_declaration::write(
        &(fixture.repo),
        fixture.repo.join("cases/index.artf"),
        json!({"name":"leaf"}).to_string(),
    )
    .unwrap();
    fs::write(
        crate::test_declaration::source_path(fixture.repo.join("cases/input.txt")),
        "material",
    )
    .unwrap();
    fixture.script(
        "import json,sys\nrequest=json.load(sys.stdin)\nprint(json.dumps({'content':[{'type':'json','data':request['context']['scope']}]}))",
    );
    let config = read_workspace_config(&fixture.repo).unwrap();
    let registry = Registry::new(&config, &"a/review".parse().unwrap()).unwrap();
    assert_eq!(
        registry
            .list()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        [
            "a-tools_inspect_a",
            "fixture_read_leaf",
            "fixture_read_part"
        ]
    );
    let result = registry
        .call(
            "a-tools_inspect_a",
            json!({}),
            &fixture.output,
            CancellationToken::new(),
        )
        .await;
    let [Content::Json { data }] = result.content() else {
        panic!("{result:?}")
    };
    assert_eq!(data["a"]["nested"], json!({"cases":"leaf"}));
    assert_eq!(
        data["leaf"],
        json!({"path":crate::test_os::native_path_text(&fixture.repo.join("cases")),"kind":"folder","nested":{}})
    );
    assert_eq!(data["a"].as_object().unwrap().len(), 3);
    // An aspect's entry is its declaration's folder with its selection.
    assert_eq!(
        data["part"],
        json!({"path":crate::test_os::native_path_text(&fixture.repo),"kind":"aspect","nested":{},"select":["parts/one.txt"]})
    );
}

#[tokio::test]
async fn dropping_call_cleans_process_before_removing_directories() {
    let fixture = Fixture::new(command());
    crate::test_os::share_dir(&fixture.output);
    assert!(!crate::test_os::private_dir(&fixture.output));
    let listener = crate::test_os::tcp::async_loopback_listener();
    fixture.script(&crate::test_os::tcp::tool_ready_script(
        listener.local_addr().unwrap(),
        false,
    ));
    let (send_pid, received_pid) = std::sync::mpsc::channel();
    let (send_released, released) = tokio::sync::oneshot::channel();
    let (cancellation, work) = owned_call_with_cleanup(&fixture, move |directory| {
        let pid = received_pid
            .try_recv()
            .expect("fixture announces the child before dropping the call");
        let gone = crate::test_os::gone(pid);
        let private = crate::test_os::private_dir(directory.path());
        let result = directory.close();
        let _ = send_released.send((gone, private, result.is_ok()));
        result
    });
    crate::test_os::scoped(cancellation, work, async |call| {
        let pid = tokio::select! {
            result = &mut *call => panic!("unexpected completion: {result:?}"),
            result = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                use tokio::io::AsyncReadExt;
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut pid = String::new();
                socket.read_to_string(&mut pid).await.unwrap();
                pid.parse::<u32>().unwrap()
            }) => result.unwrap(),
        };
        send_pid.send(pid).unwrap();
        // Dropping the caller is what is under test: abort it rather than cancel it.
        call.abort();
        let (reaped_before_removal, private, removed) =
            tokio::time::timeout(std::time::Duration::from_secs(5), released)
                .await
                .unwrap()
                .unwrap();
        assert!(reaped_before_removal);
        assert!(
            private,
            "tool scratch must stay private inside a shared output root"
        );
        assert!(removed);
        assert_eq!(fixture.output_entries(), [fixture.output.join("retained")]);
    })
    .await;
}

#[test]
fn schema_diagnostics_are_bounded_without_limiting_valid_arrays() {
    let validator = schema::compile(&json!({
        "type":"object",
        "properties":{"items":{"type":"array","items":{"type":"integer"}}},
    }))
    .unwrap();
    assert!(schema::validate(&validator, &json!({"items":vec![1;4096]})).is_ok());
    let key = "secret\n\t/".repeat(4000);
    let validator = schema::compile(&json!({
        "type":"object",
        "properties":{&key:{"type":"integer"}},
        "additionalProperties":false,
    }))
    .unwrap();
    let args = json!({&key:"secret-value","a":1,"b":1,"c":1,"d":1,"e":1});
    let message = schema::validate(&validator, &args).unwrap_err();
    assert!(message.len() < 4096);
    assert!(!message.contains("secret-value"));
    assert!(!message.contains("secret\n\t"));
    assert!(message.lines().count() <= 6);
}

#[test]
fn plain_templates_validate_at_declaration_and_keep_authored_serialization() {
    let mut tool = command();
    tool["protocol"] = json!("plain");
    tool["input_schema"] = json!({"type":"object", "properties":{"query":{"type":"string"}}});
    for invalid in ["{unknown}", "{query", "query}", "{}", "{q{query}"] {
        tool["args"] = json!([invalid]);
        assert!(
            serde_json::from_value::<crate::config::CommandTool>(tool.clone()).is_err(),
            "{invalid}"
        );
    }
    let args = json!([
        "literal",
        "{query}",
        "--query={query}",
        "{{query}}",
        "{{\"literal\":true}}"
    ]);
    tool["args"] = args.clone();
    let parsed: crate::config::CommandTool = serde_json::from_value(tool).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap()["args"], args);
}
