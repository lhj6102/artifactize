//! Terminal input and native stop and console-close notifications.
use std::{future::Future, io};
use tokio::io::{AsyncBufReadExt, BufReader};

pub async fn read_line() -> io::Result<Option<String>> {
    let mut line = String::new();
    let read = BufReader::new(tokio::io::stdin())
        .read_line(&mut line)
        .await?;
    Ok((read != 0).then_some(line))
}

pub async fn interrupt() -> io::Result<()> {
    tokio::signal::ctrl_c().await
}

pub async fn shutdown() -> io::Result<()> {
    shutdown_listener()?.await
}

// Register the handlers before admission/readiness. A signal arriving immediately after
// the endpoint becomes reachable must not bypass its orderly cleanup.
#[cfg(unix)]
pub fn shutdown_listener() -> io::Result<impl Future<Output = io::Result<()>>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => Ok(()),
            _ = terminate.recv() => Ok(()),
            _ = hangup.recv() => Ok(()),
        }
    })
}

#[cfg(windows)]
pub fn shutdown_listener() -> io::Result<impl Future<Output = io::Result<()>>> {
    use tokio::signal::windows::{ctrl_break, ctrl_c, ctrl_close, ctrl_shutdown};
    let mut interrupt = ctrl_c()?;
    let mut cancel = ctrl_break()?;
    let mut close = ctrl_close()?;
    let mut power_off = ctrl_shutdown()?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => Ok(()),
            _ = cancel.recv() => Ok(()),
            _ = close.recv() => Ok(()),
            _ = power_off.recv() => Ok(()),
        }
    })
}
