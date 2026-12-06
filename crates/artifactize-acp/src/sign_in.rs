//! Each built-in agent's own CLI sign-in: its status, signing in and signing out, through the
//! CLI's own commands, its ACP mode, or, for a CLI that signs in only in its own terminal, the
//! ACP probe. A URL the CLI prints and a single pasted code are relayed to it; its credentials
//! never pass through artifactize.

use artifactize_foundation::platform::text::{ProgramLineError, ProgramLines};
use artifactize_provider::agents::SignIn;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::oneshot,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use crate::{
    AgentId, Inventory, Problem,
    catalog::{
        AgentAvailability, AgentSpec, PROBE_TIMEOUT, Preset, bump_auth_generation, catalog_version,
        invalidate_probe_cache, logout_spec, preset_by_id, probe_spec, resolve_spec,
    },
    launcher::{Arguments, resolve_program},
    platform, process,
};

mod update;
pub use update::update;

/// A person may need to confirm the account in a browser before pasting the code.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Enough room for an authorization URL or a full callback URL, not unbounded output.
const LOGIN_LINE_BYTES: usize = 8192;
/// What a CLI's status or sign-out says is shown at most this long.
const SHOWN_OUTPUT_BYTES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Missing,
    TooOld { error: String },
    SignedOut,
    SignedIn { account: Option<String> },
    Quota { error: String },
    RateLimited { error: String },
    Failed { error: String },
}

/// An agent CLI's sign-in as the CLI reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub required_version: Option<semver::Version>,
    pub state: State,
}

impl Status {
    fn of(state: State) -> Self {
        Self {
            path: None,
            version: None,
            required_version: None,
            state,
        }
    }
}

fn preset(agent: &AgentId) -> Result<&'static Preset, String> {
    preset_by_id(agent.as_str()).ok_or_else(|| format!("{agent} is not a built-in agent."))
}

/// Where the agent's CLI is and its version, or the status that says it cannot run. A CLI
/// that resolves inside `repo` is refused like any launch there (ACP-PRESET-OUTSIDE).
async fn cli(
    preset: &Preset,
    repo: Option<&Path>,
    inventory: &Inventory,
) -> Result<(PathBuf, Option<String>), Box<Status>> {
    let spec = AgentSpec::of_cli(preset);
    let environment = spec.managed_env(inventory);
    let directory =
        crate::workspace::isolated_probe("artifactize-acp-version-", repo).map_err(|error| {
            Box::new(Status::of(State::Failed {
                error: format!("Cannot create a directory to check {}: {error}.", spec.name),
            }))
        })?;
    let Ok(path) = resolve_program(&spec.program, directory.path(), &environment) else {
        return Err(Box::new(Status::of(State::Missing)));
    };
    let version = read_version(
        &spec,
        directory.path(),
        repo,
        inventory,
        CancellationToken::new(),
    )
    .await;
    if let Some(minimum) = &preset.minimum_version {
        let detected = version.as_ref().map(|version| {
            version.as_deref().and_then(|found| {
                semver::Version::parse(found)
                    .ok()
                    .map(|parsed| (found, parsed))
            })
        });
        let state = match detected {
            Ok(Some((_, parsed))) if parsed >= *minimum => None,
            Ok(Some((found, _))) => Some(State::TooOld {
                error: format!(
                    "{} {found} is too old; update `{}` to {minimum} or newer.",
                    spec.name, spec.program
                ),
            }),
            Ok(None) => Some(State::Failed {
                error: format!(
                    "Cannot read the {} CLI version; it needs {minimum} or newer.",
                    spec.name
                ),
            }),
            Err(error) => Some(State::Failed {
                error: inventory
                    .stream_with(spec.known_secrets())
                    .redact_all(&format!(
                        "Cannot read the {} CLI version: {error}",
                        spec.name
                    )),
            }),
        };
        if let Some(state) = state {
            return Err(Box::new(Status {
                path: Some(path),
                version: version.ok().flatten(),
                required_version: Some(minimum.clone()),
                state,
            }));
        }
    }
    Ok((path, version.ok().flatten()))
}

async fn read_version(
    spec: &AgentSpec,
    directory: &Path,
    repo: Option<&Path>,
    inventory: &Inventory,
    cancel: CancellationToken,
) -> std::io::Result<Option<String>> {
    let output = process::run_isolated(
        spec,
        Arguments::Version {
            launch: &spec.args,
            version: &spec.version_args,
        },
        directory,
        repo,
        &spec.managed_env(inventory),
        PROBE_TIMEOUT,
        cancel,
    )
    .await?;
    if !output.status.success() {
        return Ok(None);
    }
    let text = inventory.scrub(&platform::output_text(&output.stdout));
    Ok(catalog_version(&spec.id, &text))
}

