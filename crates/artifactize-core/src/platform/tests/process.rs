//! The process layer's output contract on every operating system: a run's output reaches its
//! end however its siblings start, and however slowly its evidence reaches the disk.

use std::{collections::BTreeMap, future::Future, time::Duration};

use tokio::{sync::oneshot, time::timeout};
use tokio_util::sync::CancellationToken;

use crate::process::{self, Command};

/// Enough runs at once that many of them start while others are held before exec.
const RUNS: usize = 32;

// A stalled fixture fails within this watchdog; ordering uses handshakes, not sleeps.
const WATCHDOG: Duration = Duration::from_secs(30);

fn echo(text: &str) -> Command {
    Command {
        program: crate::test_os::echo_program().into(),
        args: vec![text.into()],
        cwd: crate::test_os::temp_root(),
        env: BTreeMap::from([("PATH".into(), crate::test_os::path())]),
        timeout: WATCHDOG,
    }
}

#[tokio::test]
async fn program_lookup_and_child_get_the_same_path() {
    let temp = crate::test_os::tempdir();
    let program = std::path::PathBuf::from(crate::test_os::steps());
    let actual = crate::test_os::isolated_path(program.parent().unwrap());
    let wrong = crate::test_os::isolated_path(temp.path());
    let marker = temp.path().join("path");
    let (upper, mixed) = if super::ENV_NAMES_IGNORE_CASE {
        (wrong, actual.clone())
    } else {
        (actual.clone(), wrong)
    };
    let command = Command {
        program: program.file_name().unwrap().to_owned(),
        args: vec!["env".into(), marker.clone().into_os_string(), "PATH".into()],
        cwd: temp.path().to_owned(),
        env: BTreeMap::from([("PATH".into(), upper), ("Path".into(), mixed)]),
        timeout: WATCHDOG,
    };
    let output = process::run_unregistered(command, None, 0, CancellationToken::new())
        .await
        .unwrap();
    assert!(output.status.success(), "{}", output.status);
    assert_eq!(
        std::fs::read_to_string(marker).unwrap().lines().next(),
        actual.to_str()
    );
}

#[tokio::test]
async fn a_sibling_held_before_exec_does_not_keep_another_runs_output_open() {
    let (first_held, first_holding) = oneshot::channel();
    let (second_held, second_holding) = oneshot::channel::<()>();
    let (first_returned, first_over) = oneshot::channel::<()>();
    let cancellation = CancellationToken::new();
    let first = process::run(echo("first"), cancellation.clone(), move |_| async move {
        first_held.send(()).unwrap();
        // The second run starts while this one is still held before exec.
        let _ = second_holding.await;
        Ok(())
    });
    // A failed check or watchdog cancels and awaits both runs, their supervisors included.
    let (first, second) = crate::test_os::scoped(cancellation.clone(), first, async move |first| {
        first_holding.await.unwrap();
        let second = process::run(echo("second"), cancellation.clone(), move |_| async move {
            second_held.send(()).unwrap();
            // Held before exec until the first run has returned.
            let _ = first_over.await;
            Ok(())
        });
        crate::test_os::scoped(cancellation, second, async move |second| {
            let first = timeout(WATCHDOG, first).await.unwrap().unwrap().unwrap();
            first_returned.send(()).unwrap();
            let second = timeout(WATCHDOG, second).await.unwrap().unwrap().unwrap();
            (first, second)
        })
        .await
    })
    .await;
    assert!(first.status.success());
    assert_eq!(first.stdout, b"first\n");
    assert!(second.status.success());
    assert_eq!(second.stdout, b"second\n");
}

/// Await `future` while keeping the runtime busy, so that a paused clock moves only when the
/// test advances it, never by itself while real processes run.
async fn busy<F: Future>(future: F) -> F::Output {
    tokio::pin!(future);
    loop {
        tokio::select! {
            biased;
            output = &mut future => return output,
            () = tokio::task::yield_now() => {}
        }
    }
}

#[tokio::test(start_paused = true)]
async fn many_short_runs_keep_their_exit_and_output_while_their_evidence_waits_for_a_slow_disk() {
    let disk = process::slow_disk::hold();
    let scratch = crate::test_os::tempdir();
    let directories: Vec<_> = (0..RUNS)
        .map(|index| {
            let directory = scratch.path().join(index.to_string());
            std::fs::create_dir(&directory).unwrap();
            directory
        })
        .collect();
    let (starts, pids): (Vec<_>, Vec<_>) = (0..RUNS).map(|_| oneshot::channel()).unzip();
    let cancellation = CancellationToken::new();
    let work = futures_util::future::join_all(directories.iter().zip(starts).enumerate().map(
        |(index, (directory, started))| {
            process::run_logged(
                echo(&format!("run {index}")),
                directory.clone(),
                cancellation.clone(),
                move |child| async move {
                    started.send(child.pid.get()).unwrap();
                    Ok(())
                },
            )
        },
    ));
    crate::test_os::scoped(cancellation, work, async move |running| {
        for pid in pids {
            let pid = busy(pid).await.unwrap();
            busy(async {
                while !crate::test_os::gone(pid) {
                    tokio::task::yield_now().await;
                }
            })
            .await;
        }
        // Each stream waits on the disk, with stdout's first write or stderr's last flush, and
        // on no pipe read that could take its time. The paused clock cannot time this wait
        // out, so the watchdog reads the system's clock.
        let waiting = std::time::Instant::now();
        busy(async {
            while disk.waiting() < 2 * RUNS {
                assert!(
                    waiting.elapsed() < WATCHDOG,
                    "{} of the streams wait on the disk",
                    disk.waiting()
                );
                tokio::task::yield_now().await;
            }
        })
        .await;
        // Every process has ended while none of its evidence is saved yet; twice as long
        // passes as any pipe may stay open, and less than the runs' deadline.
        tokio::time::advance(process::OUTPUT_CLOSE_GRACE * 2).await;
        disk.release();
        let outputs = busy(running).await.unwrap();
        for (index, (output, directory)) in outputs.into_iter().zip(&directories).enumerate() {
            let output = output.unwrap();
            let expected = format!("run {index}\n").into_bytes();
            assert!(output.status.success());
            assert_eq!(output.stdout, expected);
            assert_eq!(
                std::fs::read(directory.join("runtime.stdout")).unwrap(),
                expected
            );
            assert!(directory.join("runtime.stdout.complete").exists());
            assert!(directory.join("runtime.stderr.complete").exists());
        }
    })
    .await;
}

