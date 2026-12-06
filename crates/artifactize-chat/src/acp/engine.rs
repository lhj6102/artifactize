//! Unified ACP Chat turn engine (`C-CHAT-ACP-UNIFIED`, `C-ONE-TURN-OWNERSHIP`, `C-ACP-EDGE-ISOLATION`).
//!
//! Coordinates Workspace Trust verification, warm pool reuse (`Same-Child Load` vs
//! `New-Child Cold Load` vs `session/new` with a bounded handoff), plugin relay admission,
//! SQLite single-transaction Permission CAS with pauseable `TURN_TIMEOUT`, cross-chunk secret
//! redaction, and bounded display-event persistence.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::ControlFlow::{Break, Continue},
    path::Path,
    sync::Arc,
    time::{Duration, Instant as StdInstant},
};

use artifactize_chat_client as client;
use artifactize_provider::secret::StreamRedactor;
use rig_core::message::Message;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use artifactize_acp::transport::{IncomingQuestion, QuestionId};

use crate::{
    agent::{
        self, CHAT_TURN_TIMEOUT,
        error::{Code, Failure},
        session::{
            AcpPermissionEvent, AcpPlanEvent, AcpToolCallEvent, AcpToolUpdateEvent, Delivery,
            DeliveryKind, DeliveryState, HandoffEvent, Kind, Recorder, TerminalOutput,
        },
    },
    chat::{
        Outcome, ToolKind, Turn,
        questions::{self, Questions},
    },
    repository,
    store::{
        Receipts,
        chat::{NewPermission, Owner, PermissionDelivery},
    },
    types::{DeliveryBlock, SessionId},
};

use super::{
    AcpBinding, ConfigCategory, ConfigOption, ConfigSelection, MessageRole, PermissionStatus,
    PlanStep, Problem, ToolLink, ToolLocation, ToolStatus, WarmOwner, handoff,
    pool::{Pool, TakeOutcome, WarmChild},
    transport::{
        Connection, FINAL_ANSWER_BYTES, IncomingPermission, McpServer, OpenedSession,
        PROMPT_ATTACHMENTS, PROMPT_MEDIA_BYTES, PermissionId, PromptFrame, SessionEvent,
        StopReason, TURN_DISPLAY_EVENTS, TURN_PERSISTED_BYTES, VerifiedAcpLaunch, bound_text,
        check_prompt_attachments, reconcile_non_mode_options, redact_options,
    },
};

/// Poll interval for cross-window Stop and Permission decisions.
const CAS_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// Maximum reserved config-fallback notices recorded outside the normal display cap so genuine
/// model/effort changes still surface without allowing unbounded transcript growth.
const MAX_CONFIG_FALLBACK_NOTICES: usize = 32;
/// A command's output waiting to be recorded is recorded at once when it reaches this size.
const OUTPUT_PART_BYTES: usize = 64 * 1024;
/// Maximum byte length of one config-fallback notice.
const CONFIG_FALLBACK_NOTICE_BYTES: usize = 512;

/// Result returned to `Chat::finish` so `finish_chat` can atomically advance `settled_send`
/// and `warm_owner` with `generation` CAS.
pub(crate) struct AcpTurnOutcome {
    pub result: Result<String, Failure>,
    pub generation: u64,
    pub warm_owner: Option<WarmOwner>,
    /// Whether the agent's session ended quiescent, so a later turn may resume it with
    /// `session/load`; a turn that used short-lived plugin relays is not.
    pub resumable: bool,
}

/// Inputs required to execute one ACP Chat turn.
pub(crate) struct AcpTurnInput<'a> {
    pub session_id: &'a SessionId,
    pub worktree: &'a Path,
    pub identity: &'a repository::Identity,
    pub moved_from: Option<&'a Path>,
    pub send: usize,
    pub prior_turns: &'a [Turn],
    pub last_outcome: Option<Outcome>,
    pub previous_engine_label: Option<&'a str>,
    pub user_text: &'a str,
    /// What the user attached, as [`accepted_attachments`] kept it.
    pub attachments: &'a [client::ContentBlock],
    pub requested_config: &'a [ConfigSelection],
    pub binding: Option<AcpBinding>,
    pub launch: VerifiedAcpLaunch,
    pub state: &'a Path,
    pub plugin_turn: &'a crate::plugins::Turn,
    pub skills: &'a crate::plugins::Skills,
    pub plugins: &'a [artifactize_chat_client::settings::Plugin],
    pub mcp: &'a crate::store::mcp::SessionMcp,
    pub receipts: &'a Receipts,
    pub owner: &'a Owner,
    pub pool: &'a Arc<Pool>,
    pub permission_notify: &'a Arc<Notify>,
    pub questions: &'a Questions,
    pub turn_cancel: &'a CancellationToken,
}