/// The agent's sign-in as its CLI reports it, read in an empty private directory without
/// signing in or sending a prompt.
pub async fn status(
    agent: &AgentId,
    acp: &crate::State,
    repo: Option<&std::path::Path>,
    inventory: &Inventory,
) -> Status {
    let Ok(preset) = preset(agent) else {
        // A Registry or custom agent is signed in when its Chat answers.
        return Status::of(probe_status(agent, acp, repo, inventory).await.state);
    };
    let SignIn::Commands { status, .. } = preset.agent().sign_in else {
        // The ACP probe already runs the version command before starting the agent.
        // Use its answer for both fields instead of launching the version CLI twice.
        let mut status = probe_status(agent, acp, repo, inventory).await;
        status.required_version = preset.minimum_version.clone();
        return status;
    };
    let (path, version) = match cli(preset, repo, inventory).await {
        Ok(found) => found,
        Err(status) => return *status,
    };
    Status {
        path: Some(path),
        version,
        required_version: preset.minimum_version.clone(),
        state: command_status(preset, status, repo, inventory).await,
    }
}

/// Run the CLI's own status command; its exit and words say whether it is signed in.
pub(crate) async fn command_status(
    preset: &Preset,
    args: &[&str],
    repo: Option<&std::path::Path>,
    inventory: &Inventory,
) -> State {
    let spec = AgentSpec::of_cli(preset);
    let redactor = inventory.stream_with(spec.known_secrets());
    let output = match run_cli(&spec, args, repo).await {
        Ok(output) => output,
        Err(error) => return State::Failed { error },
    };
    let text = redactor.redact_all(&platform::output_text(&output.stdout));
    signed_in(output.status.success(), &text)
}

/// Read a status command's answer: Claude Code's JSON names `loggedIn`; other CLIs exit with
/// success when signed in and say when they are not.
fn signed_in(success: bool, text: &str) -> State {
    let json = text.find('{').and_then(|start| {
        serde_json::Deserializer::from_str(&text[start..])
            .into_iter::<serde_json::Value>()
            .next()?
            .ok()
    });
    if let Some(logged_in) = json
        .as_ref()
        .and_then(|value| value.get("loggedIn"))
        .and_then(serde_json::Value::as_bool)
    {
        if !logged_in {
            return State::SignedOut;
        }
        let account = json
            .as_ref()
            .and_then(|value| value.get("email"))
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned);
        return State::SignedIn { account };
    }
    let lower = text.to_ascii_lowercase();
    let negated = [
        "not logged in",
        "not signed in",
        "logged out",
        "no credentials",
        "not authenticated",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase));
    if !success || negated {
        return State::SignedOut;
    }
    let account = text
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>' | ',' | '"'))
        .find(|word| {
            let mut parts = word.split('@');
            matches!((parts.next(), parts.next(), parts.next()), (Some(user), Some(host), None) if !user.is_empty() && host.contains('.'))
        })
        .map(|word| word.trim_end_matches('.').to_owned());
    State::SignedIn { account }
}

/// A CLI that signs in through ACP or its own terminal is signed in when its Chat answers.
async fn probe_status(
    agent: &AgentId,
    acp: &crate::State,
    repo: Option<&std::path::Path>,
    inventory: &Inventory,
) -> Status {
    let spec = match resolve_spec(agent, acp, repo) {
        Ok(spec) => spec,
        Err(error) => return Status::of(State::Failed { error }),
    };
    status_of_probe(&spec.name, probe_spec(&spec, repo, true, inventory).await)
}

fn status_of_probe(name: &str, result: AgentAvailability) -> Status {
    let (path, version, state) = match result {
        AgentAvailability::Ready {
            executable,
            version,
            ..
        } => (Some(executable), version, State::SignedIn { account: None }),
        AgentAvailability::NotSetUp {
            executable,
            version,
            ..
        } => (executable, version, State::SignedOut),
        AgentAvailability::Missing { .. } => (None, None, State::Missing),
        AgentAvailability::TooOld {
            executable,
            version,
            reason,
            ..
        } => (
            Some(executable),
            Some(version),
            State::TooOld { error: reason },
        ),
        AgentAvailability::Failed {
            executable,
            version,
            error,
        } => {
            let state = match Problem::classify_text(name, "", &error) {
                Some(Problem::Quota { .. }) => State::Quota { error },
                Some(Problem::RateLimit { .. }) => State::RateLimited { error },
                Some(Problem::SignedOut { .. }) => State::SignedOut,
                _ => State::Failed { error },
            };
            (executable, version, state)
        }
    };
    Status {
        path,
        version,
        required_version: None,
        state,
    }
}

