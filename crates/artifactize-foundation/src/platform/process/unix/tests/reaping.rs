use super::{fixture_exit, native_pid, spawn_gated};
use std::time::Duration;
#[cfg(target_os = "linux")]
use {crate::platform::process::resolved_command, std::process::Stdio};

// Exercise repeated launches within the same long-lived parent.
const LAUNCHES: usize = 24;
const SUPERVISOR: &str = "platform::process::unix::tests::reaping::supervisor";
// A watchdog for OS process transitions; the assertion waits for absence, not a delay.
const DEADLINE: Duration = Duration::from_secs(10);

#[test]
fn dropping_supervised_children_reaps_them_without_a_runtime() {
    check_supervisor("drop");
}

// Linux can adopt orphaned descendants across sessions. Darwin cannot become a subreaper.
#[cfg(target_os = "linux")]
#[test]
fn exited_descendants_in_other_sessions_are_reaped() {
    check_supervisor("orphan");
}

fn check_supervisor(scenario: &str) {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", SUPERVISOR, "--nocapture"])
        .env("FOUNDATION_REAPING_SCENARIO", scenario)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    eprintln!("{}", String::from_utf8_lossy(&output.stdout));
}

#[test]
#[ignore = "launched only by the process lifecycle regression tests"]
fn supervisor() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    match std::env::var("FOUNDATION_REAPING_SCENARIO")
        .unwrap()
        .as_str()
    {
        "drop" => {
            // Drop outside any active executor, then stop polling the original runtime.
            let children = runtime.block_on(async {
                let mut children = Vec::new();
                for _ in 0..LAUNCHES {
                    let (gate, spawning) = spawn_gated(fixture_exit()).unwrap();
                    let gate = gate.identify().await.unwrap();
                    let pid = gate.pid();
                    gate.admit().unwrap();
                    children.push((pid, spawning.await.unwrap().unwrap()));
                }
                children
            });
            let pids: Vec<_> = children.iter().map(|(pid, _)| *pid).collect();
            drop(runtime);
            drop(children);
            assert_reaped(&pids);
        }
        #[cfg(target_os = "linux")]
        "orphan" => runtime.block_on(check_orphans()),
        scenario => panic!("unknown scenario: {scenario}"),
    }
}

fn assert_reaped(pids: &[u32]) {
    use crate::platform::process::{process_start_time, running_process_start_time};
    let deadline = std::time::Instant::now() + DEADLINE;
    let remaining = loop {
        let count = pids
            .iter()
            .filter(|&&pid| process_start_time(pid).is_ok())
            .count();
        if count == 0 || std::time::Instant::now() >= deadline {
            break count;
        }
        std::thread::yield_now();
    };
    let zombies = pids
        .iter()
        .filter(|&&pid| process_start_time(pid).is_ok() && running_process_start_time(pid).is_err())
        .count();
    println!(
        "{} launches: {remaining} remaining processes, {zombies} zombies",
        pids.len()
    );
    // On a regressed build, retire only this fixture's own exited processes.
    if zombies != 0 {
        for &pid in pids {
            let _ = rustix::process::waitpid(
                Some(native_pid(pid).unwrap()),
                rustix::process::WaitOptions::NOHANG,
            );
        }
    }
    assert_eq!(remaining, 0, "all observed children must be reaped");
}

#[cfg(target_os = "linux")]
async fn check_orphans() {
    use tokio::io::AsyncBufReadExt;
    const LEADER: &str = "platform::process::unix::tests::reaping::leave_orphan";
    // Keep a neighbor's waitable exit status while the supervised launches drain.
    let mut neighbor = resolved_command(
        &std::env::current_exe().unwrap(),
        [
            "--ignored",
            "--exact",
            "platform::process::unix::tests::reaping::exit_with_code",
        ],
    )
    .unwrap();
    neighbor.stdout(Stdio::null()).stderr(Stdio::null());
    let mut neighbor = neighbor.spawn().unwrap();
    let mut pids = Vec::new();
    for _ in 0..LAUNCHES {
        let mut command = resolved_command(
            &std::env::current_exe().unwrap(),
            ["--ignored", "--exact", LEADER, "--nocapture"],
        )
        .unwrap();
        command.stdout(Stdio::piped());
        let (gate, spawning) = spawn_gated(command).unwrap();
        gate.identify().await.unwrap().admit().unwrap();
        let mut child = spawning.await.unwrap().unwrap();
        let mut lines = tokio::io::BufReader::new(child.stdout().take().unwrap()).lines();
        loop {
            let line = tokio::time::timeout(DEADLINE, lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let Some(pid) = line.strip_prefix("orphan=") {
                pids.push(pid.parse().unwrap());
                break;
            }
        }
        assert!(child.wait().await.unwrap().success());
        assert!(child.cleanup().await.unwrap().success());
    }
    assert_eq!(neighbor.wait().await.unwrap().code(), Some(42));
    assert_reaped(&pids);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "the orphan reaping regression checks this child's exact status"]
fn exit_with_code() {
    std::process::exit(42);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "launched only by the orphan reaping fixture"]
#[expect(
    clippy::zombie_processes,
    reason = "the fixture leaves a descendant for adoption"
)]
fn leave_orphan() {
    use std::{io::Write, os::unix::process::CommandExt};
    let mut leaf = std::process::Command::new(std::env::current_exe().unwrap());
    leaf.args([
        "--exact",
        "platform::process::unix::tests::exit_successfully",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    // SAFETY: the fixture calls only setsid in this pre-exec hook.
    unsafe {
        leaf.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        })
    };
    let leaf = leaf.spawn().unwrap();
    // The test harness can print a prompt on the same line, so delimit the PID record.
    writeln!(std::io::stdout(), "\norphan={}", leaf.id()).unwrap();
    // Deliberately leave this descendant for the OS to reparent.
}
