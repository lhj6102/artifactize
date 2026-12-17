//! Human review: the facts and lifecycle jobs every interface shares.

mod detail;
mod draft;
mod read;
mod runs;
pub mod search;

/// The Tool log every review interface shows; see [`log::Sink`].
pub use crate::{human::Submission, store::HumanClaim, tools::human::log};
pub use detail::{Stage, meta, outcome_text, shared, stage, technical, technical_with_waiting};
pub use draft::{
    Draft, DraftEdit, EMPTY_ISSUE, ISSUE_CHANGED, Point, Readiness, append_point, edit_draft,
    read_draft, remove_point,
};
pub use read::{Review, claim_is_current, read, request, resolve};
pub use runs::Runs;

use crate::{
    config::{HumanToolKind, ToolName},
    human,
    store::Request,
    tools::human::{CommandLine, Content, ToolResult},
    types::RequestId,
};
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

/// The exact Verify Run and eval node behind a review receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub run: crate::types::RunId,
    pub node: crate::monitor::NodeId,
}

impl From<&Request> for Target {
    fn from(request: &Request) -> Self {
        Self {
            run: request.run_id.clone(),
            node: crate::monitor::NodeId::eval(request.eval_id.clone()),
        }
    }
}

/// The refusal for reviewing a request nobody claimed.
pub const CLAIM_FIRST: &str = "Claim this request before reviewing it.";
/// The refusal for releasing a claim that is not this reviewer's.
pub const NOT_CLAIMED: &str = "The request is not claimed.";

/// What `reviewer` may do with the request now: its id and whether nobody holds the claim
/// yet, or why it is read-only (loading, settled, claimed by someone else). Every interface
/// asks this, so they refuse alike.
pub fn actionable(
    view: Option<&crate::store::RequestView>,
    reviewer: &crate::types::ReviewerId,
) -> Result<(RequestId, bool), String> {
    let view = view.ok_or("The request is still loading.")?;
    if !view.request.status().is_human_wait() {
        return Err(format!(
            "The request is {}; there is nothing to review.",
            view.request.status()
        ));
    }
    match &view.claim {
        Some(claim) if &claim.reviewer != reviewer => Err(format!(
            "Claimed by {}; read-only for {}.",
            claim.reviewer, reviewer
        )),
        claim => Ok((view.request.id.clone(), claim.is_none())),
    }
}

/// The refusal for choosing a verdict, running a tool or submitting, as the reviewer sees it:
/// only the claimant reviews, and a claim is always the explicit one.
pub fn review_refusal(
    view: Option<&crate::store::RequestView>,
    reviewer: &crate::types::ReviewerId,
) -> Option<String> {
    match actionable(view, reviewer) {
        Ok((_, false)) => None,
        Ok((_, true)) | Err(_) => Some(CLAIM_FIRST.into()),
    }
}

/// The refusal for releasing: only a claim of this reviewer is released.
pub fn release_refusal(
    view: Option<&crate::store::RequestView>,
    reviewer: &crate::types::ReviewerId,
) -> Option<String> {
    match actionable(view, reviewer) {
        Ok((_, false)) => None,
        Ok((_, true)) => Some(NOT_CLAIMED.into()),
        Err(error) => Some(error),
    }
}

/// The answer a review submits: explicit fields or the shared draft at submission time.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    Explicit(Submission),
    /// Legacy input may settle only when no saved form would be discarded.
    ExplicitWithoutDraft(Submission),
    SavedDraft,
    /// Captured after earlier edits reached storage; checked again atomically at settlement.
    PreparedDraft(Draft),
}

/// Lifecycle work with owned inputs, so the screen keeps drawing while it runs.
#[derive(Debug, Clone, PartialEq)]
pub enum Job {
    /// Explicit claim for an embedded single-request review.
    Claim { id: RequestId },
    /// Claim first when `claim`, then run the tool.
    Run {
        id: RequestId,
        tool: ToolName,
        claim: bool,
    },
    /// Claim first when `claim`, then submit and publish like `request submit`.
    Submit {
        id: RequestId,
        answer: Answer,
        claim: bool,
    },
    /// Release the reviewer's remaining claims; quit afterwards when `quit`.
    Release { ids: Vec<RequestId>, quit: bool },
}