/// Execute one ACP Chat turn with full Trust, Pool, MCP relays, Permission CAS,
/// and secret redaction guarantees.
pub(crate) async fn run_turn(input: AcpTurnInput<'_>, recorder: &mut Recorder) -> AcpTurnOutcome {
    let trace = artifactize_acp::platform::e2e_trace::Phase::begin("daemon turn");
    let current_warm_owner = match WarmOwner::current() {
        Ok(owner) => owner,
        Err(error) => {
            return AcpTurnOutcome {
                result: Err(Failure::from(error)),
                resumable: false,
                generation: input.binding.as_ref().map_or(1, |b| b.generation),
                warm_owner: None,
            };
        }
    };

    // A target change since the turn was prepared bumps the stored generation: a warm child is
    // reused, and a remote session loaded, only from the binding as it is stored now.
    let stored = match input.receipts.acp_binding(input.session_id).await {
        Ok(stored) => stored,
        Err(error) => {
            return AcpTurnOutcome {
                result: Err(Failure::new(Code::Configuration, error)),
                resumable: false,
                generation: input.binding.as_ref().map_or(1, |b| b.generation),
                warm_owner: None,
            };
        }
    };
    let mut generation = stored.as_ref().map_or(1, |b| b.generation);
    // The generation the stored binding holds: persisting this turn's session compares it.
    let mut expected_generation = stored.as_ref().map(|b| b.generation);
    let settled_send = stored.as_ref().map_or(0, |b| b.settled_send);
    let mut binding = stored;
    let prior_sends = input.send.saturating_sub(1);

    // Check warm pool for Path A candidate (also retires stale / digest-mismatched child).
    let warm_candidate = match input.pool.take_for_turn(
        input.session_id,
        binding.as_ref(),
        current_warm_owner,
        input.launch.agent(),
        &input.launch.fingerprint().executable_sha256,
        input.launch.runtime_fingerprint(),
    ) {
        TakeOutcome::Warm(child) => Some(*child),
        TakeOutcome::Retired {
            stale,
            digest_mismatch,
        } => {
            let stale_gen = stale.generation;
            let _ = stale.terminate().await;
            let _ = input
                .receipts
                .clear_acp_warm_owner(input.session_id, stale_gen, current_warm_owner)
                .await;
            if digest_mismatch {
                if let Ok(bumped) = input.receipts.bump_acp_generation(input.session_id).await {
                    generation = bumped;
                    expected_generation = expected_generation.map(|_| bumped);
                }
                binding = None;
            }
            None
        }
        TakeOutcome::Absent => None,
    };

    // Determine whether `session/load` is permitted under Path A (Same-Child) or Path B (New-Child).
    let common_load_ok = binding.as_ref().is_some_and(|b| {
        b.remote_session_id.is_some()
            && b.settled_send == prior_sends
            && (input.last_outcome == Some(Outcome::Completed)
                || (b.settled_send == 0 && input.last_outcome.is_none()))
            && &b.agent_id == input.launch.agent()
            && b.worktree == input.worktree
            && b.checkout == *input.identity
            && b.runtime_fingerprint == input.launch.runtime_fingerprint()
    });

    let mut child: Option<WarmChild> = None;
    let mut load_remote_id: Option<String> = None;

    if let Some(warm) = warm_candidate {
        if warm.mcp != *input.mcp {
            // The reader's redaction inventory is fixed at spawn. Do not send new values
            // over it, or change a prepared session's MCP configuration in place.
            if warm.prepared.is_none() && common_load_ok {
                load_remote_id = binding.as_ref().and_then(|b| b.remote_session_id.clone());
            }
            let _ = warm.terminate().await;
        } else if let Some(prepared) = &warm.prepared {
            if common_load_ok && input.send == 1 && prepared.plugins == input.plugins {
                child = Some(warm);
            } else {
                let _ = warm.terminate().await;
            }
        } else {
            let same_child_ok = common_load_ok
                && input.launch.supports_same_child_load()
                && binding
                    .as_ref()
                    .is_some_and(|b| b.warm_owner == Some(current_warm_owner));
            if same_child_ok {
                load_remote_id = binding.as_ref().and_then(|b| b.remote_session_id.clone());
            }
            child = Some(warm);
        }
    } else if let Some(b) = &binding {
        match b.warm_owner {
            None if common_load_ok => {
                // Path B: New-Child Cold Load (previous child cleanly exited/evicted).
                load_remote_id = b.remote_session_id.clone();
            }
            Some(_) => {
                // Another live process or dead app process owned the warm child:
                // refuse session/load, increment generation, and open session/new + Handoff.
                if let Ok(bumped) = input.receipts.bump_acp_generation(input.session_id).await {
                    generation = bumped;
                    expected_generation = expected_generation.map(|_| bumped);
                }
            }
            None => {}
        }
    }

    // Reusing a warm child or loading its session needs the binding they come from to be this
    // turn's: claim its generation first. A target change since the turn read it fails the claim,
    // so neither is used and the turn opens a session of its own.
    if child.is_some() || load_remote_id.is_some() {
        let claimed = match expected_generation {
            Some(expected) => input
                .receipts
                .claim_acp_generation(input.session_id, expected)
                .await
                .ok()
                .flatten(),
            None => None,
        };
        if let Some(claimed) = claimed {
            generation = claimed;
            expected_generation = Some(claimed);
            if let Some(warm) = child.as_mut() {
                warm.generation = claimed;
            }
        } else {
            if let Some(warm) = child.take() {
                let _ = warm.terminate().await;
            }
            load_remote_id = None;
            let stored = input
                .receipts
                .acp_binding(input.session_id)
                .await
                .ok()
                .flatten();
            generation = stored.as_ref().map_or(1, |b| b.generation);
            expected_generation = stored.as_ref().map(|b| b.generation);
        }
    }

    let (relay, mut prepared_opened) =
        if let Some(prepared) = child.as_mut().and_then(|child| child.prepared.take()) {
            (prepared.relays, Some(prepared.opened))
        } else {
            let relay = crate::plugins::relay::Relays::prepare(
                input.plugin_turn,
                input.plugins,
                input.skills,
                input.turn_cancel,
            );
            match relay {
                Ok(relay) => (relay, None),
                Err(error) => {
                    return AcpTurnOutcome {
                        result: Err(Failure::from(error)),
                        generation,
                        resumable: false,
                        warm_owner: None,
                    };
                }
            }
        };
    let mut managed = crate::inventory(input.state);
    managed.merge(input.plugin_turn.mcp_secrets.clone());
    for secret in relay.secrets() {
        managed.include(secret);
    }
    let redactor = input.launch.redactor(&managed);

    // Re-verify executable hash, Workspace Trust, and live quiescence right before warm reuse
    // or fresh spawn (`C-TRUST-BEFORE-WORKTREE`, `C-ONE-TURN-OWNERSHIP`).
    let (mut child, is_fresh_child) = match child {
        Some(warm) => {
            let launch = input.launch.clone();
            let worktree = input.worktree.to_owned();
            let checked = crate::task::blocking(move || {
                let mut warm = warm;
                let reusable = launch.recheck_reuse(&worktree, &mut warm.child);
                (warm, reusable)
            })
            .await;
            let failed = |problem: Problem| AcpTurnOutcome {
                result: Err(problem.into()),
                resumable: false,
                generation,
                warm_owner: None,
            };
            let (warm, reusable) = match checked {
                Ok((warm, Ok(reusable))) => (warm, reusable),
                Ok((warm, Err(problem))) => {
                    let _ = warm.terminate().await;
                    return failed(problem);
                }
                Err(error) => return failed(Problem::Failed(error)),
            };
            if reusable && warm.connection.is_quiescent() {
                (warm, false)
            } else {
                // Unsolicited frames arrived while the child was parked: retire it and start fresh.
                let stale_gen = warm.generation;
                let _ = warm.terminate().await;
                let _ = input
                    .receipts
                    .clear_acp_warm_owner(input.session_id, stale_gen, current_warm_owner)
                    .await;
                load_remote_id = None;
                prepared_opened = None;
                if let Ok(bumped) = input.receipts.bump_acp_generation(input.session_id).await {
                    generation = bumped;
                    expected_generation = expected_generation.map(|_| bumped);
                }
                match WarmChild::spawn(
                    input.session_id.clone(),
                    &input.launch,
                    generation,
                    input.worktree,
                    (&managed, &input.plugin_turn.owner),
                    input.mcp.clone(),
                )
                .await
                {
                    Ok(spawned) => (spawned, true),
                    Err(problem) => {
                        return AcpTurnOutcome {
                            result: Err(problem.into()),
                            resumable: false,
                            generation,
                            warm_owner: None,
                        };
                    }
                }
            }
        }
        None => {
            match WarmChild::spawn(
                input.session_id.clone(),
                &input.launch,
                generation,
                input.worktree,
                (&managed, &input.plugin_turn.owner),
                input.mcp.clone(),
            )
            .await
            {
                Ok(spawned) => (spawned, true),
                Err(problem) => {
                    return AcpTurnOutcome {
                        result: Err(problem.into()),
                        resumable: false,
                        generation,
                        warm_owner: None,
                    };
                }
            }
        }
    };

    child.follow_state(input.receipts, &input.plugin_turn.change);

    let turn_res = execute_on_child(
        &input,
        &mut child,
        is_fresh_child,
        Reopen {
            remote_id: load_remote_id.as_deref(),
            pending_fork: binding
                .as_ref()
                .and_then(|binding| binding.pending_fork.as_deref()),
            handoff_owed: binding.as_ref().is_some_and(|binding| binding.handoff_owed),
        },
        (&relay, prepared_opened),
        generation,
        current_warm_owner,
        (expected_generation, settled_send),
        redactor.clone(),
        recorder,
    )
    .await;

    trace.mark(if turn_res.is_ok() {
        "turn finished"
    } else {
        "turn failed"
    });
    trace.done();
    match turn_res {
        Ok(completed) => {
            if completed.can_park_warm {
                child.mark_quiescent(Some(completed.remote_session_id));
                let evicted = input.pool.park(child);
                for victim in evicted {
                    let v_id = victim.session_id.clone();
                    let v_gen = victim.generation;
                    let stayed_quiescent = victim.resumable();
                    let _ = victim.terminate().await;
                    if stayed_quiescent {
                        let _ = input
                            .receipts
                            .clear_acp_warm_owner(&v_id, v_gen, current_warm_owner)
                            .await;
                    } else {
                        let _ = input
                            .receipts
                            .invalidate_acp_generation(&v_id, v_gen, current_warm_owner)
                            .await;
                    }
                }
                AcpTurnOutcome {
                    result: Ok(completed.answer),
                    generation,
                    warm_owner: Some(current_warm_owner),
                    resumable: true,
                }
            } else {
                let _ = child.terminate().await;
                AcpTurnOutcome {
                    result: Ok(completed.answer),
                    resumable: false,
                    generation,
                    warm_owner: None,
                }
            }
        }
        Err((failure, stderr_classify)) => {
            let redacted_stderr = child.terminate().await;
            let mut final_failure = if stderr_classify && failure.code == Code::ProviderError {
                if redacted_stderr.contains(super::transport::AUTH_LINK_MARKER) {
                    Problem::SignedOut {
                        agent: input.launch.name().to_owned(),
                        hint: input.launch.install_hint().to_owned(),
                    }
                    .into()
                } else {
                    Problem::classify_text(
                        input.launch.name(),
                        input.launch.install_hint(),
                        &redacted_stderr,
                    )
                    .map(Failure::from)
                    .unwrap_or(failure)
                }
            } else {
                failure
            };
            final_failure.message = redactor.redact_all(&final_failure.message);
            AcpTurnOutcome {
                result: Err(final_failure),
                resumable: false,
                generation,
                warm_owner: None,
            }
        }
    }
}

struct CompletedTurn {
    answer: String,
    remote_session_id: String,
    can_park_warm: bool,
}

/// The remote session a turn may reopen instead of starting one.
struct Reopen<'a> {
    remote_id: Option<&'a str>,
    pending_fork: Option<&'a str>,
    /// The session was opened on a slash command and still owes its preamble.
    handoff_owed: bool,
}

/// A prompt whose first word is a `/name`: the agent reads it as a command only when it comes
/// first, so it is sent as typed. A path such as `/home/me/file` holds a second `/` and is text.
pub(crate) fn is_slash_command(text: &str) -> bool {
    let Some(rest) = text.trim_start().strip_prefix('/') else {
        return false;
    };
    let name = rest.split_whitespace().next().unwrap_or_default();
    name.chars()
        .next()
        .is_some_and(|first| first.is_alphanumeric() || first == '$')
        && !name.contains('/')
}

pub(crate) async fn new_remote_session(
    connection: &mut Connection,
    workspace: &Path,
    servers: &[McpServer],
) -> Result<OpenedSession, Problem> {
    let system = connection
        .capabilities()
        .is_some_and(|caps| caps.system_prompt_append)
        .then_some(handoff::ACP_CHAT_GUARDRAILS);
    connection.session_new(workspace, servers, system).await
}

