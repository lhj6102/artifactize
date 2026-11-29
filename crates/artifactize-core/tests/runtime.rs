use std::{
    collections::BTreeMap,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use artifactize_core::{
    process,
    runtime::{self, Command, Error, Outcome, Verdict},
};
use futures_util::FutureExt;
use support::os::{private_dir, symlink_dir};
use tokio::{sync::oneshot, time::timeout};
use tokio_util::sync::CancellationToken;

mod support;

// A stalled fixture fails within this watchdog; ordering and expiry use handshakes or paused time.
const TEST_TIMEOUT: Duration = Duration::from_secs(5);

struct Scratch(tempfile::TempDir);

impl Scratch {
    fn new() -> Self {
        let scratch = Self(support::os::tempdir());
        std::fs::create_dir(scratch.workspace()).unwrap();
        scratch
    }

    fn workspace(&self) -> PathBuf {
        self.0.path().join("workspace")
    }

    fn run_dir(&self) -> PathBuf {
        self.0.path().join("runs")
    }

    fn command(&self, program: &str, args: &[&str], timeout_ms: Option<u32>) -> Command {
        Command::prepare(
            program.into(),
            args.iter().map(OsString::from).collect(),
            &self.workspace(),
            &self.run_dir(),
            timeout_ms.map(|ms| Duration::from_millis(ms.into())),
        )
        .unwrap()
    }
}

async fn execute(command: Command) -> Outcome {
    let cancellation = CancellationToken::new();
    let execution = runtime::execute(command, cancellation.clone(), |_| async { Ok(()) });
    tokio::pin!(execution);
    match timeout(
        support::os::patience(TEST_TIMEOUT + Duration::from_secs(2)),
        &mut execution,
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(_) => {
            // Settle the execution and its supervisor before the fixture folders go.
            cancellation.cancel();
            execution.await;
            panic!("runner must settle");
        }
    }
}

fn completed(outcome: Outcome) -> runtime::ReviewResult {
    match outcome {
        Outcome::Completed(result) => result,
        other => panic!("expected a verdict, got {other:?}"),
    }
}

#[tokio::test]
async fn ordinary_zero_exit_is_green_with_actual_output() {
    let scratch = Scratch::new();
    let result = completed(
        execute(scratch.command(
            &support::os::steps(),
            &["print", "out", "eprint", "err"],
            None,
        ))
        .await,
    );
    assert_eq!(result.verdict(), Verdict::Green);
    assert_eq!(result.exit_code, 0);
    assert_eq!(result.output.stdout, b"out");
    assert_eq!(result.output.stderr, b"err");
    assert!(!result.output.truncated);
}

#[tokio::test]
async fn ordinary_nonzero_exit_is_red() {
    let scratch = Scratch::new();
    let result =
        completed(execute(scratch.command(&support::os::steps(), &["exit", "127"], None)).await);
    assert_eq!(result.verdict(), Verdict::Red);
    assert_eq!(result.exit_code, 127);
}

#[tokio::test]
async fn missing_binary_is_an_operational_error_not_red() {
    let scratch = Scratch::new();
    assert!(matches!(
        execute(scratch.command(scratch.workspace().join("nonexistent-binary").to_str().unwrap(), &[], None)).await,
        Outcome::OperationalError(Error::Process(process::Error::Spawn(error)))
            if error.kind() == io::ErrorKind::NotFound
    ));
}

// Only Unix ends a process with a signal; Windows reports exit codes.
#[cfg(unix)]
#[tokio::test]
async fn signal_is_an_operational_error() {
    let scratch = Scratch::new();
    assert!(matches!(
        execute(scratch.command(&support::os::steps(), &["terminate"], None)).await,
        Outcome::OperationalError(Error::AbnormalExit {
            signal: Some(support::os::SIGTERM),
            ..
        })
    ));
}

// Windows ends every process with an exit code, so a status that would mean a crash or
// Ctrl-C elsewhere is still an ordinary RED verdict, never a signal.
#[cfg(windows)]
#[tokio::test]
async fn windows_exit_statuses_are_verdicts_not_signals() {
    let scratch = Scratch::new();
    let (program, args, expected) = support::os::control_c_exit();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let result = completed(execute(scratch.command(&program, &args, None)).await);
    assert_eq!(result.verdict(), Verdict::Red);
    assert_eq!(result.exit_code, expected);
}

// The held child keeps the paused clock still until registration has handed over its PID;
// the test then advances the clock past the deadline.
#[tokio::test(start_paused = true)]
async fn timeout_is_an_operational_error_and_reaps_the_leader() {
    let scratch = Scratch::new();
    let command = scratch.command(
        &support::os::steps(),
        &["touch", "started", "block"],
        Some(1000),
    );
    let (registered, child) = oneshot::channel();
    let cancellation = CancellationToken::new();
    let work = runtime::execute(command, cancellation.clone(), |child| async move {
        registered.send(child.pid).unwrap();
        Ok(())
    });
    support::os::scoped(cancellation, work, async |running| {
        wait_for(|| !child.is_empty() || running.is_finished()).await;
        let pid = child.await.unwrap();
        wait_for(|| scratch.workspace().join("started").is_file() || running.is_finished()).await;
        assert!(
            scratch.workspace().join("started").is_file(),
            "the child must run before advancing the deadline"
        );
        tokio::time::advance(Duration::from_millis(1000)).await;
        let outcome = running.await.unwrap();
        assert!(
            matches!(
                outcome,
                Outcome::OperationalError(Error::Process(process::Error::Timeout))
            ),
            "{outcome:?}"
        );
        assert_gone(pid.get()).await;
    })
    .await;
}

#[tokio::test]
async fn cancellation_is_an_operational_error_and_cleans_up() {
    let scratch = Scratch::new();
    let cancellation = CancellationToken::new();
    let (registered, child) = oneshot::channel();
    // The registered process itself blocks, so the observed PID stays the one that runs.
    let command = scratch.command(&support::os::steps(), &["touch", "started", "block"], None);
    let work = runtime::execute(command, cancellation.clone(), |child| async move {
        registered.send(child).unwrap();
        Ok(())
    });
    support::os::scoped(cancellation.clone(), work, async |running| {
        let child = child.await.unwrap();
        wait_for(|| scratch.workspace().join("started").exists()).await;
        cancellation.cancel();
        let outcome = timeout(support::os::patience(TEST_TIMEOUT), running)
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(
                outcome,
                Outcome::OperationalError(Error::Process(process::Error::Cancelled))
            ),
            "{outcome:?}"
        );
        assert_gone(child.pid.get()).await;
    })
    .await;
}

