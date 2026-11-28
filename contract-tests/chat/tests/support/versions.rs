//! Build two CLI releases with different protocol versions. No test speaks Chat's wire.
use super::{Path, PathBuf, executable_name};
use std::fs;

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
    let root_manifest = format!(
        "[workspace]\nresolver = '3'\nmembers = ['client', 'cli']\n\
        [workspace.package]{package}\n\
        [workspace.dependencies]\n\
        artifactize-chat-client = {{ path = 'client' }}\n\
        artifactize-foundation = {{ path = {:?} }}\n\
        artifactize-provider = {{ path = {:?} }}\n",
        source
            .join("crates/artifactize-foundation")
            .to_str()
            .unwrap(),
        source.join("crates/artifactize-provider").to_str().unwrap(),
    );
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

    [
        ("older", revision.checked_sub(1).unwrap(), "client"),
        ("newer", revision.checked_add(1).unwrap(), "daemon"),
    ]
    .map(|(name, version, side)| {
        let build = root.join(name);
        fs::create_dir(&build).unwrap();
        fs::write(build.join("Cargo.toml"), &root_manifest).unwrap();
        // The parent build already downloaded these exact dependencies. Cargo prunes the
        // workspace lock for the two-cli-member build without consulting a registry.
        fs::copy(source.join("Cargo.lock"), build.join("Cargo.lock")).unwrap();
        let client = build.join("client");
        let cli = build.join("cli");
        copy_sources(&source.join("crates/artifactize-chat-client"), &client);
        copy_sources(&source.join("crates/artifactize-chat-cli"), &cli);
        let binary = format!("chat-{name}-release");
        let manifest_path = cli.join("Cargo.toml");
        let manifest = fs::read_to_string(&manifest_path).unwrap();
        fs::write(
            manifest_path,
            manifest.replace("name = \"artifactize-chat\"", &format!("name = {binary:?}")),
        )
        .unwrap();
        fs::write(
            client.join(version_file),
            current.replacen(line, &format!("pub const REVISION: u16 = {version};"), 1),
        )
        .unwrap();
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| source.join("target"));
        let output = std::process::Command::new(env!("CARGO"))
            .current_dir(&source)
            .arg("build")
            .arg("--offline")
            .arg("--manifest-path")
            .arg(build.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .arg("--bin")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "compile {name} client: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        (target.join("debug").join(executable_name(&binary)), side)
    })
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
