//! Bulk script execution in a short-lived process that does not hold the declaration graph.
//! Native supervision is the same as for local scripts. The private pipe binds the worker's
//! lifetime to one scan; it starts no evaluations and owns no persistent state.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    future::Future,
    path::PathBuf,
    pin::Pin,
    process::ExitCode,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use futures_util::{StreamExt, stream::FuturesUnordered};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;

use crate::{process, types::Fingerprint};

const ENTRY: &str = "__artifactize_fingerprint_worker";
/// Enough for the authored argv and native child environment, without an unbounded pipe frame.
const FRAME_BYTES: u64 = 4 * 1024 * 1024;
const CLOSED: &str = "The fingerprint worker disconnected.";
static ENABLED: AtomicBool = AtomicBool::new(false);

type Answer = Result<Fingerprint, String>;
type Job<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Serialize, Deserialize)]
struct Script {
    program: OsString,
    args: Vec<OsString>,
    cwd: PathBuf,
    env: Vec<(OsString, OsString)>,
    timeout: Duration,
    input: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
enum Message {
    Run { id: u64, script: Script },
    Cancel(u64),
}

#[derive(Serialize, Deserialize)]
struct Reply {
    id: u64,
    answer: Answer,
}

struct Submission {
    script: Script,
    token: CancellationToken,
    reply: oneshot::Sender<Answer>,
}

/// Called before initialization by executables that can host a fingerprint worker. Other
/// library clients use local execution; they are never started with an unknown argument.
#[doc(hidden)]
pub fn entry() -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == ENTRY) && args.next().is_none() {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| error.to_string())
            .and_then(|runtime| runtime.block_on(serve()));
        return Some(match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Fingerprint worker: {error}");
                ExitCode::FAILURE
            }
        });
    }
    ENABLED.store(true, Ordering::Release);
    None
}

pub(super) struct Worker {
    submit: mpsc::Sender<Submission>,
    finished: tokio::task::JoinHandle<Result<(), String>>,
    _stop: tokio_util::sync::DropGuard,
}

impl Worker {
    pub(super) async fn start(
        width: usize,
        cancellation: CancellationToken,
    ) -> Result<Option<Self>, String> {
        if !ENABLED.load(Ordering::Acquire) {
            return Ok(None);
        }
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
        let command = process::Command {
            program: exe.into_os_string(),
            args: vec![ENTRY.into()],
            cwd,
            env: crate::platform::environment::for_command(),
            timeout: crate::runtime::DEFAULT_TIMEOUT,
        };
        let child = process::spawn_owned(
            &command,
            true,
            cancellation.clone(),
            tokio::time::Instant::now() + command.timeout,
            None::<fn(process::ChildIdentity) -> std::future::Ready<std::io::Result<()>>>,
        )
        .await
        .map_err(|error| error.to_string())?;
        let (submit, jobs) = mpsc::channel(width);
        let cancellation = cancellation.child_token();
        Ok(Some(Self {
            submit,
            _stop: cancellation.clone().drop_guard(),
            finished: tokio::spawn(dispatch(child, jobs, cancellation)),
        }))
    }

    pub(super) async fn run(
        &self,
        command: process::Command,
        input: Vec<u8>,
        token: CancellationToken,
    ) -> Answer {
        let script = Script {
            program: command.program,
            args: command.args,
            cwd: command.cwd,
            env: command.env.into_iter().collect(),
            timeout: command.timeout,
            input,
        };
        let (reply, answer) = oneshot::channel();
        self.submit
            .send(Submission {
                script,
                token,
                reply,
            })
            .await
            .map_err(|_| CLOSED.to_owned())?;
        answer.await.map_err(|_| CLOSED.to_owned())?
    }

    pub(super) async fn close(self) -> Result<(), String> {
        drop(self.submit);
        crate::task::joined(self.finished.await).map_err(|error| error.to_string())?
    }
}