// Tests run on a current-thread runtime. A thread without an observer does nothing.
thread_local! {
    static PIPE_GRACE_ARMED: std::cell::RefCell<Option<oneshot::Sender<()>>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn pipe_grace_armed() {
    if let Some(send) = PIPE_GRACE_ARMED.take() {
        let _ = send.send(());
    }
}

/// The process a `leave` step starts outside the run's session, known by the process id the step
/// Owns the Unix domain socket handshake with any escaped `setsid` descendant: unlinks the
/// socket path so late connectors fail immediately, then shuts down write and waits for EOF
/// (child fd closure / exit) on every connected peer before the temporary directory drops.
#[cfg(unix)]
struct Left {
    path: std::path::PathBuf,
    listener: std::os::unix::net::UnixListener,
}

#[cfg(unix)]
impl Left {
    fn bind(path: std::path::PathBuf) -> Self {
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        Self { path, listener }
    }
}

#[cfg(unix)]
impl Drop for Left {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        while let Ok((mut stream, _)) = self.listener.accept() {
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_read_timeout(Some(WATCHDOG));
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let mut buf = [0u8; 1];
            // Kernel delivers EOF (0 bytes) only once the escaped child closes its fd / exits.
            while let Ok(read) = std::io::Read::read(&mut stream, &mut buf) {
                if read == 0 {
                    break;
                }
            }
        }
    }
}

// Only on Unix can a descendant leave the run's process session: a Windows job that forbids
// breakaway, as the run's does, keeps every descendant in it.
#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn output_of_a_descendant_that_leaves_the_session_is_collected() {
    let scratch = crate::test_os::tempdir();
    let sock = scratch.path().join("s");
    // Declared after `scratch`, so it is dropped first.
    let _left = Left::bind(sock.clone());
    let command = Command {
        program: crate::test_os::steps().into(),
        args: vec!["print".into(), "done".into(), "leave".into(), sock.into()],
        cwd: scratch.path().to_owned(),
        env: BTreeMap::from([("PATH".into(), crate::test_os::path())]),
        timeout: WATCHDOG,
    };
    // macOS may lose a descendant outside the command's session. Keep exercising
    // the capture deadline there; on Linux the reaper owns even that descendant.
    #[cfg(target_os = "macos")]
    let grace_armed = {
        let (armed, grace_armed) = oneshot::channel();
        PIPE_GRACE_ARMED.set(Some(armed));
        grace_armed
    };
    let cancellation = CancellationToken::new();
    let work = process::run(command, cancellation.clone(), |_| async { Ok(()) });
    crate::test_os::scoped(cancellation, work, async move |running| {
        #[cfg(target_os = "linux")]
        {
            // A broken cleanup must not hold the test with its virtual clock stopped.
            let deadline = std::time::Instant::now() + WATCHDOG;
            let result = busy(async {
                tokio::select! {
                    result = &mut *running => Some(result),
                    () = async {
                        while std::time::Instant::now() < deadline {
                            tokio::task::yield_now().await;
                        }
                    } => None,
                }
            })
            .await
            .expect("the owned descendant must not hold the pipes open")
            .unwrap()
            .unwrap();
            assert!(result.status.success());
            assert_eq!(result.stdout, b"done");
        }
        #[cfg(target_os = "macos")]
        {
            busy(async {
                tokio::select! {
                    armed = grace_armed => armed.unwrap(),
                    outcome = &mut *running => panic!("run ended before the pipe grace: {outcome:?}"),
                }
            })
            .await;
            tokio::time::advance(process::OUTPUT_CLOSE_GRACE).await;
            let result = running.await.unwrap();
            use crate::tools::human::log::Stream::{Stderr, Stdout};
            let Err(process::Error::Capture(error)) = result else {
                panic!("the held pipes must fail the capture: {result:?}");
            };
            assert!(error.output.status.success());
            assert_eq!(error.output.stdout, b"done");
            assert!(matches!(
                error.failures.as_slice(),
                [
                    (Stdout, process::StreamFailure::Open),
                    (Stderr, process::StreamFailure::Open)
                ]
            ));
        }
    })
    .await;
}
