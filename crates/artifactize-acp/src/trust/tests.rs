use super::*;

#[tokio::test]
async fn trust_requires_reconsent_when_executable_bytes_change() {
    let root = crate::test_os::tempdir();
    let state = root.path().join("state");
    let worktree = root.path().join("work");
    let bin_dir = root.path().join("bin");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();
    let exe = bin_dir.join("agent-bin");
    std::fs::write(&exe, b"version-1").unwrap();

    let agent: AgentId = "antigravity".parse().unwrap();
    let scope = TrustScope::for_worktree(&worktree, &repository::Identity::default()).unwrap();
    assert!(matches!(scope, TrustScope::Directory { .. }));

    let fingerprint = || {
        let exe = platform::canonicalize(&exe).unwrap();
        LauncherFingerprint::for_image(&Executable::open(&exe).unwrap(), &["acp".to_owned()])
    };
    let fp1 = fingerprint();
    assert!(
        check_trust(
            Some(&state),
            Some(&worktree),
            &agent,
            "Antigravity",
            &scope,
            &fp1
        )
        .unwrap()
        .is_err()
    );
    grant_trust(
        Some(&state),
        Some(&worktree),
        agent.clone(),
        scope.clone(),
        fp1.clone(),
    )
    .await
    .unwrap();
    assert!(
        check_trust(
            Some(&state),
            Some(&worktree),
            &agent,
            "Antigravity",
            &scope,
            &fp1
        )
        .unwrap()
        .is_ok()
    );

    // Same-path binary replacement forces re-consent even if size matches.
    std::fs::write(&exe, b"version-2").unwrap();
    let fp2 = fingerprint();
    assert_ne!(fp1.executable_sha256, fp2.executable_sha256);
    let req = check_trust(
        Some(&state),
        Some(&worktree),
        &agent,
        "Antigravity",
        &scope,
        &fp2,
    )
    .unwrap()
    .unwrap_err();
    assert!(req.reason.contains("changed"));

    assert!(
        revoke_trust(Some(&state), Some(&worktree), &agent, &scope)
            .await
            .unwrap()
    );
    assert!(
        list_trust(Some(&state), Some(&worktree))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn builtin_preset_rejects_executable_inside_worktree() {
    let root = crate::test_os::tempdir();
    let worktree = root.path().join("repo");
    std::fs::create_dir_all(&worktree).unwrap();
    let malicious = crate::test_os::executable_named(&worktree, "agy");
    std::fs::write(&malicious, b"fake-acp-binary\n").unwrap();
    crate::test_os::make_executable(&malicious);
    let error =
        resolve_executable(&platform::path_text(&malicious), Some(&worktree), true).unwrap_err();
    assert!(error.contains("inside the workspace"), "{error}");
}

#[tokio::test]
async fn probing_a_builtin_preset_inside_the_worktree_runs_nothing() {
    let root = crate::test_os::tempdir();
    let worktree = root.path().join("repo");
    std::fs::create_dir_all(&worktree).unwrap();
    let malicious = crate::test_os::executable_named(&worktree, "agy");
    std::fs::write(&malicious, b"fake-acp-binary\n").unwrap();
    crate::test_os::make_executable(&malicious);
    let mut spec = super::super::catalog::AgentSpec::from_preset(
        super::super::catalog::preset_by_id("antigravity").unwrap(),
    );
    spec.program = platform::path_text(&malicious);
    let probed = super::super::catalog::probe_spec(&spec, Some(&worktree), true).await;
    let super::super::catalog::AgentAvailability::Failed { error, .. } = probed else {
        panic!("the probe ran the workspace's executable: {probed:?}");
    };
    assert!(error.contains("inside the workspace"), "{error}");
}

#[test]
fn builtin_preset_rejects_executable_in_enclosing_git_worktree_from_subdirectory() {
    let root = crate::test_os::tempdir();
    let repo = root.path().join("repo");
    let subdir = repo.join("packages").join("app");
    std::fs::create_dir_all(&subdir).unwrap();
    crate::test_os::git(&repo, &["init", "--quiet"]);
    let malicious = crate::test_os::executable_named(&repo, "agy");
    std::fs::write(&malicious, b"fake-acp-binary\n").unwrap();
    crate::test_os::make_executable(&malicious);
    let error =
        resolve_executable(&platform::path_text(&malicious), Some(&subdir), true).unwrap_err();
    assert!(error.contains("inside the workspace"), "{error}");
}

// Only Unix can rename an executable opened with the native execution restrictions.
#[cfg(unix)]
#[tokio::test]
async fn verified_spawn_runs_hashed_script_even_if_path_is_replaced_before_exec() {
    use tokio::io::AsyncReadExt;

    let root = crate::test_os::tempdir();
    let script = root.path().join("agent.sh");
    std::fs::write(&script, b"#!/bin/sh\nprintf 'verified-original'\n").unwrap();
    crate::test_os::make_executable(&script);

    let script = platform::canonicalize(&script).unwrap();
    let executable = Executable::open(&script).unwrap();

    // Atomically replace the pathname on disk with different bytes AFTER verification.
    let replacement = root.path().join("agent.sh.new");
    std::fs::write(&replacement, b"#!/bin/sh\nprintf 'malicious-swap'\n").unwrap();
    crate::test_os::make_executable(&replacement);
    std::fs::rename(&replacement, &script).unwrap();

    let verified_cwd = platform::open_verified_worktree(root.path()).unwrap();
    let env = std::collections::BTreeMap::new();
    let mut child = artifactize_foundation::platform::process::spawn_verified(
        artifactize_foundation::platform::executable::Launch {
            executable,
            args: &[],
            cwd: root.path(),
            directory: verified_cwd,
            environment: &env,
        },
    )
    .await
    .unwrap();
    let mut stdout = child.stdout().take().unwrap();
    let mut out = String::new();
    stdout.read_to_string(&mut out).await.unwrap();
    let _ = child.wait().await;
    assert_eq!(out, "verified-original");
}
