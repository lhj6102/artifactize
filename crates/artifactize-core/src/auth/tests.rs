use std::{fs, path::Path, sync::Arc};

use serde::{Deserialize, Serialize};

use super::storage::{Storage, Tokens};
use crate::test_os::{file_link, grant_everyone_read, remove_file_link, symlink_dir};

#[derive(Debug, PartialEq, Deserialize, Serialize)]
struct Secret {
    token: String,
}

fn secret(token: &str) -> Secret {
    Secret {
        token: token.into(),
    }
}

fn test_storage(root: &Path) -> Storage {
    let directory = root.join("auth");
    crate::test_os::create_private_dir_all(&directory);
    Storage { directory }
}

pub(crate) use crate::test_os::{private_dir, private_file};

/// What a rename replaces: the file's identity on its volume.
fn file_id(file: &fs::File) -> crate::platform::FileIdentity {
    crate::platform::file_identity(file).unwrap()
}

#[test]
fn storage_is_atomic_private_and_refuses_links() {
    let temp = crate::test_os::tempdir();
    let storage = test_storage(temp.path());
    storage.save("secret.json", &secret("old-secret")).unwrap();
    let path = storage.directory.join("secret.json");
    let old = fs::File::open(&path).unwrap();
    let old_inode = file_id(&old);
    storage.save("secret.json", &secret("new-secret")).unwrap();
    assert_ne!(old_inode, file_id(&fs::File::open(&path).unwrap()));
    assert!(private_file(&path));
    assert!(private_dir(&storage.directory));
    assert_eq!(
        storage.read::<Secret>("secret.json").unwrap(),
        Some(secret("new-secret"))
    );
    assert_eq!(
        serde_json::from_reader::<_, Secret>(old).unwrap(),
        secret("old-secret")
    );
    assert_eq!(fs::read_dir(&storage.directory).unwrap().count(), 1);
    storage.remove("secret.json").unwrap();
    assert!(storage.read::<Secret>("secret.json").unwrap().is_none());
    storage.remove("secret.json").unwrap();

    let target = temp.path().join("public.json");
    fs::write(
        crate::test_declaration::source_path(&target),
        r#"{"token":"public"}"#,
    )
    .unwrap();
    file_link(&target, &path);
    assert!(storage.read::<Secret>("secret.json").is_err());
    assert!(storage.remove("secret.json").is_err());
    remove_file_link(&path);
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        r#"{"token":"public"}"#
    );
    std::fs::write(
        crate::test_declaration::source_path(&path),
        r#"{"token":"readable"}"#,
    )
    .unwrap();
    grant_everyone_read(&path);
    assert!(storage.read::<Secret>("secret.json").is_err());
    crate::test_declaration::remove_file(&path).unwrap();
    // Another name for the file could outlive a rotation of this one.
    storage.save("secret.json", &secret("linked")).unwrap();
    crate::test_os::hard_link(&path, &temp.path().join("second-link.json"));
    assert!(storage.read::<Secret>("secret.json").is_err());
}

