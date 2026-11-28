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
