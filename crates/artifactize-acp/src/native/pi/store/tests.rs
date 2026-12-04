use std::{
    fs,
    io::Write,
    time::{Duration, UNIX_EPOCH},
};

use serde_json::json;

use super::*;

fn transcript(dir: &Path, cwd: &Path, id: &str, modified: u64) -> PathBuf {
    let path = dir.join(format!("2025-01-01T00-00-00-000Z_{id}.jsonl"));
    let mut file = File::create(&path).unwrap();
    let header = json!({"type":"session", "version":3, "cwd":platform::path_text(cwd), "id":id});
    let user = json!({"type":"message", "message":{"role":"user", "content":[
        {"type":"text", "text":"Terminal prompt"}
    ]}});
    writeln!(file, "{header}\n{user}").unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(modified))
        .unwrap();
    path
}

#[test]
fn list_scopes_shared_storage_and_prefers_the_saved_title() {
    let fixture = tempfile::tempdir().unwrap();
    let workspace = fixture.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let other = fixture.path().join("other");
    fs::create_dir(&other).unwrap();
    let store = fixture.path().join("pi-sessions");
    fs::create_dir(&store).unwrap();
    let path = transcript(&store, &workspace, "keep", 1_735_689_600);
    transcript(&store, &other, "foreign", 1_735_689_601);
    let mut file = File::options().append(true).open(&path).unwrap();
    file.write_all(&vec![b' '; 2 * SAMPLE_BYTES as usize])
        .unwrap();
    writeln!(file).unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"session_info", "name":"Renamed in Pi"})
    )
    .unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(1_735_689_600))
        .unwrap();
    drop(file);

    let listed = list_in(std::slice::from_ref(&store), &workspace).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "keep");
    assert_eq!(listed[0].title.as_deref(), Some("Renamed in Pi"));
    assert_eq!(
        listed[0].updated_at.as_deref(),
        Some("2025-01-01T00:00:00Z")
    );
    let selected = find_session(
        platform::os_unicode(path.as_os_str()).unwrap(),
        "keep",
        &workspace,
    )
    .unwrap();
    assert_eq!(selected, path);
}

#[test]
fn list_keeps_the_recently_modified_sessions_even_if_their_names_sort_earlier() {
    let fixture = tempfile::tempdir().unwrap();
    let cwd = fixture.path();
    let paths = [cwd.to_owned()];
    transcript(cwd, cwd, "aaa", 1_735_690_000);
    for index in 0..DISCOVERY_SESSIONS {
        transcript(
            cwd,
            cwd,
            &format!("old-{index:03}"),
            1_735_689_600 + index as u64,
        );
    }
    let listed = list_in(&paths, cwd).unwrap();
    assert_eq!(listed.len(), DISCOVERY_SESSIONS);
    assert_eq!(listed[0].id, "aaa");
    assert_eq!(listed[0].title.as_deref(), Some("Terminal prompt"));
    assert!(listed.iter().all(|session| session.id != "old-000"));
}

/// A saved conversation keeps its images, and each saved entry is one message: two user
/// messages in a row stay two.
#[test]
fn replay_keeps_images_and_tells_each_saved_message_apart() {
    let fixture = tempfile::tempdir().unwrap();
    let cwd = fixture.path().join("workspace");
    fs::create_dir(&cwd).unwrap();
    let store = fixture.path().join("pi-sessions");
    fs::create_dir(&store).unwrap();
    let path = store.join("2025-01-01T00-00-00-000Z_saved.jsonl");
    let lines = [
        json!({"type":"session", "version":3, "cwd":platform::path_text(&cwd), "id":"saved"}),
        json!({"type":"message", "id":"u1", "parentId":null, "message":{"role":"user", "content":[
            {"type":"text", "text":"Look at this"},
            {"type":"image", "data":"aW1n", "mimeType":"image/png"},
        ]}}),
        json!({"type":"message", "id":"u2", "parentId":"u1", "message":{"role":"user", "content":[
            {"type":"text", "text":"And this"},
        ]}}),
        json!({"type":"message", "id":"a1", "parentId":"u2", "message":{"role":"assistant", "content":[
            {"type":"text", "text":"Here it is"},
            {"type":"image", "data":"b3V0", "mimeType":"image/webp"},
        ]}}),
    ];
    let mut file = File::create(&path).unwrap();
    for line in lines {
        writeln!(file, "{line}").unwrap();
    }
    drop(file);
    let events = replay_in(std::slice::from_ref(&store), &cwd, "saved")
        .unwrap()
        .events;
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
                "agent_message_chunk",
                "a1",
                json!({"type":"text", "text":"Here it is"})
            ),
            chunk(
                "agent_message_chunk",
                "a1",
                json!({"type":"image", "mimeType":"image/webp", "data":"b3V0"})
            ),
        ]
    );
}