pub(crate) fn save_opened_catalogue<'a>(
    receipts: &'a Receipts,
    launch: &VerifiedAcpLaunch,
    connection: &Connection,
    options: &[ConfigOption],
    redactor: &StreamRedactor,
) -> impl std::future::Future<Output = ()> + Send + use<'a> {
    let availability = super::catalog::AgentAvailability::Ready {
        executable: {
            let path = &launch.fingerprint().resolved_executable;
            let text = crate::platform::path_text(path);
            if redactor.redact_all(&text) == text {
                path.clone()
            } else {
                "[REDACTED]".into()
            }
        },
        version: None,
        models: Vec::new(),
        config_options: Vec::new(),
        prompt: connection
            .capabilities()
            .map(|caps| caps.prompt)
            .unwrap_or_default(),
        mcp: connection.capabilities().map(|caps| caps.mcp),
    };
    let options = options.to_vec();
    let agent = launch.agent().clone();
    async move {
        let _ = receipts
            .record_opened_catalogue(agent, availability, options)
            .await;
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Turn execution binds the prepared ACP child, MCP servers, CAS receipts and recorder in one linear lifecycle"
)]
async fn execute_on_child(
    input: &AcpTurnInput<'_>,
    child: &mut WarmChild,
    is_fresh_child: bool,
    Reopen {
        remote_id: load_remote_id,
        pending_fork,
        handoff_owed: owed_before,
    }: Reopen<'_>,
    (relay, prepared): (&crate::plugins::relay::Relays, Option<OpenedSession>),
    generation: u64,
    current_warm_owner: WarmOwner,
    (expected_prev_gen, settled_send): (Option<u64>, usize),
    redactor: StreamRedactor,
    recorder: &mut Recorder,
) -> Result<CompletedTurn, (Failure, bool)> {
    let trace = artifactize_acp::platform::e2e_trace::Phase::begin("execute turn");
    let cancel = input.turn_cancel;
    if cancel.is_cancelled() {
        return Err((Failure::cancelled(), false));
    }

    // 1. Initialize if fresh child.
    let capabilities = if is_fresh_child {
        let init = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err((Failure::cancelled(), false));
            }
            res = child.connection.initialize() => res.map_err(acp_failure)?,
        };
        init.capabilities
    } else {
        child.connection.capabilities().cloned().unwrap_or_default()
    };

    trace.mark("initialize replied");
    // An agent gets only the kinds of attachment it advertised; nothing is opened for one it
    // refuses.
    let attachments: Vec<_> = input.attachments.iter().cloned().map(edge_block).collect();
    if let Err(problem) = child.connection.check_attachments(&attachments) {
        return Err((Failure::from(problem), false));
    }

    let skills = input.skills.index(&crate::inventory(input.state));
    // 2. Open session: try `session/load` when eligible, otherwise `session/new` (+ Handoff).
    let mut used_load = false;
    let mut load_fallback_reason: Option<String> = None;
    let was_prepared = prepared.is_some();
    let (mcp_servers, mcp) = input.mcp.for_agent(&relay.servers, capabilities.mcp);
    let opened: OpenedSession = if let Some(mut opened) = prepared {
        child.connection.engage_prepared(&mut opened);
        opened
    } else if let Some(remote_id) = load_remote_id
        && (capabilities.resume_session || capabilities.load_session)
    {
        let attempt = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err((Failure::cancelled(), false));
            }
            res = async {
                if capabilities.resume_session {
                    child.connection.session_continue(remote_id, pending_fork, input.worktree, &mcp_servers).await
                } else {
                    child.connection.session_load(remote_id, input.worktree, &mcp_servers).await
                }
            } => res,
        };
        match attempt {
            Ok(session) => {
                used_load = true;
                session
            }
            Err(problem) => {
                let error = acp_failure(problem);
                if matches!(
                    error.0.code,
                    Code::Authentication | Code::Quota | Code::RateLimit
                ) {
                    return Err(error);
                }
                load_fallback_reason = Some(redactor.redact_all(&error.0.message));
                // Fall back to `session/new` + Handoff cleanly on the same child and surface the reset explicitly.
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => {
                        return Err((Failure::cancelled(), false));
                    }
                    res = new_remote_session(&mut child.connection, input.worktree, &mcp_servers) => {
                        res.map_err(acp_failure)?
                    }
                }
            }
        }
    } else {
        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err((Failure::cancelled(), false));
            }
            res = new_remote_session(&mut child.connection, input.worktree, &mcp_servers) => {
                res.map_err(acp_failure)?
            }
        }
    };

    save_opened_catalogue(
        input.receipts,
        &input.launch,
        &child.connection,
        &redact_options(&opened.config_options, &redactor),
        &redactor,
    )
    .await;

    // A fresh session starts with a preamble: the guardrails when the agent cannot take them as
    // its system prompt, and a handoff of the prior turns. A slash command goes alone, and the
    // preamble waits for the session's next ordinary prompt.
    let command = is_slash_command(input.user_text);
    let preamble_due = !used_load || owed_before;
    let handoff_text = if preamble_due {
        handoff::build_handoff(input.prior_turns, input.moved_from, input.worktree).map(|text| {
            let redacted = redactor.redact_all(&text);
            bound_text(&redacted, handoff::HANDOFF_MAX_BYTES).0
        })
    } else {
        None
    };
    let handoff_owed =
        command && preamble_due && (handoff_text.is_some() || !capabilities.system_prompt_append);

    // Persist `remote_session_id` with `generation` CAS, never storing a session ID that carries
    // a known secret (`C-ACP-EDGE-ISOLATION`).
    let persisted_remote_session_id = (redactor.redact_all(&opened.session_id)
        == opened.session_id)
        .then(|| opened.session_id.clone());
    let updated_binding = AcpBinding {
        agent_id: input.launch.agent().clone(),
        worktree: input.worktree.to_path_buf(),
        checkout: input.identity.clone(),
        remote_session_id: persisted_remote_session_id,
        pending_fork: None,
        generation,
        settled_send,
        runtime_fingerprint: input.launch.runtime_fingerprint().to_owned(),
        warm_owner: Some(current_warm_owner),
        handoff_owed,
        mcp: Some(mcp),
    };
    // A failed CAS means the binding changed since this turn read it, a target change among
    // others: the session it opened is not this Chat's any more, so nothing is prompted on it.
    match input
        .receipts
        .save_acp_binding_cas(input.session_id, expected_prev_gen, updated_binding)
        .await
    {
        Ok(true) => {
            child.bind_state(&opened.session_id);
            if !used_load
                && !was_prepared
                && input
                    .receipts
                    .record_agent_state(
                        input.session_id,
                        &opened.session_id,
                        Default::default(),
                        true,
                    )
                    .await
                    == Ok(true)
            {
                input.plugin_turn.change.notify_waiters();
            }
        }
        Ok(false) => {
            return Err((
                Failure::new(
                    Code::Configuration,
                    "This Chat's agent changed while the turn was starting; send the message again."
                        .to_owned(),
                ),
                false,
            ));
        }
        Err(error) => {
            return Err((Failure::new(Code::Configuration, error), false));
        }
    }

    trace.mark("opening and binding finished");
    // 3. Apply configOptions in dependency order (model -> mode -> thought_level -> rest).
    // Aborts on mode mismatch before `session/prompt` (never silently downgrades approval level).
    let applied = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            return Err((Failure::cancelled(), false));
        }
        res = child.connection.apply_config_options(&opened, input.requested_config) => {
            res.map_err(|p| (Failure::from(p), false))?
        }
    };
    trace.mark("config applied");
    let mut state = TurnAccumulator::new(input.launch.name().to_owned());
    for notice in &applied.notices {
        state.record_config_fallback(recorder, &redactor, notice);
    }
    if let Some(reason) = load_fallback_reason {
        let notice = if input.prior_turns.is_empty() {
            format!(
                "Could not resume prior {} session ({reason}); started a fresh ACP session.",
                input.launch.name()
            )
        } else {
            format!(
                "Could not resume prior {} session ({reason}); started a fresh ACP session with a deterministic summary of {} prior turn(s).",
                input.launch.name(),
                input.prior_turns.len()
            )
        };
        state.record_config_fallback(recorder, &redactor, &notice);
    }
    let mut live_raw = applied.live_options;
    let mut chosen = applied.effective_selections;
    // What the Chat view shows of the agent's options: redacted, as everything it sent is.
    let mut live_options = redact_options(&live_raw, &redactor);
    let _ = input
        .receipts
        .update_chat_turn_meta(input.session_id, &input.owner.token, live_options.clone())
        .await;

    // 4. Build prompt: cold starts inject deterministic 128 KiB Handoff (redacted, then re-bounded
    //    to 128 KiB so `[REDACTED]` expansions cannot exceed the limit) & record Handoff event.
    let prompt_text = if command || !preamble_due {
        input.user_text.to_owned()
    } else {
        if let Some(prev_label) = input.previous_engine_label
            && !input.prior_turns.is_empty()
        {
            recorder.event(Kind::Handoff(HandoffEvent {
                from: prev_label.to_owned(),
                to: input.launch.name().to_owned(),
                summary: format!(
                    "Continued conversation in {} with a deterministic summary of {} prior turn(s).",
                    input.launch.name(),
                    input.prior_turns.len()
                ),
            }));
        }
        handoff::compose_prompt(
            input.user_text,
            handoff_text.as_deref(),
            !capabilities.system_prompt_append,
        )
    };

    let prompt_text = if command || skills.is_empty() {
        prompt_text
    } else {
        format!("{skills}\n\n{prompt_text}")
    };

    // 5. Check SQLite Stop FIRST, then drain/reconcile any queued mode or config updates until
    //    quiescent so NO `.await` sits between the final mode verification and `start_prompt`
    //    (`C-NO-SILENT-REGRESSION`, `C-ONE-TURN-OWNERSHIP`).
    if cancel.is_cancelled()
        || input
            .receipts
            .chat_turn_active(input.session_id, input.owner)
            .await
            != Ok(true)
    {
        cancel.cancel();
        return Err((Failure::cancelled(), false));
    }
    loop {
        let drained = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err((Failure::cancelled(), false)),
            res = child.connection.drain_pending_config_updates(&opened.session_id, &mut live_raw) => res,
        };
        if let Err(problem) = drained {
            return Err((Failure::from(problem), true));
        }
        if let Err(problem) = chosen_modes_stand(&chosen, &live_raw) {
            return Err((Failure::from(problem), false));
        }
        let pre_prompt_notices =
            reconcile_non_mode_options(input.launch.name(), &live_raw, &mut chosen);
        if pre_prompt_notices.is_empty() {
            break;
        }
        for notice in pre_prompt_notices {
            state.record_config_fallback(recorder, &redactor, &notice);
        }
        live_options = redact_options(&live_raw, &redactor);
        let _ = input
            .receipts
            .update_chat_turn_meta(input.session_id, &input.owner.token, live_options.clone())
            .await;
    }
    // Start the poll timer one full interval in the future so `start_prompt` writes immediately
    // after the final mode check rather than awaiting a zero-delay SQLite poll tick first.
    let mut cas_poll = tokio::time::interval_at(
        tokio::time::Instant::now() + CAS_POLL_INTERVAL,
        CAS_POLL_INTERVAL,
    );
    cas_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut remaining_budget = CHAT_TURN_TIMEOUT;
    let prompt_started = StdInstant::now();
    relay.admit(cancel);
    let prompt_req_id = {
        let start =
            child
                .connection
                .start_prompt_with(&opened.session_id, &prompt_text, &attachments);
        tokio::pin!(start);
        let prompt_deadline = tokio::time::sleep(remaining_budget);
        tokio::pin!(prompt_deadline);
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {
                    return Err((Failure::cancelled(), false));
                }
                () = &mut prompt_deadline => {
                    return Err((Failure::timeout(), true));
                }
                _ = cas_poll.tick() => {
                    if input.receipts.chat_stop_requested(input.session_id, input.owner).await == Ok(true) {
                        cancel.cancel();
                        return Err((Failure::cancelled(), false));
                    }
                }
                res = &mut start => match res {
                    Ok(id) => break id,
                    Err(problem) => {
                        return Err((Failure::from(problem), true));
                    }
                },
            }
        }
    };
    trace.mark("prompt sent");
    remaining_budget = remaining_budget.saturating_sub(prompt_started.elapsed());

    // 6. Main event loop: streams updates, handles VerifyBridge tool calls, handles SQLite
    //    Permission CAS with pauseable TURN_TIMEOUT, and enforces persistence bounds.
    let mut text_redactor = redactor.clone();
    let mut thought_redactor = redactor.clone();
    let mut pending_perms: BTreeMap<String, PendingPermissionSlot> = BTreeMap::new();
    let mut pending_question: Option<PendingQuestion<'_>> = None;
    let mut budget_started: Option<StdInstant> = Some(StdInstant::now());

    enum Interrupt {
        Cancelled,
        TimedOut,
        Permission,
        CheckReceipts,
    }

    let mut stderr_classify = true;
    let loop_result: Result<StopReason, Failure> = loop {
        // User decisions do not consume the agent’s time budget.
        if pending_perms.is_empty()
            && !pending_question
                .as_ref()
                .is_some_and(|question| question.blocking)
        {
            if budget_started.is_none() {
                budget_started = Some(StdInstant::now());
            }
        } else if let Some(started) = budget_started.take() {
            remaining_budget = remaining_budget.saturating_sub(started.elapsed());
        }

        let sleep_deadline = budget_started.map(|started| {
            let left = remaining_budget.saturating_sub(started.elapsed());
            tokio::time::Instant::now() + left
        });

        let timeout_fut = async {
            match sleep_deadline {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };

        let watch_permissions = (!pending_perms.is_empty() || pending_question.is_some())
            && !child.connection.is_prompt_end_queued();
        let interrupt = async {
            tokio::select! {
                biased;
                () = cancel.cancelled() => Interrupt::Cancelled,
                () = timeout_fut => Interrupt::TimedOut,
                () = input.permission_notify.notified(), if watch_permissions => Interrupt::Permission,
                _ = cas_poll.tick() => Interrupt::CheckReceipts,
            }
        };
        match child
            .connection
            .next_prompt_frame_until(prompt_req_id, &opened.session_id, interrupt)
            .await
        {
            Ok(Break(Interrupt::Cancelled)) => break Err(Failure::cancelled()),
            Ok(Break(Interrupt::TimedOut)) => break Err(Failure::timeout()),
            Ok(Break(interrupt @ (Interrupt::Permission | Interrupt::CheckReceipts))) => {
                state.flush_output(recorder);
                if matches!(interrupt, Interrupt::CheckReceipts)
                    && input
                        .receipts
                        .chat_stop_requested(input.session_id, input.owner)
                        .await
                        == Ok(true)
                {
                    cancel.cancel();
                    break Err(Failure::cancelled());
                }
                if !child.connection.is_prompt_end_queued()
                    && let Some(question) = pending_question.as_ref()
                    && let Some(response) = question.live.take_response()
                {
                    let question = pending_question.take().expect("one live question");
                    let answers = match response {
                        questions::Response::Answer(answers) => Some(answers),
                        questions::Response::Cancel => None,
                    };
                    let sent = child
                        .connection
                        .send_question_response(question.rpc, answers.as_deref())
                        .await;
                    question.settle(
                        recorder,
                        if matches!(&sent, Ok(true)) && answers.is_some() {
                            client::QuestionStatus::Answered
                        } else {
                            client::QuestionStatus::Cancelled
                        },
                    );
                    if let Err(problem) = sent
                        && !child.connection.is_prompt_end_queued()
                    {
                        break Err(Failure::from(problem));
                    }
                }
                if !pending_perms.is_empty()
                    && !child.connection.is_prompt_end_queued()
                    && let Err(error) = process_pending_permissions(
                        input,
                        &mut child.connection,
                        &mut pending_perms,
                        &mut state,
                        recorder,
                    )
                    .await
                {
                    break Err(error);
                }
            }
            Ok(Continue(PromptFrame::Update(event))) => {
                if matches!(event, SessionEvent::AgentMessageChunk { .. }) {
                    trace.mark("text chunk consumed");
                }
                // The turn runs under the mode the user chose, or not at all.
                let changed = match &event {
                    SessionEvent::ConfigOptionsUpdated { options } => {
                        chosen_modes_stand(&chosen, options)
                    }
                    SessionEvent::ModeChanged { mode_id } => chosen_mode_is(&chosen, mode_id),
                    _ => Ok(()),
                };
                if let Err(problem) = changed {
                    break Err(Failure::from(problem));
                }
                if let SessionEvent::ConfigOptionsUpdated { options } = &event {
                    // Config fallback notices use a small reserved bounded allowance so
                    // real mid-turn fallbacks still surface even after intermediate tool
                    // output hits the display cap without allowing unbounded growth.
                    for notice in
                        reconcile_non_mode_options(input.launch.name(), options, &mut chosen)
                    {
                        state.record_config_fallback(recorder, &redactor, &notice);
                    }
                    live_options = redact_options(options, &redactor);
                    let _ = input
                        .receipts
                        .update_chat_turn_meta(
                            input.session_id,
                            &input.owner.token,
                            live_options.clone(),
                        )
                        .await;
                }
                state.apply_event(
                    event,
                    &redactor,
                    &mut text_redactor,
                    &mut thought_redactor,
                    recorder,
                );
            }
            Ok(Continue(PromptFrame::Permission(req))) => {
                if let Err(error) = admit_permission(
                    input,
                    &mut child.connection,
                    req,
                    &redactor,
                    &mut pending_perms,
                    &mut state,
                    recorder,
                )
                .await
                {
                    break Err(error);
                }
            }
            Ok(Continue(PromptFrame::Question(question))) => {
                if pending_question.is_some() {
                    break Err(Failure::new(
                        Code::ProviderError,
                        "The bundled agent opened overlapping questions.",
                    ));
                }
                let tail = thought_redactor.release();
                state.push_thought(&tail, recorder);
                let tail = text_redactor.release();
                state.push_text(&tail, recorder);
                state.flush_prose_segment(recorder);
                match admit_question(input, question, &mut state, recorder) {
                    Ok(Ok(question)) => pending_question = Some(question),
                    Ok(Err(rpc)) => {
                        if let Err(problem) =
                            child.connection.send_question_response(rpc, None).await
                        {
                            break Err(Failure::from(problem));
                        }
                    }
                    Err(error) => break Err(error),
                }
            }
            Ok(Continue(PromptFrame::QuestionWithdrawn(id))) => {
                if pending_question
                    .as_ref()
                    .is_some_and(|question| question.rpc == id)
                    && let Some(question) = pending_question.take()
                {
                    question.settle(recorder, client::QuestionStatus::Cancelled);
                }
            }
            Ok(Continue(PromptFrame::Finished(reason))) => break Ok(reason),
            Err(problem) => {
                let (failure, unclassified) = acp_failure(problem);
                stderr_classify = unclassified;
                break Err(failure);
            }
        }
    };

    let question_was_open = pending_question.is_some();
    if let Some(question) = pending_question {
        let rpc = question.rpc;
        question.settle(recorder, client::QuestionStatus::Cancelled);
        let _ = child.connection.send_question_response(rpc, None).await;
    }

    child.connection.clear_active_prompt();

    // Cancel any leftover pending permissions before draining or stopping: their rows first,
    // so no responder can select one the agent is then told was cancelled. Any leftover open
    // permission at turn end (or a failed SQLite/wire cancellation) means the child is not
    // quiescent, and a failed SQLite cancellation never sends unserialized wire `cancelled`.
    let had_leftover_permissions = !pending_perms.is_empty();
    let mut permissions_quiescent = !had_leftover_permissions;
    if had_leftover_permissions {
        match input
            .receipts
            .cancel_open_chat_permissions(input.session_id, &input.owner.token)
            .await
        {
            Ok(()) => {
                for (_, slot) in std::mem::take(&mut pending_perms) {
                    if child
                        .connection
                        .send_permission_cancelled(slot.rpc_id)
                        .await
                        .is_err()
                    {
                        permissions_quiescent = false;
                    }
                    state.record_display(
                        recorder,
                        Kind::AcpPermission(AcpPermissionEvent {
                            permission_id: slot.permission_id,
                            title: slot.title,
                            tool_kind: slot.tool_kind,
                            summary: slot.summary,
                            detail: slot.detail,
                            options: slot.options,
                            status: PermissionStatus::Cancelled,
                            selected_option_id: None,
                            call_id: None,
                            content: Vec::new(),
                        }),
                    );
                }
            }
            Err(_) => {
                permissions_quiescent = false;
                pending_perms.clear();
            }
        }
    }

    if matches!(&loop_result, Err(failure) if failure.code == Code::Cancelled) {
        child.connection.send_cancel(&opened.session_id).await;
        child
            .connection
            .drain_after_cancel(prompt_req_id, &opened.session_id, |event| {
                state.apply_event(
                    event,
                    &redactor,
                    &mut text_redactor,
                    &mut thought_redactor,
                    recorder,
                );
            })
            .await;
    }
    // Keep streaming redaction and prose assembly active until the last update, even on Stop.
    state.flush_all(&mut text_redactor, &mut thought_redactor, recorder);

    match loop_result {
        Ok(StopReason::EndTurn) => {
            // Redacted whole: a secret split across text on either side of a tool call joins
            // again here.
            let answer = redactor.redact_all(&state.answer);
            let (bounded_answer, _) = bound_text(&answer, FINAL_ANSWER_BYTES);
            if let Err(error) = recorder.check_saved() {
                return Err((Failure::from(error), false));
            }
            let can_park_warm =
                permissions_quiescent && !question_was_open && input.plugins.is_empty();
            Ok(CompletedTurn {
                answer: bounded_answer,
                remote_session_id: opened.session_id,
                can_park_warm,
            })
        }
        Ok(StopReason::Cancelled) => Err((Failure::cancelled(), false)),
        Ok(StopReason::Refusal) => Err((
            Failure::new(
                Code::Refusal,
                format!("{} refused the request.", input.launch.name()),
            ),
            false,
        )),
        Ok(StopReason::MaxTokens) => Err((
            Failure::new(
                Code::MaxTokens,
                format!("{} reached its output token limit.", input.launch.name()),
            ),
            false,
        )),
        Ok(StopReason::MaxTurnRequests) => Err((
            Failure::new(
                Code::MaxTurnRequests,
                format!("{} reached its turn request limit.", input.launch.name()),
            ),
            false,
        )),
        Ok(StopReason::Other) => Err((
            Failure::new(
                Code::ProviderError,
                format!(
                    "{} reported an unrecognized turn ending.",
                    input.launch.name()
                ),
            ),
            true,
        )),
        Err(failure) => Err((failure, stderr_classify)),
    }
}

