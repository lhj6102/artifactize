use std::{collections::BTreeMap, env, ffi::OsString, fs, path::Path};

use artifactize_foundation::platform::{
    executable::{Launch, hash, open_verified_directory, open_verified_executable},
    paths::{canonical_target, paths_equal},
    private::{create_private_dir, create_private_file, restrict_file},
    probe,
    process::{self, spawn_now},
    program::resolve_with,
};

use crate::support::{platform, run, temp_in};

const SPAWN_PAYLOAD: &str = "BASE_CONTRACT_SPAWN_PAYLOAD";
const SPAWN_VALUE: &str = "literal value with spaces";
const PRIVACY_CASE: &str = "BASE_PRIVATE_FIXTURE";

#[test]
fn fnd_spawn_runs_only_the_resolved_program_in_the_supplied_context() {
    let root = temp_in(&env::temp_dir());
    let bin = root.path().join("selected bin");
    let decoy = root.path().join("decoy bin");
    let cwd = root.path().join("chosen cwd");
    for path in [&bin, &decoy, &cwd] {
        fs::create_dir(path).unwrap();
    }
    let cwd = fs::canonicalize(cwd).unwrap();
    let (program, selected) = platform::launch_program(&bin, &decoy);
    let path = resolve_with(Path::new(&program), &cwd, |key| {
        (key == "PATH").then(|| env::join_paths([&bin]).unwrap())
    })
    .unwrap();
    let path = fs::canonicalize(path).unwrap();
    assert_eq!(path, fs::canonicalize(&selected).unwrap());
    let receipts = root.path().join("launches");
    fs::create_dir(&receipts).unwrap();
    fs::write(cwd.join("cwd-marker"), "caller's working directory").unwrap();
    // A second lookup in the launch environment would find invalid executable bytes.
    let environment = BTreeMap::from([
        (OsString::from(SPAWN_PAYLOAD), SPAWN_VALUE.into()),
        ("PATH".into(), decoy_path()),
    ]);
    let mut file = open_verified_executable(&path).unwrap();
    let digest = hash(&mut file).unwrap();
    let (pid, output) = run(async {
        let (child, _lease) = Launch {
            path: &path,
            file,
            sha256: &digest,
            cwd: &cwd,
            directory: open_verified_directory(&cwd).unwrap(),
            args: &[receipts.clone().into_os_string()],
            environment: &environment,
        }
        .spawn_with(async |command| command.spawn())
        .await
        .unwrap();
        let pid = child.id().unwrap();
        (pid, child.wait_with_output().await.unwrap())
    });
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("selected fixture ran"),
        "{stdout}\n{stderr}"
    );
    let launches = || fs::read_dir(&receipts).unwrap().count();
    assert_eq!(launches(), 1);
    assert!(receipts.join(pid.to_string()).is_file());

    // An ordinary launch also avoids the decoy, even under a shared install prefix.
    platform::share(&bin);
    run(async {
        let program = process::resolve_with(Path::new(&program), &cwd, |key| {
            (key == "PATH").then(|| env::join_paths([&bin]).unwrap())
        })
        .unwrap();
        let mut command = program.command([&receipts]).unwrap();
        command
            .current_dir(&cwd)
            .env_clear()
            .envs(&environment)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = spawn_now(command).await.unwrap();
        assert!(child.wait().await.unwrap().success());
        child.cleanup().await.unwrap();
    });
    assert_eq!(launches(), 2);
}

fn decoy_path() -> OsString {
    env::join_paths([Path::new("..").join("decoy bin")]).unwrap()
}

#[test]
fn fnd_probe_stays_outside_workspaces_and_cleans_up_an_empty_private_directory() {
    privacy_case("foundation::probe_payload");
}

