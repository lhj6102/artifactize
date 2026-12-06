//! The Chat API used by terminal and desktop clients. Each connection is authenticated by the
//! local OS or by SSH's remote OS account; there is no Chat account or network listener.
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    process::Child,
    task::JoinHandle,
    time::{self, Instant},
};

pub mod mcp;
mod model;
#[cfg(test)]
mod tests;
pub use model::*;
#[doc(hidden)]
pub mod platform;
pub mod settings;
#[doc(hidden)]
pub mod wire;
pub use wire::{Reply, Request};

#[derive(Clone)]
pub struct Client {
    location: Location,
}
#[derive(Clone)]
enum Location {
    Local {
        state: PathBuf,
        daemon: Option<Daemon>,
    },
    Remote(Host),
}

type Environment = BTreeMap<OsString, OsString>;

#[derive(Clone)]
struct Daemon {
    executable: PathBuf,
    environment: Option<Arc<Environment>>,
}

/// An OpenSSH login destination; the SSH client's usual configuration and authentication apply.
#[derive(Clone)]
pub struct Host {
    destination: String,
    port: Option<u16>,
}
impl std::str::FromStr for Host {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bad = || "Expected ssh://[user@]host[:port].".to_owned();
        let url = url::Url::parse(text).map_err(|_| bad())?;
        if url.scheme() != "ssh"
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || !matches!(url.path(), "" | "/")
        {
            return Err(bad());
        }
        let host = url.host_str().ok_or_else(bad)?;
        let user = url.username();
        if host.is_empty()
            || host.starts_with('-')
            || !host.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'.' | b'-' | b'_' | b'[' | b']' | b':')
            })
            || user.starts_with('-')
            || !user
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        {
            return Err(bad());
        }
        let destination = if user.is_empty() {
            host.to_owned()
        } else {
            format!("{user}@{host}")
        };
        Ok(Self {
            destination,
            port: url.port(),
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Refused(String),
    #[error("Chat connection: {0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Version(&'static str),
    #[error("Chat returned the wrong type of reply.")]
    Protocol,
}

struct Channel {
    stream: platform::Stream,
    _ssh: Option<Child>,
    /// The protocol revision both sides agreed on.
    revision: u16,
}
impl Channel {
    fn new(stream: platform::Stream, child: Option<Child>) -> Self {
        Self {
            stream,
            _ssh: child,
            revision: wire::REVISION,
        }
    }
}

/// Bound startup if the installed daemon cannot publish an endpoint.
const READY_LIMIT: Duration = Duration::from_secs(10);
/// Check for a newly published endpoint without delaying the first request.
const READY_INTERVAL: Duration = Duration::from_millis(25);
/// A failed launch may have raced lease release; rate-limit new attempts while waiting.
const RELAUNCH_INTERVAL: Duration = Duration::from_millis(250);
/// Enough time for OpenSSH handshake and interactive authentication without hanging forever.
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(120);

impl Client {
    pub fn local_default() -> Result<Self, Error> {
        Ok(Self::local(
            platform::default_state().map_err(Error::Refused)?,
        ))
    }
    pub fn local(state: PathBuf) -> Self {
        Self {
            location: Location::Local {
                state,
                daemon: None,
            },
        }
    }
    /// Use the named local daemon executable with the client's ordinary environment.
    pub fn local_with_daemon(state: PathBuf, executable: PathBuf) -> Self {
        Self {
            location: Location::Local {
                state,
                daemon: Some(Daemon {
                    executable,
                    environment: None,
                }),
            },
        }
    }
    /// Start a missing local daemon from `executable` with the caller-provided environment.
    /// A remote client is unchanged; its host starts its own daemon.
    pub fn with_daemon(mut self, executable: PathBuf, environment: Environment) -> Self {
        if let Location::Local { daemon, .. } = &mut self.location {
            *daemon = Some(Daemon {
                executable,
                environment: Some(Arc::new(environment)),
            });
        }
        self
    }
    pub fn for_profile(profile: &Path) -> Result<Self, Error> {
        Ok(Self::local(
            platform::state_beside(profile).map_err(Error::Refused)?,
        ))
    }
    pub fn remote(host: Host) -> Self {
        Self {
            location: Location::Remote(host),
        }
    }

    /// A channel to the daemon; with `start` false, `None` when no local daemon runs.
    async fn connect(&self, start: bool) -> Result<Option<Channel>, Error> {
        let hello = wire::Hello {
            minimum: wire::MINIMUM_REVISION,
            maximum: wire::REVISION,
        };
        let (mut channel, welcome) = match &self.location {
            Location::Local { state, daemon } => {
                let greeted = connect_or_start(state, hello, start, || {
                    let discovered;
                    let (executable, environment) = if let Some(daemon) = daemon {
                        (&daemon.executable, daemon.environment.as_deref())
                    } else {
                        discovered = platform::daemon_executable().map_err(Error::Refused)?;
                        (&discovered, None)
                    };
                    Ok(platform::launch_daemon(executable, state, environment)?)
                })
                .await?;
                let Some((stream, welcome)) = greeted else {
                    return Ok(None);
                };
                (Channel::new(stream, None), welcome)
            }
            Location::Remote(host) => {
                let mut channel = platform::ssh(host).map_err(Error::Refused)?;
                let welcome = time::timeout(HANDSHAKE_LIMIT, greet(&mut channel.stream, hello))
                    .await
                    .map_err(|_| {
                        Error::Refused(
                            "The Chat daemon did not answer its protocol handshake.".into(),
                        )
                    })??;
                (channel, welcome)
            }
        };
        match welcome.revision {
            Some(revision) if (wire::MINIMUM_REVISION..=wire::REVISION).contains(&revision) => {
                channel.revision = revision;
                Ok(Some(channel))
            }
            None if welcome.maximum < wire::MINIMUM_REVISION => Err(Error::Version(
                "Update the Chat daemon on the host: this client requires a newer protocol.",
            )),
            None if welcome.minimum > wire::REVISION => Err(Error::Version(
                "Update the Chat client: the host requires a newer protocol.",
            )),
            _ => Err(Error::Protocol),
        }
    }

    /// Send one typed request. Requests are not silently retried after writing them.
    pub async fn call(&self, request: Request) -> Result<Reply, Error> {
        self.exchange(request, true)
            .await?
            .ok_or_else(|| Error::Refused("The Chat daemon did not start.".into()))
    }

    /// Run the built-in agent's own updater when its Chat turns are idle. Returns the
    /// installed version read on the Chat host after the updater exits.
    pub async fn update_agent(
        &self,
        agent: AgentId,
        repo: Option<PathBuf>,
    ) -> Result<String, Error> {
        match self.call(Request::UpdateAgent { agent, repo }).await? {
            Reply::AgentVersion(version) => Ok(version),
            _ => Err(Error::Protocol),
        }
    }

    /// Send one typed request only to a daemon that already runs; `None` when none does. A
    /// client that only looks something up need not start Chat for it.
    pub async fn call_if_running(&self, request: Request) -> Result<Option<Reply>, Error> {
        self.exchange(request, false).await
    }

    async fn exchange(&self, mut request: Request, start: bool) -> Result<Option<Reply>, Error> {
        if let Location::Local { .. } = self.location
            && let Some(workspace) = request.workspace()
            && !platform::is_absolute(workspace)
        {
            *workspace = platform::absolute(workspace)?;
        }
        let Some(mut channel) = self.connect(start).await? else {
            return Ok(None);
        };
        if channel.revision < request.required_revision() {
            let reason = match request {
                // An older daemon would read the message and drop what was attached to it.
                Request::Send { .. } => {
                    "The Chat daemon running on the host is older than this client and cannot take images, files or links. Update or restart it, then send them again."
                }
                Request::Rename { .. } | Request::Shelve { .. } => {
                    "Update the Chat daemon on the host to rename, pin or archive chats."
                }
                Request::Usage | Request::SessionUsage { .. } => {
                    "Update the Chat daemon on the host to show what Chat cost."
                }
                request if request.required_revision() == wire::MCP_REVISION => {
                    "Update or restart the Chat daemon on the host to manage MCP servers."
                }
                Request::OpenProject { .. } => {
                    "Update or restart the Chat daemon on the host to open a folder as a project."
                }
                Request::CreateSide { .. } | Request::SideChats { .. } => {
                    "Update or restart the Chat daemon on the host to open a side chat."
                }
                _ => "Update the Chat daemon on the host to answer agent questions.",
            };
            return Err(Error::Version(reason));
        }
        wire::write(&mut channel.stream, &request).await?;
        let reply = read_reply(&mut channel).await?;
        if matches!(reply, Reply::ReplayStart { .. }) {
            let (view, _) = read_replay(&mut channel, reply).await?;
            return Ok(Some(Reply::View(Box::new(view))));
        }
        Ok(Some(reply))
    }

    pub async fn attach(&self, id: SessionId) -> Result<Attachment, Error> {
        let Some(mut channel) = self.connect(true).await? else {
            return Err(Error::Refused("The Chat daemon did not start.".into()));
        };
        wire::write(&mut channel.stream, &Request::Attach { id }).await?;
        Ok(Attachment { channel })
    }
}

pub struct Attachment {
    channel: Channel,
}
impl Attachment {
    /// Receive the full replay and then the next change in recorder order.
    pub async fn next(&mut self) -> Result<Follow, Error> {
        match read_reply(&mut self.channel).await? {
            Reply::Follow(follow) => Ok(*follow),
            reply @ Reply::ReplayStart { .. } => {
                let (view, cursor) = read_replay(&mut self.channel, reply).await?;
                Ok(Follow::Replay {
                    view: Box::new(view),
                    cursor,
                })
            }
            _ => Err(Error::Protocol),
        }
    }
}

async fn read_replay(channel: &mut Channel, reply: Reply) -> Result<(View, u64), Error> {
    let Reply::ReplayStart {
        session,
        live_config_options,
        agent,
        handoff_from,
        cursor,
    } = reply
    else {
        return Err(Error::Protocol);
    };
    let mut turns = Vec::new();
    loop {
        match read_reply(channel).await? {
            Reply::ReplayTurn(turn) => turns.push(*turn),
            Reply::ReplayEnd => break,
            _ => return Err(Error::Protocol),
        }
    }
    Ok((
        View {
            session: *session,
            turns,
            live_config_options,
            agent,
            handoff_from,
        },
        cursor,
    ))
}

async fn read_reply(channel: &mut Channel) -> Result<Reply, Error> {
    match wire::read(&mut channel.stream).await? {
        Reply::Failed(error) => Err(Error::Refused(error)),
        reply => Ok(reply),
    }
}

async fn greet(stream: &mut platform::Stream, hello: wire::Hello) -> io::Result<wire::Welcome> {
    wire::write(stream, &hello).await?;
    wire::read(stream).await
}

/// Used by the fixed SSH command, never by a caller-selected local profile.
#[doc(hidden)]
pub async fn connect_account(
    hello: wire::Hello,
) -> Result<(platform::Stream, wire::Welcome), Error> {
    let profile = platform::account_profile().map_err(Error::Refused)?;
    let state = platform::state_beside(&profile).map_err(Error::Refused)?;
    connect_or_start(&state, hello, true, || {
        let executable = platform::installed_daemon().map_err(Error::Refused)?;
        Ok(platform::launch_account_daemon(
            &executable,
            &state,
            &profile,
        )?)
    })
    .await?
    .ok_or_else(|| Error::Refused("The Chat daemon did not start.".into()))
}

async fn connect_or_start(
    state: &Path,
    hello: wire::Hello,
    start: bool,
    launch: impl Fn() -> Result<JoinHandle<()>, Error>,
) -> Result<Option<(platform::Stream, wire::Welcome)>, Error> {
    let endpoint = platform::Endpoint::for_state(state)?;
    let mut launched: Option<JoinHandle<()>> = None;
    let mut next_launch = Instant::now();
    time::timeout(READY_LIMIT, async {
        loop {
            let greeted = async {
                let mut stream = endpoint.connect().await?;
                let welcome = greet(&mut stream, hello).await?;
                Ok::<_, io::Error>((stream, welcome))
            };
            match greeted.await {
                Ok(channel) => return Ok(Some(channel)),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) if platform::disconnected(&error) => {
                    if !start {
                        return Ok(None);
                    }
                    // The old daemon may close its listener before releasing the state lease.
                    // Retry a finished contender, never spawn alongside one still starting.
                    if launched.as_ref().is_none_or(JoinHandle::is_finished)
                        && Instant::now() >= next_launch
                    {
                        launched = Some(launch()?);
                        next_launch = Instant::now() + RELAUNCH_INTERVAL;
                    }
                }
                Err(error) => return Err(Error::Io(error)),
            }
            // Until Welcome, the server has seen only Hello. No request is ever retried.
            time::sleep(READY_INTERVAL).await;
        }
    })
    .await
    .map_err(|_| {
        Error::Refused(format!(
            "Chat daemon could not complete the handshake for {}.",
            platform::path_text(state)
        ))
    })?
}
