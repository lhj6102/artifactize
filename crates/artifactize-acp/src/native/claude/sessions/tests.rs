use std::{
    fs,
    io::Write,
    time::{Duration, UNIX_EPOCH},
};

use super::*;

const SESSION: &str = "412b4419-3269-4877-bfd2-257ed514954a";
const FOREIGN: &str = "95377b8f-eb17-4b97-98dc-64786851129a";

fn write_line(file: &mut File, line: Value) {
    writeln!(file, "{line}").unwrap();
}

#[test]
fn list_matches_the_transcript_cwd_even_when_project_slugs_collide() {
    let fixture = tempfile::tempdir().unwrap();
    let workspace = fixture.path().join("team-app");
    let other = fixture.path().join("team").join("app");
    fs::create_dir_all(&workspace).unwrap();
    fs::create_dir_all(&other).unwrap();
    let root = fixture.path().join("claude-config");
    let paths = project_directories(&root, &workspace);
    assert_eq!(paths, project_directories(&root, &other));
    let dir = &paths[0];
    fs::create_dir_all(dir).unwrap();
    let mut file = File::create(dir.join(format!("{SESSION}.jsonl"))).unwrap();
    write_line(
        &mut file,
        json!({"type":"user", "sessionId": SESSION,
        "cwd": platform::path_text(&workspace), "message": {"content":"Initial prompt"}}),
    );
    let padding = vec![b' '; 2 * SAMPLE_BYTES as usize];
    file.write_all(&padding).unwrap();
    writeln!(file).unwrap();
    write_line(
        &mut file,
        json!({"type":"custom-title", "sessionId": SESSION,
        "customTitle":"Native label"}),
    );
    file.set_modified(UNIX_EPOCH + Duration::from_secs(1_735_689_600))
        .unwrap();
    let mut file = File::create(dir.join(format!("{FOREIGN}.jsonl"))).unwrap();
    write_line(
        &mut file,
        json!({"type":"user", "sessionId":FOREIGN,
        "cwd":platform::path_text(&other), "message":{"content":"Not for this workspace"}}),
    );
    let sessions = list_in(&root, &workspace).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, SESSION);
    assert_eq!(sessions[0].title.as_deref(), Some("Native label"));
    assert_eq!(
        sessions[0].updated_at.as_deref(),
        Some("2025-01-01T00:00:00Z")
    );
    assert!(replay_in(&root, &workspace, FOREIGN).is_err());
}

#[test]
fn replay_emits_the_user_assistant_and_tool_history_but_not_sidechains() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("claude-config");
    let cwd = fixture.path();
    let dir = &project_directories(&root, cwd)[0];
    fs::create_dir_all(dir).unwrap();
    let mut file = File::create(dir.join(format!("{SESSION}.jsonl"))).unwrap();
    write_line(
        &mut file,
        json!({"type":"user", "cwd":platform::path_text(cwd), "sessionId":SESSION,
        "message":{"content":[{"type":"text", "text":"Prior question"}]}}),
    );
    write_line(
        &mut file,
        json!({"type":"assistant", "message":{"content":[
            {"type":"text", "text":"Prior reply"},
            {"type":"tool_use", "id":"toolu_one", "name":"Bash", "input":{"command":"show"}}
        ]}}),
    );
    write_line(
        &mut file,
        json!({"type":"user", "message":{"content":[
            {"type":"tool_result","tool_use_id":"toolu_one", "content":"Prior tool output"}
        ]}}),
    );
    write_line(
        &mut file,
        json!({"type":"assistant", "isSidechain":true,
        "message":{"content":[{"type":"text", "text":"Sidechain"}]}}),
    );
    write_line(
        &mut file,
        json!({"type":"user", "isMeta":true, "message":{"content":"Metadata"}}),
    );
    writeln!(file, "{{invalid").unwrap();
    drop(file);

    let updates = replay_in(&root, cwd, SESSION).unwrap().events;
    let kinds: Vec<_> = updates
        .iter()
        .map(|update| update["sessionUpdate"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "user_message_chunk",
            "agent_message_chunk",
            "tool_call",
            "tool_call_update"
        ]
    );
    assert_eq!(updates[0]["content"]["text"], "Prior question");
    assert_eq!(updates[1]["content"]["text"], "Prior reply");
    assert_eq!(updates[3]["toolCallId"], "toolu_one");
    assert_eq!(updates[3]["status"], "completed");
}

