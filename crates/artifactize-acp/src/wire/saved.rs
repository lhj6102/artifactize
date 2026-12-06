//! Bounded listing and replay of agent-owned ACP conversations.

use super::*;

/// A conversation advertised by the agent for the requested workspace.
#[derive(Debug, Clone)]
pub struct ListedSession {
    pub id: String,
    /// The agent's reported directory, retained only when it equals the admitted directory.
    pub cwd: PathBuf,
    pub title: Option<String>,
    pub updated_at: Option<time::OffsetDateTime>,
}

#[derive(Debug)]
pub struct SessionPage {
    pub sessions: Vec<ListedSession>,
    pub next_cursor: Option<String>,
}

#[derive(Debug)]
pub struct ReplayedSession {
    pub opened: OpenedSession,
    /// A bundled fork chosen by `load` but not yet written by a prompt.
    pub pending_fork: Option<String>,
    pub history: Vec<SessionEvent>,
    pub truncated: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RawSessionPage {
    sessions: Vec<RawListedSession>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawListedSession {
    session_id: String,
    #[serde(deserialize_with = "crate::platform::path_serde::deserialize_external")]
    cwd: PathBuf,
    title: Option<String>,
    updated_at: Option<String>,
}

/// Bound the number of entries from one untrusted provider response.
const PAGE_ENTRIES: usize = 100;

#[derive(Clone, Copy)]
enum Open<'a> {
    Load,
    Replay,
    Resume { fork: Option<&'a str> },
}

impl Connection {
    pub async fn session_list(
        &mut self,
        cwd: &Path,
        cursor: Option<&str>,
    ) -> Result<SessionPage, Problem> {
        self.outbound.require_cwd(cwd)?;
        #[derive(Serialize)]
        struct Params<'a> {
            #[serde(serialize_with = "crate::platform::path_serde::native::serialize_path")]
            cwd: &'a Path,
            #[serde(skip_serializing_if = "Option::is_none")]
            cursor: Option<&'a str>,
        }
        let params = serde_json::to_value(Params { cwd, cursor })
            .map_err(|_| Problem::Failed("Cannot encode ACP session/list directory.".into()))?;
        let Reply::Listed(raw) = self
            .request_with_timeout(Request::List, params, SESSION_OPEN_TIMEOUT)
            .await?
        else {
            unreachable!("session/list decodes its own reply")
        };
        let safe_id = |id: &str| !id.is_empty() && safe_label(&self.redactor, id) == id;
        Ok(SessionPage {
            sessions: raw
                .sessions
                .into_iter()
                .take(PAGE_ENTRIES)
                .filter_map(|entry| {
                    if entry.cwd != cwd || !safe_id(&entry.session_id) {
                        return None;
                    }
                    let updated_at = entry.updated_at.as_deref().and_then(|value| {
                        time::OffsetDateTime::parse(
                            value,
                            &time::format_description::well_known::Rfc3339,
                        )
                        .ok()
                    });
                    Some(ListedSession {
                        id: entry.session_id,
                        cwd: entry.cwd,
                        title: entry.title.map(|title| safe_label(&self.redactor, &title)),
                        updated_at,
                    })
                })
                .collect(),
            next_cursor: raw.next_cursor.filter(|cursor| safe_id(cursor)),
        })
    }

    /// Reopen a Chat-owned session without exposing duplicate historical events.
    pub async fn session_load(
        &mut self,
        id: &str,
        cwd: &Path,
        servers: &[McpServer],
    ) -> Result<OpenedSession, Problem> {
        Ok(self.reopen(Open::Load, id, cwd, servers).await?.opened)
    }

    /// Load an agent-owned session and return its history only once the agent confirms the load.
    pub async fn session_replay(
        &mut self,
        id: &str,
        cwd: &Path,
        servers: &[McpServer],
    ) -> Result<ReplayedSession, Problem> {
        self.reopen(Open::Replay, id, cwd, servers).await
    }

    /// Continue a session on agents that can avoid replaying the history.
    pub async fn session_resume(
        &mut self,
        id: &str,
        cwd: &Path,
        servers: &[McpServer],
    ) -> Result<OpenedSession, Problem> {
        self.session_continue(id, None, cwd, servers).await
    }

    /// Continue a replayed session, honoring any bundled fork selected during its load.
    pub async fn session_continue(
        &mut self,
        id: &str,
        pending_fork: Option<&str>,
        cwd: &Path,
        servers: &[McpServer],
    ) -> Result<OpenedSession, Problem> {
        Ok(self
            .reopen(Open::Resume { fork: pending_fork }, id, cwd, servers)
            .await?
            .opened)
    }

    /// Best-effort graceful release before the caller disposes of the process tree.
    pub async fn session_close(&mut self, id: &str) -> Result<(), Problem> {
        if !self
            .capabilities
            .as_ref()
            .is_some_and(|capabilities| capabilities.close_session)
        {
            return Ok(());
        }
        // As with open, the reply window starts only once the checked request was sent.
        // In particular, rechecking workspace trust can involve rehashing the executable.
        self.request_with_timeout(Request::Close, json!({"sessionId":id}), PROMPT_CANCEL_GRACE)
            .await?;
        Ok(())
    }

    async fn reopen(
        &mut self,
        open: Open<'_>,
        session: &str,
        cwd: &Path,
        mcp_servers: &[McpServer],
    ) -> Result<ReplayedSession, Problem> {
        let preparing = crate::platform::e2e_trace::Phase::begin("prepare ACP reopen");
        self.outbound.require_cwd(cwd)?;
        let mcp_servers = self.checked_mcp_servers(cwd, mcp_servers).await?;
        let mut params = serde_json::to_value(LoadSessionParams {
            session_id: session,
            cwd,
            mcp_servers: &mcp_servers,
        })
        .map_err(|_| Problem::Failed("Cannot encode ACP session parameters.".into()))?;
        let request = match open {
            Open::Resume { fork } => {
                if let Some(fork) = fork {
                    if !self.outbound.is_bundled() {
                        return Err(Problem::Failed(
                            "This ACP agent cannot continue a bundled session fork.".into(),
                        ));
                    }
                    params["_meta"] = json!({"artifactize":{"pendingFork":fork}});
                }
                Request::Resume
            }
            Open::Load | Open::Replay => Request::Load,
        };
        preparing.done();
        let method = request.method();
        let trace = crate::platform::e2e_trace::Phase::begin(method);
        let id = self.send_request(request, params).await?;
        trace.mark("awaiting resume or load reply");
        let result = tokio::time::timeout(SESSION_OPEN_TIMEOUT, async {
            let mut history = Vec::new();
            let mut bytes = 0;
            let mut truncated = false;
            loop {
                match self.next_raw_frame(method).await? {
                    WireFrame::Update { session_id, event }
                        if matches!(open, Open::Replay) && !truncated =>
                    {
                        bytes += serde_json::to_vec(&event)
                            .expect("ACP display events encode")
                            .len();
                        if history.len() == TURN_DISPLAY_EVENTS || bytes > TURN_PERSISTED_BYTES {
                            truncated = true;
                        } else {
                            history.push((session_id, event));
                        }
                    }
                    WireFrame::UnknownServerRequest { id, .. } => {
                        self.send_method_not_found(id).await?
                    }
                    WireFrame::PermissionRequest(req) => {
                        self.send_permission_cancelled(req.rpc_id).await?
                    }
                    WireFrame::Response {
                        id: response,
                        reply: Reply::Loaded(raw),
                    } if id == response => {
                        trace.mark("resume or load replied");
                        truncated |= matches!(open, Open::Replay)
                            && self.outbound.is_bundled()
                            && raw
                                .meta
                                .and_then(|meta| meta.artifactize)
                                .is_some_and(|meta| meta.replay_truncated);
                        let opened = self.received_session(RawSession {
                            session_id: raw.session_id.unwrap_or_else(|| session.to_owned()),
                            config_options: raw.config_options,
                            models: raw.models,
                            modes: raw.modes,
                        })?;
                        let history = history
                            .into_iter()
                            .filter_map(|(id, event)| {
                                (id == session || id == opened.session_id).then_some(event)
                            })
                            .collect();
                        let pending_fork = (matches!(open, Open::Replay)
                            && self.outbound.is_bundled()
                            && session != opened.session_id)
                            .then(|| opened.session_id.clone());
                        return Ok(ReplayedSession {
                            opened,
                            history,
                            truncated,
                            pending_fork,
                        });
                    }
                    WireFrame::Error {
                        id: response,
                        error,
                    } if id == response => {
                        return Err(error.classify(
                            &self.agent_name,
                            &self.auth_hint,
                            method,
                            &self.redactor,
                        ));
                    }
                    WireFrame::SignedOut => {
                        return Err(Problem::SignedOut {
                            agent: self.agent_name.clone(),
                            hint: self.auth_hint.clone(),
                        });
                    }
                    WireFrame::Eof => {
                        return Err(Problem::Failed(format!(
                            "{} exited while handling ACP {method}.",
                            self.agent_name
                        )));
                    }
                    WireFrame::ProtocolError(msg) => {
                        return Err(Problem::Failed(self.redactor.redact_all(&msg)));
                    }
                    _ => {}
                }
            }
        })
        .await;
        trace.done();
        result.unwrap_or_else(|_| {
            Err(Problem::Failed(format!(
                "{} timed out while handling ACP {method}.",
                self.agent_name
            )))
        })
    }
}
