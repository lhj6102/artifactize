//! Daemon responsiveness regression, with this executable also standing in for Git and an ACP agent.
use artifactize_acp::platform::environment;
use artifactize_chat_client::{Client, Reply, Request, Target, platform};
use artifactize_foundation::platform::process;
use artifactize_provider::{auth::providers::key_variable, names::HttpProvider};
use serde_json::{Value, json};
use std::{
    error::Error,
    ffi::OsStr,
    io::{self, BufRead, Write},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::ChildStderr,
    time::timeout,
};

mod support;

/// Watchdog for a broken fixture or daemon, not a response-time threshold.
const WATCHDOG: Duration = Duration::from_secs(25);
const GIT_GATE: &str = "CHAT_TEST_GIT_GATE";
const PROBE_GATE: &str = "CHAT_TEST_PROBE_GATE";

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = platform::arguments();
    let arg = args.next();
    match arg.as_deref().and_then(platform::os_unicode) {
        Some("--version") => {
            println!("agy 1.5.1");
            Ok(())
        }
        Some("acp") => agent().await,
        Some(operation @ ("-C" | "--git-dir")) => {
            // Checkout identity and the catalogue's worktree listing are separate Git reads.
            let path = PathBuf::from(args.next().ok_or("missing Git path")?);
            let mut gate =
                TcpStream::connect(environment::var_text(GIT_GATE).ok_or("missing Git gate")?)
                    .await?;
            let listing = operation == "--git-dir";
            gate.write_u8(u8::from(listing)).await?;
            gate.read_u8().await?;
            if listing {
                print!(
                    "worktree {}\0\0",
                    platform::path_text(path.parent().ok_or("missing checkout")?)
                );
            } else {
                let query = args.last().ok_or("missing Git query")?;
                match platform::os_unicode(&query) {
                    Some("--git-common-dir") => {
                        println!("{}", platform::path_text(&path.join(".git")))
                    }
                    Some("--show-toplevel") => println!("{}", platform::path_text(&path)),
                    Some("HEAD") => println!("master"),
                    _ => return Err("unexpected Git query".into()),
                }
            }
            Ok(())
        }
        _ => default_target_does_not_hold_up_another_client_while_a_probe_waits().await,
    }
}

async fn default_target_does_not_hold_up_another_client_while_a_probe_waits() -> Result<()> {
    let root = tempfile::tempdir()?;
    let workspace = root.path().join("workspace");
    let programs = root.path().join("programs");
    std::fs::create_dir_all(workspace.join(".git"))?;
    std::fs::create_dir(&programs)?;
    // Only the native stand-ins are on the daemon's PATH, outside the workspace.
    support::install_self(&programs, "agy")?;
    support::install_self(&programs, "git")?;
    let git = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let gate = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let state = root.path().join("verify.chat");
    let mut command = process::resolved_command(
        Path::new(env!("CARGO_BIN_EXE_artifactize-chat-daemon")),
        [OsStr::new("__serve"), state.as_os_str()],
    )?;
    let mut env = environment::for_command();
    for key in HttpProvider::ALL.into_iter().filter_map(key_variable) {
        environment::remove(&mut env, key);
    }
    command.env_clear();
    command.envs(env);
    command.env("ARTIFACTIZE_STATE_HOME", root.path().join("verify"));
    command.env("PATH", programs);
    command.env(GIT_GATE, git.local_addr()?.to_string());
    command.env(PROBE_GATE, gate.local_addr()?.to_string());
    command.stdin(Stdio::null());
    command.stdout(Stdio::null());
    command.stderr(Stdio::piped());
    let mut daemon = process::spawn_now(command).await?;
    let mut stderr = BufReader::new(daemon.stderr().take().expect("piped daemon stderr"));
    let outcome = timeout(WATCHDOG, async {
        ready(&mut stderr).await?;
        // Discovery can ask Git more than once. No such read may keep the daemon
        // from serving a different client, including before the ACP probe starts.
        let other = Client::local(state.clone());
        let probe = sessions_while_probe_waits(state, workspace.clone(), gate);
        tokio::pin!(probe);
        let mut held_catalogue = false;
        loop {
            tokio::select! {
                result = &mut probe => {
                    result?;
                    if !held_catalogue { return Err("discovery never listed Git worktrees".into()); }
                    return Ok(());
                }
                accepted = git.accept() => {
                    let (mut held, _) = accepted?;
                    let sessions = other.call_if_running(Request::Sessions { worktree: None, query: None, with_archived: false }).await?;
                    if !matches!(sessions, Some(Reply::Sessions(sessions)) if sessions.is_empty()) {
                        return Err("expected the empty session list while Git was held".into());
                    }
                    if held.read_u8().await? != 0 && !held_catalogue {
                        create_while_catalogue_waits(&other, &workspace, &git).await?;
                        held_catalogue = true;
                    }
                    held.write_u8(0).await?;
                }
            }
        }
    })
    .await;
    process::terminate(&mut daemon).await?;
    outcome?
}