#[test]
fn project_slug_uses_claude_ascii_replacement_of_utf16_units() {
    assert_eq!(slug("/team app/project_🦀"), "-team-app-project---");
}

#[test]
fn replay_keeps_the_resource_links_the_transcript_saved_for_an_mcp_result() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("claude-config");
    let cwd = fixture.path();
    let dir = &project_directories(&root, cwd)[0];
    fs::create_dir_all(dir).unwrap();
    let mut file = File::create(dir.join(format!("{SESSION}.jsonl"))).unwrap();
    write_line(
        &mut file,
        json!({"type":"user", "cwd":platform::path_text(cwd), "sessionId":SESSION,
        "message":{"content":"Verify the docs"}}),
    );
    write_line(
        &mut file,
        json!({"type":"assistant", "message":{"content":[
            {"type":"tool_use", "id":"toolu_verify", "name":"mcp__artifactize__verify", "input":{}}
        ]}}),
    );
    write_line(
        &mut file,
        json!({"type":"user", "message":{"content":[
            {"type":"tool_result","tool_use_id":"toolu_verify", "content":"[Resource link: run-saved] artifactize:run/run-saved"}
        ]}, "mcpMeta":{"resourceLinks":[
            {"type":"resource_link", "uri":"artifactize:run/run-saved", "name":"run-saved"}
        ]}}),
    );
    drop(file);

    let updates = replay_in(&root, cwd, SESSION).unwrap().events;
    let result = updates
        .iter()
        .find(|update| update["sessionUpdate"] == "tool_call_update")
        .unwrap();
    assert_eq!(
        result["content"][1],
        json!({"type":"content", "content":{"type":"resource_link", "uri":"artifactize:run/run-saved", "name":"run-saved"}})
    );
}

#[test]
fn replay_preserves_parallel_tool_results_and_stops_at_a_pending_rewind() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("claude-config");
    let cwd = fixture.path();
    let dir = &project_directories(&root, cwd)[0];
    let sidecar = dir.join(SESSION);
    fs::create_dir_all(&sidecar).unwrap();
    let mut file = File::create(dir.join(format!("{SESSION}.jsonl"))).unwrap();
    for record in [
        json!({"type":"user", "uuid":"root", "cwd":platform::path_text(cwd), "sessionId":SESSION, "message":{"content":"Find both notes"}}),
        json!({"type":"assistant", "uuid":"tool-a", "parentUuid":"root", "message":{"id":"parallel-reply", "content":[
            {"type":"tool_use", "id":"toolu_a", "name":"Bash", "input":{"command":"first"}}
        ]}}),
        json!({"type":"assistant", "uuid":"tool-b", "parentUuid":"root", "message":{"id":"parallel-reply", "content":[
            {"type":"tool_use", "id":"toolu_b", "name":"Bash", "input":{"command":"second"}}
        ]}}),
        json!({"type":"user", "uuid":"result-a", "parentUuid":"tool-a", "message":{"content":[
            {"type":"tool_result", "tool_use_id":"toolu_a", "content":"First note"}
        ]}}),
        json!({"type":"user", "uuid":"result-b", "parentUuid":"tool-b", "message":{"content":[
            {"type":"tool_result", "tool_use_id":"toolu_b", "content":"Second note"}
        ]}}),
        json!({"type":"assistant", "uuid":"answer", "parentUuid":"result-b", "message":{"id":"settled", "content":[
            {"type":"text", "text":"Both notes found"}
        ]}}),
        json!({"type":"user", "uuid":"dropped", "parentUuid":"answer", "message":{"content":"Discard this question"}}),
        json!({"type":"assistant", "uuid":"dropped-answer", "parentUuid":"dropped", "message":{"id":"abandoned", "content":[
            {"type":"text", "text":"Discard this answer"}
        ]}}),
    ] {
        write_line(&mut file, record);
    }
    fs::write(
        sidecar.join("rewind.json"),
        br#"{"resumeSessionAt":"answer","droppedPromptUuid":"dropped"}"#,
    )
    .unwrap();
    let history = replay_in(&root, cwd, SESSION).unwrap();
    assert!(!history.truncated);
    let tools: Vec<_> = history
        .events
        .iter()
        .filter(|event| event["status"] == "completed")
        .filter_map(|event| event["toolCallId"].as_str())
        .collect();
    assert_eq!(tools, ["toolu_a", "toolu_b"]);
    let text: Vec<_> = history
        .events
        .iter()
        .filter_map(|event| event["content"]["text"].as_str())
        .collect();
    assert_eq!(text, ["Find both notes", "Both notes found"]);
}

