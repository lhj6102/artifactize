use super::*;
use crate::platform::files::canonicalize;

const PAYLOAD: &str = "NATIVE_LAUNCH_PAYLOAD";

#[test]
fn payload() {
    if let Some(value) = std::env::var_os(PAYLOAD) {
        assert_eq!(value, "explicit-env");
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_none());
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(
            std::fs::read(cwd.join("identity")).unwrap(),
            b"verified cwd"
        );
        println!("verified child executed");
    }
}

#[tokio::test]
async fn launch_uses_the_verified_bytes_cwd_and_environment() {
    let work = tempfile::tempdir().unwrap();
    let cwd = canonicalize(work.path()).unwrap();
    std::fs::write(cwd.join("identity"), b"verified cwd").unwrap();
    let path = canonicalize(&std::env::current_exe().unwrap()).unwrap();
    let mut file = open_verified_executable(&path).unwrap();
    let digest = hash(&mut file).unwrap();
    let args = [
        "--exact".into(),
        "platform::executable::tests::payload".into(),
        "--nocapture".into(),
    ];
    let environment = BTreeMap::from([(PAYLOAD.into(), "explicit-env".into())]);
    let (child, _stage) = Launch {
        path: &path,
        file,
        sha256: &digest,
        cwd: &cwd,
        directory: open_verified_directory(&cwd).unwrap(),
        args: &args,
        environment: &environment,
    }
    .spawn_with(async |mut command| command.spawn())
    .await
    .unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("verified child executed"));
}

#[tokio::test]
async fn mismatched_digest_never_reaches_spawn() {
    let path = canonicalize(&std::env::current_exe().unwrap()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let cwd = canonicalize(work.path()).unwrap();
    let result = Launch {
        path: &path,
        file: open_verified_executable(&path).unwrap(),
        sha256: &"0".repeat(64),
        cwd: &cwd,
        directory: open_verified_directory(&cwd).unwrap(),
        args: &[],
        environment: &BTreeMap::new(),
    }
    .spawn_with::<(), _>(async |_| panic!("a changed executable reached spawn"))
    .await;
    assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::PermissionDenied));
}

// Only Windows opens a batch script inside a separate command interpreter after spawning.
#[cfg(windows)]
#[tokio::test]
async fn verified_batch_path_is_pinned_for_the_launch_lease() {
    let work = tempfile::tempdir().unwrap();
    let cwd = canonicalize(work.path()).unwrap();
    let path = cwd.join("verified.cmd");
    std::fs::write(&path, "@echo verified script\r\n").unwrap();
    let mut file = open_verified_executable(&path).unwrap();
    let digest = hash(&mut file).unwrap();
    let (child, lease) = Launch {
        path: &path,
        file,
        sha256: &digest,
        cwd: &cwd,
        directory: open_verified_directory(&cwd).unwrap(),
        args: &[],
        environment: &BTreeMap::new(),
    }
    .spawn_with(async |mut command| command.spawn())
    .await
    .unwrap();
    assert!(std::fs::remove_file(&path).is_err());
    let output = child.wait_with_output().await.unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("verified script"));
    drop(lease);
    std::fs::remove_file(&path).unwrap();
}

// Windows may append .exe to a supplied application path. The verified native image
// must still run under an extensionless name rather than opening its .exe neighbor.
#[cfg(windows)]
#[tokio::test]
async fn extensionless_launch_uses_only_the_verified_image() {
    let work = tempfile::tempdir().unwrap();
    let cwd = canonicalize(work.path()).unwrap();
    std::fs::write(cwd.join("identity"), b"verified cwd").unwrap();
    let path = cwd.join("verified");
    std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
    std::fs::write(path.with_extension("exe"), b"not the program").unwrap();
    let mut file = open_verified_executable(&path).unwrap();
    let digest = hash(&mut file).unwrap();
    let (child, _stage) = Launch {
        path: &path,
        file,
        sha256: &digest,
        cwd: &cwd,
        directory: open_verified_directory(&cwd).unwrap(),
        args: &[
            "--exact".into(),
            "platform::executable::tests::payload".into(),
            "--nocapture".into(),
        ],
        environment: &BTreeMap::from([(PAYLOAD.into(), "explicit-env".into())]),
    }
    .spawn_with(async |mut command| command.spawn())
    .await
    .unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("verified child executed"));
}

// Unix stages the executable bytes rather than preventing changes to the original file.
#[cfg(unix)]
#[tokio::test]
async fn editing_the_source_after_staging_cannot_change_the_launched_image() {
    let work = tempfile::tempdir().unwrap();
    let cwd = canonicalize(work.path()).unwrap();
    std::fs::write(cwd.join("identity"), b"verified cwd").unwrap();
    let path = cwd.join("verified");
    std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
    let mut file = open_verified_executable(&path).unwrap();
    let digest = hash(&mut file).unwrap();
    let (child, _stage) = Launch {
        path: &path,
        file,
        sha256: &digest,
        cwd: &cwd,
        directory: open_verified_directory(&cwd).unwrap(),
        args: &[
            "--exact".into(),
            "platform::executable::tests::payload".into(),
            "--nocapture".into(),
        ],
        environment: &BTreeMap::from([(PAYLOAD.into(), "explicit-env".into())]),
    }
    .spawn_with(async |mut staged| {
        std::fs::write(&path, b"changed bytes").unwrap();
        staged.spawn()
    })
    .await
    .unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("verified child executed"));
}
