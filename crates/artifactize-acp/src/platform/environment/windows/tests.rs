use std::{cell::Cell, collections::BTreeMap, env, fs, path::Path};

use crate::{
    platform::{environment, paths_equal, program},
    test_os::tempdir,
};

use super::{path_from_registry, with_search_path};

#[test]
fn a_running_agent_probe_finds_new_machine_and_user_paths_without_replacing_process_paths() {
    let scratch = tempdir();
    let process = scratch.path().join("process tools");
    let machine = scratch.path().join("machine tools");
    let user = scratch.path().join("user tools");
    for folder in [&process, &machine, &user] {
        fs::create_dir(folder).unwrap();
    }
    for folder in [&process, &machine, &user] {
        // The program resolver only looks up native files, it doesn't run them.
        fs::write(folder.join("existing-agent.exe"), []).unwrap();
    }
    let installed = user.join("new-agent.exe");
    fs::write(&installed, []).unwrap();
    let inherited = BTreeMap::from([("PaTh".into(), process.as_os_str().to_owned())]);
    let registered = Cell::new(false);
    let next_environment = || {
        with_search_path(inherited.clone(), || {
            [
                Some(env::join_paths([&machine, &process]).unwrap()),
                registered
                    .get()
                    .then(|| env::join_paths([Path::new("."), &user, &machine]).unwrap()),
            ]
        })
    };
    let resolve = |name: &str, environment: &BTreeMap<_, _>| {
        program::resolve_with(Path::new(name), scratch.path(), |name| {
            environment::lookup(environment, name).map(ToOwned::to_owned)
        })
    };

    let before = next_environment();
    assert!(resolve("new-agent", &before).is_err());
    registered.set(true);
    let after = next_environment();
    assert!(paths_equal(
        &resolve("new-agent", &after).unwrap(),
        &installed
    ));
    assert!(paths_equal(
        &resolve("existing-agent", &after).unwrap(),
        &process.join("existing-agent.exe")
    ));
    let path = environment::lookup(&after, "Path").unwrap();
    assert_eq!(
        env::split_paths(path).collect::<Vec<_>>(),
        [process, machine, user]
    );
}

#[test]
fn only_the_terminated_registry_string_enters_the_child_environment() {
    let path = r"C:\Program Files\Démo";
    let stored: Vec<_> = path
        .encode_utf16()
        .chain([0])
        .chain(r";C:\unread".encode_utf16())
        .chain([0])
        .collect();
    assert_eq!(path_from_registry(&stored).unwrap(), path);
}