/// Run the CLI's own command in an empty private directory; with `repo`, a CLI resolved
/// inside it is refused.
async fn run_cli(
    spec: &AgentSpec,
    args: &[&str],
    repo: Option<&std::path::Path>,
) -> Result<process::Output, String> {
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let directory = crate::workspace::isolated_probe("artifactize-acp-sign-in-", repo)
        .map_err(|error| format!("Cannot create a directory to run {}: {error}.", spec.name))?;
    process::run_isolated(
        spec,
        Arguments::Launch(&args),
        directory.path(),
        repo,
        &spec.build_env(true),
        PROBE_TIMEOUT,
        CancellationToken::new(),
    )
    .await
    .map_err(|error| format!("Cannot run {}: {error}.", spec.program))
}

/// Sign the agent's CLI out with its own command or ACP.
pub async fn logout(
    agent: &AgentId,
    acp: &crate::State,
    repo: Option<&std::path::Path>,
    inventory: &Inventory,
) -> Result<(), String> {
    let preset = preset(agent)?;
    let name = preset.agent().name;
    let result = match preset.agent().sign_in {
        SignIn::Commands { logout, .. } => {
            let spec = AgentSpec::of_cli(preset);
            let redactor = inventory.stream_with(spec.known_secrets());
            let output = run_cli(&spec, logout, repo).await?;
            if output.status.success() {
                Ok(())
            } else {
                let said = redactor.redact_all(platform::output_text(&output.stdout).trim());
                let said = crate::wire::bound_text(&said, SHOWN_OUTPUT_BYTES).0;
                Err(if said.is_empty() {
                    format!("{name} could not sign out.")
                } else {
                    format!("{name} could not sign out: {said}")
                })
            }
        }
        SignIn::Acp { .. } => logout_spec(&resolve_spec(agent, acp, repo)?, repo, inventory).await,
        SignIn::Terminal { .. } => Err(format!(
            "{name} signs out only in its own terminal; sign out there, then check again."
        )),
    };
    bump_auth_generation();
    invalidate_probe_cache(&preset.id.parse().expect("built-in preset id is valid"));
    result
}

/// Sign a Registry or custom agent in with one of the ACP methods it advertised. The agent signs
/// itself in, opening the browser when it needs to, and keeps its own login. A built-in agent
/// signs in only with its own CLI (`login_with`).
pub async fn authenticate(
    agent: &AgentId,
    method: &str,
    acp: &crate::State,
    repo: Option<&std::path::Path>,
    inventory: &Inventory,
    cancel: CancellationToken,
) -> Result<(), String> {
    if let Ok(preset) = preset(agent) {
        return Err(format!(
            "{} signs in with its own CLI, not through ACP.",
            preset.agent().name
        ));
    }
    let spec = resolve_spec(agent, acp, repo)?;
    crate::catalog::authenticate_spec(&spec, method, repo, inventory, cancel).await
}

/// The URL the CLI printed, and whether the code its page gives finishes the sign-in by hand.
#[derive(Debug, Clone)]
pub struct Prompt {
    pub url: url::Url,
    pub by_hand: bool,
}