/// Stderr may explain a process or transport error, but cannot replace a reported RPC cause.
fn acp_failure(problem: Problem) -> (Failure, bool) {
    let unclassified = !matches!(problem, Problem::Rpc(_));
    (problem.into(), unclassified)
}

struct PendingQuestion<'a> {
    rpc: QuestionId,
    live: questions::Live<'a>,
    blocking: bool,
}

impl PendingQuestion<'_> {
    fn settle(self, recorder: &mut Recorder, status: client::QuestionStatus) {
        let question_id = self.live.id.clone();
        drop(self.live);
        recorder.event(Kind::AcpQuestionSettled {
            question_id,
            status,
        });
    }
}

fn admit_question<'a>(
    input: &AcpTurnInput<'a>,
    question: IncomingQuestion,
    state: &mut TurnAccumulator,
    recorder: &mut Recorder,
) -> Result<Result<PendingQuestion<'a>, QuestionId>, Failure> {
    let question_id = agent::uuid()?;
    let fields = question
        .fields
        .iter()
        .map(|field| client::QuestionField {
            header: field.header.clone(),
            question: field.question.clone(),
            multiple: field.multiple,
            allows_text: field.allows_text,
            secret: field.secret,
            options: field
                .options
                .iter()
                .map(|option| client::QuestionOption {
                    label: option.label.clone(),
                    description: option.description.clone(),
                })
                .collect(),
        })
        .collect();
    let live = input.questions.open(
        input.session_id,
        question_id.clone(),
        question.fields,
        question.blocking,
        input.turn_cancel.clone(),
    );
    if !state.record_display(
        recorder,
        Kind::AcpQuestion {
            question_id,
            fields,
            blocking: question.blocking,
        },
    ) {
        return Ok(Err(question.id));
    }
    recorder.check_saved().map_err(Failure::from)?;
    Ok(Ok(PendingQuestion {
        rpc: question.id,
        live,
        blocking: question.blocking,
    }))
}