#[derive(Debug)]
pub enum Outcome {
    Claimed {
        result: Result<(HumanClaim, bool), String>,
    },
    /// Publishing failed after settlement; never offer to submit the verdict twice.
    SavedLocally {
        request: Box<Request>,
        error: String,
    },
    Ran {
        tool: ToolName,
        claimed: Option<HumanClaim>,
        result: Result<ToolResult, String>,
    },
    Submitted {
        id: RequestId,
        claimed: Option<HumanClaim>,
        result: Result<Box<Request>, String>,
    },
    Released {
        ids: Vec<RequestId>,
        quit: bool,
        /// Request IDs whose release failed, with the error.
        failed: Vec<(RequestId, String)>,
    },
}

impl Outcome {
    /// What the review tells the reviewer about the outcome, and whether it is an error.
    pub fn notice(&self) -> (String, bool) {
        match self {
            Self::SavedLocally { error, .. } => (error.clone(), true),
            Self::Claimed { result: Ok(_) } => (
                "Claimed. Fill GREEN or RED fields, then Submit.".into(),
                false,
            ),
            Self::Claimed { result: Err(error) } => (error.clone(), true),
            Self::Ran { tool, result, .. } => {
                let launched = Content::Launch { launched: true };
                match result {
                    Ok(result) if result.is_error() => (
                        format!("{tool} failed; a tool error is not a verdict."),
                        true,
                    ),
                    Ok(result) if result.content().contains(&launched) => {
                        (format!("{tool} launched."), false)
                    }
                    Ok(_) => (format!("{tool} finished."), false),
                    Err(_) => (format!("{tool} did not run."), true),
                }
            }
            Self::Submitted {
                result: Ok(request),
                ..
            } => (
                format!(
                    "Submitted {} for {} ({}).",
                    request.status(),
                    request.eval_id,
                    request.id
                ),
                false,
            ),
            Self::Submitted {
                result: Err(error), ..
            } => (error.clone(), true),
            Self::Released { failed, .. } if failed.is_empty() => ("Claim released.".into(), false),
            Self::Released { failed, .. } => {
                let lines = failed.iter().map(|(id, error)| format!("{id}: {error}"));
                (lines.collect::<Vec<_>>().join("\n"), true)
            }
        }
    }
}

/// A declared Human tool as the saved definition records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    pub name: ToolName,
    /// Its name as its toolset declares it: `release.notes`.
    pub fqn: crate::config::ToolFqn,
    /// The Artifact that declares the tool.
    pub artifact: crate::types::ArtifactName,
    pub kind: HumanToolKind,
    pub description: String,
    pub declared: Runs,
}

impl Tool {
    /// Its name as a person reads it: the toolset's `release.notes`, whatever Artifact
    /// composes it.
    pub fn operation(&self) -> &str {
        self.fqn.as_str()
    }

    /// What running the tool does, as the Tools pane shows it: a command's resolved line once
    /// `resolved` is known, else its declaration; a builtin's action on its logical target.
    pub fn action(&self, resolved: Option<&Result<CommandLine, String>>) -> String {
        match (&self.declared, resolved) {
            (Runs::Command(_), Some(Ok(command))) => {
                let program = crate::platform::path_text(std::path::Path::new(&command.program));
                let words = std::iter::once(program).chain(command.shown_args.iter().cloned());
                let words: Vec<_> = words.collect();
                format!("$ {}", shell(words.iter().map(String::as_str)))
            }
            (declared, _) => declared.line(),
        }
    }

    /// The preview for the host that will run this tool. Browser confirmation shows argv
    /// boundaries (even empty arguments or embedded newlines) and the working directory;
    /// the browser sends none of those values back to start the job.
    pub fn action_for(&self, resolved: Option<&Resolved>, log: &log::Sink) -> String {
        if !log.in_browser() {
            return self.action(resolved);
        }
        match (&self.declared, resolved) {
            (Runs::Command(_), Some(Ok(command))) => {
                let program = crate::platform::path_text(std::path::Path::new(&command.program));
                let cwd = crate::platform::path_text(&command.cwd);
                format!(
                    "Command: {program:?}\nArguments: {:?}\nWorking directory: {cwd:?}",
                    command.shown_args
                )
            }
            (Runs::Graph, _) => "Open the current Artifact Graph in Verify".into(),
            (Runs::Viewer, _) => format!("Open {} with {}", self.artifact, self.operation()),
            _ => self.action(resolved),
        }
    }
}

