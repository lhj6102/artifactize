//! Build releases of the CLI and the daemon with other protocol revisions. No test speaks
//! Chat's wire.
use super::{Path, PathBuf, native_fixture};
use serde_json::Value;
use std::{fs, process::Command};

const VERSION_FILE: &str = "src/wire.rs";

fn source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// The current client release's protocol declaration line and its revision.
fn current_revision(source: &Path) -> (String, String, u16) {
    let current = fs::read_to_string(
        source
            .join("crates/artifactize-chat-client")
            .join(VERSION_FILE),
    )
    .unwrap();
    let (line, revision) = current
        .lines()
        .find_map(|line| {
            let version = line
                .strip_prefix("pub const REVISION: u16 = ")?
                .strip_suffix(';')?
                .parse::<u16>()
                .ok()?;
            Some((line.to_owned(), version))
        })
        .expect("client release protocol declaration");
    (current, line, revision)
}

pub fn different_clients(root: &Path) -> [(PathBuf, &'static str); 2] {
    let source = source();
    let (_, _, revision) = current_revision(&source);
    let releases = [
        ("older", revision.checked_sub(1).unwrap(), "client"),
        ("newer", revision.checked_add(1).unwrap(), "daemon"),
    ]
    .map(|(name, version, side)| {
        let build = prepare(root, &source, name, version, "artifactize-chat-cli", "cli");
        let binary = format!("chat-{name}-release");
        rename_target(&build.join("cli"), "artifactize-chat", &binary);
        (build, binary, side)
    });
    let lock = build_lock();
    let built = releases.map(|(build, binary, side)| (compile(&source, &build, &binary), side));
    drop(lock);
    built
}

/// This daemon announcing the last revision before attachments. Only its announced revision
/// differs: a message that reached it, attachments or not, would be recorded and sent to its
/// agent like any other, so whatever it received shows in its conversation and its agent.
pub fn attachment_free_daemon(root: &Path) -> PathBuf {
    let source = source();
    let build = prepare(root, &source, "daemon-r2", 2, "artifactize-chat", "daemon");
    // Its own name: the shared target directory keeps serving the current daemon to every
    // other test.
    let binary = "chat-daemon-r2-release";
    rename_target(&build.join("daemon"), "artifactize-chat-daemon", binary);
    let _lock = build_lock();
    compile(&source, &build, binary)
}

/// The CLI at the last revision before attachments, which can read text but not attachments.
pub fn attachment_free_client(root: &Path) -> PathBuf {
    let source = source();
    let build = prepare(root, &source, "cli-r2", 2, "artifactize-chat-cli", "cli");
    let binary = "chat-cli-r2-release";
    rename_target(&build.join("cli"), "artifactize-chat", binary);
    let _lock = build_lock();
    compile(&source, &build, binary)
}

/// A workspace of the client at `version` and one crate built on it.
fn prepare(
    root: &Path,
    source: &Path,
    name: &str,
    version: u16,
    member: &str,
    directory: &str,
) -> PathBuf {
    let manifest = fs::read_to_string(source.join("Cargo.toml")).unwrap();
    let package = manifest
        .split("[workspace.package]")
        .nth(1)
        .unwrap()
        .split('[')
        .next()
        .unwrap();
    let (current, line, _) = current_revision(source);
    let build = root.join(name);
    fs::create_dir(&build).unwrap();
    // Cargo can reuse a fingerprint across temporary workspaces with identical local
    // package identities. Give each distinct wire revision its own dependency identity.
    let client_package = format!("chat-client-release-{version}");
    let path = |crate_name: &str| {
        format!(
            "{:?}",
            source.join("crates").join(crate_name).to_str().unwrap()
        )
    };
    let manifest = format!(
        "[workspace]\nresolver = '3'\nmembers = ['client', '{directory}']\n\
        [workspace.package]{package}\n\
        [workspace.dependencies]\n\
        artifactize-chat-client = {{ package = '{client_package}', path = 'client' }}\n\
        artifactize-foundation = {{ path = {} }}\n\
        artifactize-provider = {{ path = {} }}\n\
        artifactize-acp = {{ path = {} }}\n",
        path("artifactize-foundation"),
        path("artifactize-provider"),
        path("artifactize-acp"),
    );
    fs::write(build.join("Cargo.toml"), manifest).unwrap();
    // The parent build already downloaded these exact dependencies. Cargo prunes the
    // workspace lock for the two-member build without consulting a registry.
    fs::copy(source.join("Cargo.lock"), build.join("Cargo.lock")).unwrap();
    let client = build.join("client");
    copy_sources(&source.join("crates/artifactize-chat-client"), &client);
    copy_sources(&source.join("crates").join(member), &build.join(directory));
    rename_target(&client, "artifactize-chat-client", &client_package);
    fs::write(
        client.join(VERSION_FILE),
        current
            .replacen(&line, &format!("pub const REVISION: u16 = {version};"), 1)
            .replace(
                "pub const MINIMUM_REVISION: u16 = 1;",
                &format!("pub const MINIMUM_REVISION: u16 = {version};"),
            ),
    )
    .unwrap();
    build
}

/// Keep the parent's compiled dependencies. This lock extends Cargo's build exclusion
/// through the snapshot: another version test cannot replace the published binary until
/// this test owns its copy. Keep the lock file in place for other processes to open.
fn build_lock() -> fs::File {
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(Path::new(env!("CARGO_TARGET_TMPDIR")).join("chat-version-build.lock"))
        .expect("open the shared version fixture build lock");
    lock.lock().expect("lock the shared version fixture build");
    lock
}

fn compile(source: &Path, build: &Path, binary: &str) -> PathBuf {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).parent().unwrap();
    let output = Command::new(env!("CARGO"))
        .current_dir(source)
        .args(["build", "--offline", "--manifest-path"])
        .arg(build.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(target)
        .arg("--bin")
        .arg(binary)
        .arg("--message-format=json-render-diagnostics")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "compile {binary}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let built = output
        .stdout
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find_map(|event| {
            if event["reason"] == "compiler-artifact" && event["target"]["name"] == binary {
                event["executable"].as_str().map(PathBuf::from)
            } else {
                None
            }
        })
        .expect("Cargo reports the version fixture executable");
    let owned = build.join(built.file_name().unwrap());
    // Reap the copier before launch so no concurrent fork can inherit a write handle
    // to the executable from the multithreaded test process.
    let copy = Command::new(native_fixture())
        .arg("copy-executable")
        .arg(built)
        .arg(&owned)
        .output()
        .unwrap();
    assert!(
        copy.status.success(),
        "stage {binary}: {}",
        String::from_utf8_lossy(&copy.stderr)
    );
    owned
}

fn rename_target(crate_root: &Path, old: &str, new: &str) {
    let path = crate_root.join("Cargo.toml");
    let manifest = fs::read_to_string(&path).unwrap();
    fs::write(
        path,
        manifest.replacen(&format!("name = {old:?}"), &format!("name = {new:?}"), 1),
    )
    .unwrap();
}

fn copy_sources(source: &Path, target: &Path) {
    fs::create_dir(target).unwrap();
    fs::copy(source.join("Cargo.toml"), target.join("Cargo.toml")).unwrap();
    fn copy_tree(source: &Path, target: &Path) {
        fs::create_dir(target).unwrap();
        for entry in fs::read_dir(source).unwrap() {
            let entry = entry.unwrap();
            let destination = target.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &destination);
            } else {
                fs::copy(entry.path(), destination).unwrap();
            }
        }
    }
    for tree in ["src", "tests"] {
        if source.join(tree).is_dir() {
            copy_tree(&source.join(tree), &target.join(tree));
        }
    }
}