#[test]
#[ignore = "launched with the native permission fixture"]
fn probe_payload() {
    if env::var_os(PRIVACY_CASE).is_none() {
        return;
    }
    let root = env::current_dir().unwrap();
    let workspace = root.join("workspace");
    let enclosed = workspace.join("nested");
    let outside = root.join("scratch");
    fs::create_dir_all(&enclosed).unwrap();
    fs::create_dir(&outside).unwrap();
    platform::share(&outside);
    let workspace_native = fs::canonicalize(&workspace).unwrap();

    let aliases = root.join("aliases");
    fs::create_dir(&aliases).unwrap();
    let alias = platform::directory_alias(&enclosed, &aliases.join("workspace"));
    let classified = |ancestor: &Path| Ok(fs::canonicalize(ancestor)? == workspace_native);
    for parent in [&enclosed, &alias] {
        for refused in [
            probe::directory("probe-", parent, Some(&workspace_native), |_| Ok(false)),
            probe::directory("probe-", parent, None, classified),
        ] {
            assert!(
                matches!(refused, Err(probe::Error::Enclosed(path)) if path == workspace_native)
            );
        }

        // This isolated test process can start the probe from inside the workspace.
        // Both native cwd spellings are the same depth from the outside scratch directory.
        env::set_current_dir(parent).unwrap();
        let relative_scratch = Path::new("..").join("..").join("scratch");
        let lease = probe::directory(
            "probe-",
            &relative_scratch,
            Some(&workspace_native),
            classified,
        )
        .expect("FND-PROBE: a start inside the workspace can allocate outside it");
        assert_probe(lease, &[&workspace_native]);
    }
    env::set_current_dir(&root).unwrap();
    if let Ok(lease) = probe::directory(
        "../workspace/probe-",
        &outside,
        Some(&workspace_native),
        |_| Ok(false),
    ) {
        assert_probe(lease, &[&workspace_native]);
    }
    assert_eq!(fs::read_dir(&enclosed).unwrap().count(), 0);
    assert_eq!(fs::read_dir(&workspace).unwrap().count(), 1);

    let lease = probe::directory("probe-", &outside, Some(&workspace_native), classified).unwrap();
    assert_probe(lease, &[&workspace_native]);
}

fn assert_probe(
    lease: artifactize_foundation::platform::private::PrivateTempDir,
    workspaces: &[&Path],
) {
    let path = lease.path().to_owned();
    let native = fs::canonicalize(&path).unwrap();
    assert!(
        workspaces
            .iter()
            .all(|workspace| !native.starts_with(workspace))
    );
    assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
    platform::assert_owner_only(&path);
    fs::write(path.join("owned-probe-output"), b"output").unwrap();
    drop(lease);
    assert!(!path.try_exists().unwrap());
}

#[test]
fn fnd_no_domain_enclosure_policy_is_the_callers() {
    // Enclosure comes from caller policy, not the presence of domain-specific files.
    let root = temp_in(&env::temp_dir());
    let parent = root.path().join("directory");
    fs::create_dir(&parent).unwrap();
    crate::support::workspace_config(root.path());
    fs::write(root.path().join("custom-enclosure"), b"").unwrap();
    for name in [
        "acp-agent.json",
        "chat-session.json",
        "verify-schedule.json",
        "llm-catalog.json",
    ] {
        fs::write(root.path().join(name), b"not Foundation policy").unwrap();
    }
    let name = format!("acp-chat-verify.artf{}", std::env::consts::EXE_SUFFIX);
    let program = parent.join(&name);
    fs::copy(env::current_exe().unwrap(), &program).unwrap();
    platform::executable(&program);
    let resolved =
        resolve_with(&program, &parent, |_| None).expect("domain terms are opaque names");
    assert!(paths_equal(&resolved, &program));

    let lease = probe::directory("probe-", &parent, None, |_| Ok(false))
        .expect("Foundation does not interpret a caller's workspace files");
    assert!(lease.path().is_dir());
    let refused = probe::directory("probe-", &parent, None, |ancestor| {
        ancestor.join("custom-enclosure").try_exists()
    });
    if let Ok(lease) = refused {
        assert_probe(lease, &[&fs::canonicalize(root.path()).unwrap()]);
    }
}