#[test]
fn credential_storage_rejects_repositories_and_symlink_escapes() {
    let temp = crate::test_os::tempdir();
    let repo = temp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    fs::write(
        crate::test_declaration::source_path(repo.join(".git")),
        "worktree marker",
    )
    .unwrap();
    let Err(refusal) = Storage::new(Some(&repo.join("state")), None, Tokens::Remote) else {
        panic!("auth storage inside a git work tree");
    };
    assert!(refusal.starts_with("Remote token storage "), "{refusal}");
    assert!(
        refusal.contains("auth is inside the git work tree ")
            && refusal.ends_with(
                "; artifactize keeps tokens outside repositories. Use a state directory outside it, or set ARTIFACTIZE_REMOTE_TOKEN."
            ),
        "{refusal}"
    );
    let alias = temp.path().join("alias");
    if symlink_dir(&repo, &alias).is_some() {
        assert!(Storage::new(Some(&alias.join("state")), None, Tokens::Codex).is_err());
    }
    let junction = temp.path().join("junction");
    crate::test_os::link_dir(&repo, &junction);
    assert!(Storage::new(Some(&junction.join("state")), None, Tokens::Codex).is_err());
    crate::test_declaration::remove_file(repo.join(".git")).unwrap();
    let Err(refusal) = Storage::new(Some(&repo.join("state")), Some(&repo), Tokens::Codex) else {
        panic!("auth storage inside --repo");
    };
    assert!(
        refusal.starts_with("Codex sign-in storage ")
            && refusal.contains("auth is inside the reviewed repository ")
            && refusal.ends_with("or set ARTIFACTIZE_CODEX_AUTH_FILE."),
        "{refusal}"
    );
    crate::test_declaration::write(&(repo), repo.join("index.artf"), "{}").unwrap();
    let Err(refusal) = Storage::new(Some(&repo.join("state")), None, Tokens::Codex) else {
        panic!("auth storage inside an artifactize workspace");
    };
    assert!(
        refusal.contains("auth is inside the artifactize workspace "),
        "{refusal}"
    );
    crate::test_declaration::remove_file(repo.join("index.artf")).unwrap();
    fs::write(
        crate::test_declaration::source_path(repo.join("file.txt")),
        "input",
    )
    .unwrap();
    crate::test_declaration::write(&(repo), repo.join("file.txt.artf"), r#"{"name":"file"}"#)
        .unwrap();
    assert!(Storage::new(Some(&repo.join("state")), None, Tokens::Codex).is_err());
    assert!(!repo.join("state").exists());
    let state = temp.path().join("state");
    let storage = Storage::new(Some(&state), None, Tokens::Codex).unwrap();
    assert!(private_dir(&storage.directory));
    crate::test_os::share_dir(&storage.directory);
    assert!(Storage::new(Some(&state), None, Tokens::Codex).is_err());
}

#[tokio::test]
async fn named_locks_serialize_holders_and_stay_private() {
    let temp = crate::test_os::tempdir();
    let storage = Arc::new(test_storage(temp.path()));
    let first = storage.lock("codex").await.unwrap();
    let lock = storage.directory.join("codex.lock");
    assert!(private_file(&lock));
    // Another name is independent of a held lock.
    drop(storage.lock("other").await.unwrap());
    // Poll the competing acquisition once: Pending proves it reached the held lock,
    // rather than assuming the executor scheduled a spawned task during a sleep.
    let second = storage.lock("codex");
    tokio::pin!(second);
    assert!(futures_util::poll!(&mut second).is_pending());
    drop(first);
    let second = second.await.unwrap();
    drop(second);
    crate::test_declaration::remove_file(&lock).unwrap();
    file_link(&temp.path().join("elsewhere"), &lock);
    assert!(storage.lock("codex").await.is_err());
    remove_file_link(&lock);
}

#[test]
fn credential_storage_keeps_current_and_legacy_workspace_markers_as_boundaries() {
    for marker in ["index.artf", "artifactize.json", ".artifactizeignore"] {
        let root = crate::test_os::tempdir();
        let repo = root.path().join("repo");
        fs::create_dir(&repo).unwrap();
        fs::write(
            crate::test_declaration::source_path(repo.join(marker)),
            "marker",
        )
        .unwrap();
        for kind in [Tokens::Codex, Tokens::Remote] {
            let Err(error) = Storage::new(Some(&repo.join("state")), None, kind) else {
                panic!("credential storage accepted {marker}");
            };
            assert!(error.contains("artifactize workspace"), "{marker}: {error}");
            assert!(!repo.join("state").exists());
        }
    }
}

#[test]
fn a_saved_key_passes_the_checks_of_a_typed_one() {
    use super::providers::ApiKey;
    assert!(serde_json::from_str::<ApiKey>(r#""sk-valid-0123""#).is_ok());
    let long = format!("\"{}\"", "k".repeat(4097));
    for saved in [r#""""#, r#""has space""#, long.as_str()] {
        assert!(
            serde_json::from_str::<ApiKey>(saved).is_err(),
            "{saved:.20}"
        );
    }
}

#[tokio::test]
async fn provider_inspection_leaves_the_legacy_file_and_a_write_transfers_ownership() {
    let root = crate::test_os::tempdir();
    let state = root.path().join("state");
    let legacy = Storage::new(Some(&state), None, Tokens::Remote).unwrap();
    let old = serde_json::json!({"custom":{"legacy":{"kind":"alias","provider":"codex"}}});
    legacy.save("providers.json", &old).unwrap();
    legacy
        .save("remote-token.json", &secret("remote-only"))
        .unwrap();

    let inspected = super::providers::list(Some(&state), None).unwrap();
    assert!(inspected.custom.contains_key("legacy"));
    assert!(legacy.directory.join("providers.json").exists());
    let provider = super::credential_location(Some(&state), None, Tokens::Providers).unwrap();
    assert!(!provider.path().exists());

    super::providers::remove_custom(Some(&state), None, &"legacy".parse().unwrap())
        .await
        .unwrap();
    assert!(!legacy.directory.join("providers.json").exists());
    assert!(provider.path().join("providers.json").exists());
    assert_eq!(
        legacy.read("remote-token.json").unwrap(),
        Some(secret("remote-only"))
    );

    // A stale process cannot put a removed key or endpoint back into use.
    legacy.save("providers.json", &old).unwrap();
    assert!(
        super::providers::list(Some(&state), None)
            .unwrap()
            .custom
            .is_empty()
    );
}
