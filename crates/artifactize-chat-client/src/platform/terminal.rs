//! Native stop and console-close notifications.
use std::io;

pub async fn interrupt() -> io::Result<()> {
    tokio::signal::ctrl_c().await
}

#[cfg(unix)]
pub async fn shutdown() -> io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    tokio::select! {
        result = interrupt() => result,
        _ = terminate.recv() => Ok(()),
        _ = hangup.recv() => Ok(()),
    }
}

#[cfg(windows)]
pub async fn shutdown() -> io::Result<()> {
    use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};

    let mut cancel = ctrl_break()?;
    let mut close = ctrl_close()?;
    let mut power_off = ctrl_shutdown()?;
    tokio::select! {
        result = interrupt() => result,
        _ = cancel.recv() => Ok(()),
        _ = close.recv() => Ok(()),
        _ = power_off.recv() => Ok(()),
    }
}
