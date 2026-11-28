use std::{collections::BTreeMap, env, ffi::OsString, fs, path::Path};

use artifactize_foundation::platform::{
    executable::{Launch, hash, open_verified_directory, open_verified_executable},
    paths::canonical_target,
    private::{create_private_dir, private_options, restrict_file},
    probe::{self, Error},
    program::resolve_with,
};

use crate::support::{platform, run, temp_in};

const SPAWN_PAYLOAD: &str = "BASE_CONTRACT_SPAWN_PAYLOAD";
const SPAWN_VALUE: &str = "literal value with spaces";

#[test]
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
        let cwd = env::current_dir().unwrap();
        let expected = fs::canonicalize(cwd.parent().unwrap().join("decoy bin")).unwrap();
        let path = env::var_os("PATH").unwrap();
        let paths: Vec<_> = env::split_paths(&path)
            .map(|path| fs::canonicalize(path).unwrap())
            .collect();
        assert_eq!(paths, [expected]);
        println!("verified fixture ran");
    }
}

#[test]
fn fnd_spawn_runs_only_the_resolved_program_in_the_supplied_context() {
    assert!(
        env::var_os(SPAWN_PAYLOAD).is_none(),
        "child must run only its payload"
    );
    let root = temp_in(&env::temp_dir());
    let bin = root.path().join("selected bin");
    let decoy = root.path().join("decoy bin");
    let cwd = root.path().join("chosen cwd");
    for path in [&bin, &decoy, &cwd] {
        fs::create_dir(path).unwrap();
    }
    let cwd = fs::canonicalize(cwd).unwrap();
    let program = format!("contract-child{}", env::consts::EXE_SUFFIX);
    let selected = bin.join(&program);
    fs::copy(env::current_exe().unwrap(), &selected).unwrap();
    platform::executable(&selected);
    let decoy_program = decoy.join(&program);
    fs::write(&decoy_program, b"not the resolved program").unwrap();
    platform::executable(&decoy_program);
    let path = resolve_with(Path::new(&program), &cwd, |key| {
        (key == "PATH").then(|| env::join_paths([&bin]).unwrap())
    })
    .unwrap();
    let path = fs::canonicalize(path).unwrap();
    assert_eq!(path, fs::canonicalize(&selected).unwrap());
    fs::write(cwd.join("cwd-marker"), "caller's working directory").unwrap();
    // A second lookup in the launch environment would find invalid executable bytes.
    let environment = BTreeMap::from([
        (OsString::from(SPAWN_PAYLOAD), SPAWN_VALUE.into()),
        ("PATH".into(), env::join_paths([&decoy]).unwrap()),
    ]);
    let mut file = open_verified_executable(&path).unwrap();
    let digest = hash(&mut file).unwrap();
    let output = run(async {
        let (child, _lease) = Launch {
            path: &path,
            file,
            sha256: &digest,
            cwd: &cwd,
            directory: open_verified_directory(&cwd).unwrap(),
            args: &[
                "--exact".into(),
                "foundation::fnd_spawn_child_payload".into(),
                "--nocapture".into(),
            ],
            environment: &environment,
        }
        .spawn_with(async |mut command| command.spawn())
        .await
        .unwrap();
        child.wait_with_output().await.unwrap()
    });
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("verified fixture ran"),
        "{stdout}\n{stderr}"
    );
}

#[test]
fn fnd_probe_rejects_enclosed_parents_and_cleans_up_an_empty_private_directory() {
    let root = temp_in(&env::temp_dir());
    let workspace = root.path().join("workspace");
    let enclosed = workspace.join("nested");
    let outside = root.path().join("scratch");
    fs::create_dir_all(&enclosed).unwrap();
    fs::create_dir(&outside).unwrap();
    platform::share(&outside);
    let workspace = fs::canonicalize(workspace).unwrap();

    let error = probe::directory("probe-", &enclosed, Some(&workspace), |_| Ok(false));
    assert!(matches!(error, Err(Error::Enclosed(_))));
    let error = probe::directory("probe-", &enclosed, None, |ancestor| {
        Ok(fs::canonicalize(ancestor)? == workspace)
    });
    assert!(matches!(error, Err(Error::Enclosed(_))));
    assert_eq!(fs::read_dir(&enclosed).unwrap().count(), 0);

    let lease = probe::directory("probe-", &outside, Some(&workspace), |ancestor| {
        Ok(fs::canonicalize(ancestor)? == workspace)
    })
    .unwrap();
    let path = lease.path().to_owned();
    assert_eq!(
        fs::canonicalize(&path).unwrap().parent(),
        Some(fs::canonicalize(outside).unwrap().as_path())
    );
    assert_eq!(fs::read_dir(&path).unwrap().count(), 0);
    platform::assert_owner_only(&path);
    fs::write(path.join("owned-probe-output"), b"output").unwrap();
    drop(lease);
    assert!(!path.try_exists().unwrap());
}

#[test]
fn fnd_admission_fnd_no_domain_enclosure_policy_is_the_callers() {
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

    let lease = probe::directory("probe-", &parent, None, |_| Ok(false))
        .expect("Foundation does not interpret a caller's workspace files");
    assert!(lease.path().is_dir());
    let refused = probe::directory("probe-", &parent, None, |ancestor| {
        ancestor.join("custom-enclosure").try_exists()
    });
    assert!(matches!(refused, Err(Error::Enclosed(_))));
}

#[test]
fn fnd_private_files_and_directories_exclude_other_users_in_a_shared_tree() {
    let root = temp_in(&env::temp_dir());
    let shared = root.path().join("shared");
    fs::create_dir(&shared).unwrap();
    platform::share(&shared);

    let private = shared.join("owner directory");
    create_private_dir(&private).unwrap();
    platform::assert_owner_only(&private);
    let fresh = private.join("fresh file");
    drop(
        private_options()
            .create_new(true)
            .write(true)
            .open(&fresh)
            .unwrap(),
    );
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
    let alias = platform::directory_alias(&real, &root.path().join("alias"));
    let expected = canonical_target(&real).unwrap();
    assert_eq!(canonical_target(&alias).unwrap(), expected);
    assert_eq!(
        canonical_target(&alias.join("nested").join("..").join("not created")).unwrap(),
        expected.join("not created"),
    );
    assert_ne!(canonical_target(&nested).unwrap(), expected);
}
