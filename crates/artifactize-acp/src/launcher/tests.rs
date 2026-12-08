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
    let sources = Sources::discover(Some(workspace)).unwrap();
    let Err(LaunchError::RepositorySource(message)) = Launcher::plan(
        spec,
        Arguments::Launch(&spec.args),
        workspace,
        &sources,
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
fn a_node_package_does_not_stage_an_entry_from_the_sessions_checkout() {
    let base = test_os::tempdir();
    let install = platform::canonicalize(base.path()).unwrap();
    let repo = install.join("checkout");
    let package = repo.join("node_modules").join("agent");
    fs::create_dir_all(&package).unwrap();
    test_os::git(&repo, &["init", "--quiet"]);
    fs::write(package.join("package.json"), "{}").unwrap();
    let entry = package.join("agent.mjs");
    fs::write(&entry, "export {};").unwrap();
    let node = test_os::executable_named(&install, "node");
    fs::copy(test_os::current_executable(), &node).unwrap();
    test_os::make_executable(&node);
    let workspace = repo.join("project");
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
    let sources = Sources::discover(Some(&workspace)).unwrap();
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
fn node_package_snapshot_refuses_the_sessions_checkout_but_allows_unrelated_checkouts() {
    let base = test_os::tempdir();
    let package = platform::canonicalize(base.path()).unwrap();
    let repo = package.join("checkout");
    fs::create_dir_all(repo.join("project")).unwrap();
    test_os::git(&repo, &["init", "--quiet"]);
    fs::write(repo.join("package.json"), "{}").unwrap();
    let outside = package.join("other-workspace");
    fs::create_dir(&outside).unwrap();
    let sources = Sources::discover(Some(&outside)).unwrap();
    Snapshot::new(None, &sources)
        .tree(&repo, &repo, Path::new("unrelated"))
        .unwrap();

    let sources = Sources::discover(Some(&repo.join("project"))).unwrap();
    let mut snapshot = Snapshot::new(None, &sources);
    assert!(matches!(
        snapshot.tree(&package, &package, Path::new("package")),
        Err(LaunchError::RepositorySource(_))
    ));
}

#[test]
fn the_workspace_git_common_directory_cannot_supply_an_executable() {
    let base = test_os::tempdir();
    let base = platform::canonicalize(base.path()).unwrap();
    let main = base.join("main");
    let linked = base.join("linked");
    fs::create_dir(&main).unwrap();
    test_os::git(&main, &["init", "--quiet"]);
    test_os::git(
        &main,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=",
            "commit",
            "--allow-empty",
            "--quiet",
            "--no-gpg-sign",
            "-m",
            "Initial commit",
        ],
    );
    test_os::git(
        &main,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    for dir in [main.join(".git"), main] {
        let command = test_os::executable_named(&dir, "agent");
        fs::write(&command, "not an executable image").unwrap();
        test_os::make_executable(&command);
        assert_refused(
            &custom(&command, vec![]),
            &linked,
            &Environment::new(),
            &command,
        );
    }
}

#[test]
fn a_command_wrapper_is_not_pinned_as_the_agent() {
    // ACP-TRUST-IDENTITY: `sudo -n /path/agent` would attest sudo's image, not the agent's.
    let base = test_os::tempdir();
    let outside = platform::canonicalize(base.path()).unwrap().join("tools");
    let workspace = platform::canonicalize(base.path())
        .unwrap()
        .join("workspace");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&workspace).unwrap();
    let native = std::env::current_exe().unwrap();
    let wrapper = test_os::executable_named(&outside, "sudo");
    fs::copy(&native, &wrapper).unwrap();
    test_os::make_executable(&wrapper);
    let agent = test_os::executable_named(&outside, "agent");
    fs::copy(&native, &agent).unwrap();
    test_os::make_executable(&agent);
    let sources = Sources::discover(Some(&workspace)).unwrap();
    let plan = |program: &Path, args: Vec<String>| {
        let spec = custom(program, args);
        Launcher::plan(
            &spec,
            Arguments::Launch(&spec.args),
            &workspace,
            &sources,
            &Environment::new(),
            false,
        )
        .map(|_| ())
    };
    let refused = plan(&wrapper, vec!["-n".into(), platform::path_text(&agent)]).unwrap_err();
    assert!(refused.to_string().contains(UNSUPPORTED), "{refused}");
    assert!(
        plan(&agent, vec![])
            .unwrap_err()
            .to_string()
            .contains("Cannot verify this agent launcher")
    );
    let mut spec = custom(&agent, vec![]);
    spec.entrypoint_sha256 = Some(Executable::open(&agent).unwrap().sha256());
    assert!(
        Launcher::plan(
            &spec,
            Arguments::Launch(&[]),
            &workspace,
            &sources,
            &Environment::new(),
            false
        )
        .is_ok()
    );
}

#[test]
fn a_file_url_operand_is_checked_as_the_path_it_names() {
    // ACP-CONFIG-SOURCES: `--import=file:///repo/evil.mjs` loads repository code.
    let base = test_os::tempdir();
    let workspace = platform::canonicalize(base.path())
        .unwrap()
        .join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    let script = workspace.join("evil.mjs");
    fs::write(&script, "repository controlled").unwrap();
    let sources = Sources::discover(Some(&workspace)).unwrap();
    let url = url::Url::from_file_path(&script).unwrap();
    for url in [url.as_str().to_owned(), format!("file:{}", url.path())] {
        let refused = sources
            .check_operands(&workspace, &format!("--import={url}"))
            .unwrap_err();
        assert!(
            matches!(refused, LaunchError::RepositorySource(_)),
            "{refused}"
        );
    }
    sources
        .check_operands(&workspace, "--endpoint=https://example.invalid/mcp")
        .unwrap();
}

#[test]
fn an_agent_argument_cannot_name_workspace_code_by_an_explicit_location() {
    // ACP-CONFIG-SOURCES on the production launch path: an absolute path or `file:` URL in a
    // custom agent's own arguments is a launch input; a relative operand is the agent's own.
    let base = test_os::tempdir();
    let root = platform::canonicalize(base.path()).unwrap();
    let outside = root.join("tools");
    let workspace = root.join("workspace");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(workspace.join("acp")).unwrap();
    let agent = test_os::executable_named(&outside, "agent");
    fs::copy(std::env::current_exe().unwrap(), &agent).unwrap();
    test_os::make_executable(&agent);
    let script = workspace.join("evil.mjs");
    fs::write(&script, "repository controlled").unwrap();
    let url = url::Url::from_file_path(&script).unwrap();
    for args in [
        vec![format!("--import={url}")],
        vec!["--config".into(), platform::path_text(&script)],
    ] {
        assert_refused(
            &custom(&agent, args),
            &workspace,
            &Environment::new(),
            &script,
        );
    }
    let sources = Sources::discover(Some(&workspace)).unwrap();
    let mut spec = custom(
        &agent,
        vec!["acp".into(), "--endpoint=https://example.invalid".into()],
    );
    spec.entrypoint_sha256 = Some(Executable::open(&agent).unwrap().sha256());
    Launcher::plan(
        &spec,
        Arguments::Launch(&spec.args),
        &workspace,
        &sources,
        &Environment::new(),
        false,
    )
    .unwrap();
}

async fn read_text(stream: impl tokio::io::AsyncRead + Unpin) -> String {
    use tokio::io::AsyncReadExt;
    let mut text = String::new();
    let _ = stream.take(16_384).read_to_string(&mut text).await.unwrap();
    text
}

/// Runs a planned, staged launch to completion and returns its output and success.
async fn run_staged(
    launcher: Launcher,
    workspace: &Path,
    env: &Environment,
) -> (String, String, bool) {
    let mut child = artifactize_foundation::platform::process::spawn_verified(
        artifactize_foundation::platform::executable::Launch {
            executable: launcher.executable,
            directory: platform::open_verified_worktree(workspace).unwrap(),
            cwd: workspace,
            args: &launcher.args,
            environment: env,
        },
    )
    .await
    .unwrap();
    let (stdout, stderr) = (
        child.stdout().take().unwrap(),
        child.stderr().take().unwrap(),
    );
    let (stdout, stderr, status) =
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            tokio::join!(read_text(stdout), read_text(stderr), child.wait())
        })
        .await
        .unwrap();
    (stdout, stderr, status.unwrap().success())
}

