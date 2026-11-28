//! Executable selected by the spawn contract, deliberately not the test runner.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn main() {
    let receipts = PathBuf::from(
        env::args_os()
            .nth(1)
            .expect("absolute launch receipt directory"),
    );
    assert!(receipts.is_absolute());
    // Record the execution before consulting the environment or working directory.
    let pid = std::process::id();
    fs::File::create_new(receipts.join(pid.to_string())).unwrap();
    assert_eq!(
        env::var("BASE_CONTRACT_SPAWN_PAYLOAD").unwrap(),
        "literal value with spaces"
    );
    assert_eq!(
        fs::read_to_string("cwd-marker").unwrap(),
        "caller's working directory"
    );
    let keys: Vec<_> = env::vars_os().map(|(key, _)| key).collect();
    assert_eq!(keys.len(), 2, "only the caller's environment: {keys:?}");
    let decoy = env::join_paths([Path::new("..").join("decoy bin")]).unwrap();
    assert_eq!(env::var_os("PATH"), Some(decoy));
    println!("selected fixture ran");
}
