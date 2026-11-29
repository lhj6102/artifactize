use std::{future::Future, path::Path};

use artifactize_foundation::platform::private::{PrivateTempDir, private_tempdir_in};

pub mod platform;

/// Valid, discoverable workspace config alongside inputs to a domain-agnostic seam.
pub fn workspace_config(root: &Path) {
    let config = root.join(".artifactize");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        root.join("workspace-note.txt"),
        "Unrelated workspace input.",
    )
    .unwrap();
    std::fs::write(
        config.join("workspace.artf"),
        r#"artf workspace-note : files = { path = "workspace-note.txt", basis = true }"#,
    )
    .unwrap();
}

pub fn temp_in(parent: &Path) -> PrivateTempDir {
    private_tempdir_in("base-contract-", parent).expect("create owned fixture directory")
}

pub fn run<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("create fixture runtime")
        .block_on(future)
}
