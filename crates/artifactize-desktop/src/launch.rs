//! What the app was started for: the CLI's `monitor` and `review` options, and `graph`.
use crate::{App, Failure};
use serde::Serialize;
use specta::Type;
use std::{ffi::OsString, path::PathBuf};

/// What the Main area opens on; everything else stays reachable from the Pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// The branch of `--repo` with its last chip, or nothing chosen.
    Monitor,
    /// A waiting Human review: the one named, else the newest.
    Review,
    /// The Current of the branch of `--repo`.
    Graph,
}

#[derive(Debug, Clone)]
pub struct Launch {
    pub mode: Mode,
    pub state: PathBuf,
    /// `--repo` when given, canonical: its branch is selected and listed even before its first
    /// Run.
    pub repo: Option<PathBuf>,
    pub reviewer: artifactize_core::types::ReviewerId,
    /// `review REQUEST_ID`: the request to open first.
    pub request: Option<artifactize_core::types::RequestId>,
    /// Chat's own state directory when not the one beside `state`: a review tool session keeps
    /// its Chat, its daemon and its plugin configuration apart from the person's.
    pub chat_state: Option<PathBuf>,
}

/// The options as `artifactize monitor` and `artifactize review` take them, with their typed
/// values; the reviewer may follow either.
#[derive(clap::Parser)]
#[command(name = "artifactize-desktop", about = "The artifactize desktop app.")]
struct Args {
    #[command(subcommand)]
    screen: Option<Screen>,
    /// Select the branch of this folder.
    #[arg(long, global = true, value_name = "PATH", conflicts_with = "all")]
    repo: Option<PathBuf>,
    /// Select no branch: every branch is listed either way.
    #[arg(long, global = true)]
    all: bool,
    /// State database and Run output directory.
    #[arg(long, global = true, value_name = "PATH")]
    state_dir: Option<PathBuf>,
    /// Reviewer name (defaults to the signed-in user).
    #[arg(long, global = true, value_name = "NAME")]
    reviewer: Option<artifactize_core::types::ReviewerId>,
    /// Chat state directory, apart from the one beside the state directory.
    #[arg(long, global = true, value_name = "PATH", hide = true)]
    chat_state_dir: Option<PathBuf>,
}

#[derive(clap::Subcommand)]
enum Screen {
    /// Open on the branches.
    Monitor,
    /// Open on the current Artifact graph of the branch of --repo (not a saved Run).
    Graph,
    /// Open a waiting Human review.
    Review {
        /// Open this request instead of the newest waiting one.
        #[arg(value_name = "REQUEST_ID")]
        request: Option<artifactize_core::types::RequestId>,
    },
}

impl Launch {
    /// Account settings are machine-wide. A checkout that is gone no longer contributes a
    /// credential-storage enclosure; other errors still go to the library's safety checks.
    pub(crate) fn settings_repo(&self) -> Option<&std::path::Path> {
        self.repo
            .as_deref()
            .filter(|path| !matches!(artifactize_core::platform::target_exists(path), Ok(false)))
    }

    /// A live Graph launch follows the branch selected by Verify. Only a missing checkout
    /// needs the recorded-branch fallback from Chat.
    fn unavailable_graph_workspace(&self) -> Option<&std::path::Path> {
        self.repo.as_deref().filter(|path| {
            self.mode == Mode::Graph
                && matches!(artifactize_core::platform::target_exists(path), Ok(false))
        })
    }

    /// Parse `args` (with the program name first).
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Self, String> {
        use clap::Parser;
        let Args {
            screen,
            repo,
            all: _,
            state_dir: state,
            reviewer,
            chat_state_dir: chat_state,
        } = Args::try_parse_from(args).map_err(|error| error.to_string())?;
        let (mode, request) = match screen {
            None | Some(Screen::Monitor) => (Mode::Monitor, None),
            Some(Screen::Review { request }) => (Mode::Review, request),
            Some(Screen::Graph) if repo.is_some() => (Mode::Graph, None),
            Some(Screen::Graph) => return Err("graph requires --repo PATH.".into()),
        };
        let reviewer = match reviewer {
            Some(reviewer) => reviewer,
            None => artifactize_core::human::default_reviewer()?,
        };
        let state = artifactize_core::state_dir(state.as_deref())?;
        Ok(Self {
            mode,
            state,
            repo: artifactize_core::monitor::initial(repo),
            reviewer,
            request,
            chat_state,
        })
    }
}

/// What the frontend needs to know about this launch.
#[derive(Debug, Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LaunchView {
    pub mode: Mode,
    pub state: crate::browse::PathKey,
    pub reviewer: String,
    pub request: Option<crate::ids::RequestKey>,
    /// The recorded branch for a Graph launch on a checkout that no longer exists.
    pub graph_branch: Option<crate::browse::BranchKey>,
}

#[tauri::command]
#[specta::specta]
pub async fn launch(app: tauri::State<'_, App>) -> Result<LaunchView, Failure> {
    let launch = &app.launch;
    let graph_branch = match launch.unavailable_graph_workspace() {
        Some(path) => crate::chat::latest(
            app.inner(),
            artifactize_chat_client::Request::UnavailableCheckout {
                workspace: path.to_owned(),
            },
        )
        .await?
        .map(|session| session.branch_key),
        None => None,
    };
    Ok(LaunchView {
        mode: launch.mode,
        state: crate::browse::PathKey::new(&launch.state),
        reviewer: launch.reviewer.to_string(),
        request: launch.request.clone().map(Into::into),
        graph_branch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_settings_keep_the_live_checkout_but_not_a_removed_one() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("checkout");
        std::fs::create_dir(&repo).unwrap();
        let launch = Launch {
            mode: Mode::Monitor,
            state: root.path().join("state"),
            repo: Some(repo.clone()),
            reviewer: "alice".parse().unwrap(),
            request: None,
            chat_state: None,
        };
        assert_eq!(launch.settings_repo(), Some(repo.as_path()));
        std::fs::remove_dir(&repo).unwrap();
        assert_eq!(launch.settings_repo(), None);
    }

    #[test]
    fn only_a_missing_graph_checkout_takes_the_recorded_branch_fallback() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("checkout");
        std::fs::create_dir(&path).unwrap();
        let mut launch = Launch {
            mode: Mode::Graph,
            state: root.path().join("state"),
            repo: Some(path.clone()),
            reviewer: "alice".parse().unwrap(),
            request: None,
            chat_state: None,
        };
        assert!(launch.unavailable_graph_workspace().is_none());
        std::fs::remove_dir(&path).unwrap();
        assert_eq!(launch.unavailable_graph_workspace(), Some(path.as_path()));
        launch.mode = Mode::Monitor;
        assert!(launch.unavailable_graph_workspace().is_none());
    }

    #[test]
    fn a_launch_keeps_chat_beside_its_state_unless_it_names_its_own() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let parse = |extra: &[&std::ffi::OsStr]| {
            let mut args = vec![
                OsString::from("artifactize-desktop"),
                "--state-dir".into(),
                state.clone().into(),
                "--reviewer".into(),
                "alice".into(),
            ];
            args.extend(extra.iter().map(|arg| arg.to_os_string()));
            Launch::parse(args).unwrap()
        };
        assert_eq!(parse(&[]).chat_state, None);
        let own = root.path().join("tool-chat");
        let tool = parse(&["--chat-state-dir".as_ref(), own.as_os_str()]);
        assert_eq!(tool.chat_state, Some(own));
    }
}
