use super::*;

#[tokio::test]
async fn bridge_accepts_both_directory_spellings_but_not_a_different_workspace() {
    const DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
    const OPENED: &str = "admitted CLI opener reached";
    let root = tempfile::tempdir().unwrap();
    let cwd = platform::canonicalize(root.path()).unwrap();
    let (read, mut write, task) = start(
        Kind::Codex,
        cwd.clone(),
        |_| async { Err(OPENED.into()) },
        None,
    );
    let mut read = BufReader::new(read).lines();
    let portable = platform::path_text(&cwd);
    let outside = platform::path_text(&cwd.join("other"));
    tokio::time::timeout(DEADLINE, async {
        for method in [
            "session/list",
            "session/new",
            "session/load",
            "session/resume",
        ] {
            for (path, admitted) in [
                (cwd.to_str().unwrap(), true),
                (&portable, true),
                (&outside, false),
            ] {
                let request = json!({
                    "jsonrpc": "2.0", "id": 1, "method": method,
                    "params": {"cwd": path, "sessionId": "saved-session", "mcpServers": []},
                });
                write
                    .write_all(format!("{request}\n").as_bytes())
                    .await
                    .unwrap();
                let reply: Value =
                    serde_json::from_str(&read.next_line().await.unwrap().unwrap()).unwrap();
                let message = reply["error"]["message"].as_str().unwrap();
                if admitted {
                    assert_eq!(message, OPENED, "{method}: {path}");
                } else {
                    assert!(
                        message.contains("directory does not match"),
                        "{method}: {message}"
                    );
                }
            }
        }
    })
    .await
    .unwrap();
    drop(write);
    drop(read);
    task.await.unwrap();
}

#[test]
fn bridge_list_page_uses_portable_directory_text() {
    let root = tempfile::tempdir().unwrap();
    let cwd = platform::canonicalize(root.path())
        .unwrap()
        .join("workspace")
        .join("child");
    let session = SavedSession {
        id: "saved-session".into(),
        title: None,
        updated_at: None,
    };
    let page = list_page(&cwd, [&session].into_iter(), None);
    let text = page["sessions"][0]["cwd"].as_str().unwrap();
    assert!(text.ends_with("/workspace/child"), "{text}");
    assert_eq!(platform::external_path(text).unwrap(), cwd);
}
