use std::{process::Stdio, time::Duration};

use process_wrap::tokio::ProcessGroup;

use super::*;

// Darwin killpg excludes zombies and returns EPERM for a zombie-only group.
// Other Unix kernels already accept this signal; their cleanup tests cover it.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn killing_a_zombie_only_group_succeeds_without_reaping_it_first() {
    let mut command = Command::new(true_program());
    command.env_clear().stdin(Stdio::null());
    let (gate, spawning) = spawn_gated(command).unwrap();
    let pid = gate.pid().await.unwrap();
    assert!(!process_group_exited(pid).unwrap());
    gate.admit().unwrap();
    drop(gate);
    let mut child = spawning.await.unwrap().unwrap();
    tokio::task::spawn_blocking(move || wait_for_zombie(pid))
        .await
        .unwrap();
    assert!(process_group_exited(pid).unwrap());
    // Exercise the real EPERM path, not an injected error or a delay.
    assert_eq!(
        child.child.start_kill().unwrap_err().raw_os_error(),
        Some(libc::EPERM)
    );
    child.kill().unwrap();
    assert!(child.wait().await.unwrap().success());
    assert!(process_group_exited(pid).unwrap());
    child.kill().unwrap();
}

#[tokio::test]
async fn a_cleaned_group_no_longer_owns_a_signal_target() {
    let mut command = Command::new(true_program());
    command.env_clear().stdin(Stdio::null());
    let (gate, spawning) = spawn_gated(command).unwrap();
    gate.pid().await.unwrap();
    gate.admit().unwrap();
    drop(gate);
    let mut child = spawning.await.unwrap().unwrap();
    assert!(child.wait_leader().await.unwrap().success());
    GROUP_SIGNALS.with(|count| count.set(0));
    child.cleanup().await.unwrap();
    assert_eq!(GROUP_SIGNALS.with(std::cell::Cell::get), 1);
    child.interrupt().unwrap();
    child.cleanup().await.unwrap();
    drop(child);
    assert_eq!(
        GROUP_SIGNALS.with(std::cell::Cell::get),
        1,
        "a cleaned group must never be signalled again"
    );
}

#[tokio::test]
async fn disconnect_before_identity_publication_cancels_and_reaps_native_child() {
    let mut command = Command::new(true_program());
    command.env_clear().stdin(Stdio::null());
    let mut checkpoint = BeforeIdentity::hold(&mut command);
    let (gate, spawning) = spawn_gated(command).unwrap();
    let pid = checkpoint.pid().await;
    // The native child exists, but it cannot publish its PID to the gate until
    // released. Its PID write now meets a disconnected socket and SIGPIPE.
    drop(gate);
    checkpoint.release().await;
    let error = spawning
        .await
        .expect("pre-admission cancellation must not panic")
        .err()
        .expect("an unadmitted native child must not be returned");
    assert_eq!(error.raw_os_error(), Some(libc::ECANCELED));
    assert!(
        process_start_time(pid).is_err(),
        "the native child must be reaped"
    );
}

#[tokio::test]
async fn native_death_before_identity_publication_closes_pid_observation_and_reaps() {
    let mut command = Command::new(true_program());
    command.env_clear().stdin(Stdio::null());
    let mut checkpoint = BeforeIdentity::hold(&mut command);
    let (gate, spawning) = spawn_gated(command).unwrap();
    let pid = checkpoint.pid().await;
    kill_owned(pid);
    // The parent's captured child endpoint must be closed after native spawn
    // returns, or PID observation would never learn that this child died.
    let error = gate.pid().await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    drop(gate);
    let error = spawning
        .await
        .expect("pre-admission death must not panic")
        .err()
        .expect("an unadmitted native child must not be returned");
    assert_eq!(error.raw_os_error(), Some(libc::ECANCELED));
    assert!(
        process_start_time(pid).is_err(),
        "the native child must be reaped"
    );
}

