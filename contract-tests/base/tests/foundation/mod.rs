use std::{collections::BTreeMap, env, ffi::OsString, fs, path::Path};

use artifactize_foundation::platform::{
    executable::{Launch, hash, open_verified_directory, open_verified_executable},
    paths::{canonical_target, paths_equal},
    private::{create_private_dir, create_private_file, restrict_file},
    probe,
    process::{resolved_command, spawn_now},
    program::resolve_with,
};

use crate::support::{platform, run, temp_in};

const SPAWN_PAYLOAD: &str = "BASE_CONTRACT_SPAWN_PAYLOAD";
const SPAWN_VALUE: &str = "literal value with spaces";
const PRIVACY_CASE: &str = "BASE_PRIVATE_FIXTURE";

#[test]
#[ignore = "launched by the resolved-executable fixture"]
fn fnd_spawn_child_payload() {
    if let Some(value) = env::var_os(SPAWN_PAYLOAD) {
        // FND-SPAWN: assertions execute in the child, not against the launch object's inputs.
        assert_eq!(value, SPAWN_VALUE);
        assert_eq!(
            fs::read_to_string("cwd-marker").unwrap(),
            "caller's working directory"
        );
        let keys: Vec<_> = env::vars_os().map(|(key, _)| key).collect();
        assert_eq!(keys.len(), 2, "only the caller's environment: {keys:?}");
        assert_eq!(env::var_os("PATH"), Some(decoy_path()));
        // One per process: a second execution cannot hide behind the returned child.
        let path = Path::new("launches").join(std::process::id().to_string());
        fs::File::create_new(path).unwrap();
        println!("verified fixture ran");
    }
}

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
    fs::create_dir(cwd.join("launches")).unwrap();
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
            args: &[
                "--ignored".into(),
                "--exact".into(),
                "foundation::fnd_spawn_child_payload".into(),
                "--nocapture".into(),
            ],
            environment: &environment,
        }
        .spawn_with(async |mut command| command.spawn())
        .await
        .unwrap();
        let pid = child.id().unwrap();
        (pid, child.wait_with_output().await.unwrap())
    });
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("verified fixture ran"),
        "{stdout}\n{stderr}"
    );
    let launches = || fs::read_dir(cwd.join("launches")).unwrap().count();
    assert_eq!(launches(), 1);
    assert!(cwd.join("launches").join(pid.to_string()).is_file());

    // The ordinary process seam must likewise avoid the adjacent native decoy.
    run(async {
        let mut command = resolved_command(
            &path,
            [
                "--ignored",
                "--exact",
                "foundation::fnd_spawn_child_payload",
            ],
        )
        .unwrap();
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
fn fnd_probe_rejects_enclosed_parents_and_cleans_up_an_empty_private_directory() {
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

    let error = probe::directory("probe-", &enclosed, Some(&workspace_native), |_| Ok(false));
    assert!(error.is_err());
    let error = probe::directory("probe-", &enclosed, None, |ancestor| {
        Ok(fs::canonicalize(ancestor)? == workspace_native)
    });
    assert!(error.is_err());
    let alias = platform::directory_alias(&enclosed, &root.join("alias"));
    assert!(
        probe::directory("probe-", &alias, None, |ancestor| Ok(
            ancestor == workspace || ancestor == workspace_native
        ))
        .is_err()
    );
    assert!(
        probe::directory("probe-", &enclosed, Some(&outside), |ancestor| {
            Ok(fs::canonicalize(ancestor)? == workspace_native)
        })
        .is_err()
    );
    assert_eq!(fs::read_dir(&enclosed).unwrap().count(), 0);
    assert!(
        probe::directory(
            "../workspace/probe-",
            &outside,
            Some(&workspace_native),
            |_| Ok(false)
        )
        .is_err()
    );
    assert_eq!(fs::read_dir(&workspace).unwrap().count(), 1);

    let lease = probe::directory("probe-", &outside, Some(&workspace_native), |ancestor| {
        Ok(fs::canonicalize(ancestor)? == workspace_native)
    })
    .unwrap();
    let path = lease.path().to_owned();
    assert!(
        !fs::canonicalize(&path)
            .unwrap()
            .starts_with(&workspace_native)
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
    fs::create_dir(root.path().join(".artifactize")).unwrap();
    fs::write(
        root.path().join("workspace.artf"),
        b"not a config for this caller",
    )
    .unwrap();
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
    assert!(refused.is_err());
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
    let record_alias = separate.join("record alias");
    platform::file_alias(&record, &record_alias);
    assert!(paths_equal(&record, &record_alias));
    assert_ne!(canonical_target(&nested).unwrap(), expected);
}
