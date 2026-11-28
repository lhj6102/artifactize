use std::{io, process::Stdio};

use super::*;

#[test]
#[ignore = "launched only by the admission fixture"]
fn write_marker() {
    let marker = std::fs::File::create_new("marker").unwrap();
    use std::io::Write;
    writeln!(&marker, "executed").unwrap();
}

#[tokio::test]
async fn parent_disconnect_before_admission_prevents_exec_and_reaps() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("marker");
    let command = || {
        let mut command = resolved_command(
            &std::env::current_exe().unwrap(),
            [
                "--ignored",
                "--exact",
                "platform::process::tests::write_marker",
            ],
        )
        .unwrap();
        command
            .env_clear()
            .current_dir(root.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    };

    let (gate, spawning) = spawn_resolved_gated(command()).unwrap();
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

    let (gate, spawning) = spawn_resolved_gated(command()).unwrap();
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
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "executed\n");
}