struct PendingPermissionSlot {
    permission_id: String,
    rpc_id: PermissionId,
    title: String,
    tool_kind: ToolKind,
    summary: String,
    detail: Option<String>,
    options: Vec<super::PermissionOption>,
    /// The ID shown for each option, paired with the agent's own, which only the reply carries.
    agent_option_ids: Vec<(String, String)>,
}

fn display_permission_options(
    reported: Vec<artifactize_acp::PermissionOption>,
    redactor: &StreamRedactor,
) -> (Vec<super::PermissionOption>, Vec<(String, String)>) {
    // The transcript and the store keep redacted IDs. If redaction makes IDs collide,
    // disambiguate them so that the reply still sends exactly the user's chosen option.
    let mut agent_option_ids: Vec<(String, String)> = Vec::new();
    let options = reported
        .into_iter()
        .map(|option| {
            let base = redactor.redact_all(&option.option_id);
            let mut shown = base.clone();
            let mut suffix = 2usize;
            while agent_option_ids
                .iter()
                .any(|(earlier, _)| *earlier == shown)
            {
                shown = format!("{base}#{suffix}");
                suffix += 1;
            }
            agent_option_ids.push((shown.clone(), option.option_id.clone()));
            super::PermissionOption {
                option_id: shown,
                name: redactor.redact_all(&option.name),
                kind: option.kind,
                // An always option is the one ACP describes as remembered: the agent may save
                // it in its own settings. A once option answers this request alone.
                persists_in_agent_settings: matches!(
                    option.kind,
                    artifactize_acp::PermissionOptionKind::AllowAlways
                        | artifactize_acp::PermissionOptionKind::RejectAlways
                ),
            }
        })
        .collect();
    (options, agent_option_ids)
}

async fn admit_permission(
    input: &AcpTurnInput<'_>,
    conn: &mut super::transport::Connection,
    req: IncomingPermission,
    redactor: &StreamRedactor,
    pending: &mut BTreeMap<String, PendingPermissionSlot>,
    state: &mut TurnAccumulator,
    recorder: &mut Recorder,
) -> Result<(), Failure> {
    let permission_id = agent::uuid()?;
    let title = redactor.redact_all(&req.title);
    let summary = redactor.redact_all(&req.summary);
    let detail = req.detail.as_deref().map(|d| redactor.redact_all(d));
    let (options, agent_option_ids) = display_permission_options(req.options, redactor);
    let call_id = req.call_id.as_deref().map(|id| redactor.redact_all(id));
    let content = tool_content(req.content, redactor);
    // Redact agent-supplied text RPC IDs before persisting; raw `req.rpc_id` stays in memory
    // on `PendingPermissionSlot` strictly for sending the ACP JSON-RPC reply.
    let rpc_request_id = req.rpc_id.label().to_owned();
    let admitted = !options.is_empty()
        && input
            .receipts
            .insert_chat_permission(NewPermission {
                session_id: input.session_id.clone(),
                owner_token: input.owner.token.clone(),
                permission_id: permission_id.clone(),
                rpc_request_id,
                title: title.clone(),
                tool_kind: req.tool_kind,
                summary: summary.clone(),
                detail: detail.clone(),
                options: options.clone(),
                created_at: crate::broker::now(),
            })
            .await
            .map_err(Failure::from)?;

    if !admitted {
        let _ = conn.send_permission_cancelled(req.rpc_id).await;
        state.record_display(
            recorder,
            Kind::AcpPermission(AcpPermissionEvent {
                permission_id,
                title,
                tool_kind: req.tool_kind,
                summary,
                detail,
                options,
                status: PermissionStatus::Cancelled,
                selected_option_id: None,
                call_id,
                content,
            }),
        );
        recorder.notify();
        return Ok(());
    }

    state.record_display(
        recorder,
        Kind::AcpPermission(AcpPermissionEvent {
            permission_id: permission_id.clone(),
            title: title.clone(),
            tool_kind: req.tool_kind,
            summary: summary.clone(),
            detail: detail.clone(),
            options: options.clone(),
            status: PermissionStatus::Pending,
            selected_option_id: None,
            call_id,
            content,
        }),
    );
    recorder.notify();

    pending.insert(
        permission_id.clone(),
        PendingPermissionSlot {
            permission_id,
            rpc_id: req.rpc_id,
            title,
            tool_kind: req.tool_kind,
            summary,
            detail,
            options,
            agent_option_ids,
        },
    );
    Ok(())
}

