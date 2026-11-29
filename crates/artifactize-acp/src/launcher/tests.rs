use super::*;
use crate::{
    catalog::{AgentTier, preset_by_id},
    test_os,
};
use std::fs;

fn custom(program: &Path, args: Vec<String>) -> AgentSpec {
    let mut spec = AgentSpec::from_preset(preset_by_id("antigravity").unwrap());
    spec.tier = AgentTier::Custom;
    spec.program = platform::path_text(program);
    spec.args = args;
    spec
}

fn assert_refused(spec: &AgentSpec, workspace: &Path, env: &Environment, source: &Path) {
    let Err(LaunchError::RepositorySource(message)) = Launcher::plan(
        spec,
        Arguments::Launch(&spec.args),
        workspace,
        Some(workspace),
        env,
        false,
    ) else {
        panic!("expected a typed refusal for {}", source.display());
    };
    assert!(message.contains(&platform::path_text(source)), "{message}");
}

#[test]
fn a_native_command_from_the_workspace_or_its_enclosing_checkout_is_refused() {
    let base = test_os::tempdir();
    let repo = platform::canonicalize(base.path())
        .unwrap()
        .join("checkout");
    let workspace = repo.join("project");
    fs::create_dir_all(&workspace).unwrap();
    let binary = |directory: &Path| {
        let path = test_os::executable_named(directory, "agent");
        fs::write(&path, "not an executable image").unwrap();
        test_os::make_executable(&path);
        path
    };
    let program = binary(&workspace);
    let env = BTreeMap::from([(
        OsString::from("PATH"),
        platform::paths::join_search_path([&workspace]).unwrap(),
    )]);
    assert_refused(
        &custom(Path::new(program.file_name().unwrap()), vec![]),
        &workspace,
        &env,
        &program,
    );

    test_os::git(&repo, &["init", "--quiet"]);
    let program = binary(&repo);
    assert_refused(
        &custom(&program, vec![]),
        &workspace,
        &Environment::new(),
        &program,
    );
}

#[test]
fn a_node_package_does_not_stage_an_entry_from_a_checkout() {
    let base = test_os::tempdir();
    let install = platform::canonicalize(base.path()).unwrap();
    let repo = install.join("checkout");
    let package = repo.join("node_modules").join("agent");
    fs::create_dir_all(&package).unwrap();
    fs::write(repo.join(".git"), "gitdir: ../linked-worktree").unwrap();
    fs::write(package.join("package.json"), "{}").unwrap();
    let entry = package.join("agent.mjs");
    fs::write(&entry, "export {};").unwrap();
    let node = test_os::executable_named(&install, "node");
    fs::copy(test_os::current_executable(), &node).unwrap();
    test_os::make_executable(&node);
    let workspace = install.join("unrelated-workspace");
    fs::create_dir(&workspace).unwrap();
    assert_refused(
        &custom(&node, vec![platform::path_text(&entry)]),
        &workspace,
        &Environment::new(),
        &entry,
    );
}

// Creating symlinks on Windows can require privileges the native test suite does not have.
#[cfg(unix)]
#[test]
fn an_outside_alias_cannot_use_a_workspace_link_to_select_an_outside_image() {
    let base = test_os::tempdir();
    let install = platform::canonicalize(base.path()).unwrap();
    let workspace = install.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let entry = test_os::executable_named(&install, "agent");
    fs::write(&entry, "not an executable image").unwrap();
    test_os::make_executable(&entry);
    let repository_alias = workspace.join("selected-agent");
    test_os::link_file(&entry, &repository_alias);
    let outside_alias = install.join("launcher");
    test_os::link_file(&repository_alias, &outside_alias);
    assert_refused(
        &custom(&outside_alias, vec![]),
        &workspace,
        &Environment::new(),
        &repository_alias,
    );
}

// Creating symlinks on Windows can require privileges the native test suite does not have.
#[cfg(unix)]
#[test]
fn a_shim_cannot_select_a_workspace_interpreter_through_an_outside_link() {
    let base = test_os::tempdir();
    let install = platform::canonicalize(base.path()).unwrap();
    let workspace = install.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let runtime = test_os::executable_named(&workspace, "node");
    fs::write(&runtime, "not an executable image").unwrap();
    test_os::make_executable(&runtime);
    let alias = install.join(runtime.file_name().unwrap());
    test_os::link_file(&runtime, &alias);
    let entry = install.join("agent.mjs");
    fs::write(&entry, "export {};").unwrap();
    let shim = install.join("agent");
    test_os::write_environment_shim(&shim);
    let env = Environment::from([
        ("TEST_PROGRAM".into(), alias.into_os_string()),
        ("TEST_ENTRY".into(), entry.into_os_string()),
    ]);
    assert_refused(&custom(&shim, vec![]), &workspace, &env, &runtime);
}

// Creating symlinks on Windows can require privileges the native test suite does not have.
#[cfg(unix)]
#[test]
fn node_and_python_refuse_configuration_linked_from_the_workspace() {
    let base = test_os::tempdir();
    let install = platform::canonicalize(base.path()).unwrap();
    let workspace = install.join("workspace");
    let package = install.join("agent");
    let bin = install.join("runtime").join("bin");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&package).unwrap();
    fs::create_dir_all(&bin).unwrap();
    let entry = package.join("agent.mjs");
    fs::write(&entry, "export {};").unwrap();
    let sources = Sources::new(Some(&workspace)).unwrap();
    let manifest = workspace.join("package.json");
    fs::write(&manifest, "{}").unwrap();
    test_os::link_file(&manifest, &package.join("package.json"));
    assert!(matches!(
        node_root(&entry, &sources),
        Err(LaunchError::RepositorySource(message)) if message.contains(&platform::path_text(&manifest))
    ));

    let config = workspace.join("pyvenv.cfg");
    fs::write(&config, "include-system-site-packages = false").unwrap();
    test_os::link_file(&config, &install.join("runtime").join("pyvenv.cfg"));
    let runtime = bin.join("python");
    assert!(matches!(
        platform::image::runtime_image(&runtime, runtime.clone(), |path| sources.resolve(path)),
        Err(LaunchError::RepositorySource(message)) if message.contains(&platform::path_text(&config))
    ));
}

#[test]
fn node_package_snapshot_refuses_an_enclosed_repository() {
    let base = test_os::tempdir();
    let package = platform::canonicalize(base.path()).unwrap();
    let repo = package.join("checkout");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(repo.join("package.json"), "{}").unwrap();
    let sources = Sources::new(None).unwrap();
    let mut snapshot = Snapshot::new(None, &sources);
    assert!(matches!(
        snapshot.tree(&package, &package, Path::new("package")),
        Err(LaunchError::RepositorySource(_))
    ));
}
