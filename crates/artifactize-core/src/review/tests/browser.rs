use super::*;
use crate::{
    limits::Limits,
    monitor::live::{Head, Place},
    project::{VerifyOptions, selection::Selection, verify},
    runs::Origin,
    store::{self, Receipts},
    test_os,
};
use std::{collections::BTreeMap, path::Path, sync::Arc, time::Duration};

/// A deferred sign-off in an isolated state directory, with no daemon or remote store.
async fn deferred(root: &Path, state: &Path) -> Arc<Request> {
    std::fs::create_dir_all(root.join(".artifactize")).unwrap();
    std::fs::create_dir(root.join("docs")).unwrap();
    std::fs::write(root.join("docs/notes.md"), "# Notes").unwrap();
    std::fs::write(
        root.join(".artifactize/review.artf"),
        r#"
tool inspect = {
  human graph = builtin(op = "graph", args = [])
  human notes = builtin(op = "open", args = ["@{path self}"])
  human print = command(kind = "output", command = PROGRAM, args = ["two words", "", "--file=@{path self}"], description = "Print arguments")
}
artf work : inspect & markdown = {
  path = "docs/notes.md"
  eval approve : human = { title = "Approve" instruction = "Review @{artf self}." }
}
artf unrelated : inspect = { path = "docs/notes.md" basis = true }
"#
        .replace("PROGRAM", &serde_json::to_string(&test_os::echo_program()).unwrap()),
    )
    .unwrap();
    test_os::git(root, &["init", "--quiet", "--initial-branch=reviewed"]);
    let (id, _) = verify::reserve(
        root,
        Some(state),
        &Selection::All,
        &VerifyOptions::default(),
        None,
        None,
        &Origin::Cli,
    )
    .await
    .unwrap();
    Limits::set_signoff_idle_grace(state, Duration::ZERO).unwrap();
    let receipts = Receipts::open(state, root).await.unwrap();
    let admitted = store::read_run(state, id.as_str()).await.unwrap();
    let env = BTreeMap::from([("ARTIFACTIZE_REMOTE".into(), "off".into())]);
    verify::execute_in(
        admitted.run,
        &receipts,
        CancellationToken::new(),
        Some(Arc::new(env)),
        None,
    )
    .await
    .unwrap();
    receipts.close().await.unwrap();
    let review = request(state, &admitted.requests[0].id).await.unwrap();
    assert!(review.request.status().is_human_wait());
    review.request
}

#[tokio::test]
async fn browser_hands_off_only_the_claimed_reviews_graph_and_keeps_viewer_launches() {
    let workspace = test_os::tempdir();
    let root = test_os::canonical(workspace.path()).join("repo");
    let state = workspace.path().join("state");
    let review = deferred(&root, &state).await;
    let (log, mut events) = log::channel();
    let log = log.with_browser_launch();
    let run = |name: &str, claim| {
        Job::Run {
            id: review.id.clone(),
            tool: name.parse().unwrap(),
            claim,
        }
        .run(
            state.clone(),
            "reviewer".parse().unwrap(),
            CancellationToken::new(),
            log.clone(),
        )
    };
    for (tool, claim) in [
        ("inspect_graph_work", false),
        ("inspect_graph_unrelated", true),
    ] {
        let refused = run(tool, claim).await;
        assert!(
            matches!(&refused, Outcome::Ran { result: Err(_), .. }),
            "{refused:?}"
        );
        assert!(matches!(
            events.try_recv().unwrap().kind,
            log::Kind::Start { .. }
        ));
        assert!(matches!(
            events.try_recv().unwrap().kind,
            log::Kind::End(log::End::Failed(_))
        ));
    }
    let Outcome::Ran { result, .. } = run("inspect_graph_work", false).await else {
        panic!("expected a tool result");
    };
    let mut result = result.unwrap();
    assert_eq!(
        serde_json::to_value(&result).unwrap(),
        serde_json::json!({"content": [{"type": "launch", "launched": true}], "isError": false})
    );
    let (place, pending) = result.take_graph_launch().unwrap();
    assert!(
        matches!(place, Place::Git { head: Head::Branch(name), .. } if name.as_str() == "reviewed")
    );
    assert!(result.take_graph_launch().is_none());
    assert!(result.take_viewer_launch().is_none());
    assert!(
        matches!(events.try_recv().unwrap().kind, log::Kind::Start { operation, .. } if operation == "inspect.graph")
    );
    assert!(events.try_recv().is_err());
    pending.end(log::End::Launched);
    assert_eq!(
        events.try_recv().unwrap().kind,
        log::Kind::End(log::End::Launched)
    );
    let Outcome::Ran { result, .. } = run("markdown_view_work", false).await else {
        panic!("expected a tool result");
    };
    let mut result = result.unwrap();
    assert!(result.take_graph_launch().is_none());
    let (_, pending) = result.take_viewer_launch().unwrap();
    pending.end(log::End::Launched);

    std::fs::write(root.join("docs/notes.md"), "Changed after the claim").unwrap();
    let stale = run("inspect_graph_work", false).await;
    assert!(
        matches!(&stale, Outcome::Ran { result: Err(_), .. }),
        "{stale:?}"
    );
    assert_eq!(
        request(&state, &review.id)
            .await
            .unwrap()
            .request
            .error_code(),
        Some(crate::types::FailureCode::InputChanged)
    );
}

#[tokio::test]
async fn browser_previews_resolved_arguments_and_targets_before_claiming() {
    let workspace = test_os::tempdir();
    let root = test_os::canonical(workspace.path()).join("repo");
    let state = workspace.path().join("state");
    let review = deferred(&root, &state).await;
    let commands = human::preview_tool_commands(review.clone()).await.unwrap();
    let tools = tools(&review);
    let (log, _) = log::channel();
    let desktop = log.clone().with_viewer_launch();
    let browser = log.with_browser_launch();
    let preview = |name: &str| {
        let tool = tools.iter().find(|tool| tool.operation() == name).unwrap();
        let resolved = commands.get(&tool.name);
        assert_eq!(tool.action_for(resolved, &desktop), tool.action(resolved));
        tool.action_for(resolved, &browser)
    };
    let program = crate::platform::program_text(&test_os::echo_program());
    let folder = crate::platform::path_text(&root.join("docs"));
    let file = format!("--file={folder}/notes.md");
    assert_eq!(
        preview("inspect.print"),
        format!(
            "Command: {program:?}\nArguments: [\"two words\", \"\", {file:?}]\nWorking directory: {folder:?}"
        )
    );
    assert_eq!(
        preview("inspect.notes"),
        "opens docs/notes.md in its default app"
    );
    assert_eq!(
        preview("inspect.graph"),
        "Open the current Artifact Graph in Verify"
    );
    assert_eq!(preview("markdown.view"), "Open work with markdown.view");
    assert!(request(&state, &review.id).await.unwrap().claim.is_none());
}