#[tokio::test]
async fn pre_cancelled_commands_never_register() {
    let scratch = Scratch::new();
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let outcome = runtime::execute(
        scratch.command(&support::os::true_program(), &[], None),
        cancellation,
        |_| async { panic!("pre-cancelled commands must not spawn") },
    )
    .await;
    assert!(matches!(
        outcome,
        Outcome::OperationalError(Error::Process(process::Error::Cancelled))
    ));
}

#[tokio::test]
async fn literal_argv_is_preserved() {
    let scratch = Scratch::new();
    let result = completed(
        execute(scratch.command(
            &support::os::printf_program(),
            &["%s\n", "$(id); $AUTHOR_VALUE * a b", "{artifact}/path"],
            None,
        ))
        .await,
    );
    assert_eq!(
        result.output.stdout,
        b"$(id); $AUTHOR_VALUE * a b\n{artifact}/path\n"
    );
}

#[test]
fn runtime_timeout_defaults_and_bounds_match_current_source() {
    let scratch = Scratch::new();
    assert_eq!(
        scratch
            .command(&support::os::true_program(), &[], None)
            .timeout(),
        Duration::from_secs(30)
    );
    for ms in [1, 2_147_483_647] {
        assert_eq!(
            scratch
                .command(&support::os::true_program(), &[], Some(ms))
                .timeout(),
            Duration::from_millis(ms.into())
        );
    }
    for ms in [0, 2_147_483_648, u32::MAX] {
        let run_dir = scratch.0.path().join("invalid-timeout");
        assert!(matches!(
            Command::prepare(
                support::os::true_program().into(),
                vec![],
                &scratch.workspace(),
                &run_dir,
                Some(Duration::from_millis(ms.into()))
            ),
            Err(Error::InvalidTimeout)
        ));
        assert!(!run_dir.exists());
    }
}