async fn process_pending_permissions(
    input: &AcpTurnInput<'_>,
    conn: &mut super::transport::Connection,
    pending: &mut BTreeMap<String, PendingPermissionSlot>,
    state: &mut TurnAccumulator,
    recorder: &mut Recorder,
) -> Result<(), Failure> {
    let ids: Vec<String> = pending.keys().cloned().collect();
    for perm_id in ids {
        if conn.is_prompt_end_queued() {
            break;
        }
        let Some((rpc_id, agent_ids)) = pending
            .get(&perm_id)
            .map(|slot| (slot.rpc_id.clone(), slot.agent_option_ids.clone()))
        else {
            continue;
        };
        // Revalidating the agent for the reply re-verifies its launch and workspace, which
        // takes longer the busier the host is. Pay it only once a choice exists, and before the
        // delivery holds the store's write lock: that lock's bound is for writing the reply.
        if input
            .receipts
            .chat_permission_waits(input.session_id, &input.owner.token, &perm_id)
            .await
            .map_err(Failure::from)?
        {
            continue;
        }
        let rechecked = conn.recheck_permission_reply().await;
        let mut problem = None;
        let delivery = input
            .receipts
            .deliver_chat_permission(
                input.session_id,
                &input.owner.token,
                &perm_id,
                |option_id| async {
                    // The agent hears its own ID back for the option the person chose.
                    let agent_id = agent_ids
                        .into_iter()
                        .find(|(shown, _)| *shown == option_id)
                        .map_or(option_id, |(_, agent)| agent);
                    let sent = match rechecked {
                        Ok(rechecked) => {
                            conn.send_rechecked_permission_selected(rechecked, rpc_id, &agent_id)
                                .await
                        }
                        Err(error) => Err(error),
                    };
                    match sent {
                        Ok(()) => true,
                        Err(error) => {
                            problem = Some(error);
                            false
                        }
                    }
                },
            )
            .await
            .map_err(Failure::from)?;
        let (status, selected_option_id) = match delivery {
            PermissionDelivery::StillPending => continue,
            PermissionDelivery::Delivered { option_id } => {
                (PermissionStatus::Delivered, Some(option_id))
            }
            PermissionDelivery::Expired { option_id } => {
                (PermissionStatus::Expired, Some(option_id))
            }
            PermissionDelivery::Cancelled => (PermissionStatus::Cancelled, None),
        };
        let Some(slot) = pending.remove(&perm_id) else {
            continue;
        };
        if status == PermissionStatus::Cancelled {
            let _ = conn.send_permission_cancelled(slot.rpc_id).await;
        }
        state.record_display(
            recorder,
            Kind::AcpPermission(AcpPermissionEvent {
                permission_id: slot.permission_id,
                title: slot.title,
                tool_kind: slot.tool_kind,
                summary: slot.summary,
                detail: slot.detail,
                options: slot.options,
                status,
                selected_option_id,
                call_id: None,
                content: Vec::new(),
            }),
        );
        recorder.notify();
        if status == PermissionStatus::Expired {
            return Err(problem.map_or_else(
                || {
                    Failure::from(format!(
                        "{} did not take the permission reply in time.",
                        input.launch.name()
                    ))
                },
                Failure::from,
            ));
        }
    }
    Ok(())
}

/// Tracks streaming prose/thoughts and enforces per-turn display persistence bounds
/// (`TURN_DISPLAY_EVENTS = 2,000`, `TURN_PERSISTED_BYTES = 8 MiB`).
struct TurnAccumulator {
    agent_name: String,
    segment: usize,
    pending_text: String,
    delivered_prose_for_segment: bool,
    recorded_prose_bytes: usize,
    answer: String,
    display_events: usize,
    persisted_bytes: usize,
    cap_noticed: bool,
    config_fallback_notices: usize,
    /// Links this turn's tool calls already returned; an update repeating them adds nothing.
    linked: BTreeSet<String>,
    /// Command output not recorded yet, per tool call and terminal, in the order it began.
    output: Vec<PendingOutput>,
    /// Display events and bytes live command output used: at most a quarter of the turn's.
    output_events: usize,
    output_bytes: usize,
    output_capped: bool,
}

struct PendingOutput {
    call_id: String,
    terminal_id: String,
    text: String,
    truncated: bool,
}

impl TurnAccumulator {
    fn new(agent_name: String) -> Self {
        Self {
            agent_name,
            segment: 0,
            pending_text: String::new(),
            delivered_prose_for_segment: false,
            recorded_prose_bytes: 0,
            answer: String::new(),
            display_events: 0,
            persisted_bytes: 0,
            cap_noticed: false,
            config_fallback_notices: 0,
            linked: BTreeSet::new(),
            output: Vec::new(),
            output_events: 0,
            output_bytes: 0,
            output_capped: false,
        }
    }

    /// A command's output is recorded in parts, a few times a second at most: the next part waits
    /// until the turn's tick, the agent's next event, or until it grows past a recordable size.
    fn push_output(
        &mut self,
        call_id: String,
        terminal_id: String,
        text: &str,
        truncated: bool,
        recorder: &mut Recorder,
    ) {
        let at =
            match self.output.iter().position(|pending| {
                pending.call_id == call_id && pending.terminal_id == terminal_id
            }) {
                Some(at) => at,
                None => {
                    self.output.push(PendingOutput {
                        call_id,
                        terminal_id,
                        text: String::new(),
                        truncated: false,
                    });
                    self.output.len() - 1
                }
            };
        let pending = &mut self.output[at];
        pending.text.push_str(text);
        pending.truncated |= truncated;
        if pending.text.len() >= OUTPUT_PART_BYTES {
            let pending = self.output.remove(at);
            self.record_output(pending, recorder);
        }
    }

    fn flush_output(&mut self, recorder: &mut Recorder) {
        for pending in std::mem::take(&mut self.output) {
            self.record_output(pending, recorder);
        }
    }

    fn record_output(&mut self, pending: PendingOutput, recorder: &mut Recorder) {
        if self.output_capped || (pending.text.is_empty() && !pending.truncated) {
            return;
        }
        let (text, cut) = bound_text(&pending.text, super::transport::TOOL_OUTPUT_BYTES);
        if self.output_events >= TURN_DISPLAY_EVENTS / 4
            || self.output_bytes + text.len() > TURN_PERSISTED_BYTES / 4
        {
            self.output_capped = true;
            recorder.event(Kind::Notice {
                text: format!(
                    "{} wrote more command output than a turn keeps live; the rest shows when each command ends.",
                    self.agent_name
                ),
            });
            return;
        }
        self.output_events += 1;
        self.output_bytes += text.len();
        self.record_display(
            recorder,
            Kind::AcpToolUpdate(AcpToolUpdateEvent {
                call_id: pending.call_id,
                terminal_output: Some(TerminalOutput {
                    terminal_id: pending.terminal_id,
                    text,
                    truncated: pending.truncated || cut,
                }),
                ..Default::default()
            }),
        );
    }

    /// The links a tool call returned, relayed as given after the tool's own record
    /// (`CD-LINKS-OPAQUE`), live and in a replayed history alike.
    fn record_links(
        &mut self,
        links: Vec<ToolLink>,
        redactor: &StreamRedactor,
        recorder: &mut Recorder,
    ) {
        let links: Vec<_> = links
            .into_iter()
            .filter(|link| redactor.redact_all(&link.uri) == link.uri)
            .filter(|link| !self.linked.contains(&link.uri))
            .map(|link| artifactize_chat_client::Link {
                label: link.label.map(|label| redactor.redact_all(&label)),
                uri: link.uri,
            })
            .collect();
        if links.is_empty() {
            return;
        }
        let uris: Vec<_> = links.iter().map(|link| link.uri.clone()).collect();
        if self.record_display(recorder, Kind::Links { links }) {
            self.linked.extend(uris);
        }
    }

    fn record_config_fallback(
        &mut self,
        recorder: &mut Recorder,
        redactor: &StreamRedactor,
        notice: &str,
    ) {
        if self.config_fallback_notices > MAX_CONFIG_FALLBACK_NOTICES {
            return;
        }
        if self.config_fallback_notices == MAX_CONFIG_FALLBACK_NOTICES {
            self.config_fallback_notices += 1;
            recorder.event(Kind::Notice {
                text: format!(
                    "{} changed non-mode settings more than {MAX_CONFIG_FALLBACK_NOTICES} times during this turn; further setting-change notices are omitted.",
                    self.agent_name
                ),
            });
            return;
        }
        self.config_fallback_notices += 1;
        let text = bound_text(&redactor.redact_all(notice), CONFIG_FALLBACK_NOTICE_BYTES).0;
        recorder.event(Kind::Notice { text });
    }

    fn turn_index(&self) -> usize {
        self.segment + 1
    }

    fn record_display(&mut self, recorder: &mut Recorder, kind: Kind) -> bool {
        // Reserve a typical small update's worth when a display record cannot be encoded.
        const FALLBACK_BYTES: usize = 256;
        let approx_bytes = serde_json::to_string(&kind).map_or(FALLBACK_BYTES, |s| s.len());
        if self.display_events >= TURN_DISPLAY_EVENTS
            || self.persisted_bytes + approx_bytes > TURN_PERSISTED_BYTES
        {
            if !self.cap_noticed {
                self.cap_noticed = true;
                recorder.event(Kind::Notice {
                    text: format!(
                        "{} exceeded the per-turn display cap ({TURN_DISPLAY_EVENTS} events / 8 MiB); further intermediate tool updates are omitted.",
                        self.agent_name
                    ),
                });
            }
            return false;
        }
        self.display_events += 1;
        self.persisted_bytes += approx_bytes;
        recorder.event(kind);
        true
    }