async fn dispatch(
    mut child: crate::platform::Child,
    mut jobs: mpsc::Receiver<Submission>,
    cancellation: CancellationToken,
) -> Result<(), String> {
    let mut input = child.stdin().take().expect("worker stdin is piped");
    let mut output = BufReader::new(child.stdout().take().expect("worker stdout is piped"));
    let mut errors = child.stderr().take().expect("worker stderr is piped");
    let drain =
        tokio::spawn(async move { tokio::io::copy(&mut errors, &mut tokio::io::sink()).await });
    // The worker can be writing a reply while reading its next command. Keep the pipe writer
    // independent of the reader so neither direction can starve the other. Only one message
    // and at most one cancellation are queued per in-flight slot.
    let (messages, mut wire) = mpsc::unbounded_channel();
    let (done, mut written) = oneshot::channel();
    let writer = tokio::spawn(async move {
        let result = async {
            while let Some(message) = wire.recv().await {
                write(&mut input, &message).await?;
            }
            Ok::<_, String>(())
        }
        .await;
        drop(input);
        let _ = done.send(result);
    });
    let result = async {
        let mut pending = BTreeMap::new();
        let mut cancels = FuturesUnordered::<Job<Option<u64>>>::new();
        let mut next = 0u64;
        let mut open = true;
        let mut frame = Frame::default();
        while open || !pending.is_empty() {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(process::Error::Cancelled.to_string()),
                result = &mut written => return result.unwrap_or_else(|_| Err(CLOSED.into())).and(Err(CLOSED.into())),
                reply = frame.read::<Reply>(&mut output), if !pending.is_empty() => {
                    let reply = reply?.ok_or(CLOSED)?;
                    let (send, received): (oneshot::Sender<Answer>, CancellationToken) = pending.remove(&reply.id).ok_or("Unexpected fingerprint reply.")?;
                    received.cancel();
                    let _ = send.send(reply.answer);
                }
                Some(Some(id)) = cancels.next(), if !cancels.is_empty() => {
                    messages.send(Message::Cancel(id)).map_err(|_| CLOSED.to_owned())?;
                }
                job = jobs.recv(), if open => match job {
                    None => open = false,
                    Some(job) if job.token.is_cancelled() => { let _ = job.reply.send(Err(process::Error::Cancelled.to_string())); }
                    Some(job) => {
                        let id = next;
                        next = next.checked_add(1).ok_or("Too many fingerprint scripts.")?;
                        let received = CancellationToken::new();
                        let settled = received.clone();
                        cancels.push(Box::pin(async move {
                            tokio::select! {
                                biased;
                                _ = settled.cancelled() => None,
                                _ = job.token.cancelled() => Some(id),
                            }
                        }));
                        pending.insert(id, (job.reply, received));
                        messages.send(Message::Run { id, script: job.script }).map_err(|_| CLOSED.to_owned())?;
                    }
                }
            }
        }
        Ok::<_, String>(())
    }.await;
    drop(messages);
    drop(output);
    if result.is_err() {
        writer.abort();
        let _ = child.kill();
    }
    let _ = writer.await;
    let status = child.wait().await.map_err(|error| error.to_string());
    let cleanup = child.cleanup().await.map_err(|error| error.to_string());
    drain.abort();
    result?;
    cleanup?;
    if status?.success() {
        Ok(())
    } else {
        Err(CLOSED.into())
    }
}

async fn serve() -> Result<(), String> {
    let mut input = BufReader::new(tokio::io::stdin());
    let mut output = tokio::io::stdout();
    let mut running = FuturesUnordered::<Job<Reply>>::new();
    let mut tokens = BTreeMap::new();
    let mut frame = Frame::default();
    let result = async {
        loop {
            tokio::select! {
                Some(reply) = running.next(), if !running.is_empty() => {
                    tokens.remove(&reply.id);
                    write(&mut output, &reply).await?;
                }
                message = frame.read::<Message>(&mut input) => match message? {
                    None => return Ok(()),
                    Some(Message::Cancel(id)) => {
                        if let Some(token) = tokens.get(&id) { CancellationToken::cancel(token); }
                    }
                    Some(Message::Run { id, script }) => {
                        let token = CancellationToken::new();
                        if tokens.insert(id, token.clone()).is_some() { return Err("Duplicate fingerprint job.".into()); }
                        running.push(Box::pin(async move {
                            let command = process::Command {
                                program: script.program, args: script.args, cwd: script.cwd,
                                env: script.env.into_iter().collect(), timeout: script.timeout,
                            };
                            let answer = super::acquire::run_fingerprint(command, script.input, token).await;
                            Reply { id, answer }
                        }));
                    }
                }
            }
        }
    }.await;
    for token in tokens.into_values() {
        token.cancel();
    }
    while running.next().await.is_some() {}
    result
}

#[derive(Default)]
struct Frame(Vec<u8>);

impl Frame {
    /// `read_until` retains any consumed bytes in this buffer when select cancels the read.
    async fn read<T: DeserializeOwned>(
        &mut self,
        input: &mut (impl AsyncBufRead + Unpin),
    ) -> Result<Option<T>, String> {
        use tokio::io::AsyncReadExt;
        let remaining = FRAME_BYTES.saturating_sub(self.0.len() as u64);
        let read = input
            .take(remaining)
            .read_until(b'\n', &mut self.0)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 && self.0.is_empty() {
            return Ok(None);
        }
        if self.0.last() != Some(&b'\n') {
            return Err("Incomplete or oversized fingerprint frame.".into());
        }
        let result = serde_json::from_slice(&self.0).map_err(|error| error.to_string());
        self.0.clear();
        result.map(Some)
    }
}

async fn write(
    stream: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
) -> Result<(), String> {
    let mut frame = serde_json::to_vec(message).map_err(|error| error.to_string())?;
    frame.push(b'\n');
    if frame.len() as u64 > FRAME_BYTES {
        return Err("Oversized fingerprint frame.".into());
    }
    stream
        .write_all(&frame)
        .await
        .map_err(|error| error.to_string())?;
    stream.flush().await.map_err(|error| error.to_string())
}