#[tokio::test]
async fn runtime_has_independent_private_external_directories() {
    let scratch = Scratch::new();
    let command = scratch.command(&support::os::env_program(), &[], None);
    let directory = command.directory().to_owned();
    let tmp = directory.join("tmp");
    let other = scratch.command(&support::os::true_program(), &[], None);
    assert_ne!(directory, other.directory());
    let result = completed(execute(command).await);
    let text = String::from_utf8(result.output.stdout).unwrap();
    let environment: BTreeMap<_, _> = text
        .lines()
        .map(|line| line.split_once('=').unwrap())
        .collect();
    assert_eq!(
        environment["ARTIFACTIZE_WORKSPACE_DIR"],
        support::os::canonical(&scratch.workspace())
            .to_str()
            .unwrap()
    );
    for (variable, name) in support::os::runtime_directories() {
        let path = Path::new(environment[variable]);
        assert_eq!(path, directory.join(name));
        assert!(!path.starts_with(scratch.workspace()));
        if name != "tmp" {
            assert!(private_dir(path));
        }
    }
    // The temporary directory is the command's scratch space and goes with the run; the output
    // directory stays for receipts and pruning.
    assert!(!tmp.exists());
    assert!(directory.join("output").is_dir());
    for path in [&directory, &scratch.run_dir()] {
        assert!(private_dir(path));
    }
    assert!(
        directory.exists(),
        "caller-owned runtime output persists after exit"
    );
}

#[test]
fn output_inside_workspace_is_rejected_before_creation_even_through_symlinks() {
    let scratch = Scratch::new();
    let alias = scratch.0.path().join("alias");
    let workspace_alias = scratch.0.path().join("workspace-alias");
    support::os::link_dir(&scratch.workspace(), &alias);
    support::os::link_dir(&scratch.workspace(), &workspace_alias);
    // A symbolic link, where creating one is allowed, is refused like the links above.
    let symlink = scratch.0.path().join("symlink");
    if symlink_dir(scratch.workspace(), &symlink).is_some() {
        let result = Command::prepare(
            support::os::true_program().into(),
            vec![],
            &workspace_alias,
            &symlink.join("new/nested"),
            None,
        );
        assert!(
            matches!(result, Err(Error::OutputInsideWorkspace)),
            "{result:?}"
        );
    }
    for output in [
        scratch.workspace(),
        scratch.workspace().join("new/nested"),
        alias.join("new/nested"),
    ] {
        let result = Command::prepare(
            support::os::true_program().into(),
            vec![],
            &workspace_alias,
            &output,
            None,
        );
        assert!(
            matches!(result, Err(Error::OutputInsideWorkspace)),
            "{output:?}: {result:?}"
        );
    }
    assert!(!scratch.workspace().join("new").exists());
}

#[test]
fn output_path_with_parent_traversal_never_creates_output_in_the_workspace() {
    let scratch = Scratch::new();
    let output = scratch.0.path().join("missing/../workspace/new");
    let result = Command::prepare(
        support::os::true_program().into(),
        vec![],
        &scratch.workspace(),
        &output,
        None,
    );
    if support::os::native_parent_components_are_lexical() {
        assert!(
            matches!(result, Err(Error::OutputInsideWorkspace)),
            "{result:?}"
        );
    } else {
        assert!(
            matches!(&result, Err(Error::Environment(error)) if error.kind() == std::io::ErrorKind::NotFound),
            "{result:?}"
        );
    }
    assert!(!scratch.workspace().join("new").exists());
    assert!(!scratch.0.path().join("missing").exists());
}

#[tokio::test]
async fn external_symlinked_output_uses_canonical_existing_ancestors() {
    let scratch = Scratch::new();
    let external = scratch.0.path().join("external");
    std::fs::create_dir(&external).unwrap();
    let alias = scratch.0.path().join("alias");
    support::os::link_dir(&external, &alias);
    let command = Command::prepare(
        support::os::env_program().into(),
        vec![],
        &scratch.workspace(),
        &alias.join("new/nested"),
        None,
    )
    .unwrap();
    assert!(
        command
            .directory()
            .starts_with(support::os::canonical(&external.join("new/nested")))
    );
    assert_eq!(completed(execute(command).await).verdict(), Verdict::Green);
}