#[test]
fn replay_shows_the_diff_an_edit_applied_as_the_transcript_saved_it() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("claude-config");
    let cwd = fixture.path();
    let dir = &project_directories(&root, cwd)[0];
    fs::create_dir_all(dir).unwrap();
    let path = platform::path_text(&cwd.join("notes.md"));
    let mut file = File::create(dir.join(format!("{SESSION}.jsonl"))).unwrap();
    write_line(
        &mut file,
        json!({"type":"user", "cwd":platform::path_text(cwd), "sessionId":SESSION,
        "message":{"content":"Fix the notes"}}),
    );
    write_line(
        &mut file,
        json!({"type":"assistant", "message":{"content":[
            {"type":"tool_use", "id":"toolu_edit", "name":"Write", "input":{"file_path": path, "content":"new notes"}}
        ]}}),
    );
    write_line(
        &mut file,
        json!({"type":"user", "message":{"content":[
            {"type":"tool_result","tool_use_id":"toolu_edit", "content":"File created."}
        ]}, "toolUseResult":{"type":"create", "filePath": path, "content":"new notes", "structuredPatch":[]}}),
    );
    drop(file);

    let updates = replay_in(&root, cwd, SESSION).unwrap().events;
    let result = updates
        .iter()
        .find(|update| update["sessionUpdate"] == "tool_call_update")
        .unwrap();
    assert_eq!(
        result["content"][0],
        json!({"type":"diff", "path": path, "oldText": null, "newText":"new notes"})
    );
}

/// A saved conversation keeps the images a person pasted, and each saved message names itself:
/// a user line by its own ID, an assistant message across the lines of its blocks by its message
/// ID, so two user messages in a row stay two.
#[test]
fn replay_keeps_pasted_images_and_tells_each_saved_message_apart() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("claude-config");
    let cwd = fixture.path();
    let dir = &project_directories(&root, cwd)[0];
    fs::create_dir_all(dir).unwrap();
    let mut file = File::create(dir.join(format!("{SESSION}.jsonl"))).unwrap();
    let cwd_text = platform::path_text(cwd);
    for line in [
        json!({"type":"user", "cwd":cwd_text, "sessionId":SESSION, "uuid":"u1", "parentUuid":null,
            "message":{"content":[{"type":"text", "text":"Look at this"},
                {"type":"image", "source":{"type":"base64", "media_type":"image/png", "data":"aW1n"}}]}}),
        json!({"type":"user", "uuid":"u2", "parentUuid":"u1",
            "message":{"content":[{"type":"text", "text":"And this"},
                {"type":"image", "source":{"type":"url", "url":"https://example.com/shot.png"}}]}}),
        json!({"type":"assistant", "uuid":"a1", "parentUuid":"u2",
            "message":{"id":"msg_1", "content":[{"type":"text", "text":"Both "}]}}),
        json!({"type":"assistant", "uuid":"a2", "parentUuid":"a1",
            "message":{"id":"msg_1", "content":[{"type":"text", "text":"seen"}]}}),
    ] {
        write_line(&mut file, line);
    }
    drop(file);
    let events = replay_in(&root, cwd, SESSION).unwrap().events;
    let chunk = |kind: &str, id: &str, content| json!({"sessionUpdate":kind, "content":content, "messageId":id});
    assert_eq!(
        events,
        vec![
            chunk(
                "user_message_chunk",
                "u1",
                json!({"type":"text", "text":"Look at this"})
            ),
            chunk(
                "user_message_chunk",
                "u1",
                json!({"type":"image", "mimeType":"image/png", "data":"aW1n"})
            ),
            chunk(
                "user_message_chunk",
                "u2",
                json!({"type":"text", "text":"And this"})
            ),
            chunk(
                "user_message_chunk",
                "u2",
                json!({"type":"resource_link", "uri":"https://example.com/shot.png", "name":"Image"})
            ),
            chunk(
                "agent_message_chunk",
                "msg_1",
                json!({"type":"text", "text":"Both "})
            ),
            chunk(
                "agent_message_chunk",
                "msg_1",
                json!({"type":"text", "text":"seen"})
            ),
        ]
    );
}
