use std::fs;

use serde_json::json;

use super::*;

#[test]
fn only_a_live_pid_with_the_matching_start_and_workspace_needs_a_fork() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("claude-config");
    let directory = platform::paths::resolve_target(&root.join("sessions")).unwrap();
    fs::create_dir_all(&directory).unwrap();
    let cwd = fixture.path();
    let id = Uuid::new_v4();
    let record = directory.join("42.json");
    let write_record = |cwd: &Path, pid, start| {
        let data = json!({"cwd":platform::path_text(cwd), "pid":pid,
            "sessionId":id.hyphenated().to_string(), "status":"idle", "procStart":start});
        fs::write(&record, data.to_string()).unwrap();
    };
    let start_of = |pid| (pid == 42).then(|| "7738".into());
    write_record(cwd, 42, "7738");
    assert!(fork_live_in(&directory, cwd, id, start_of));
    assert!(!fork_live_in(&directory, cwd, id, |_| None));
    assert!(!fork_live_in(&directory, cwd, Uuid::new_v4(), start_of));
    write_record(cwd, 42, "7737");
    assert!(!fork_live_in(&directory, cwd, id, start_of));
    write_record(cwd, 43, "7738");
    assert!(!fork_live_in(&directory, cwd, id, start_of));
    write_record(&directory, 42, "7738");
    assert!(!fork_live_in(&directory, cwd, id, start_of));
    fs::write(record, b"not a complete registry record").unwrap();
    assert!(!fork_live_in(&directory, cwd, id, start_of));
}

#[test]
fn identity_lookup_can_observe_the_live_test_process() {
    assert!(platform::process_start_token(std::process::id()).is_some());
}