impl Job {
    /// Carry out the job through the `human` lifecycle API, as `request` does; every UI runs
    /// its Human actions through here. A tool run logs to `log` from its start line to its end,
    /// failures included; a launched program's output keeps arriving after the job returns.
    pub async fn run(
        self,
        state: PathBuf,
        reviewer: crate::types::ReviewerId,
        cancel: CancellationToken,
        log: log::Sink,
    ) -> Outcome {
        self.run_in(state, reviewer, cancel, log, None).await
    }

    #[doc(hidden)]
    pub async fn run_in(
        self,
        state: PathBuf,
        reviewer: crate::types::ReviewerId,
        cancel: CancellationToken,
        log: log::Sink,
        caller_env: Option<&std::collections::BTreeMap<std::ffi::OsString, std::ffi::OsString>>,
    ) -> Outcome {
        match self {
            Job::Claim { id } => {
                let result = async {
                    let cancelled = || "Review action cancelled.".to_owned();
                    let (receipts, _) = tokio::select! {
                        biased;
                        () = cancel.cancelled() => return Err(cancelled()),
                        opened = human::open(&state, &id) => opened?,
                    };
                    let result = if cancel.is_cancelled() {
                        Err(cancelled())
                    } else {
                        human::claim_acquisition(&receipts, &id, &reviewer).await
                    };
                    let closed = receipts.close().await;
                    result.and_then(|claim| closed.map(|()| claim))
                }
                .await;
                Outcome::Claimed { result }
            }
            Job::Run {
                id,
                tool,
                claim: first,
            } => {
                let mut claimed = None;
                // The entry names the tool as the saved request declares it.
                let declared = request(&state, &id).await.ok().and_then(|view| {
                    tools(&view.request)
                        .into_iter()
                        .find(|declared| declared.name == tool)
                });
                let run = match &declared {
                    Some(declared) => {
                        log.start(&id, declared.operation(), declared.artifact.as_str())
                    }
                    None => log.start(&id, tool.as_str(), ""),
                };
                let result = async {
                    let (receipts, _) = match human::open(&state, &id).await {
                        Ok(opened) => opened,
                        Err(error) => {
                            run.end(log::End::Failed(error.clone()));
                            return Err(error);
                        }
                    };
                    let result = async {
                        if first {
                            match human::claim(&receipts, &id, &reviewer).await {
                                Ok(claim) => claimed = Some(claim),
                                Err(error) => {
                                    run.end(log::End::Failed(error.clone()));
                                    return Err(error);
                                }
                            }
                        }
                        human::run_human_tool(&receipts, &id, &reviewer, &tool, cancel, run).await
                    }
                    .await;
                    let closed = receipts.close().await;
                    result.and_then(|result| closed.map(|()| result))
                }
                .await;
                Outcome::Ran {
                    tool,
                    claimed,
                    result,
                }
            }
            Job::Submit {
                id,
                answer,
                claim: first,
            } => {
                let mut claimed = None;
                let result = async {
                    if first {
                        let (receipts, _) = human::open(&state, &id).await?;
                        let result = human::claim(&receipts, &id, &reviewer).await;
                        let closed = receipts.close().await;
                        claimed = Some(result.and_then(|claim| closed.map(|()| claim))?);
                    }
                    match answer {
                        Answer::Explicit(result) => {
                            human::submit_and_publish_in(
                                &state, &id, &reviewer, &result, cancel, caller_env,
                            )
                            .await
                        }
                        Answer::ExplicitWithoutDraft(result) => {
                            human::publish_explicit_without_draft_in(
                                &state, &id, &reviewer, &result, cancel, caller_env,
                            )
                            .await
                        }
                        Answer::SavedDraft => {
                            human::publish_saved_draft_in(
                                &state, &id, &reviewer, None, cancel, caller_env,
                            )
                            .await
                        }
                        Answer::PreparedDraft(draft) => {
                            human::publish_saved_draft_in(
                                &state,
                                &id,
                                &reviewer,
                                Some(draft),
                                cancel,
                                caller_env,
                            )
                            .await
                        }
                    }
                    .map(Box::new)
                }
                .await;
                if let Err(error) = &result
                    && let Ok(view) = request(&state, &id).await
                    && matches!(
                        view.request.status(),
                        crate::types::RequestStatus::Green | crate::types::RequestStatus::Red
                    )
                    && view.execution.as_ref().is_some_and(|execution| {
                        execution.reviewer.as_deref() == Some(reviewer.as_str())
                    })
                {
                    return Outcome::SavedLocally {
                        request: Box::new(std::sync::Arc::unwrap_or_clone(view.request)),
                        error: error.clone(),
                    };
                }
                Outcome::Submitted {
                    id,
                    claimed,
                    result,
                }
            }
            Job::Release { ids, quit } => {
                let mut failed = Vec::new();
                for id in &ids {
                    let release = async {
                        let check = || {
                            if cancel.is_cancelled() {
                                Err("Review action cancelled.".to_owned())
                            } else {
                                Ok(())
                            }
                        };
                        check()?;
                        // Settled requests and claims released elsewhere leave nothing to release.
                        let view = request(&state, id).await?;
                        if view.claim.is_none_or(|claim| claim.reviewer != reviewer) {
                            return Ok(());
                        }
                        check()?;
                        let (receipts, _) = human::open(&state, id).await?;
                        let result = match check() {
                            Ok(()) => human::unclaim(&receipts, id, &reviewer).await.map(drop),
                            Err(error) => Err(error),
                        };
                        let closed = receipts.close().await;
                        result.and(closed)
                    };
                    if let Err(error) = release.await {
                        failed.push((id.clone(), error));
                    }
                }
                Outcome::Released { ids, quit, failed }
            }
        }
    }
}

