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

// Unix can make a path or an executable peer-writable with mode bits, including a sticky file.
#[cfg(unix)]
#[test]
fn git_lookup_refuses_a_replaceable_program_or_parent() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let program = bin.join("git");
    fs::write(&program, "inspect only").unwrap();
    let scope = root.path().join("workspace");
    const STICKY_WRITABLE_FILE: u32 = 0o1777;
    const SHARED_DIRECTORY: u32 = 0o777;
    const OWNER_ONLY: u32 = 0o700;
    let mode =
        |path: &Path, bits| fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
    mode(&program, STICKY_WRITABLE_FILE);
    assert_eq!(admit_git(&program, &scope), None);
    mode(&program, OWNER_ONLY);
    mode(&bin, SHARED_DIRECTORY);
    assert_eq!(admit_git(&program, &scope), None);
    mode(&bin, OWNER_ONLY);
    assert_eq!(
        admit_git(&program, &scope),
        Some(crate::platform::canonicalize(&program).unwrap())
    );
}
