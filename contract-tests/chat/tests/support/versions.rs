//! Build two CLI releases with different protocol versions. No test speaks Chat's wire.
use super::{Path, PathBuf, native_fixture};
use serde_json::Value;
use std::{fs, process::Command};

pub fn different_clients(root: &Path) -> [(PathBuf, &'static str); 2] {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let manifest = fs::read_to_string(source.join("Cargo.toml")).unwrap();
    let package = manifest
        .split("[workspace.package]")
        .nth(1)
        .unwrap()
        .split('[')
        .next()
        .unwrap();
    let version_file = "src/wire.rs";
    let current = fs::read_to_string(
        source
            .join("crates/artifactize-chat-client")
            .join(version_file),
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
            Some((line, version))
        })
        .expect("client release protocol declaration");

    let releases = [
        ("older", revision.checked_sub(1).unwrap(), "client"),
        ("newer", revision.checked_add(1).unwrap(), "daemon"),
    ]
    .map(|(name, version, side)| {
        let build = root.join(name);
        fs::create_dir(&build).unwrap();
        // Cargo can reuse a fingerprint across temporary workspaces with identical local
        // package identities. Give each distinct wire revision its own dependency identity.
        let client_package = format!("chat-client-release-{version}");
        let manifest = format!(
            "[workspace]\nresolver = '3'\nmembers = ['client', 'cli']\n\
            [workspace.package]{package}\n\
            [workspace.dependencies]\n\
            artifactize-chat-client = {{ package = '{client_package}', path = 'client' }}\n\
            artifactize-foundation = {{ path = {:?} }}\n\
            artifactize-provider = {{ path = {:?} }}\n",
            source
                .join("crates/artifactize-foundation")
                .to_str()
                .unwrap(),
            source.join("crates/artifactize-provider").to_str().unwrap(),
        );
        fs::write(build.join("Cargo.toml"), manifest).unwrap();
        // The parent build already downloaded these exact dependencies. Cargo prunes the
        // workspace lock for the two-member build without consulting a registry.
        fs::copy(source.join("Cargo.lock"), build.join("Cargo.lock")).unwrap();
        let client = build.join("client");
        let cli = build.join("cli");
        copy_sources(&source.join("crates/artifactize-chat-client"), &client);
        copy_sources(&source.join("crates/artifactize-chat-cli"), &cli);
        rename_target(&client, "artifactize-chat-client", &client_package);
        let binary = format!("chat-{name}-release");
        rename_target(&cli, "artifactize-chat", &binary);
        fs::write(
            client.join(version_file),
            current.replacen(line, &format!("pub const REVISION: u16 = {version};"), 1),
        )
        .unwrap();
        (build, binary, side)
    });

    let target_tmp = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let target = target_tmp.parent().unwrap();
    // Keep the parent's compiled dependencies. This lock extends Cargo's build exclusion
    // through the snapshot: another version test cannot replace the published binary until
    // this test owns its copy. Keep the lock file in place for other processes to open.
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(target_tmp.join("chat-version-build.lock"))
        .expect("open the shared version fixture build lock");
    lock.lock().expect("lock the shared version fixture build");
    releases.map(|(build, binary, side)| {
        let output = Command::new(env!("CARGO"))
            .current_dir(&source)
            .args(["build", "--offline", "--manifest-path"])
            .arg(build.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(target)
            .arg("--bin")
            .arg(&binary)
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
        (owned, side)
    })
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
    copy_tree(&source.join("src"), &target.join("src"));
}
