//! Build the older CLI and daemon from pinned upstream release sources, not from current codecs.
use super::{Path, PathBuf, native_fixture};
use serde_json::Value;
use std::{fs, process::Command};

pub struct PreviousRelease {
    pub cli: PathBuf,
    pub daemon: PathBuf,
    _root: tempfile::TempDir,
}

impl PreviousRelease {
    pub fn build() -> Self {
        let root = tempfile::tempdir().unwrap();
        let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixture/chat-v0.31.0.tar.gz");
        let extracted = Command::new("tar")
            .current_dir(root.path())
            .arg("-xf")
            .arg(archive)
            .output()
            .expect("extract the committed release sources");
        assert!(
            extracted.status.success(),
            "{}",
            String::from_utf8_lossy(&extracted.stderr)
        );
        trim_workspace(root.path());
        // Separate output names prevent a build of the released binaries from replacing the current
        // binaries in the shared target directory. The codecs and every other source stay intact.
        const CLI: &str = "chat-v0-31-cli";
        const DAEMON: &str = "chat-v0-31-daemon";
        rename_bin(root.path(), "artifactize-chat-cli", "artifactize-chat", CLI);
        rename_bin(
            root.path(),
            "artifactize-chat",
            "artifactize-chat-daemon",
            DAEMON,
        );
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).parent().unwrap();
        let lock = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(target.join("chat-version-build.lock"))
            .unwrap();
        lock.lock()
            .expect("lock through the copy of the old binaries");
        let output = Command::new(env!("CARGO"))
            .current_dir(root.path())
            .args(["build", "--offline", "--target-dir"])
            .arg(target)
            .args([
                "--bin",
                CLI,
                "--bin",
                DAEMON,
                "--message-format=json-render-diagnostics",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "compile released Chat: {}\n{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        let compiler_events = output
            .stdout
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
            .collect::<Vec<_>>();
        let stage = |name| {
            let built = compiler_events
                .iter()
                .find_map(|event| {
                    (event["reason"] == "compiler-artifact"
                        && event["target"]["name"].as_str() == Some(name))
                    .then(|| event["executable"].as_str().map(PathBuf::from))
                    .flatten()
                })
                .expect("Cargo reports the released executable");
            let owned = root.path().join(built.file_name().unwrap());
            // Copy in a dedicated process so a concurrent test's child cannot inherit the write
            // handle on a newly staged executable.
            let status = Command::new(native_fixture())
                .arg("copy-executable")
                .arg(built)
                .arg(&owned)
                .status()
                .unwrap();
            assert!(status.success(), "stage {name}");
            owned
        };
        Self {
            cli: stage(CLI),
            daemon: stage(DAEMON),
            _root: root,
        }
    }
}

fn trim_workspace(root: &Path) {
    let path = root.join("Cargo.toml");
    let manifest = fs::read_to_string(&path).unwrap();
    // Cargo prunes the released lockfile to the included crates using the parent's local cache.
    // Stamp the release version to keep local Cargo package fingerprints separate;
    // otherwise the same 0.0.0-dev package identity can alias the current codecs.
    let manifest = manifest
        .lines()
        .map(|line| {
            if line.starts_with("members = ") {
                "members = ['crates/*']"
            } else if line.starts_with("default-members = ")
                || line.starts_with("tauri-plugin-wdio-webdriver = ")
            {
                ""
            } else {
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(path, manifest.replace("\"0.0.0-dev\"", "\"0.31.0\"")).unwrap();
}

fn rename_bin(root: &Path, package: &str, old: &str, new: &str) {
    let path = root.join("crates").join(package).join("Cargo.toml");
    let manifest = fs::read_to_string(&path).unwrap();
    fs::write(
        path,
        manifest.replace(
            &format!("[[bin]]\nname = {old:?}"),
            &format!("[[bin]]\nname = {new:?}"),
        ),
    )
    .unwrap();
}
