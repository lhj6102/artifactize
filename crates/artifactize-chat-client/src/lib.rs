//! The Chat API used by terminal and desktop clients. Each connection is authenticated by the
//! local OS or by SSH's remote OS account; there is no Chat account or network listener.
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Child;

mod model;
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
        executable: Option<PathBuf>,
    },
    Remote(Host),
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
}
impl Channel {
    fn new(stream: platform::Stream, child: Option<Child>) -> Self {
        Self {
            stream,
            _ssh: child,
        }
    }
}

/// Bound startup if the installed daemon cannot publish an endpoint.
const READY_LIMIT: Duration = Duration::from_secs(10);
/// Poll startup without repeatedly spawning the daemon while it initializes.
const READY_INTERVAL: Duration = Duration::from_millis(25);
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
                executable: None,
            },
        }
    }
    /// The application-provided executable, used by packaged desktop installs next to the app.
    pub fn local_with_daemon(state: PathBuf, executable: PathBuf) -> Self {
        Self {
            location: Location::Local {
                state,
                executable: Some(executable),
            },
        }
    }
    /// Start a missing local daemon from `executable`: an application that brings the daemon
    /// with it. A remote client is unchanged; its host starts its own daemon.
    pub fn with_daemon(mut self, executable: PathBuf) -> Self {
        if let Location::Local {
            executable: daemon, ..
        } = &mut self.location
        {
            *daemon = Some(executable);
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
        let mut channel = match &self.location {
            Location::Local { state, executable } if start => {
                Channel::new(connect_local(state, executable.as_deref()).await?, None)
            }
            Location::Local { state, .. } => {
                match platform::Endpoint::for_state(state)?.connect().await {
                    Ok(stream) => Channel::new(stream, None),
                    Err(error) if not_running(&error) => return Ok(None),
                    Err(error) => return Err(error.into()),
                }
            }
            Location::Remote(host) => platform::ssh(host).map_err(Error::Refused)?,
        };
        let exchange = async {
            wire::write(
                &mut channel.stream,
                &wire::Hello {
                    minimum: wire::REVISION,
                    maximum: wire::REVISION,
                },
            )
            .await?;
            wire::read::<wire::Welcome>(&mut channel.stream).await
        };
        let welcome = tokio::time::timeout(HANDSHAKE_LIMIT, exchange)
            .await
            .map_err(|_| {
                Error::Refused("The Chat daemon did not answer its protocol handshake.".into())
            })??;
        match welcome.revision {
            Some(wire::REVISION) => Ok(Some(channel)),
            None if welcome.maximum < wire::REVISION => Err(Error::Version(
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

#[doc(hidden)]
pub async fn connect_local(
    state: &Path,
    executable: Option<&Path>,
) -> Result<platform::Stream, Error> {
    connect_or_start(state, || {
        let discovered;
        let executable = if let Some(executable) = executable {
            executable
        } else {
            discovered = platform::daemon_executable().map_err(Error::Refused)?;
            &discovered
        };
        platform::launch_daemon(executable, state)?;
        Ok(())
    })
    .await
}

/// Used by the fixed SSH command, never by a caller-selected local profile.
#[doc(hidden)]
pub async fn connect_account() -> Result<platform::Stream, Error> {
    let profile = platform::account_profile().map_err(Error::Refused)?;
    let state = platform::state_beside(&profile).map_err(Error::Refused)?;
    connect_or_start(&state, || {
        let executable = platform::installed_daemon().map_err(Error::Refused)?;
        platform::launch_account_daemon(&executable, &state, &profile)?;
        Ok(())
    })
    .await
}

async fn connect_or_start(
    state: &Path,
    start: impl FnOnce() -> Result<(), Error>,
) -> Result<platform::Stream, Error> {
    let endpoint = platform::Endpoint::for_state(state)?;
    let retryable =
        |error: &io::Error| not_running(error) || error.kind() == io::ErrorKind::WouldBlock;
    match endpoint.connect().await {
        Ok(stream) => return Ok(stream),
        Err(error) if retryable(&error) => {}
        Err(error) => return Err(error.into()),
    }
    start()?;
    tokio::time::timeout(READY_LIMIT, async {
        loop {
            match endpoint.connect().await {
                Ok(stream) => return Ok(stream),
                Err(error) if retryable(&error) => tokio::time::sleep(READY_INTERVAL).await,
                Err(error) => return Err(Error::Io(error)),
            }
        }
    })
    .await
    .map_err(|_| {
        Error::Refused(format!(
            "Chat daemon could not open the owner-only endpoint for {}.",
            platform::path_text(state)
        ))
    })?
}

/// No daemon listens on the endpoint (yet).
fn not_running(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}