/// The request's instruction with the Artifacts it names, each with its path as its Human
/// definition recorded it.
pub fn instruction(request: &Request) -> crate::scope::Instruction {
    let recorded = request
        .human_definition
        .as_ref()
        .and_then(|definition| definition.artifacts.value());
    crate::scope::Instruction::saved(
        request.payload.instruction(),
        request.references.values(),
        |name| {
            recorded
                .and_then(|artifacts| artifacts.get(name))
                .and_then(crate::store::definitions::Artifact::shown_path)
        },
    )
}

/// Declared Human tools in the eval scope, named like the registry.
pub fn tools(request: &Request) -> Vec<Tool> {
    request
        .human_definition
        .as_ref()
        .and_then(|definition| definition.artifacts.value())
        .map(declared)
        .unwrap_or_default()
}

/// The command line a tool would run, or why it cannot be resolved.
pub type Resolved = Result<CommandLine, String>;

/// One Artifact's declarations in a workspace as it is now: its own and those of the Artifacts
/// it composes, and nothing else. Its own Human tools are listed and run from them, for no
/// review: no request, claim or Run is involved.
pub struct ArtifactDeclarations {
    config: crate::config::RepoConfig,
    artifact: crate::types::ArtifactName,
}

impl ArtifactDeclarations {
    /// Read Artifact `artifact`'s declarations in the workspace at `repo`, where `site` (from
    /// [`crate::config::read_sites`]) says it is declared. A site that no longer declares it
    /// is [`crate::config::ScopeReadError::Moved`].
    pub fn read(
        repo: &std::path::Path,
        artifact: &crate::types::ArtifactName,
        site: &crate::config::Site,
    ) -> Result<Self, crate::config::ScopeReadError> {
        Ok(Self {
            config: crate::config::read_artifact_scope(repo, artifact, site)?,
            artifact: artifact.clone(),
        })
    }

    /// Resolve the Artifact and its composed tools from the graph's known sites. Refresh the
    /// index only if the live declaration no longer fits the recorded scope.
    pub fn read_indexed(
        repo: &std::path::Path,
        artifact: &crate::types::ArtifactName,
        index: &crate::config::SiteIndex,
    ) -> Result<Self, crate::config::ScopeReadError> {
        let read = |index: &crate::config::SiteIndex| {
            index.subset(
                repo,
                [artifact.clone()],
                crate::config::Evals::None,
                &crate::config::lang::process_environment,
            )
        };
        let config = match read(index) {
            Ok(config) => config,
            Err(_) => {
                let refreshed = crate::config::SiteIndex::read(repo)?;
                if refreshed.site(artifact).is_none() {
                    return Err(crate::config::ScopeReadError::Moved {
                        name: artifact.clone(),
                        path: index
                            .site(artifact)
                            .map_or_else(|| repo.to_owned(), crate::config::Site::declaration_path),
                    });
                }
                read(&refreshed)?
            }
        };
        Ok(Self {
            config,
            artifact: artifact.clone(),
        })
    }