    fn push_text(&mut self, chunk: &str, recorder: &mut Recorder) {
        if chunk.is_empty() {
            return;
        }
        if self.answer.len() < FINAL_ANSWER_BYTES {
            let room = FINAL_ANSWER_BYTES.saturating_sub(self.answer.len());
            let (slice, _) = bound_text(chunk, room);
            self.answer.push_str(&slice);
        }
        let turn = self.turn_index();
        let delivered = self.record_display(
            recorder,
            Kind::Delivery(Delivery {
                turn,
                attempt: 1,
                block: DeliveryBlock::text(0),
                kind: DeliveryKind::Text,
                text: chunk.to_owned(),
                state: DeliveryState::Delta,
            }),
        );
        if delivered {
            self.delivered_prose_for_segment = true;
        } else if self.delivered_prose_for_segment {
            // Earlier chunks in this segment were already delivered under `turn`, so `transcript.rs`
            // skips `Kind::Message` for that `turn`. Flush the already-delivered prefix now and
            // move to a fresh `turn_index()` so undelivered prose still renders and hands off cleanly
            // without duplicating the prefix (`C-NO-SILENT-REGRESSION`).
            self.flush_prose_segment(recorder);
        }
        let prose_room = FINAL_ANSWER_BYTES.saturating_sub(
            self.recorded_prose_bytes
                .saturating_add(self.pending_text.len()),
        );
        if prose_room > 0 {
            let (slice, _) = bound_text(chunk, prose_room);
            self.pending_text.push_str(&slice);
        }
    }

    fn push_thought(&mut self, chunk: &str, recorder: &mut Recorder) {
        if chunk.is_empty() {
            return;
        }
        let turn = self.turn_index();
        self.record_display(
            recorder,
            Kind::Delivery(Delivery {
                turn,
                attempt: 1,
                block: DeliveryBlock::summary("acp-thought", 0),
                kind: DeliveryKind::Summary,
                text: chunk.to_owned(),
                state: DeliveryState::Delta,
            }),
        );
    }

    fn flush_prose_segment(&mut self, recorder: &mut Recorder) {
        if !self.pending_text.is_empty() {
            let text = std::mem::take(&mut self.pending_text);
            let remaining = FINAL_ANSWER_BYTES.saturating_sub(self.recorded_prose_bytes);
            if remaining > 0 {
                let (bounded, _) = bound_text(&text, remaining);
                if !bounded.is_empty() {
                    self.recorded_prose_bytes =
                        self.recorded_prose_bytes.saturating_add(bounded.len());
                    recorder.message(self.turn_index(), &Message::assistant(bounded), false);
                }
            }
            self.segment += 1;
            self.delivered_prose_for_segment = false;
        }
    }

    fn flush_all(
        &mut self,
        text_redactor: &mut StreamRedactor,
        thought_redactor: &mut StreamRedactor,
        recorder: &mut Recorder,
    ) {
        self.flush_output(recorder);
        let tail_thought = thought_redactor.flush();
        self.push_thought(&tail_thought, recorder);
        let tail_text = text_redactor.flush();
        self.push_text(&tail_text, recorder);
        self.flush_prose_segment(recorder);
    }

    fn apply_event(
        &mut self,
        event: SessionEvent,
        redactor: &StreamRedactor,
        text_redactor: &mut StreamRedactor,
        thought_redactor: &mut StreamRedactor,
        recorder: &mut Recorder,
    ) {
        if !matches!(event, SessionEvent::TerminalOutput { .. }) {
            // Output a command wrote before anything else the agent sent shows before it.
            self.flush_output(recorder);
        }
        match event {
            SessionEvent::AgentMessageChunk { text } => {
                let tail_thought = thought_redactor.release();
                self.push_thought(&tail_thought, recorder);
                let safe = text_redactor.push(&text);
                self.push_text(&safe, recorder);
            }
            SessionEvent::AgentThoughtChunk { text } => {
                let safe = thought_redactor.push(&text);
                self.push_thought(&safe, recorder);
            }
            SessionEvent::ToolCall {
                call_id,
                title,
                name,
                tool_kind,
                status,
                summary,
                locations,
                input,
                content,
                links,
                exit,
            } => {
                let tail_text = text_redactor.release();
                self.push_text(&tail_text, recorder);
                self.flush_prose_segment(recorder);
                let title = redactor.redact_all(&title);
                self.record_display(
                    recorder,
                    Kind::AcpToolCall(AcpToolCallEvent {
                        call_id: redactor.redact_all(&call_id),
                        name: title.clone(),
                        plugin_name: None,
                        tool_name: name.map(|name| redactor.redact_all(&name)),
                        title,
                        tool_kind,
                        status,
                        summary: redactor.redact_all(&summary),
                        arguments: input
                            .map_or_else(String::new, |input| redactor.redact_all(&input)),
                        locations: redact_locations(locations, redactor),
                        content: tool_content(content, redactor),
                        exit_code: exit.and_then(|exit| exit.exit_code),
                        legacy: Default::default(),
                    }),
                );
                self.record_links(links, redactor, recorder);
            }
            SessionEvent::ToolCallUpdate {
                call_id,
                title,
                name,
                tool_kind,
                status,
                summary,
                locations,
                input,
                content,
                links,
                exit,
            } => {
                let failed = status.map(|s| s == ToolStatus::Failed);
                self.record_display(
                    recorder,
                    Kind::AcpToolUpdate(AcpToolUpdateEvent {
                        call_id: redactor.redact_all(&call_id),
                        title: title.as_deref().map(|t| redactor.redact_all(t)),
                        tool_name: name.map(|name| redactor.redact_all(&name)),
                        tool_kind,
                        status,
                        summary: summary.as_deref().map(|s| redactor.redact_all(s)),
                        arguments: input.map(|input| redactor.redact_all(&input)),
                        locations: locations.map(|locations| redact_locations(locations, redactor)),
                        content: content.map(|content| tool_content(content, redactor)),
                        failed,
                        exit_code: exit.and_then(|exit| exit.exit_code),
                        ..Default::default()
                    }),
                );
                self.record_links(links, redactor, recorder);
            }
            SessionEvent::TerminalOutput {
                call_id,
                terminal_id,
                text,
                truncated,
            } => self.push_output(
                redactor.redact_all(&call_id),
                redactor.redact_all(&terminal_id),
                &redactor.redact_all(&text),
                truncated,
                recorder,
            ),
            SessionEvent::Plan { steps } => {
                let steps = steps
                    .into_iter()
                    .map(|step| PlanStep {
                        content: redactor.redact_all(&step.content),
                        priority: step.priority.as_deref().map(|p| redactor.redact_all(p)),
                        ..step
                    })
                    .collect();
                self.record_display(recorder, Kind::AcpPlan(AcpPlanEvent { steps }));
            }
            SessionEvent::Notice { text } => {
                self.record_display(
                    recorder,
                    Kind::Notice {
                        text: redactor.redact_all(&text),
                    },
                );
            }
            SessionEvent::MessageContent {
                role: MessageRole::Agent | MessageRole::Thought,
                content,
            } => {
                // The prose before it shows before it, the prose after it after it.
                let tail_thought = thought_redactor.release();
                self.push_thought(&tail_thought, recorder);
                let tail_text = text_redactor.release();
                self.push_text(&tail_text, recorder);
                self.flush_prose_segment(recorder);
                self.record_display(
                    recorder,
                    Kind::AcpContent {
                        content: content_block(content, redactor),
                    },
                );
            }
            SessionEvent::NewMessage {
                role: MessageRole::Agent,
            } => {
                // Another message of the agent's: its text never runs into the one before.
                let tail_text = text_redactor.flush();
                self.push_text(&tail_text, recorder);
                self.flush_prose_segment(recorder);
            }
            // Session state is not conversation: the session's follower keeps it.
            SessionEvent::UserMessageChunk { .. }
            | SessionEvent::MessageContent {
                role: MessageRole::User,
                ..
            }
            | SessionEvent::NewMessage { .. }
            | SessionEvent::ConfigOptionsUpdated { .. }
            | SessionEvent::ModeChanged { .. }
            | SessionEvent::CommandsUpdated { .. }
            | SessionEvent::UsageUpdated { .. }
            | SessionEvent::TitleUpdated { .. } => {}
        }
    }
}

/// Persist the typed replay with the same display projection as a live ACP turn.
pub(crate) fn record_replay(
    owner: &artifactize_chat_client::platform::Owner,
    id: &SessionId,
    name: &str,
    history: Vec<SessionEvent>,
    truncated: bool,
) -> Result<usize, String> {
    let redactor = crate::inventory(owner.state()).stream();
    let mut events = history.into_iter().peekable();
    let mut send = 0;
    while events.peek().is_some() || (send == 0 && truncated) {
        send += 1;
        // One user message: its chunks up to the next event of another kind or the start of
        // the user's next message.
        let mut user = String::new();
        let mut attachments = Vec::new();
        let mut attached = 0;
        if matches!(
            events.peek(),
            Some(SessionEvent::NewMessage {
                role: MessageRole::User
            })
        ) {
            events.next();
        }
        while let Some(event) = events.next_if(is_user_event) {
            match event {
                SessionEvent::UserMessageChunk { text } => user.push_str(&text),
                SessionEvent::MessageContent { content, .. } => {
                    let content = content_block(content, &redactor);
                    attached += attachment_bytes(&content);
                    if attachments.len() < PROMPT_ATTACHMENTS && attached <= PROMPT_MEDIA_BYTES {
                        attachments.push(content);
                    }
                }
                _ => unreachable!("only a user message's chunks"),
            }
        }
        let mut recorder = Recorder::chat(owner, id, send)?;
        recorder.event(Kind::Send(agent::session::Send {
            text: Some(user.clone()),
            engine: Some(name.into()),
            attachments,
            ..Default::default()
        }));
        if !user.is_empty() {
            recorder.message(1, &Message::user(user), false);
        }
        let mut display = TurnAccumulator::new(name.to_owned());
        let (mut text, mut thoughts) = (redactor.clone(), redactor.clone());
        while events
            .peek()
            .is_some_and(|event| !is_user_event(event) && !starts_user_message(event))
        {
            let event = events.next().expect("peeked replay event");
            display.apply_event(event, &redactor, &mut text, &mut thoughts, &mut recorder);
        }
        display.flush_all(&mut text, &mut thoughts, &mut recorder);
        if truncated && events.peek().is_none() {
            recorder.event(Kind::Notice {
                text: "Only a bounded portion of the agent’s saved history could be shown.".into(),
            });
        }
        recorder.event(Kind::Answer(agent::session::Answer::Completed(
            display.answer,
        )));
        recorder.check_saved()?;
    }
    Ok(send)
}