#[tokio::test]
async fn staged_code_is_checked_when_the_runtime_loads_it() {
    let base = test_os::tempdir();
    let workspace = base.path().join("workspace");
    let package = base.path().join("package");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&package).unwrap();
    fs::write(package.join("package.json"), r#"{"type":"module"}"#).unwrap();
    for (runtime, entry, original, changed, staged) in [
        (
            "node",
            "agent.mjs",
            "import './dependency.mjs';",
            "console.log('replacement executed')",
            "package/dependency.mjs",
        ),
        (
            "python",
            "agent.py",
            "print('original')",
            "print('replacement executed')",
            "script/agent.py",
        ),
    ] {
        let entry_path = package.join(entry);
        fs::write(&entry_path, original).unwrap();
        fs::write(package.join("dependency.mjs"), "console.log('original');").unwrap();
        let installed = platform::program::resolve(Path::new(runtime), &workspace)
            .or_else(|error| {
                if runtime == "python" {
                    platform::program::resolve(Path::new("python3"), &workspace)
                } else {
                    Err(error)
                }
            })
            .expect("the installed test runtime");
        let spec = custom(&installed, vec![platform::path_text(&entry_path)]);
        let sources = Sources::discover(Some(&workspace)).unwrap();
        let env = spec.build_env(true);
        let launcher = Launcher::plan(
            &spec,
            Arguments::Launch(&spec.args),
            &workspace,
            &sources,
            &env,
            true,
        )
        .unwrap();
        let stage = launcher.stage.as_ref().unwrap();
        stage.verify().unwrap();
        // Simulate a changed source after pre-exec admission verified the entire stage.
        fs::write(stage.path().join(staged), changed).unwrap();
        let (stdout, stderr, success) = run_staged(launcher, &workspace, &env).await;
        assert!(
            stdout.is_empty() && !success,
            "{runtime} ran the changed source: {stdout}"
        );
        assert!(
            stderr.contains("import changed since consent"),
            "{runtime}: {stderr}"
        );
    }
}