#[test]
fn runtime_child_runs_in_the_authors_environment_without_artifactize_variables() {
    // Resolve the fixture in the parent; the probe has no compiler on its PATH.
    let program = support::os::env_program();
    let root = support::os::tempdir();
    let author_home = root.path().join("author-home");
    std::fs::create_dir(&author_home).unwrap();
    // Set the parent environment in another process, never mutate this test runner's env.
    let mut probe = support::os::isolated_test_command(
        "environment_subprocess_probe",
        &[
            ("ARTIFACTIZE_ENV_PROBE", program.into()),
            ("ARTIFACTIZE_REMOTE_TOKEN", "azt_not-for-the-command".into()),
            ("ARTIFACTIZE_REMOTE", "https://store.invalid".into()),
            ("AUTHOR_VARIABLE", "from-the-terminal".into()),
            (support::os::home_env(), author_home.into_os_string()),
            ("PATH", support::os::system_path()),
            ("LANG", "C".into()),
        ],
    );
    let result = support::os::run(support::os::temporary_environment(&mut probe, root.path()));
    assert!(
        result.status.success(),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[tokio::test]
async fn stand_in_runs_a_background_utility_with_literal_arguments() {
    let scratch = Scratch::new();
    let source = scratch.workspace().join("background");
    std::fs::write(&source, "printf '%s' \"$1\" > result &\nwait\n").unwrap();
    let shell = support::os::stand_in_shell();
    let argument = "literal value; $(false)";
    let result = completed(
        execute(scratch.command(shell.to_str().unwrap(), &["background", argument], None)).await,
    );
    assert_eq!(result.verdict(), Verdict::Green);
    assert_eq!(
        std::fs::read_to_string(scratch.workspace().join("result")).unwrap(),
        argument
    );
}

#[tokio::test]
async fn environment_subprocess_probe() {
    let Some(program) = support::os::environment_variable("ARTIFACTIZE_ENV_PROBE") else {
        return;
    };
    assert_eq!(
        support::os::environment_variable("ARTIFACTIZE_REMOTE_TOKEN").unwrap(),
        "azt_not-for-the-command"
    );
    // Capture the controlled parent input before executing the product's child environment.
    let author_home = support::os::environment_variable(support::os::home_env()).unwrap();
    let scratch = Scratch::new();
    let result = completed(execute(scratch.command(program.to_str().unwrap(), &[], None)).await);
    let output = String::from_utf8(result.output.stdout).unwrap();
    let lines: Vec<&str> = output.lines().collect();
    // The author's own environment: path, locale, real home and any variable of theirs.
    assert!(support::os::has_variable(
        &lines,
        "PATH",
        support::os::system_path().to_str().unwrap()
    ));
    assert!(support::os::has_variable(&lines, "LANG", "C"));
    assert!(support::os::has_variable(
        &lines,
        "AUTHOR_VARIABLE",
        "from-the-terminal"
    ));
    assert!(support::os::has_variable(
        &lines,
        support::os::home_env(),
        author_home.to_str().unwrap()
    ));
    // Artifactize's credentials and settings stay out; only its per-run variables are set.
    for forbidden in [
        "ARTIFACTIZE_REMOTE_TOKEN",
        "ARTIFACTIZE_REMOTE=",
        "ARTIFACTIZE_ENV_PROBE",
        "azt_not-for-the-command",
    ] {
        assert!(!output.contains(forbidden), "{forbidden}");
    }
    for own in [
        "ARTIFACTIZE_WORKSPACE_DIR=",
        "ARTIFACTIZE_OUTPUT_DIR=",
        "ARTIFACTIZE_TMP_DIR=",
    ] {
        assert!(output.contains(own), "{own}");
    }
}

#[tokio::test]
async fn runtime_cleans_ansi_and_controls_without_changing_whitespace_or_del() {
    let scratch = Scratch::new();
    let result = completed(
        execute(scratch.command(
            &support::os::printf_program(),
            &["\\033[31mred\\033[0m\\000\\001\\010\\013\\014\\016\\037\\t\\n\\r\\177\\377\\033[?25l\\033[1 qend"],
            None,
        ))
        .await,
    );
    assert_eq!(result.output.stdout, "red\t\n\r\x7f\u{fffd}end".as_bytes());
    assert!(!result.output.truncated);
    let stderr = completed(
        execute(scratch.command(
            &support::os::steps(),
            &["eprint", "\x1b[31merror\x1b[0m\x01"],
            None,
        ))
        .await,
    );
    assert_eq!(stderr.output.stderr, b"error");
}

#[tokio::test]
async fn both_streams_are_bounded_before_cleaning_and_keep_truncation_metadata() {
    let scratch = Scratch::new();
    let result = completed(
        execute(scratch.command(
            &support::os::steps(),
            &["fill", "262144", "120", "262144", "121"],
            None,
        ))
        .await,
    );
    assert_eq!(result.verdict(), Verdict::Green);
    assert_eq!(result.output.stdout, vec![b'x'; 128 * 1024]);
    assert_eq!(result.output.stderr, vec![b'y'; 128 * 1024]);
    assert!(result.output.truncated);
    let result = completed(
        execute(scratch.command(
            &support::os::steps(),
            &["fill", "131072", "0", "0", "0", "print", "discarded"],
            None,
        ))
        .await,
    );
    assert!(result.output.stdout.is_empty());
    assert!(result.output.truncated);
}

/// A leader that ignores SIGTERM and waits for a child, which writes the PID of its own
/// blocking child, a grandchild of the leader, and a newline to `grandchild` in the workspace.
const GRANDCHILD: &[&str] = &["ignore-term", "child", "hold", "grandchild"];

// The paused clock reaches the deadline only when the test advances it, once the
// grandchild has started.
#[tokio::test(start_paused = true)]
async fn timeout_kills_a_grandchild_even_when_the_leader_ignores_term() {
    let scratch = Scratch::new();
    let command = scratch.command(&support::os::steps(), GRANDCHILD, Some(1000));
    let marker = scratch.workspace().join("grandchild");
    let (registered, child) = oneshot::channel();
    let cancellation = CancellationToken::new();
    let work = runtime::execute(command, cancellation.clone(), |child| async move {
        let _ = registered.send(support::os::OwnedProcess {
            pid: child.pid.get(),
            birth: child.start_time,
        });
        Ok(())
    });
    support::os::scoped(cancellation, work, async |running| {
        let descendant = support::os::MarkedChild::new(&marker);
        wait_for(|| !child.is_empty() || running.is_finished()).await;
        let _leader = child.await.unwrap();
        wait_for(|| descendant.pid().is_some() || running.is_finished()).await;
        let pid = descendant
            .pid()
            .expect("the blocking grandchild recorded its PID");
        tokio::time::advance(Duration::from_millis(1000)).await;
        // The deadline has elapsed; allow termination grace and reaping to use real time.
        tokio::time::resume();
        let outcome = timeout(support::os::patience(TEST_TIMEOUT), &mut *running)
            .await
            .expect("the runtime settled after the deadline")
            .unwrap();
        assert!(
            matches!(
                outcome,
                Outcome::OperationalError(Error::Process(process::Error::Timeout))
            ),
            "{outcome:?}"
        );
        assert_gone(pid).await;
    })
    .await;
}

#[tokio::test]
async fn normal_exit_also_kills_a_background_descendant() {
    let scratch = Scratch::new();
    let marker = scratch.workspace().join("normal-child");
    let child = support::os::MarkedChild::new(&marker);
    let result = completed(
        execute(scratch.command(
            &support::os::steps(),
            &["start-marked", "normal-child"],
            None,
        ))
        .await,
    );
    assert_eq!(result.verdict(), Verdict::Green);
    let pid = child
        .pid()
        .expect("the blocking descendant recorded its PID");
    assert_eq!(
        String::from_utf8(result.output.stdout)
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap(),
        pid
    );
    assert_gone(pid).await;
}

#[tokio::test]
async fn dropping_an_active_caller_cleans_its_grandchild() {
    let scratch = Scratch::new();
    let command = scratch.command(&support::os::steps(), GRANDCHILD, None);
    let marker = scratch.workspace().join("grandchild");
    let descendant = support::os::MarkedChild::new(&marker);
    let (registered, mut child) = oneshot::channel();
    // The fixture, not the waiter being dropped, owns the supervisor.
    let cancellation = CancellationToken::new();
    let mut execution = runtime::start(command, cancellation.clone(), |child| async move {
        registered.send(child).unwrap();
        Ok(())
    });
    let mut early = None;
    let checked = std::panic::AssertUnwindSafe(async {
        let (child, pid) = {
            let waiter = std::panic::AssertUnwindSafe(execution.wait()).catch_unwind();
            tokio::pin!(waiter);
            tokio::select! {
                biased;
                outcome = &mut waiter => {
                    early = Some(outcome);
                    return;
                }
                started = async {
                    let child = (&mut child).await.unwrap();
                    wait_for(|| descendant.pid().is_some()).await;
                    (child, descendant.pid().expect("reported grandchild"))
                } => started,
            }
            // Dropping this pending wait is the action under test.
        };
        assert_gone(child.pid.get()).await;
        assert_gone(pid).await;
    })
    .catch_unwind()
    .await;
    if let Some(outcome) = early {
        let outcome = outcome.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        panic!("execution completed before its caller was dropped: {outcome:?}");
    }
    if checked.is_err() {
        cancellation.cancel();
    }
    // Join the supervisor before fixture teardown, even when an observation failed.
    let outcome = execution.wait().await;
    checked.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    assert!(
        matches!(
            outcome,
            Outcome::OperationalError(Error::Process(process::Error::Cancelled))
        ),
        "{outcome:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn deadline_is_not_reset_after_registration() {
    let scratch = Scratch::new();
    let command = scratch.command(
        &support::os::steps(),
        &["touch", "started", "wait", "release"],
        Some(1000),
    );
    let (registered, child) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let cancellation = CancellationToken::new();
    let work = runtime::execute(command, cancellation.clone(), |child| async move {
        registered.send(child).unwrap();
        held.await.unwrap();
        Ok(())
    });
    support::os::scoped(cancellation, work, async |running| {
        let child = child.await.unwrap();
        // Consume most of the one deadline while user code is still behind registration.
        tokio::time::advance(Duration::from_millis(600)).await;
        release.send(()).unwrap();
        while !scratch.workspace().join("started").exists() {
            assert!(
                !running.is_finished(),
                "registration failed before execution"
            );
            tokio::task::yield_now().await;
        }
        // Only 400 ms remains. A reset at registration would leave this process running.
        tokio::time::advance(Duration::from_millis(401)).await;
        // Let the fixture exit even if this process cannot interrupt it cooperatively.
        // If the deadline was reset, it exits normally while virtual time is still 1001 ms;
        // otherwise the expired deadline wins before the exit and cleanup can finish.
        std::fs::write(scratch.workspace().join("release"), "").unwrap();
        let failure_deadline = std::time::Instant::now() + support::os::patience(TEST_TIMEOUT);
        while !running.is_finished() {
            assert!(
                std::time::Instant::now() < failure_deadline,
                "execution reset the registration deadline"
            );
            tokio::task::yield_now().await;
        }
        let outcome = running.await.unwrap();
        assert!(
            matches!(
                outcome,
                Outcome::OperationalError(Error::Process(process::Error::Timeout))
            ),
            "{outcome:?}"
        );
        assert_gone(child.pid.get()).await;
    })
    .await;
}

async fn assert_gone(pid: u32) {
    assert!(pid > 0, "must have observed a real process");
    wait_for(|| support::os::gone(pid)).await;
}

/// A wall-clock deadline: under a paused clock, tokio's own timer would skip ahead whenever
/// the test idles and expire before a busy machine reaps a real process.
async fn wait_for(condition: impl Fn() -> bool) {
    let failure_deadline = std::time::Instant::now() + support::os::patience(TEST_TIMEOUT);
    while !condition() {
        assert!(
            std::time::Instant::now() < failure_deadline,
            "process did not reach the expected state"
        );
        tokio::task::yield_now().await;
        std::thread::sleep(Duration::from_millis(10));
    }
}
