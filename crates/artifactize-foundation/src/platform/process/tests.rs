use std::{io, process::Stdio};

use super::*;

#[test]
fn write_marker() {
    let Some(path) = std::env::var_os("FOUNDATION_GATE_TEST_MARKER") else {
        return;
    };
    std::fs::write(path, "executed").unwrap();
}

#[tokio::test]
async fn parent_disconnect_before_admission_prevents_exec_and_reaps() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("marker");
    let command = || {
        let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
        command
            .env_clear()
            .env("FOUNDATION_GATE_TEST_MARKER", &marker)
            .args(["--exact", "platform::process::tests::write_marker"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    };

    let (gate, spawning) = spawn_gated(command()).unwrap();
    let gate = gate.identify().await.unwrap();
    let pid = gate.pid();
    assert!(process_start_time(pid).is_ok());
    assert!(!marker.exists());
    drop(gate);
    assert!(spawning.await.unwrap().is_err());
    assert_eq!(
        process_start_time(pid).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(!marker.exists());

    let (gate, spawning) = spawn_gated(command()).unwrap();
    gate.identify().await.unwrap().admit().unwrap();
    assert!(
        spawning
            .await
            .unwrap()
            .unwrap()
            .wait()
            .await
            .unwrap()
            .success()
    );
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "executed");
}