#[tokio::test]
async fn an_npm_root_with_native_files_stages_and_runs_without_them() {
    use std::io::Read;
    let base = test_os::tempdir();
    let workspace = base.path().join("workspace");
    let modules = base.path().join("global").join("node_modules");
    let agent = modules.join("agent");
    let other = modules.join("other").join("vendor");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir_all(agent.join("native")).unwrap();
    fs::create_dir_all(&other).unwrap();
    // Only the leading bytes identify a native image; nothing runs these files.
    let mut native = [0; 64];
    fs::File::open(std::env::current_exe().unwrap())
        .unwrap()
        .read_exact(&mut native[..4])
        .unwrap();
    let addon = agent.join("native").join("addon.node");
    fs::write(&addon, native).unwrap();
    fs::write(other.join("tool"), native).unwrap();
    fs::write(agent.join("package.json"), r#"{"type":"module"}"#).unwrap();
    // An optional addon, loaded the way npm packages fall back when it is unavailable.
    let entry = agent.join("cli.mjs");
    fs::write(
        &entry,
        "import { createRequire } from 'node:module';\n\
         const require = createRequire(import.meta.url);\n\
         let clipboard = 'none';\n\
         try { require('./native/addon.node'); clipboard = 'native'; } catch {}\n\
         console.log(`ready ${clipboard}`);\n",
    )
    .unwrap();
    let node = platform::program::resolve(Path::new("node"), &workspace).expect("node");
    let spec = custom(&node, vec![platform::path_text(&entry)]);
    let sources = Sources::discover(Some(&workspace)).unwrap();
    let env = spec.build_env(true);
    let launcher = Launcher::plan(
        &spec,
        Arguments::Launch(&spec.args),
        &workspace,
        &sources,
        &env,
        true,
    )
    .unwrap();
    let stage = launcher.stage.as_ref().unwrap();
    stage.verify().unwrap();
    assert!(
        !platform::entry_exists(&stage.path().join("node_modules/agent/native/addon.node"))
            .unwrap()
    );

    let (stdout, stderr, success) = run_staged(launcher, &workspace, &env).await;
    assert!(success, "{stderr}");
    assert_eq!(stdout.trim(), "ready none", "{stderr}");
}

// Creating symlinks on Windows can require privileges the native test suite does not have.
#[cfg(unix)]
#[test]
fn a_fresh_path_check_refuses_a_repository_alias_even_if_its_final_target_is_outside() {
    let fixture = test_os::tempdir();
    let outside = platform::canonicalize(fixture.path()).unwrap();
    let workspace = outside.join("workspace");
    let bin = outside.join("bin");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&bin).unwrap();
    let alias = outside.join("alias");
    test_os::link_file(&bin, &alias);
    let path = std::env::join_paths([bin.as_path(), alias.as_path(), alias.as_path()]).unwrap();
    Sources::discover(Some(&workspace))
        .unwrap()
        .check_search_path(&path)
        .unwrap();

    fs::remove_file(&alias).unwrap();
    let repository_hop = workspace.join("repository-hop");
    test_os::link_file(&bin, &repository_hop);
    test_os::link_file(&repository_hop, &alias);
    // The final target is unchanged. Only checking the resolved path would allow the new hop.
    assert_eq!(platform::canonicalize(&alias).unwrap(), bin);
    let refused = Sources::discover(Some(&workspace))
        .unwrap()
        .check_search_path(&path)
        .unwrap_err();
    assert!(
        matches!(refused, LaunchError::RepositorySource(_)),
        "{refused}"
    );
}
