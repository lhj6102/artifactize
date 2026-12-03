//! A Run on its code, read-only: the definition files the Run read, as the library keeps them
//! with the Run, each `artf` and `eval` line with the Run's verdict from the shown snapshot
//! ([`monitor::code`]), and the explorer's folders and files lit by the evals declared there.
use std::sync::{Arc, Mutex};

use artifactize_core::{
    monitor::{NodeId, code},
    store::{self, definitions::Source},
    types::{ArtifactName, RunId},
};
use serde::Serialize;
use specta::Type;

use crate::{
    App, Failure,
    browse::PathKey,
    graph::{Light, Tally},
    ids::RunKey,
};

/// The code of the Run last read: a Run's code never changes, and a Run in progress is read
/// again for every new snapshot, so its files are read from the state once.
#[derive(Default)]
pub struct Saved(Mutex<Option<(RunId, Arc<Vec<Source>>)>>);

impl Saved {
    async fn sources(
        &self,
        state: &std::path::Path,
        run: &RunId,
    ) -> Result<Arc<Vec<Source>>, Failure> {
        if let Some((id, sources)) = self.0.lock().expect("the saved code lock").as_ref()
            && id == run
        {
            return Ok(sources.clone());
        }
        let sources = store::read_run_sources(state, run.as_str())
            .await
            .map_err(Failure::Read)?
            .ok_or_else(|| {
                Failure::Missing("This Run was saved before Runs kept their code.".into())
            })?;
        let sources = Arc::new(sources);
        *self.0.lock().expect("the saved code lock") = Some((run.clone(), sources.clone()));
        Ok(sources)
    }
}

/// A Run's code: the explorer's rows and the files they show.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RunCode {
    pub entries: Vec<CodeEntry>,
    /// In the explorer's order.
    pub files: Vec<CodeFile>,
}

/// A row of the explorer: a folder or a file.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CodeEntry {
    pub path: PathKey,
    /// Its last name.
    pub name: String,
    pub depth: u32,
    pub folder: bool,
    /// The first light of the evals declared in it or under it; none without any of the Run's.
    pub light: Option<Light>,
    pub tally: Option<Tally>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CodeFile {
    pub path: PathKey,
    pub text: String,
    /// The lines that declare something, by number.
    pub lines: Vec<CodeLine>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CodeLine {
    /// From 1, as in the file.
    pub number: u32,
    pub declares: CodeDeclares,
}

/// What a line declares, with the Run's verdict on it.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CodeDeclares {
    /// An `artf` binding; a macro call's line lists the evals the call expands to.
    #[serde(rename_all = "camelCase")]
    Artifact {
        /// The Artifact's node, whose Detail opens.
        node: String,
        name: String,
        light: Option<Light>,
        tally: Option<Tally>,
        made: Vec<CodeMark>,
    },
    /// An `eval` written for one Artifact.
    Eval { mark: CodeMark },
    /// An `eval` written in a macro, one for each Artifact the macro made.
    Shared {
        light: Option<Light>,
        tally: Option<Tally>,
        evals: Vec<CodeMark>,
    },
}

/// An eval and its verdict; none when the Run did not select it.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CodeMark {
    /// Its Artifact's node, whose Detail opens, and its own tab there.
    pub node: String,
    pub tab: String,
    /// `{Artifact} / {eval}`.
    pub name: String,
    pub verdict: Option<CodeVerdict>,
}

#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CodeVerdict {
    pub word: CodeWord,
    /// What its status says after its word, then its time; empty when the word says it all.
    pub detail: String,
}

/// The word a verdict is read by; each has its icon and colour.
#[derive(Debug, Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CodeWord {
    Green,
    Red,
    Error,
    Running,
    Human,
    Waiting,
    Blocked,
}

impl From<code::Word> for CodeWord {
    fn from(word: code::Word) -> Self {
        match word {
            code::Word::Green => Self::Green,
            code::Word::Red => Self::Red,
            code::Word::Error => Self::Error,
            code::Word::Running => Self::Running,
            code::Word::Human => Self::Human,
            code::Word::Waiting => Self::Waiting,
            code::Word::Blocked => Self::Blocked,
        }
    }
}

fn number(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn mark(mark: code::Mark) -> CodeMark {
    let id = mark.eval.to_string();
    let (artifact, eval) = id.split_once('/').expect("an eval id names its Artifact");
    let artifact: ArtifactName = artifact.parse().expect("an eval id's Artifact is a name");
    CodeMark {
        node: NodeId::artifact(artifact.clone()).to_string(),
        name: format!("{artifact} / {eval}"),
        tab: NodeId::eval(mark.eval).to_string(),
        verdict: mark.verdict.map(|verdict| CodeVerdict {
            word: verdict.word.into(),
            detail: verdict.detail,
        }),
    }
}

fn shown(code: code::Code) -> RunCode {
    RunCode {
        entries: code
            .entries
            .into_iter()
            .map(|entry| CodeEntry {
                name: entry
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                path: PathKey::new(&entry.path),
                depth: number(entry.depth),
                folder: entry.folder,
                light: entry.light.map(Light::from),
                tally: entry.tally.map(Tally::from),
            })
            .collect(),
        files: code
            .files
            .into_iter()
            .map(|file| CodeFile {
                path: PathKey::new(&file.path),
                text: file.text,
                lines: file
                    .lines
                    .into_iter()
                    .map(|line| CodeLine {
                        number: number(line.number),
                        declares: match line.declares {
                            code::Declares::Artifact {
                                name,
                                light,
                                tally,
                                made,
                            } => CodeDeclares::Artifact {
                                node: NodeId::artifact(name.clone()).to_string(),
                                name: name.to_string(),
                                light: light.map(Light::from),
                                tally: tally.map(Tally::from),
                                made: made.into_iter().map(mark).collect(),
                            },
                            code::Declares::Eval(eval) => CodeDeclares::Eval { mark: mark(eval) },
                            code::Declares::Shared {
                                light,
                                tally,
                                evals,
                            } => CodeDeclares::Shared {
                                light: light.map(Light::from),
                                tally: tally.map(Tally::from),
                                evals: evals.into_iter().map(mark).collect(),
                            },
                        },
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// The shown Run's code, lit by the shown snapshot.
#[tauri::command]
#[specta::specta]
pub async fn run_code(app: tauri::State<'_, App>, run: RunKey) -> Result<RunCode, Failure> {
    let run = run.into_inner();
    let selected = app.browse.selected(&run)?;
    let sources = app.code.sources(&app.launch.state, &run).await?;
    crate::failure::joined(
        tokio::task::spawn_blocking(move || {
            let environment = selected.run.run.definitions.environment();
            code::code(
                &sources,
                &environment,
                &selected.tree,
                time::OffsetDateTime::now_utc(),
            )
            .map(shown)
            .map_err(Failure::Read)
        })
        .await,
    )?
}
