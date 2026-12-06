use std::{collections::BTreeMap, fs};

use super::*;

#[test]
fn git_lookup_skips_a_checkout_installation_and_uses_the_next_host_git() {
    let root = tempfile::tempdir().unwrap();
    let scope = root.path().join("project");
    let checkout = root.path().join("package-manager");
    let host = root.path().join("host");
    for dir in [&scope, &checkout, &host, &checkout.join(".git")] {
        fs::create_dir(dir).unwrap();
    }
    let place_git = |folder: &Path| {
        let path = folder.join(format!("git{}", std::env::consts::EXE_SUFFIX));
        fs::write(
            &path,
            "Git lookup inspects this file without executing it.\n",
        )
        .unwrap();
        crate::platform::image::set_executable(&fs::File::open(&path).unwrap(), true).unwrap();
        path
    };
    place_git(&checkout);
    let installed = place_git(&host);
    let scope = crate::platform::canonicalize(&scope).unwrap();
    let root = crate::platform::canonicalize(root.path()).unwrap();
    let path =
        |dirs: &[&Path]| BTreeMap::from([("PATH".into(), std::env::join_paths(dirs).unwrap())]);
    assert_eq!(host_git(&root, &scope, &path(&[&checkout])), None);
    assert_eq!(
        host_git(&root, &scope, &path(&[&checkout, &host])),
        Some(crate::platform::canonicalize(&installed).unwrap()),
    );
}