/// Run the CLI's own sign-in with a URL relay and a one-time paste into its input. Dropping the
/// future stops the CLI; finishing successfully leaves its own login in place.
pub async fn login_with(
    agent: &AgentId,
    repo: Option<&std::path::Path>,
    pasted: oneshot::Receiver<String>,
    inventory: &Inventory,
    show: impl FnOnce(&Prompt),
) -> Result<(), String> {
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    let preset = preset(agent)?;
    let name = preset.agent().name;
    let login: Vec<String> = match preset.agent().sign_in {
        SignIn::Commands { login, .. } | SignIn::Acp { login } => {
            login.iter().map(|arg| (*arg).to_owned()).collect()
        }
        SignIn::Terminal { command } => {
            return Err(format!(
                "{name} signs in only in its own terminal: run {command} there, then check again."
            ));
        }
    };
    cli(preset, repo, inventory)
        .await
        .map_err(|status| match status.state {
            State::Missing => format!("{name} (`{}`) is not on the PATH.", preset.agent().program),
            State::TooOld { error } | State::Failed { error } => error,
            _ => format!("{name} cannot sign in."),
        })?;
    let spec = AgentSpec::of_cli(preset);
    let redactor = inventory.stream_with(spec.known_secrets());
    let login_dir = crate::workspace::isolated_probe("artifactize-acp-login-", repo)
        .map_err(|error| format!("Cannot create a {name} sign-in directory: {error}."))?;
    let mut cli = process::spawn_isolated(
        &spec,
        Arguments::Launch(&login),
        login_dir.path(),
        repo,
        &spec.build_env(true),
        process::Invocation::SignIn,
    )
    .await
    .map_err(|error| redactor.redact_all(&format!("Cannot start {name}: {error}.")))?;
    let input = cli.stdin().take().expect("sign-in stdin is piped");
    let mut output = ProgramLines::new(
        BufReader::new(cli.stdout().take().expect("sign-in stdout is piped")),
        LOGIN_LINE_BYTES,
    );
    let mut errors = ProgramLines::new(
        BufReader::new(cli.stderr().take().expect("sign-in stderr is piped")),
        LOGIN_LINE_BYTES,
    );
    let mut read_output = true;
    let mut read_errors = true;
    let sign_in = async {
        let url = loop {
            let line = tokio::select! {
                result = output.next_line(), if read_output => {
                    let line = result.map_err(|error| prompt_read_error(name, error))?;
                    read_output = line.is_some();
                    line.as_deref().and_then(sign_in_url)
                }
                result = errors.next_line(), if read_errors => {
                    let line = result.map_err(|error| prompt_read_error(name, error))?;
                    read_errors = line.is_some();
                    line.as_deref().and_then(sign_in_url)
                }
                else => break None,
            };
            if line.is_some() {
                break line;
            }
        };
        if let Some(url) = url {
            if redactor.redact_all(url.as_str()) != url.as_str()
                || url
                    .query_pairs()
                    .any(|(_, value)| redactor.redact_all(&value) != value)
            {
                return Err(format!(
                    "{name} sent a sign-in URL containing managed credentials."
                ));
            }
            show(&Prompt {
                url,
                by_hand: preset.finish_by_hand,
            });
            let paste = async {
                let pasted = pasted
                    .await
                    .map_err(|_| format!("{name} sign-in was cancelled."))?;
                let code = pasted.trim();
                if code.is_empty()
                    || code.len() > LOGIN_LINE_BYTES
                    || code.chars().any(char::is_control)
                {
                    return Err(format!("Paste the {name} sign-in code on one line."));
                }
                // The code, then the end of the CLI's input: a CLI that reads until its input
                // ends finishes as one that reads one line does.
                let mut input = input;
                let _ = input.write_all(format!("{code}\n").as_bytes()).await;
                drop(input);
                std::future::pending::<Result<(), String>>().await
            };
            let exited = finish_login(
                name,
                &mut cli,
                output.into_inner(),
                errors.into_inner(),
                &redactor,
            );
            tokio::select! {
                result = exited => result,
                result = paste => result,
            }
        } else {
            finish_login(
                name,
                &mut cli,
                output.into_inner(),
                errors.into_inner(),
                &redactor,
            )
            .await
        }
    };
    let result = tokio::time::timeout_at(deadline, sign_in)
        .await
        .map_err(|_| format!("{name} sign-in timed out. Start sign-in again."))?;
    bump_auth_generation();
    invalidate_probe_cache(&preset.id.parse().expect("built-in preset id is valid"));
    result?;
    cli.release()
        .map_err(|_| format!("Cannot release the finished {name} sign-in."))?;
    Ok(())
}

/// Wait for the sign-in to end; a failed one says what the CLI wrote to its error output,
/// bounded and without managed credentials.
async fn finish_login(
    name: &str,
    cli: &mut platform::Child,
    mut output: impl AsyncRead + Unpin,
    mut errors: impl AsyncRead + Unpin,
    redactor: &crate::redactor::StreamRedactor,
) -> Result<(), String> {
    let (mut discard_output, mut discard_errors) = (tokio::io::sink(), tokio::io::sink());
    let mut said = Vec::new();
    let read_errors = async {
        let _ = (&mut errors)
            .take(SHOWN_OUTPUT_BYTES as u64 * 4)
            .read_to_end(&mut said)
            .await;
        tokio::io::copy(&mut errors, &mut discard_errors).await
    };
    let (ended, _, _) = tokio::join!(
        cli.wait_leader(),
        tokio::io::copy(&mut output, &mut discard_output),
        read_errors
    );
    if ended.is_ok_and(|ended| ended.success()) {
        return Ok(());
    }
    let said = redactor.redact_all(platform::output_text(&said).trim());
    let said = crate::wire::bound_text(&said, SHOWN_OUTPUT_BYTES).0;
    Err(if said.is_empty() {
        format!("{name} could not sign in. Start again, or sign in directly in its CLI.")
    } else {
        format!("{name} could not sign in: {said}")
    })
}

fn prompt_read_error(name: &str, error: ProgramLineError) -> String {
    match error {
        ProgramLineError::Read(_) => format!("Cannot read the {name} sign-in prompt."),
        ProgramLineError::TooLong => format!("{name} wrote an oversized sign-in prompt."),
    }
}

/// The first web address on a line the CLI printed: HTTPS, with no user name or password.
fn sign_in_url(text: &str) -> Option<url::Url> {
    text.split_whitespace()
        .filter_map(|word| {
            url::Url::parse(word.trim_matches(|c| matches!(c, '<' | '>' | '(' | ')' | '"' | '\'')))
                .ok()
        })
        .find(|url| {
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        })
}

#[cfg(test)]
mod tests;
