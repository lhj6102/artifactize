//! The only owner of the ACP stdin pipe. Every outbound frame passes the bound authority.

use std::{path::Path, sync::Arc, time::Duration};

use serde_json::Value;
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    process::ChildStdin,
};

use crate::{Problem, process::IsolatedAuthority, redactor::StreamRedactor};

use super::WorkspaceAuthority;

/// Bound writing and flushing one frame if the child stops draining its pipe.
pub(crate) const STDIN_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) enum Authority {
    Workspace(Arc<WorkspaceAuthority>),
    Bundled(Arc<super::bundled::Authority>),
    Isolated(IsolatedAuthority),
}

/// One check for an outbound frame of this kind, on this pipe only. A later check supersedes
/// it, and a write consumes it. Fields are private so only a successful check can issue one.
#[must_use]
pub struct Rechecked {
    pipe: Arc<()>,
    number: u64,
    method: Option<String>,
}

pub(crate) struct Outbound<W = ChildStdin> {
    stdin: W,
    authority: Authority,
    pipe: Arc<()>,
    check_number: u64,
}

impl<W: AsyncWrite + Unpin> Outbound<W> {
    pub(crate) fn new(stdin: W, authority: Authority) -> Self {
        Self {
            stdin,
            authority,
            pipe: Arc::new(()),
            check_number: 0,
        }
    }

    pub(crate) fn cwd(&self) -> &Path {
        match &self.authority {
            Authority::Workspace(workspace) => workspace.cwd(),
            Authority::Bundled(workspace) => workspace.cwd(),
            Authority::Isolated(isolated) => isolated.cwd(),
        }
    }

    pub(crate) fn is_bundled(&self) -> bool {
        matches!(self.authority, Authority::Bundled(_))
    }

    pub(crate) fn require_cwd(&self, cwd: &Path) -> Result<(), Problem> {
        if cwd != self.cwd() {
            return Err(Problem::Failed(
                "ACP session working directory does not match the admitted launch.".into(),
            ));
        }
        Ok(())
    }

    pub(crate) async fn send(
        &mut self,
        value: &Value,
        agent_name: &str,
        redactor: &StreamRedactor,
        before_write: impl FnOnce() -> Result<(), Problem>,
    ) -> Result<(), Problem> {
        self.send_with_write_timeout(
            value,
            agent_name,
            redactor,
            STDIN_WRITE_TIMEOUT,
            before_write,
        )
        .await
    }

    /// The pipe budget begins after authority revalidation. A slow recheck must not
    /// prevent a frame from ever attempting its bounded write.
    pub(crate) async fn send_with_write_timeout(
        &mut self,
        value: &Value,
        agent_name: &str,
        redactor: &StreamRedactor,
        write_timeout: Duration,
        before_write: impl FnOnce() -> Result<(), Problem>,
    ) -> Result<(), Problem> {
        let phase = crate::platform::e2e_trace::Phase::begin(match value["method"].as_str() {
            Some("initialize") => "initialize",
            Some("session/list") => "session/list",
            Some("session/load") => "session/load",
            Some("session/resume") => "session/resume",
            Some("session/prompt") => "session/prompt",
            Some("session/set_config_option") => "session/set_config_option",
            _ => "other ACP traffic",
        });
        let rechecked = self.recheck(value["method"].as_str(), redactor).await?;
        phase.mark("authority rechecked");
        let result = self
            .send_rechecked(rechecked, value, agent_name, write_timeout, before_write)
            .await;
        phase.mark(if result.is_ok() {
            "frame written"
        } else {
            "write failed"
        });
        result
    }

    /// Revalidate the admitted authority for one frame: `method` is the request's, or `None`
    /// for a reply.
    pub(crate) async fn recheck(
        &mut self,
        method: Option<&str>,
        redactor: &StreamRedactor,
    ) -> Result<Rechecked, Problem> {
        self.check_number = self
            .check_number
            .checked_add(1)
            .expect("ACP check number exhausted");
        match &self.authority {
            Authority::Workspace(workspace) => {
                let workspace = workspace.clone();
                let redact = redactor.clone();
                crate::task::blocking(move || workspace.check(&redact))
                    .await
                    .map_err(|error| Problem::Failed(redactor.redact_all(&error.to_string())))??;
            }
            Authority::Bundled(workspace) => {
                let workspace = workspace.clone();
                let redact = redactor.clone();
                // These requests may operate before a CLI starts or after replay releases
                // its read connection. Any replacement still goes through native admission.
                let require_live = !matches!(
                    method,
                    Some(
                        "initialize"
                            | "session/new"
                            | "session/list"
                            | "session/load"
                            | "session/close"
                    )
                );
                crate::task::blocking(move || workspace.check(&redact, require_live))
                    .await
                    .map_err(|error| Problem::Failed(redactor.redact_all(&error.to_string())))??;
            }
            Authority::Isolated(isolated) => isolated
                .check()
                .await
                .map_err(|error| Problem::Failed(redactor.redact_all(&error.to_string())))?,
        }
        Ok(Rechecked {
            pipe: self.pipe.clone(),
            number: self.check_number,
            method: method.map(str::to_owned),
        })
    }

    /// Write one frame whose authority [`Self::recheck`] revalidated, within `write_timeout`.
    pub(crate) async fn send_rechecked(
        &mut self,
        rechecked: Rechecked,
        value: &Value,
        agent_name: &str,
        write_timeout: Duration,
        before_write: impl FnOnce() -> Result<(), Problem>,
    ) -> Result<(), Problem> {
        if !Arc::ptr_eq(&self.pipe, &rechecked.pipe)
            || rechecked.number != self.check_number
            || rechecked.method.as_deref() != value["method"].as_str()
        {
            return Err(Problem::Failed(
                "ACP frame does not match its authority check.".into(),
            ));
        }
        let mut bytes = value.to_string().into_bytes();
        bytes.push(b'\n');
        before_write()?;
        let write_error = |_| Problem::Failed(format!("{agent_name} stopped reading ACP input."));
        tokio::time::timeout(write_timeout, async {
            self.stdin.write_all(&bytes).await.map_err(write_error)?;
            self.stdin.flush().await.map_err(write_error)
        })
        .await
        .unwrap_or_else(|_| {
            Err(Problem::Failed(format!(
                "{agent_name} timed out reading ACP input."
            )))
        })
    }
}

#[cfg(test)]
mod tests;