/// The dialog can still be looking for a target when Create is pressed. Answer checkout
/// identity reads normally, but keep the worktree listing for agent discovery unavailable.
async fn create_while_catalogue_waits(
    client: &Client,
    workspace: &Path,
    git: &TcpListener,
) -> Result<()> {
    let create = client.call_if_running(Request::CreateDefault {
        workspace: workspace.to_owned(),
        branch: None,
    });
    tokio::pin!(create);
    let created = loop {
        tokio::select! {
            result = &mut create => break result?,
            accepted = git.accept() => {
                let (mut held, _) = accepted?;
                if held.read_u8().await? != 0 {
                    return Err("Create waited for agent discovery with no cached agent".into());
                }
                held.write_u8(0).await?;
            }
        }
    };
    let Some(Reply::Session(session)) = created else {
        return Err("expected a new session while discovery was held".into());
    };
    if session.target.is_some() || session.label.branch != "master" {
        return Err("expected the selected branch with no target".into());
    }
    if !matches!(
        client
            .call_if_running(Request::Remove { id: session.id })
            .await?,
        Some(Reply::Flag(true))
    ) {
        return Err("could not remove the new session".into());
    }
    Ok(())
}

async fn ready(stderr: &mut BufReader<ChildStderr>) -> Result<()> {
    let mut line = String::new();
    while stderr.read_line(&mut line).await? != 0 {
        if line.starts_with("Chat listening on ") {
            return Ok(());
        }
        eprint!("{line}");
        line.clear();
    }
    Err("fixture daemon exited before listening".into())
}

async fn sessions_while_probe_waits(
    state: PathBuf,
    workspace: PathBuf,
    listener: TcpListener,
) -> Result<()> {
    let client = Client::local(state.clone());
    let lookup = client.call_if_running(Request::DefaultTarget {
        workspace,
        branch: None,
    });
    tokio::pin!(lookup);
    let (mut gate, _) = tokio::select! {
        result = listener.accept() => result?,
        _ = &mut lookup => return Err("default target returned before the ACP probe began".into()),
    };

    let other = Client::local(state);
    let sessions = tokio::select! {
        biased;
        _ = &mut lookup => return Err("default target returned while the ACP probe was held".into()),
        _ = gate.read_u8() => return Err("the ACP probe left the gate without being released".into()),
        result = other.call_if_running(Request::Sessions { worktree: None, query: None, with_archived: false }) => result?,
    };
    if !matches!(sessions, Some(Reply::Sessions(sessions)) if sessions.is_empty()) {
        return Err("expected the other client to receive the empty session list".into());
    }
    // A byte releases the fixture. Closing the stream alone abandons the probe on failure.
    gate.write_u8(0).await?;
    if !matches!(
        lookup.await?,
        Some(Reply::DefaultTarget(Some(Target::Acp { .. })))
    ) {
        return Err("expected an ACP default target after releasing the probe".into());
    }
    Ok(())
}

async fn agent() -> Result<()> {
    let mut output = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let request: Value = serde_json::from_str(&line?)?;
        let result = match request["method"].as_str() {
            Some("initialize") => {
                let mut gate = TcpStream::connect(
                    environment::var_text(PROBE_GATE).ok_or("missing probe gate")?,
                )
                .await?;
                gate.read_u8().await?;
                json!({"protocolVersion": 1})
            }
            Some("session/new") => json!({"sessionId": "probe"}),
            _ => return Err("unexpected ACP probe request".into()),
        };
        writeln!(
            output,
            "{}",
            json!({"jsonrpc": "2.0", "id": request["id"], "result": result})
        )?;
        output.flush()?;
    }
    Ok(())
}
