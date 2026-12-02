#[path = "support/run.rs"]
mod owned_run;

#[path = "../../artifactize-core/tests/support/mod.rs"]
mod support;
use support::runs::RecordOutput;

use artifactize_core::{cache, config::read_workspace_config, tools};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tokio_util::sync::CancellationToken;

// Text tools expose at most 64 KiB; the CLI adds one trailing newline.
const TEXT_BYTES: usize = 64 * 1024;

fn declaration(repo: &Path, agent: Value, human: Value) {
    fs::create_dir_all(repo.join("a")).unwrap();
    fs::write(
        support::declaration::source_path(repo.join("a/notes.md")),
        "# First\nbody\n## Nested\nchild\n# Next\nlast\n",
    )
    .unwrap();
    fs::write(
        support::declaration::source_path(repo.join("a/other.md")),
        "other content\n",
    )
    .unwrap();
    support::declaration::write(repo, repo.join("a/index.artf"), json!({
        "name":"a", "fingerprint":false,
        "views":{"agent_tools":agent,"human_tools":human},
        "evals":[{"id":"review","title":"Review","profile":{"kind":"human"},"payload":{"instruction":"Review."}}]
    }).to_string()).unwrap();
}
fn command(repo: &Path, state: &Path) -> Command {
    let mut command = Command::new(support::os::cli());
    command
        .arg("--repo")
        .arg(repo)
        .arg("--state-dir")
        .arg(state)
        .env("ARTIFACTIZE_REMOTE", "off");
    support::os::sign_in_as(&mut command, "reviewer");
    command
}
fn parsed(output: Output, code: i32) -> Value {
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn config_check_accepts_fixed_and_dynamic_forms_and_positions_refusals() {
    let root = owned_run::Root::from(support::os::tempdir());
    let repo = root.path().join("repo");
    let state = root.path().join("state");
    root.track(&state, &repo);
    declaration(
        &repo,
        json!({
            "read":{"builtin":"read"},"list":{"builtin":"list"},"glob":{"builtin":"glob"},"grep":{"builtin":"grep"},"image":{"builtin":"view_image"},
            "fixed":{"builtin":"read","args":["notes.md"]},"folder":{"builtin":"list","args":[""]},
            "section":{"builtin":"section","args":["notes.md"]},"fixed_section":{"builtin":"section","args":["notes.md","First"]},
            "help":{"builtin":"help","args":["missing-program","sub"]}
        }),
        json!({
            "read":{"builtin":"read","args":["{artifactPath}/notes.md"]},"list":{"builtin":"list","args":["{artifactPath}"]},
            "section":{"builtin":"section","args":["notes.md","First"],"kind":"output"},
            "help":{"builtin":"help","args":["missing-program"]},
            "open":{"builtin":"open","args":["{artifactPath}/notes.md"],"kind":"launch"},
            "url":{"builtin":"open","args":["https://example.org/notes"]}
        }),
    );
    let output = command(&repo, &state)
        .args(["config", "check", "--json"])
        .record_output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    for (audience, invalid) in [
        ("agent_tools", json!({"builtin":"unknown"})),
        ("agent_tools", json!({"builtin":"glob","args":["notes.md"]})),
        ("agent_tools", json!({"builtin":"grep","args":[]})),
        (
            "agent_tools",
            json!({"builtin":"view_image","args":["notes.md"]}),
        ),
        ("agent_tools", json!({"builtin":"open","args":["notes.md"]})),
        ("agent_tools", json!({"builtin":"read","args":[]})),
        ("agent_tools", json!({"builtin":"section"})),
        ("agent_tools", json!({"builtin":"help"})),
        (
            "agent_tools",
            json!({"builtin":"read","args":["../outside"]}),
        ),
        ("human_tools", json!({"builtin":"unknown","args":[]})),
        (
            "human_tools",
            json!({"builtin":"open","args":["notes.md"],"kind":"output"}),
        ),
        (
            "human_tools",
            json!({"builtin":"read","args":["notes.md"],"kind":"launch"}),
        ),
        (
            "human_tools",
            json!({"builtin":"section","args":["notes.md"]}),
        ),
        ("human_tools", json!({"builtin":"read"})),
        (
            "human_tools",
            json!({"builtin":"read","args":["{artifactPath}/../outside"]}),
        ),
        (
            "human_tools",
            json!({"builtin":"open","args":["file:///outside"]}),
        ),
    ] {
        let mut value = json!({"name":"a","views":{}});
        value["views"][audience] = json!({"bad":invalid});
        support::declaration::write(&(repo), repo.join("a/index.artf"), value.to_string()).unwrap();
        let output = command(&repo, &state)
            .args(["config", "check", "--json"])
            .record_output()
            .unwrap();
        let report = parsed(output, 2);
        let error = report["error"].as_str().unwrap();
        assert!(error.contains(".artifactize/a.artf"), "{error}");
        assert!(error.contains(" --> ") || error.contains("line"), "{error}");
    }
}

#[tokio::test]
async fn fixed_agent_reads_sections_and_schemas_but_not_nested_artifacts() {
    let root = support::os::tempdir();
    let repo = root.path().join("repo");
    declaration(
        &repo,
        json!({
            "fixed":{"builtin":"read","args":["notes.md"]},
            "section":{"builtin":"section","args":["notes.md"]},
            "fixed_section":{"builtin":"section","args":["notes.md","First"]},
            "help":{"builtin":"help","args":["missing-program"]}
        }),
        json!({}),
    );
    let config = read_workspace_config(&repo).unwrap();
    let registry = tools::Registry::for_artifact(&config, &"a".parse().unwrap()).unwrap();
    let schema = |name: &str| {
        registry
            .list()
            .find(|tool| tool.name == name)
            .unwrap()
            .input_schema
            .clone()
    };
    assert_eq!(schema("a-tools_fixed_a")["properties"], json!({}));
    assert_eq!(schema("a-tools_help_a")["properties"], json!({}));
    assert_eq!(schema("a-tools_fixed_section_a")["properties"], json!({}));
    assert_eq!(schema("a-tools_section_a")["required"], json!(["heading"]));
    assert_eq!(
        schema("a-tools_section_a")["properties"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        vec!["heading"]
    );
    let call =
        |name: &'static str, args| registry.call(name, args, root.path(), CancellationToken::new());
    let fixed = call("a-tools_fixed_a", json!({})).await;
    assert_eq!(
        fixed.content(),
        vec![tools::Content::Text {
            text: "# First\nbody\n## Nested\nchild\n# Next\nlast\n".into()
        }]
    );
    assert!(
        call("a-tools_fixed_a", json!({"path":"other.md"}))
            .await
            .is_error()
    );
    let section = call("a-tools_section_a", json!({"heading":"First"})).await;
    assert_eq!(
        section.content(),
        vec![tools::Content::Text {
            text: "# First\nbody\n## Nested\nchild\n".into()
        }]
    );
    assert_eq!(call("a-tools_fixed_section_a", json!({})).await, section);
    let missing = call("a-tools_section_a", json!({"heading":"missing"})).await;
    assert!(missing.is_error());
    assert!(
        serde_json::to_string(&missing)
            .unwrap()
            .contains("First\\nNested\\nNext")
    );
    // A path into a nested folder Artifact reaches another Artifact, even for fixed args.
    let mut value = support::declaration::read(
        support::declaration::read_file(repo.join("a/index.artf")).unwrap(),
    )
    .unwrap();
    value["views"]["agent_tools"]["nested"] =
        json!({"builtin":"read","args":["reference/reference.md"]});
    support::declaration::write(&(repo), repo.join("a/index.artf"), value.to_string()).unwrap();
    fs::create_dir_all(repo.join("a/reference")).unwrap();
    fs::write(
        support::declaration::source_path(repo.join("a/reference/reference.md")),
        "child text\n",
    )
    .unwrap();
    support::declaration::write(
        &(repo),
        repo.join("a/reference/index.artf"),
        json!({"name":"b","basis":true}).to_string(),
    )
    .unwrap();
    let error = read_workspace_config(&repo).unwrap_err().to_string();
    assert!(error.contains("outside this review: b"), "{error}");
}

#[test]
fn config_check_refuses_symlink_fixed_targets_with_args_locations() {
    let root = owned_run::Root::from(support::os::tempdir());
    let repo = root.path().join("repo");
    let state = root.path().join("state");
    root.track(&state, &repo);
    declaration(&repo, json!({}), json!({}));
    support::os::file_link(&repo.join("a/notes.md"), &repo.join("a/link.md"));
    for audience in ["agent_tools", "human_tools"] {
        let mut value = json!({"name":"a","views":{}});
        value["views"][audience] = json!({"linked":{"builtin":"read","args":["link.md"]}});
        support::declaration::write(&(repo), repo.join("a/index.artf"), value.to_string()).unwrap();
        let report = parsed(
            command(&repo, &state)
                .args(["config", "check", "--json"])
                .record_output()
                .unwrap(),
            2,
        );
        let error = report["error"].as_str().unwrap();
        assert!(
            error.contains("symlink") || error.contains("link"),
            "{error}"
        );
    }
}

#[tokio::test]
async fn human_named_placeholders_use_eval_scope_not_just_artifact_composition() {
    let root = support::os::tempdir();
    let repo = root.path().join("repo");
    declaration(
        &repo,
        json!({}),
        json!({"reference":{"builtin":"read","args":["{b}/reference.md"]}}),
    );
    fs::create_dir_all(repo.join("b")).unwrap();
    fs::write(
        support::declaration::source_path(repo.join("b/reference.md")),
        "reference text\n",
    )
    .unwrap();
    support::declaration::write(
        &(repo),
        repo.join("b/index.artf"),
        json!({"name":"b","basis":true}).to_string(),
    )
    .unwrap();
    let mut value = support::declaration::read(
        support::declaration::read_file(repo.join("a/index.artf")).unwrap(),
    )
    .unwrap();
    value["evals"][0]["payload"]["instruction"] = json!("Review {b}.");
    support::declaration::write(&(repo), repo.join("a/index.artf"), value.to_string()).unwrap();
    let config = read_workspace_config(&repo).unwrap();
    let registry = tools::human::Registry::new(&config, &"a/review".parse().unwrap()).unwrap();
    registry
        .preflight(&"a-tools_reference_a".parse().unwrap())
        .unwrap();
    let result = registry
        .call(
            &"a-tools_reference_a".parse().unwrap(),
            CancellationToken::new(),
        )
        .await;
    assert!(!result.is_error(), "{result:?}");
    assert_eq!(
        result.content(),
        vec![tools::human::Content::Text {
            text: "reference text\n".into()
        }]
    );
    let outside = tools::human::Registry::for_artifact(&config, &"a".parse().unwrap())
        .unwrap()
        .call(
            &"a-tools_reference_a".parse().unwrap(),
            CancellationToken::new(),
        )
        .await;
    assert!(outside.is_error(), "{outside:?}");
}

#[test]
fn changing_only_builtin_args_preserves_reuse_identity_like_command_views() {
    let root = support::os::tempdir();
    let repo = root.path().join("repo");
    declaration(
        &repo,
        json!({"fixed":{"builtin":"read","args":["notes.md"]}}),
        json!({"fixed":{"builtin":"read","args":["notes.md"]}}),
    );
    let first = read_workspace_config(&repo).unwrap();
    declaration(
        &repo,
        json!({"fixed":{"builtin":"read","args":["other.md"]}}),
        json!({"fixed":{"builtin":"read","args":["other.md"]}}),
    );
    let second = read_workspace_config(&repo).unwrap();
    assert_eq!(
        cache::eval_definition_hash(&first.evals[0].declaration),
        cache::eval_definition_hash(&second.evals[0].declaration)
    );
    let fingerprints = std::collections::BTreeMap::from([(
        &first.artifacts["a"].name,
        cache::PreparedFingerprint {
            value: "fixture-fingerprint".parse().unwrap(),
            manifest: None,
        },
    )]);
    assert_eq!(
        cache::eval_key(&first, &first.evals[0], &fingerprints).unwrap(),
        cache::eval_key(&second, &second.evals[0], &fingerprints).unwrap()
    );
}

#[test]
fn request_tools_execute_builtins_in_process_with_bounded_text() {
    let root = owned_run::Root::from(support::os::tempdir());
    let repo = root.path().join("repo");
    let state = root.path().join("state");
    root.track(&state, &repo);
    fs::create_dir_all(repo.join("a")).unwrap();
    let (help, args) = support::os::python_script(
        &repo.join("a/help-stub"),
        "import sys\nprint('human help: ' + ' '.join(sys.argv[1:]))\n",
    );
    let help_args: Vec<_> = std::iter::once(json!(help))
        .chain(args)
        .chain([json!("sub")])
        .collect();
    declaration(
        &repo,
        json!({}),
        json!({
            "read":{"builtin":"read","args":["{artifactPath}/notes.md"]},
            "section":{"builtin":"section","args":["{artifactPath}/notes.md","First"]},
            "list":{"builtin":"list","args":["{artifactPath}"]},
            "large":{"builtin":"read","args":["large.txt"]},
            "help":{"builtin":"help","args":help_args}
        }),
    );
    fs::write(
        support::declaration::source_path(repo.join("a/large.txt")),
        "x".repeat(80_000),
    )
    .unwrap();
    let recorded = command(&repo, &state)
        .args(["verify", "--all", "--json"])
        .recorded()
        .unwrap();
    let Some(run) = recorded.saved else {
        panic!("submitted Human Run: {:?}", recorded.output);
    };
    let accepted = parsed(recorded.output, 0);
    assert_eq!(accepted["run"].as_str(), Some(run.run.id.as_str()));
    let id = run.requests[0].id.as_str();
    parsed(
        command(&repo, &state)
            .args(["request", "claim", id, "--json"])
            .record_output()
            .unwrap(),
        0,
    );
    for (name, expected) in [
        ("a-tools_read_a", "# First"),
        ("a-tools_section_a", "## Nested"),
        ("a-tools_list_a", "notes.md"),
        ("a-tools_large_a", "[output truncated]"),
        ("a-tools_help_a", "human help: sub --help"),
    ] {
        let output = command(&repo, &state)
            .args(["request", "tool", id, name])
            .record_output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains(expected), "{text}");
        assert!(text.len() <= TEXT_BYTES + 1, "{}", text.len());
        if name == "a-tools_section_a" {
            assert!(!text.contains("# Next"));
        }
    }
}

#[test]
fn request_open_hands_one_target_to_the_shared_opener() {
    let root = owned_run::Root::from(support::os::tempdir());
    let repo = root.path().join("repo");
    let state = root.path().join("state");
    root.track(&state, &repo);
    let folder = repo.join("a");
    fs::create_dir_all(&folder).unwrap();
    let opener = support::os::DesktopOpenProbe::new(root.path(), &folder);
    let target = opener.target.file_name().unwrap().to_str().unwrap();
    declaration(
        &repo,
        json!({}),
        json!({"open":{"builtin":"open","args":[format!("{{artifactPath}}/{target}")]}}),
    );
    let recorded = command(&repo, &state)
        .args(["verify", "--all", "--json"])
        .recorded()
        .unwrap();
    let Some(run) = recorded.saved else {
        panic!("submitted Human Run: {:?}", recorded.output);
    };
    let accepted = parsed(recorded.output, 0);
    assert_eq!(accepted["run"].as_str(), Some(run.run.id.as_str()));
    let id = run.requests[0].id.as_str();
    parsed(
        command(&repo, &state)
            .args(["request", "claim", id, "--json"])
            .record_output()
            .unwrap(),
        0,
    );
    let mut request = command(&repo, &state);
    opener.configure(&mut request);
    let output = request
        .args(["request", "tool", id, "a-tools_open_a", "--json"])
        .record_output()
        .unwrap();
    let result = parsed(output, 0);
    assert_eq!(result["content"][0]["launched"], true);
    opener.assert_handoff();
}

#[tokio::test]
async fn fixed_text_builtins_read_a_file_artifacts_placeholder_target() {
    let root = support::os::tempdir();
    fs::write(
        support::declaration::source_path(root.path().join("notes.md")),
        "# First\nfile body\n# Next\nlast\n",
    )
    .unwrap();
    support::declaration::write(root.path(), root.path().join("notes.md.artf"),json!({
        "name":"notes", "views": {
            "human_tools": {
                "read":{"builtin":"read","args":["{artifactPath}"]},
                "section":{"builtin":"section","args":["{artifactPath}","First"]}
            }
        }, "evals":[{"id":"review","title":"Review","profile":{"kind":"human"},"payload":{"instruction":"Review."}}]
    }).to_string()).unwrap();
    let config = read_workspace_config(root.path()).unwrap();
    let registry = tools::human::Registry::new(&config, &"notes/review".parse().unwrap()).unwrap();
    let read = registry
        .call(
            &"notes-tools_read_notes".parse().unwrap(),
            CancellationToken::new(),
        )
        .await;
    assert!(!read.is_error(), "{read:?}");
    assert_eq!(
        read.content(),
        vec![tools::human::Content::Text {
            text: "# First\nfile body\n# Next\nlast\n".into()
        }]
    );
    let section = registry
        .call(
            &"notes-tools_section_notes".parse().unwrap(),
            CancellationToken::new(),
        )
        .await;
    assert!(!section.is_error(), "{section:?}");
    assert_eq!(
        section.content(),
        vec![tools::human::Content::Text {
            text: "# First\nfile body\n".into()
        }]
    );
}

#[test]
fn human_builtin_arguments_parse_at_the_declaration_edge_and_keep_saved_bytes() {
    use artifactize_core::config::{HumanBuiltinTool, HumanCommandTool, ReferenceName};
    use std::collections::BTreeMap;

    for saved in [
        r#"{"builtin":"read","description":"Read","kind":"output","args":["@{path a/notes.md}"]}"#,
        r#"{"builtin":"section","description":"Read","kind":"output","args":["@{path guide/notes.md}","First"]}"#,
        r#"{"builtin":"open","description":"Read","kind":"launch","args":["https://example.org/notes"]}"#,
        r#"{"builtin":"help","description":"Read","kind":"output","args":["missing-program","subcommand"]}"#,
    ] {
        let declaration: HumanBuiltinTool = serde_json::from_str(saved).unwrap();
        assert_eq!(serde_json::to_string(&declaration).unwrap(), saved);
    }
    // `{…}` is text; a slot is `@{path NAME[/sub]}`, a whole argument after an optional
    // `--flag=`.
    for invalid in [
        "@{path bad.name}",
        "@{unclosed",
        "@{path a}/extra",
        "prefix@{path a}",
        "@{artf a}",
    ] {
        assert!(
            serde_json::from_value::<HumanBuiltinTool>(json!({
                "builtin":"read", "description":"Read", "args":[invalid]
            }))
            .is_err(),
            "{invalid}"
        );
        assert!(
            serde_json::from_value::<HumanCommandTool>(json!({
                "description":"Read", "kind":"output", "command":"missing-program", "args":[invalid]
            }))
            .is_err(),
            "{invalid}"
        );
    }
    // A viewer is never a command, so a command cannot declare that kind.
    assert!(
        serde_json::from_value::<HumanCommandTool>(json!({
            "description":"View", "kind":"viewer", "command":"viewer-program", "args":[]
        }))
        .is_err()
    );
    let saved = r#"{"a-b_9":"target","artifactPath":"owner"}"#;
    let references: BTreeMap<ReferenceName, artifactize_core::types::ArtifactName> =
        serde_json::from_str(saved).unwrap();
    assert_eq!(serde_json::to_string(&references).unwrap(), saved);
    for invalid in ["", "bad/name", "bad.name", "_starts-with-underscore"] {
        assert!(
            serde_json::from_value::<BTreeMap<ReferenceName, artifactize_core::types::ArtifactName>>(
                json!({invalid:"target"})
            )
            .is_err(),
            "{invalid}"
        );
    }
}
