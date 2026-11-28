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
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "executed\n");
}

// Bound a failed fixture without making the asserted state depend on scheduling.
const FIXTURE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);
const DESCENDANT_ADDRESS: &str = "FOUNDATION_DESCENDANT_ADDRESS";
const DESCENDANT_LEADER: &str = "platform::process::tests::descendant_leader";
const DESCENDANT_LEAF: &str = "platform::process::tests::descendant_leaf";

fn descendant_command(test: &str, address: std::net::SocketAddr) -> ResolvedCommand {
    let mut command = resolved_command(
        &std::env::current_exe().unwrap(),
        ["--ignored", "--exact", test],
    )
    .unwrap();
    command
        .env_clear()
        .env(DESCENDANT_ADDRESS, address.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn descendant_address() -> std::net::SocketAddr {
    std::env::var(DESCENDANT_ADDRESS).unwrap().parse().unwrap()
}

#[ignore = "launched only by the descendant cleanup fixture"]
#[tokio::test]
async fn descendant_leader() {
    let command = descendant_command(DESCENDANT_LEAF, descendant_address());
    // Unix job control can put the leaf in a subordinate group of the same session.
    #[cfg(unix)]
    let command = {
        let mut command = command;
        command.command.process_group(0);
        command
    };
    let child = command.spawn().unwrap();
    // Intentionally orphan the child to exercise cleanup after the leader exits.
    drop(child);
}

#[test]
#[ignore = "launched only by the descendant cleanup fixture"]
fn descendant_leaf() {
    use std::io::{Read, Write};
    let mut connection = std::net::TcpStream::connect(descendant_address()).unwrap();
    connection
        .write_all(&std::process::id().to_ne_bytes())
        .unwrap();
    // Only our test owns the other end. If the test fails and closes it, the
    // fixture exits even without the cleanup implementation under test.
    let mut release = [0];
    let _ = connection.read(&mut release);
}

#[tokio::test]
async fn cleanup_stops_a_descendant_even_after_its_leader_exits() {
    use tokio::{io::AsyncReadExt, net::TcpListener, time::timeout};
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let mut child = spawn_now(descendant_command(DESCENDANT_LEADER, address))
        .await
        .unwrap();
    let (mut connection, _) = timeout(FIXTURE_DEADLINE, listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut pid = [0; size_of::<u32>()];
    timeout(FIXTURE_DEADLINE, connection.read_exact(&mut pid))
        .await
        .unwrap()
        .unwrap();
    let pid = u32::from_ne_bytes(pid);
    let descendant = child_identity(pid).unwrap();
    assert!(child.wait_leader().await.unwrap().success());
    assert!(is_alive(Some(descendant)).unwrap());
    assert!(child.cleanup().await.unwrap().success());
    assert!(!is_alive(Some(descendant)).unwrap());
    assert_eq!(connection.read(&mut [0]).await.unwrap(), 0);
    // Linux adopts orphaned group members rather than leaving their zombies to init.
    #[cfg(target_os = "linux")]
    assert_eq!(
        process_start_time(pid).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

// Only Windows has a Job breakaway creation flag.
#[cfg(windows)]
#[tokio::test]
#[ignore = "launched only inside the breakaway test's owned Job"]
async fn descendant_breakaway_is_denied() {
    use windows_sys::Win32::System::Threading::CREATE_BREAKAWAY_FROM_JOB;
    let mut command = descendant_command(DESCENDANT_LEAF, descendant_address());
    command.command.creation_flags(CREATE_BREAKAWAY_FROM_JOB);
    match command.spawn() {
        Err(error) => assert_eq!(error.kind(), io::ErrorKind::PermissionDenied),
        Ok(mut child) => {
            let _ = child.kill().await;
            panic!("a descendant broke away from its owned Job");
        }
    }
}

// Only Windows has a Job breakaway creation flag.
#[cfg(windows)]
#[tokio::test]
async fn the_job_disallows_breakaway() {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let command = descendant_command(
        "platform::process::tests::descendant_breakaway_is_denied",
        listener.local_addr().unwrap(),
    );
    let mut child = spawn_now(command).await.unwrap();
    assert!(
        tokio::time::timeout(FIXTURE_DEADLINE, child.wait_leader())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    child.cleanup().await.unwrap();
}

// cmd.exe cannot honor a UNC working directory, even for a resolved ordinary batch file.
#[cfg(windows)]
#[tokio::test]
async fn an_ordinary_batch_launch_rejects_a_unc_working_directory() {
    let root = tempfile::tempdir().unwrap();
    let script = root.path().join("fixture.cmd");
    std::fs::write(&script, "@exit /b 0\r\n").unwrap();
    let command = || {
        let mut command = resolved_command(&script, std::iter::empty::<&str>()).unwrap();
        // Syntactic UNC refusal occurs before any network or native process operation.
        command.current_dir(r"\\fixture.invalid\share");
        command
    };
    assert_eq!(
        spawn_now(command()).await.err().unwrap().kind(),
        io::ErrorKind::Unsupported
    );
    assert_eq!(
        spawn_detached(command()).err().unwrap().kind(),
        io::ErrorKind::Unsupported
    );
}

// Windows opening without write/delete sharing can prevent even this user's changes.
#[cfg(windows)]
#[tokio::test]
async fn a_selected_program_cannot_be_changed_or_renamed_before_admission() {
    use std::fs;
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("fixture.exe");
    fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
    let program = resolve_with(&path, fixture.path(), |_| None).unwrap();
    assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
    assert!(fs::rename(&path, fixture.path().join("replacement.exe")).is_err());
    let mut command = program
        .command([
            "--ignored",
            "--exact",
            "platform::process::tests::write_marker",
        ])
        .unwrap();
    command
        .current_dir(fixture.path())
        .env_clear()
        .stdin(Stdio::null());
    let (gate, spawning) = spawn_gated(command).unwrap();
    let gate = gate.identify().await.unwrap();
    assert!(!fixture.path().join("marker").exists());
    assert!(fs::OpenOptions::new().write(true).open(&path).is_err());
    assert!(fs::rename(&path, fixture.path().join("replacement.exe")).is_err());
    gate.admit().unwrap();
    let mut child = spawning.await.unwrap().unwrap();
    assert!(child.wait().await.unwrap().success());
    assert!(fixture.path().join("marker").is_file());
}