#[tokio::test]
async fn parent_disconnect_before_admission_prevents_exec_and_reaps() {
    let mut command = CommandWrap::with_new(true_program(), |command| {
        command.env_clear().stdin(Stdio::null());
    });
    command.wrap(ProcessGroup::leader());
    let (gate, spawning) = spawn(command).unwrap();
    let pid = gate.pid().await.unwrap();
    assert!(process_start_time(pid).is_ok());
    drop(gate);
    let error = tokio::time::timeout(Duration::from_secs(2), spawning)
        .await
        .unwrap()
        .unwrap()
        .err()
        .expect("the child must not exec");
    assert_eq!(error.raw_os_error(), Some(libc::ECANCELED));
    assert!(process_start_time(pid).is_err());
}
/// Hold a child immediately before its identity is published. Closing this owner on
/// assertion unwind releases pre_exec with cancellation, so spawning still reaps it.
pub struct BeforeIdentity(tokio::net::UnixStream);

impl BeforeIdentity {
    pub fn hold(command: &mut tokio::process::Command) -> Self {
        use std::{io, os::fd::AsRawFd, os::unix::net::UnixStream};

        let (parent, child) = UnixStream::pair().unwrap();
        parent.set_nonblocking(true).unwrap();
        let parent_fd = parent.as_raw_fd();
        // SAFETY: the forked child uses only async-signal-safe syscalls and stack
        // data. Both endpoints stay alive until spawn; closing the inherited parent
        // endpoint ensures dropping the fixture parent releases the child with EOF.
        unsafe {
            command.pre_exec(move || {
                libc::close(parent_fd);
                let fd = child.as_raw_fd();
                let pid = (libc::getpid() as u32).to_ne_bytes();
                let mut offset = 0;
                while offset < pid.len() {
                    let written =
                        libc::write(fd, pid[offset..].as_ptr().cast(), pid.len() - offset);
                    if written < 0 {
                        let error = io::Error::last_os_error();
                        if error.raw_os_error() == Some(libc::EINTR) {
                            continue;
                        }
                        return Err(error);
                    }
                    if written == 0 {
                        return Err(io::Error::from_raw_os_error(libc::EPIPE));
                    }
                    offset += written as usize;
                }
                let mut release = 0_u8;
                loop {
                    match libc::read(fd, (&mut release as *mut u8).cast(), 1) {
                        1 => return Ok(()),
                        -1 => {
                            let error = io::Error::last_os_error();
                            if error.raw_os_error() != Some(libc::EINTR) {
                                return Err(error);
                            }
                        }
                        _ => return Err(io::Error::from_raw_os_error(libc::ECANCELED)),
                    }
                }
            });
        }
        Self(tokio::net::UnixStream::from_std(parent).unwrap())
    }

    pub async fn pid(&mut self) -> u32 {
        use tokio::io::AsyncReadExt;
        let mut pid = [0; size_of::<u32>()];
        self.0.read_exact(&mut pid).await.unwrap();
        u32::from_ne_bytes(pid)
    }

    pub async fn release(&mut self) {
        use tokio::io::AsyncWriteExt;
        self.0.write_all(&[1]).await.unwrap();
    }
}

fn true_program() -> std::path::PathBuf {
    crate::platform::program::resolve_with(
        std::path::Path::new("true"),
        &std::env::current_dir().unwrap(),
        |key| std::env::var_os(key),
    )
    .unwrap()
}

fn kill_owned(pid: u32) {
    // SAFETY: the test owns this exact PID and has not released its gate.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
}

// Only the Darwin test requires a zombie that has not yet been reaped.
#[cfg(target_os = "macos")]
fn wait_for_zombie(pid: u32) {
    let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::uninit();
    // SAFETY: waitid writes siginfo_t for our child, and WNOWAIT keeps it unreaped.
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            pid,
            info.as_mut_ptr(),
            libc::WEXITED | libc::WNOWAIT,
        )
    };
    assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
}
