//! An Artifact's own Human tools in a branch's worktree as it is now, run from its Detail
//! without a review: the library's [`ArtifactDeclarations`] lists them and runs one. Nobody
//! claims anything and nothing is recorded; what a run prints reaches the Artifact's Tool log.
//! The graph's compact site lookup locates the live declarations for the requested scope.
use crate::{
    App, Failure,
    browse::BranchKey,
    human::{Notice, ToolView},
    ids::JobId,
};
use artifactize_core::{
    config::{SiteIndex, ToolName},
    monitor::live::Place,
    review::{self, ArtifactDeclarations, Outcome, log::Key},
    types::ArtifactName,
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::OnceCell;

type IndexRead = Arc<OnceCell<Arc<SiteIndex>>>;

/// Verify can show Detail without opening Current. Keep a site index for at most its latest
/// worktree, and share the cold read with other Details requesting it.
#[derive(Default)]
pub struct Sites(Mutex<Option<(PathBuf, IndexRead)>>);

impl Sites {
    async fn read(&self, workspace: &Path) -> Result<Arc<SiteIndex>, Failure> {
        let cell = {
            let mut latest = self.0.lock().expect("tool sites lock");
            if latest.as_ref().is_none_or(|(path, _)| path != workspace) {
                *latest = Some((workspace.to_path_buf(), Arc::default()));
            }
            latest.as_ref().expect("set above").1.clone()
        };
        let workspace = workspace.to_owned();
        cell.get_or_try_init(|| async {
            crate::failure::joined(
                tokio::task::spawn_blocking(move || SiteIndex::read(&workspace)).await,
            )?
            .map(Arc::new)
            .map_err(|error| Failure::Read(error.to_string()))
        })
        .await
        .cloned()
    }
}

async fn declarations(
    app: &App,
    place: &Place,
    workspace: &Path,
    artifact: &ArtifactName,
) -> Result<ArtifactDeclarations, Failure> {
    let sites = match app.currents.shown(place) {
        Ok(shown) => shown.current.sites.clone(),
        Err(_) => app.sites.read(workspace).await?,
    };
    let (workspace, artifact) = (workspace.to_owned(), artifact.clone());
    crate::failure::joined(
        tokio::task::spawn_blocking(move || {
            ArtifactDeclarations::read_indexed(&workspace, &artifact, &sites)
        })
        .await,
    )?
    .map_err(|error| match error {
        artifactize_core::config::ScopeReadError::Moved { name, .. } => {
            Failure::Missing(format!("{name} is not declared in this worktree now."))
        }
        other => Failure::Read(other.to_string()),
    })
}

fn artifact_name(artifact: &str) -> Result<ArtifactName, Failure> {
    artifact.parse().map_err(Failure::Missing)
}

/// The Human tools Artifact `artifact` declares in `branch`'s worktree as it is now, with
/// what running each does.
#[tauri::command]
#[specta::specta]
pub async fn artifact_tools(
    app: tauri::State<'_, App>,
    branch: BranchKey,
    artifact: String,
) -> Result<Vec<ToolView>, Failure> {
    let artifact = artifact_name(&artifact)?;
    let workspace = app.current_workspace(&branch).await?;
    let listed = declarations(&app, &branch.to_place(), &workspace, &artifact)
        .await?
        .tools()
        .map_err(Failure::Read)?;
    Ok(listed
        .into_iter()
        .map(|(tool, resolved)| ToolView {
            action: tool.action(resolved.as_ref()),
            error: resolved.and_then(Result::err),
            operation: tool.operation().to_owned(),
            artifact: tool.artifact.to_string(),
            name: tool.name.to_string(),
            kind: crate::human::kind(tool.kind),
            description: tool.description,
        })
        .collect())
}

/// Run tool `tool` of Artifact `artifact` at once in `branch`'s worktree; job number `job`
/// cancels it. What it prints arrives as [`crate::human::log::HumanToolLog`] events keyed by
/// the Artifact; a launch tool answers at once and its program's output keeps arriving until
/// it exits.
#[tauri::command]
#[specta::specta]
pub async fn artifact_tool_run(
    app: tauri::State<'_, App>,
    caller: crate::human::Caller,
    branch: BranchKey,
    artifact: String,
    tool: String,
    job: JobId,
) -> Result<Notice, Failure> {
    let artifact = artifact_name(&artifact)?;
    let tool: ToolName = tool.parse().map_err(Failure::Missing)?;
    let work = app.human.start_artifact(caller, job)?;
    let workspace = work.prepare(app.current_workspace(&branch)).await?;
    let place = branch.to_place();
    let declarations = declarations(&app, &place, &workspace, &artifact).await;
    // Its run is named as its button is, by the toolset's name; an unknown one by what was asked.
    let operation = declarations
        .as_ref()
        .ok()
        .and_then(|declarations| declarations.tools().ok())
        .and_then(|tools| tools.into_iter().find(|(each, _)| each.name == tool))
        .map_or_else(|| tool.to_string(), |(each, _)| each.fqn.to_string());
    let run = app.human.log().start(
        Key::Artifact {
            repo: workspace.clone(),
            branch: place.clone(),
            artifact: artifact.clone(),
        },
        &operation,
        artifact.as_str(),
    );
    let result = match declarations {
        Ok(declarations) => {
            declarations
                .run_tool(&place, &tool, work.cancel.clone(), run)
                .await
        }
        Err(error) => {
            run.end(review::log::End::Failed(error.to_string()));
            Err(error.to_string())
        }
    };
    let mut outcome = Outcome::Ran {
        tool,
        claimed: None,
        result,
    };
    let mut notice: Notice = outcome.notice().into();
    notice.viewer = crate::viewer::launch(
        &app,
        &mut outcome,
        crate::viewer::Source::Artifact(place),
        work,
    )?;
    Ok(notice)
}