/// A chunk of the user's message.
fn is_user_event(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::UserMessageChunk { .. }
            | SessionEvent::MessageContent {
                role: MessageRole::User,
                ..
            }
    )
}

fn starts_user_message(event: &SessionEvent) -> bool {
    matches!(
        event,
        SessionEvent::NewMessage {
            role: MessageRole::User
        }
    )
}

/// The bytes an attachment holds, as its bounds count them.
fn attachment_bytes(content: &client::ContentBlock) -> usize {
    use client::ContentBlock::*;
    match content {
        Image { data, .. } | Audio { data, .. } => data.as_ref().map_or(0, String::len),
        Resource { text, blob, .. } => {
            text.as_ref().map_or(0, String::len) + blob.as_ref().map_or(0, String::len)
        }
        Text { text, .. } => text.len(),
        ResourceLink(link) => link.uri.len(),
    }
}

/// The attachments a sent message keeps, or why it cannot be sent: within the prompt's bounds,
/// every file's text redacted as the message's own text is, every link and medium whole. Media
/// cannot be redacted, so one that holds a saved secret is refused rather than sent or stored.
pub(crate) fn accepted_attachments(
    attachments: Vec<client::ContentBlock>,
    redactor: &StreamRedactor,
) -> Result<Vec<client::ContentBlock>, String> {
    let edge: Vec<_> = attachments.into_iter().map(edge_block).collect();
    let every = super::PromptCapabilities {
        image: true,
        audio: true,
        embedded_context: true,
    };
    check_prompt_attachments(&edge, every, "The agent", redactor)?;
    Ok(edge
        .into_iter()
        .map(|block| match content_block(block, redactor) {
            client::ContentBlock::Image {
                mime_type, data, ..
            } => client::ContentBlock::Image {
                mime_type,
                data,
                uri: None,
            },
            block => block,
        })
        .collect())
}

/// A Chat content block as the adapter sends it.
fn edge_block(block: client::ContentBlock) -> super::ContentBlock {
    use super::ContentBlock as Edge;
    use client::ContentBlock;
    match block {
        ContentBlock::Text { text, truncated } => Edge::Text { text, truncated },
        ContentBlock::Image {
            mime_type,
            data,
            uri,
        } => Edge::Image {
            mime_type,
            data,
            uri,
        },
        ContentBlock::Audio { mime_type, data } => Edge::Audio { mime_type, data },
        ContentBlock::ResourceLink(link) => Edge::ResourceLink(ToolLink {
            uri: link.uri,
            label: link.label,
        }),
        ContentBlock::Resource {
            uri,
            mime_type,
            text,
            blob,
            truncated,
        } => Edge::Resource {
            uri,
            mime_type,
            text,
            blob,
            truncated,
        },
    }
}

/// The chosen modes, by option ID.
fn chosen_modes(chosen: &[ConfigSelection]) -> impl Iterator<Item = &ConfigSelection> {
    chosen
        .iter()
        .filter(|selection| selection.category == Some(ConfigCategory::Mode))
}

/// Whether every mode the user chose is still current in `options`: an agent may drop or change
/// one mid-turn, and the turn never goes on under another mode.
fn chosen_modes_stand(chosen: &[ConfigSelection], options: &[ConfigOption]) -> Result<(), Problem> {
    for selection in chosen_modes(chosen) {
        let actual = options
            .iter()
            .find(|option| option.id == selection.id && option.category == ConfigCategory::Mode)
            .map(|option| option.current_value.clone());
        if actual.as_deref() != Some(selection.value.as_str()) {
            return Err(Problem::ModeMismatch {
                requested: selection.value.clone(),
                actual,
            });
        }
    }
    Ok(())
}

/// Whether the mode the agent reports switching to is the one the user chose, if they chose one.
fn chosen_mode_is(chosen: &[ConfigSelection], mode_id: &str) -> Result<(), Problem> {
    match chosen_modes(chosen).next() {
        Some(selection) if selection.value != mode_id => Err(Problem::ModeMismatch {
            requested: selection.value.clone(),
            actual: (!mode_id.is_empty()).then(|| mode_id.to_owned()),
        }),
        _ => Ok(()),
    }
}

fn redact_locations(
    locations: Vec<artifactize_acp::ToolLocation>,
    redactor: &StreamRedactor,
) -> Vec<ToolLocation> {
    locations
        .into_iter()
        .map(|location| ToolLocation {
            path: redactor.redact_all(&artifactize_acp::platform::path_text(&location.path)),
            line: location.line,
        })
        .collect()
}

/// The agent's tool content as Chat keeps it, redacted again with Chat's own secrets: text is
/// redacted, a URI or media that names a secret is left out whole.
fn tool_content(
    content: Vec<artifactize_acp::ToolContent>,
    redactor: &StreamRedactor,
) -> Vec<client::ToolContent> {
    use artifactize_acp::ToolContent as EdgeContent;
    let text = |text: String| redactor.redact_all(&text);
    content
        .into_iter()
        .map(|item| match item {
            EdgeContent::Content { content } => client::ToolContent::Content {
                content: content_block(content, redactor),
            },
            EdgeContent::Diff(diff) => client::ToolContent::Diff(redact_diff(diff, redactor)),
            EdgeContent::Terminal { terminal_id } => client::ToolContent::Terminal {
                terminal_id: text(terminal_id),
                output: String::new(),
                truncated: false,
            },
        })
        .collect()
}

/// One content block as Chat keeps it, redacted again with Chat's own secrets: text is
/// redacted, a URI or media that names a secret is left out whole.
fn content_block(
    content: artifactize_acp::ContentBlock,
    redactor: &StreamRedactor,
) -> client::ContentBlock {
    use artifactize_acp::ContentBlock as Edge;
    use client::ContentBlock;
    let text = |text: String| redactor.redact_all(&text);
    let whole = |value: String| (redactor.redact_all(&value) == value).then_some(value);
    match content {
        Edge::Text { text: t, truncated } => ContentBlock::Text {
            text: text(t),
            truncated,
        },
        Edge::Image {
            mime_type,
            data,
            uri,
        } => ContentBlock::Image {
            mime_type: text(mime_type),
            data: data.and_then(whole),
            uri: uri.and_then(whole),
        },
        Edge::Audio { mime_type, data } => ContentBlock::Audio {
            mime_type: text(mime_type),
            data: data.and_then(whole),
        },
        Edge::ResourceLink(link) => ContentBlock::ResourceLink(client::Link {
            label: link.label.map(text),
            uri: whole(link.uri).unwrap_or_default(),
        }),
        Edge::Resource {
            uri,
            mime_type,
            text: body,
            blob,
            truncated,
        } => ContentBlock::Resource {
            uri: whole(uri).unwrap_or_default(),
            mime_type: mime_type.map(text),
            text: body.map(text),
            blob: blob.and_then(whole),
            truncated,
        },
    }
}

fn redact_diff(diff: artifactize_acp::ToolDiff, redactor: &StreamRedactor) -> client::ToolDiff {
    let half = super::transport::DIFF_BYTES / 2;
    let (old_text, old_trunc) = match diff.old_text.as_deref() {
        Some(t) => {
            let redacted = redactor.redact_all(t);
            let (bounded, trunc) = bound_text(&redacted, half);
            (Some(bounded), trunc)
        }
        None => (None, false),
    };
    let redacted_new = redactor.redact_all(&diff.new_text);
    let (new_text, new_trunc) = bound_text(
        &redacted_new,
        super::transport::DIFF_BYTES.saturating_sub(half),
    );
    client::ToolDiff {
        path: redactor.redact_all(&artifactize_acp::platform::path_text(&diff.path)),
        old_text,
        new_text,
        truncated: diff.truncated || old_trunc || new_trunc,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use artifactize_acp::{PermissionOption, PermissionOptionKind::*};

    #[test]
    fn only_always_choices_disclose_possible_agent_persistence() {
        let reported = [AllowOnce, RejectOnce, AllowAlways, RejectAlways]
            .into_iter()
            .enumerate()
            .map(|(i, kind)| PermissionOption {
                option_id: i.to_string(),
                name: "Current request".into(),
                kind,
            })
            .collect();
        let redactor = StreamRedactor::new(Vec::<String>::new());
        let (options, _) = display_permission_options(reported, &redactor);
        assert_eq!(
            options
                .iter()
                .map(|option| option.persists_in_agent_settings)
                .collect::<Vec<_>>(),
            [false, false, true, true]
        );
    }
}
