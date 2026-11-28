//! The runtimes the app brings with it (DS-ONE-APP): the Chat daemon and the `artifactize`
//! command whose MCP server Chat uses. Every bundle installs them beside the app's own
//! executable, so a person installs one thing and starts nothing else.
use std::path::{Path, PathBuf};

/// The Chat daemon, started by the Chat client when none runs.
const DAEMON: &str = "artifactize-chat-daemon";
/// The Verify command line, whose `mcp` server is Chat's default plugin.
const CLI: &str = "artifactize";

/// Where this install keeps its runtimes; a missing one says how to repair the install.
#[derive(Debug, Clone)]
pub(crate) struct Runtimes {
    pub daemon: Result<PathBuf, String>,
    pub cli: Result<PathBuf, String>,
}

impl Runtimes {
    /// The runtimes beside the running app.
    pub fn locate() -> Self {
        match std::env::current_exe() {
            Ok(app) => Self::beside(&app),
            Err(error) => {
                let missing = format!("Cannot locate the app's own executable: {error}");
                Self {
                    daemon: Err(missing.clone()),
                    cli: Err(missing),
                }
            }
        }
    }

    /// The runtimes in the folder of the executable `app`.
    fn beside(app: &Path) -> Self {
        let folder = app.parent().unwrap_or(Path::new(""));
        Self {
            daemon: present(folder, DAEMON),
            cli: present(folder, CLI),
        }
    }
}

fn present(folder: &Path, name: &str) -> Result<PathBuf, String> {
    let path = folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    if artifactize_core::platform::is_regular_file(&path) {
        Ok(path)
    } else {
        Err(format!(
            "This install of Artifactize is missing {} beside the app; install Artifactize again.",
            artifactize_tools::files::path_text(&path)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runtimes_are_found_beside_the_app_or_named_as_missing() {
        let folder = tempfile::tempdir().unwrap();
        let app = folder.path().join("artifactize-desktop");
        let daemon = folder
            .path()
            .join(format!("{DAEMON}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&daemon, "").unwrap();
        let found = Runtimes::beside(&app);
        assert_eq!(found.daemon.unwrap(), daemon);
        assert!(found.cli.unwrap_err().contains("install Artifactize again"));
    }
}
