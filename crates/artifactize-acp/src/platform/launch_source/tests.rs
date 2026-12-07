use super::*;

#[test]
fn recognizes_a_standard_node_shebang_without_starting_a_shell() {
    let script = PathBuf::from("agent");
    let parsed = shim(
        "#!/usr/bin/env node\nimport 'agent';\n",
        &script,
        &Environment::new(),
        |interpreter| interpreter == Path::new("node"),
    );
    assert_eq!(parsed, Some(("node".into(), script)));
}

#[test]
fn extracts_the_declared_entry_from_a_generated_posix_node_wrapper() {
    let install = tempfile::tempdir().unwrap();
    let script = install.path().join(".bin").join("agent");
    let text = "#!/bin/sh\n  if [ -x \"$basedir/node\" ]; then\n  exec \"$basedir/node\" \"$basedir/../agent/bin/source.js\" \"$@\"\nelse\n  exec node  \"$basedir/../agent/bin/source.js\" \"$@\"\nfi\n";
    let parsed = shim(text, &script, &Environment::new(), |interpreter| {
        interpreter == Path::new("node")
    })
    .unwrap();
    assert_eq!(
        parsed,
        (
            "node".into(),
            install.path().join(".bin").join("../agent/bin/source.js")
        )
    );
}

#[test]
fn extracts_the_declared_entry_from_a_generated_npm_batch_wrapper() {
    let install = tempfile::tempdir().unwrap();
    let script = install.path().join("agent.cmd");
    let text = r#"endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\node_modules\agent\source.js" %*"#;
    // Test the syntax reader directly on every OS; it doesn't call the native command shell.
    let parsed = batch_shim(text, &script, &Environment::new()).unwrap();
    assert_eq!(
        parsed,
        (
            "node".into(),
            install.path().join(r"node_modules\agent\source.js")
        )
    );
}

#[test]
fn path_alias_checks_read_common_prefixes_once_in_each_plan() {
    let fixture = tempfile::tempdir().unwrap();
    let parent = super::super::canonicalize(fixture.path())
        .unwrap()
        .join("packages");
    let mut reads = BTreeMap::<PathBuf, usize>::new();
    let paths: Vec<_> = (0..64).map(|i| parent.join(format!("bin-{i}"))).collect();
    for path in &paths {
        std::fs::create_dir_all(path).unwrap();
    }
    for plans in 1..=2 {
        let mut aliases = PathAliases::default();
        for path in &paths {
            let linked = aliases
                .check_with(
                    path,
                    |_| Ok::<_, io::Error>(()),
                    |prefix| {
                        *reads.entry(prefix.to_owned()).or_default() += 1;
                        alias_at(prefix)
                    },
                )
                .unwrap();
            assert!(!linked);
        }
        assert_eq!(reads[&parent], plans);
        assert!(reads.values().all(|count| *count == plans));
    }
}