    /// The Human tools the Artifact itself declares, named like the registry, each with the
    /// command line it would run (a builtin has none).
    pub fn tools(&self) -> Result<Vec<(Tool, Option<Resolved>)>, String> {
        let registry = crate::tools::human::Registry::for_artifact(&self.config, &self.artifact)?;
        let artifact = &self.config.artifacts[&self.artifact];
        let mut tools: Vec<_> = artifact
            .views
            .human_tools
            .iter()
            .map(|(operation, declaration)| {
                let name: ToolName = operation.published(&self.artifact);
                let command = registry.is_command(&name).then(|| registry.command(&name));
                let tool = Tool {
                    name,
                    fqn: operation.clone(),
                    artifact: self.artifact.clone(),
                    kind: declaration.kind(),
                    description: declaration
                        .description()
                        .replace("{artifactName}", self.artifact.as_str()),
                    declared: Runs::declared(&self.config.artifacts, &self.artifact, declaration),
                };
                (tool, command)
            })
            .collect();
        tools.sort_by(|(a, _), (b, _)| a.name.cmp(&b.name));
        Ok(tools)
    }

    /// Run tool `tool` of the Artifact at once. Its output reaches `run`'s Tool log; a
    /// launched program's keeps arriving until it exits. Check the requested checkout after
    /// resolving the tool. A refusal ends the run with it.
    pub async fn run_tool(
        &self,
        checkout: &crate::monitor::live::Place,
        tool: &ToolName,
        cancel: CancellationToken,
        run: log::Run,
    ) -> Result<ToolResult, String> {
        let artifact = &self.artifact;
        let registry = match crate::tools::human::Registry::for_artifact(&self.config, artifact) {
            Ok(registry) => registry,
            Err(error) => {
                run.end(log::End::Failed(error.clone()));
                return Err(error);
            }
        };
        // Only the Artifact's own tools: one of a child it includes belongs to that child's Detail.
        if !registry
            .list()
            .any(|entry| &entry.name == tool && &entry.artifact_id == artifact)
        {
            let error = format!("{artifact} declares no Human tool {tool}.");
            run.end(log::End::Failed(error.clone()));
            return Err(error);
        }
        if let Err(error) = checkout.checked_workspace(self.config.root.clone()).await {
            run.end(log::End::Failed(error.clone()));
            return Err(error);
        }
        Ok(registry.call_logged(tool, cancel, run).await)
    }
}

/// The Human tools `artifacts` declare, named like the registry, sorted by name.
fn declared(
    artifacts: &std::collections::BTreeMap<
        crate::types::ArtifactName,
        crate::store::definitions::Artifact,
    >,
) -> Vec<Tool> {
    use crate::store::definitions::HumanTool;
    let mut tools: Vec<_> = artifacts
        .iter()
        .flat_map(|(id, artifact)| {
            artifact
                .views
                .value()
                .and_then(|views| views.human_tools.value())
                .into_iter()
                .flatten()
                .map(move |(operation, tool)| {
                    let (kind, description) = match tool {
                        HumanTool::Command(tool) => (tool.kind, &tool.description),
                        HumanTool::Builtin(tool) => (tool.kind, &tool.description),
                        HumanTool::Viewer(tool) => (HumanToolKind::Viewer, &tool.description),
                    };
                    Tool {
                        name: operation.published(id),
                        fqn: operation.clone(),
                        artifact: id.clone(),
                        kind,
                        description: description.replace("{artifactName}", id.as_str()),
                        declared: Runs::parse(artifacts, id, tool),
                    }
                })
        })
        .collect();
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    tools
}

/// Words joined for an on-screen preview, double-quoted when a word has whitespace or a
/// quote of its own. This is a reading aid, not a shell command: it claims no single
/// shell's escaping rules, which differ between Unix shells and Windows's.
pub fn shell<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    let quote = |word: &str| {
        let plain = !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%{}".contains(c));
        if plain {
            word.to_owned()
        } else {
            format!("\"{}\"", word.replace('"', "\"\""))
        }
    };
    words.into_iter().map(quote).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
#[path = "review/tests/submission.rs"]
mod submission_tests;

#[cfg(test)]
#[path = "review/tests/artifact_tool.rs"]
mod artifact_tool_tests;

#[cfg(test)]
#[path = "review/tests/browser.rs"]
mod browser_tests;