#[test]
fn fnd_private_files_and_directories_exclude_other_users_in_a_shared_tree() {
    privacy_case("foundation::private_files_payload");
}

fn privacy_case(case: &str) {
    let root = temp_in(&env::temp_dir());
    let output = platform::privacy_process()
        .current_dir(root.path())
        .env(PRIVACY_CASE, "1")
        .args(["--ignored", "--exact", case])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("test {case} ... ok")));
}

#[test]
#[ignore = "launched with the native permission fixture"]
fn private_files_payload() {
    if env::var_os(PRIVACY_CASE).is_none() {
        return;
    }
    let root = env::current_dir().unwrap();
    let shared = root.join("shared");
    fs::create_dir(&shared).unwrap();
    platform::share(&shared);

    let temporary = temp_in(&shared);
    platform::assert_owner_only(temporary.path());

    let private = shared.join("owner directory");
    create_private_dir(&private).unwrap();
    platform::assert_owner_only(&private);
    let entry = private.join("owner entry");
    fs::write(&entry, b"owner can create entries").unwrap();
    assert_eq!(fs::read_dir(&private).unwrap().count(), 1);
    assert_eq!(fs::read(&entry).unwrap(), b"owner can create entries");
    let fresh = shared.join("fresh file");
    drop(create_private_file(&fresh).unwrap());
    platform::assert_owner_only(&fresh);
    fs::write(&fresh, b"owner can write").unwrap();
    assert_eq!(fs::read(&fresh).unwrap(), b"owner can write");

    let legacy = shared.join("previously shared file");
    fs::write(&legacy, b"now private").unwrap();
    platform::share(&legacy);
    let file = fs::File::open(&legacy).unwrap();
    restrict_file(&file).unwrap();
    platform::assert_owner_only(&legacy);
    assert_eq!(fs::read(&legacy).unwrap(), b"now private");
    fs::write(&legacy, b"still writable").unwrap();
}

#[test]
fn fnd_paths_normalizes_native_aliases_and_uncreated_suffixes() {
    let root = temp_in(&env::temp_dir());
    let real = root.path().join("native directory");
    let nested = real.join("nested");
    fs::create_dir_all(&nested).unwrap();
    let alias = platform::native_alias(&real, &root.path().join("alias"));
    assert_ne!(real.as_os_str(), alias.as_os_str());
    let expected = canonical_target(&real).unwrap();
    // The host resolves the returned path and the fixture independently of the API.
    assert_eq!(
        fs::canonicalize(&expected).unwrap(),
        fs::canonicalize(&real).unwrap()
    );
    assert_eq!(canonical_target(&alias).unwrap(), expected);
    assert_eq!(
        canonical_target(&alias.join("nested").join("..").join("not created")).unwrap(),
        expected.join("not created"),
    );
    let separate = root.path().join("separate");
    fs::create_dir(&separate).unwrap();
    let link = platform::directory_alias(&nested, &separate.join("link"));
    // Existing entries reveal which spelling the host selects before the test
    // asks the normalizer to resolve an uncreated suffix through the same alias.
    for directory in [&separate, &real] {
        fs::create_dir(directory.join("native target")).unwrap();
    }
    let through_link = link.join("..").join("native target");
    let native = fs::canonicalize(&through_link).unwrap();
    let normalized = canonical_target(&through_link).unwrap();
    assert_eq!(fs::canonicalize(&normalized).unwrap(), native);
    assert_eq!(
        canonical_target(&through_link.join("leaf")).unwrap(),
        normalized.join("leaf")
    );
    let record = real.join("record");
    fs::write(&record, b"identity").unwrap();
    let record_alias = platform::file_alias(&record, &separate.join("record alias"));
    assert!(paths_equal(&record, &record_alias));
    assert_eq!(
        canonical_target(&record_alias).unwrap(),
        canonical_target(&record).unwrap()
    );
    assert_ne!(canonical_target(&nested).unwrap(), expected);
}
