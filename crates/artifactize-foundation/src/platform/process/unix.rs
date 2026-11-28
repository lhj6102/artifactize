//! Process groups, the pre-exec admission gate, and OS process start times.

use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::{fd::AsRawFd, unix::net::UnixStream},
    sync::{Arc, mpsc},
};

use crate::platform::executable::{Launch, Lease};
use process_wrap::tokio::{ChildWrapper, CommandWrap, ProcessGroup};
use tokio::{
    io::unix::AsyncFd,
    process::{ChildStderr, ChildStdin, ChildStdout, Command},
    task::JoinHandle,
};

/// The child's process group, killed when dropped.
pub struct Child {
    child: Box<dyn ChildWrapper>,
    group: Option<super::ChildIdentity>,
    _verified: Option<Lease>,
}

use super::ProcessOutcome;

impl Child {
    pub fn stdin(&mut self) -> &mut Option<ChildStdin> {
        self.child.stdin()
    }

    pub fn stdout(&mut self) -> &mut Option<ChildStdout> {
        self.child.stdout()
    }

    pub fn stderr(&mut self) -> &mut Option<ChildStderr> {
        self.child.stderr()
    }

    /// Wait for the leader, then reap the rest of its group.
    pub async fn wait(&mut self) -> io::Result<ProcessOutcome> {
        self.child.wait().await.map(ProcessOutcome::from_native)
    }

    /// Session liveness is the leader's, not its descendants'.
    pub async fn wait_leader(&mut self) -> io::Result<ProcessOutcome> {
        self.child
            .inner_mut()
            .wait()
            .await
            .map(ProcessOutcome::from_native)
    }

    pub fn try_wait_leader(&mut self) -> io::Result<Option<ProcessOutcome>> {
        self.child
            .inner_mut()
            .try_wait()
            .map(|status| status.map(ProcessOutcome::from_native))
    }

    /// Ask the group to stop with SIGTERM.
    pub fn interrupt(&self) -> io::Result<()> {
        if let Some(group) = self.group {
            signal_saved_group(group, libc::SIGTERM)
        } else {
            Ok(())
        }
    }

    /// SIGKILL the group; a group that is already gone is not an error.
    pub fn kill(&mut self) -> io::Result<()> {
        if let Some(group) = self.group {
            kill_saved_group(group)?;
            // No later wait, cleanup or Drop may signal this numeric PGID again.
            self.group = None;
        }
        Ok(())
    }

    pub async fn cleanup(&mut self) -> io::Result<ProcessOutcome> {
        self.kill()?;
        self.wait().await
    }

    /// Let what the child left running in its group, such as a browser it opened, go on:
    /// dropping this kills nothing.
    pub fn release(mut self) -> io::Result<()> {
        self.group = None;
        Ok(())
    }
}

/// Darwin proc_info.h: a process committed to exit() can still report SRUN
/// before becoming SZOMB. It can no longer execute user code or fork descendants.
#[cfg(target_os = "macos")]
const PROC_FLAG_INEXIT: u32 = 4;

#[cfg(target_os = "macos")]
fn process_group_exited(pgid: u32) -> io::Result<bool> {
    let pgid = i32::try_from(pgid).map_err(|_| io::ErrorKind::InvalidInput)?;
    // libproc returns PID counts, not bytes, including spare capacity on a size query.
    // SAFETY: a null buffer asks for capacity and does not read or write records.
    let capacity = unsafe { libc::proc_listpgrppids(pgid, std::ptr::null_mut(), 0) };
    if capacity <= 0 {
        return Err(io::Error::last_os_error());
    }
    let bytes = capacity
        .checked_mul(std::mem::size_of::<i32>() as i32)
        .ok_or_else(|| io::Error::other("process group information size overflow"))?;
    // Bound kernel-reported allocations and reject a truncated list rather than
    // overlooking a live descendant. No signalling or enumeration retries.
    const MAX_GROUP_INFO_BYTES: i32 = 16 * 1024 * 1024;
    if bytes > MAX_GROUP_INFO_BYTES {
        return Err(io::Error::other("process group information exceeds 16 MiB"));
    }
    let mut pids = vec![0_i32; capacity as usize];
    // libproc also returns zero on error. Clear this thread's errno before the call
    // so an empty group is distinguishable from a failed enumeration.
    // SAFETY: __error returns this thread's writable errno; the aligned PID buffer
    // has the queried byte capacity. Both calls execute on the same thread.
    let (read, error) = unsafe {
        *libc::__error() = 0;
        let read = libc::proc_listpgrppids(pgid, pids.as_mut_ptr().cast(), bytes);
        (read, io::Error::last_os_error())
    };
    if read < 0 || (read == 0 && error.raw_os_error() != Some(0)) {
        return Err(error);
    }
    if read >= capacity {
        return Err(io::Error::other("incomplete process group information"));
    }
    for pid in pids.into_iter().take(read as usize) {
        // Include zombies explicitly. ESRCH means the listed member was reaped
        // during inspection; every other lookup error must remain an error.
        match process_info(pid) {
            Ok(info)
                if info.pbi_pgid == pgid as u32
                    && info.pbi_status != libc::SZOMB
                    && info.pbi_flags & PROC_FLAG_INEXIT == 0 =>
            {
                return Ok(false);
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

/// Spawn `command` as the leader of a new process group, held before exec until admitted.
pub fn spawn_gated(command: Command) -> io::Result<(Gate, JoinHandle<io::Result<Child>>)> {
    let mut command = CommandWrap::from(command);
    command.wrap(ProcessGroup::leader());
    spawn(command)
}

/// Spawn the verified file with the stack's process-group/admission lifecycle.
pub async fn spawn_verified(launch: Launch<'_>) -> io::Result<Child> {
    let (mut spawned, lease) = launch.spawn_with(spawn_now).await?;
    spawned._verified = Some(lease);
    Ok(spawned)
}

/// Spawn `command` as the leader of a new process group, running at once. Without the gate's
/// `pre_exec` std starts it with `posix_spawn`, whose cost does not grow with this process's
/// memory as `fork`'s copy of its page tables does.
pub async fn spawn_now(command: Command) -> io::Result<Child> {
    let mut command = CommandWrap::from(command);
    command.wrap(ProcessGroup::leader());
    let child = command.spawn()?;
    // Unreaped until waited for, the leader keeps its /proc entry even if it already exited.
    let pid = child.id().expect("a newly spawned child has a PID");
    Ok(Child {
        group: Some(super::child_identity(pid)?),
        child,
        _verified: None,
    })
}

/// Spawn in a session of its own, for a desktop handoff that outlives artifactize.
pub fn spawn_detached(mut command: Command) -> io::Result<tokio::process::Child> {
    // SAFETY: the forked child calls only setsid, which is async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.spawn()
}

pub fn spawn_run(command: Command) -> io::Result<tokio::process::Child> {
    spawn_detached(command)
}

/// Spawn a program that hands part of its work to the desktop, such as a sign-in that opens
/// the browser, as [`spawn_now`] does: Unix programs open no console window.
pub async fn spawn_windowless(command: Command) -> io::Result<Child> {
    spawn_now(command).await
}

/// A desktop handoff whose output pipes a Tool log drains. Like [`spawn_detached`] it gets
/// its own session; it also ignores SIGPIPE, so that once nobody reads the pipes any more (the
/// review's process exited) a write fails with EPIPE instead of killing the program.
pub fn spawn_watched(mut command: Command) -> io::Result<tokio::process::Child> {
    // SAFETY: the forked child calls only setsid and signal, which are async-signal-safe.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            if libc::signal(libc::SIGPIPE, libc::SIG_IGN) == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.spawn()
}

/// Unix programs open no console window; a host probe runs as it is.
pub fn hide_console_window(_command: &mut std::process::Command) {}

/// The index of `starttime` (field 22 of /proc/PID/stat, see proc(5)) among the fields after
/// the command name. The name, field 2, is cut off at its closing parenthesis because it may
/// contain spaces, so the remaining fields start at field 3: 22 - 3 = 19.
#[cfg(not(target_os = "macos"))]
const START_TIME_AFTER_NAME: usize = 22 - 3;

/// Field 22 of /proc/PID/stat: the start time in clock ticks since boot.
#[cfg(not(target_os = "macos"))]
pub fn process_start_time(pid: u32) -> io::Result<u64> {
    process_stat(pid).map(|(_, start)| start)
}

#[cfg(not(target_os = "macos"))]
fn process_stat(pid: u32) -> io::Result<(ProcessState, u64)> {
    // A process that exits between opening its stat file and reading it answers ESRCH:
    // it is gone, as when the file no longer exists.
    let stat = std::fs::read(format!("/proc/{pid}/stat")).map_err(|error| {
        if error.raw_os_error() == Some(libc::ESRCH) {
            io::Error::new(io::ErrorKind::NotFound, error)
        } else {
            error
        }
    })?;
    parse_process_stat(&stat)
}

#[cfg(not(target_os = "macos"))]
enum ProcessState {
    Live,
    Exited,
}

#[cfg(not(target_os = "macos"))]
fn parse_process_stat(stat: &[u8]) -> io::Result<(ProcessState, u64)> {
    // comm is arbitrary bytes, possibly containing parentheses. Only the fields after
    // its final ')' have an ASCII grammar; never decode the name as UTF-8.
    let end = stat
        .iter()
        .rposition(|&byte| byte == b')')
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid process stat"))?;
    let mut fields = stat[end + 1..]
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|field| !field.is_empty());
    let state = match fields.next() {
        Some(b"Z" | b"X" | b"x") => ProcessState::Exited,
        Some(b"R" | b"S" | b"D" | b"T" | b"t" | b"W" | b"K" | b"P" | b"I") => ProcessState::Live,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid process state",
            ));
        }
    };
    let start = fields
        .nth(START_TIME_AFTER_NAME - 1)
        .and_then(|field| std::str::from_utf8(field).ok()?.parse().ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid child process start time",
            )
        })?;
    Ok((state, start))
}

/// An unreaped zombie still has an identity, but cannot own live execution.
#[cfg(not(target_os = "macos"))]
pub fn running_process_start_time(pid: u32) -> io::Result<u64> {
    let (state, start) = process_stat(pid)?;
    if matches!(state, ProcessState::Exited) {
        Err(io::ErrorKind::NotFound.into())
    } else {
        Ok(start)
    }
}

#[cfg(target_os = "macos")]
pub fn running_process_start_time(pid: u32) -> io::Result<u64> {
    let pid = i32::try_from(pid).map_err(|_| io::ErrorKind::InvalidInput)?;
    let info = process_info(pid)?;
    if info.pbi_status == libc::SZOMB || info.pbi_flags & PROC_FLAG_INEXIT != 0 {
        Err(io::ErrorKind::NotFound.into())
    } else {
        process_birth_time(info)
    }
}

/// macOS exposes the kernel's process birth timestamp, in microseconds since the epoch.
/// Keep its full precision: seconds alone cannot distinguish rapidly reused PIDs.
#[cfg(target_os = "macos")]
pub fn process_start_time(pid: u32) -> io::Result<u64> {
    let pid = i32::try_from(pid).map_err(|_| io::ErrorKind::InvalidInput)?;
    if pid <= 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    process_birth_time(process_info(pid)?)
}

#[cfg(target_os = "macos")]
fn process_birth_time(info: libc::proc_bsdinfo) -> io::Result<u64> {
    const MICROSECONDS_PER_SECOND: u64 = 1_000_000;
    info.pbi_start_tvsec
        .checked_mul(MICROSECONDS_PER_SECOND)
        .and_then(|seconds| seconds.checked_add(info.pbi_start_tvusec))
        .ok_or_else(|| io::Error::other("invalid child process start time"))
}

#[cfg(target_os = "macos")]
fn process_info(pid: i32) -> io::Result<libc::proc_bsdinfo> {
    // Retrieve an unreaped process's identity too; liveness callers distinguish a
    // zombie from an active member by inspecting its status and flags.
    const INCLUDE_ZOMBIES: u64 = 1;
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: a writable buffer of the exact size required by PROC_PIDTBSDINFO. The
    // initialized fields are read only if the kernel reports the complete struct.
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            INCLUDE_ZOMBIES,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read <= 0 {
        let error = io::Error::last_os_error();
        // proc_pidinfo reports ESRCH for a departed PID; liveness treats this like
        // Linux procfs ENOENT, not a supervision error.
        return Err(if error.raw_os_error() == Some(libc::ESRCH) {
            io::ErrorKind::NotFound.into()
        } else {
            error
        });
    }
    if read != size {
        return Err(io::Error::other("incomplete child process information"));
    }
    // SAFETY: proc_pidinfo wrote the entire struct.
    let info = unsafe { info.assume_init() };
    if info.pbi_pid != pid as u32 {
        return Err(io::Error::other("invalid child process identity"));
    }
    Ok(info)
}

/// The one byte the parent writes on the gate socket to admit the held child past
/// `pre_exec`. Its value carries no meaning beyond "admitted"; the handshake only checks
/// that this exact byte, not some other write, arrived.
const GATE_ADMIT: u8 = 1;

pub struct Gate {
    socket: Arc<AsyncFd<UnixStream>>,
    admitted: mpsc::Sender<super::ChildIdentity>,
}

/// The held child after reading its one-time PID message and capturing its identity.
pub struct IdentifiedGate {
    gate: Gate,
    identity: super::ChildIdentity,
}

impl Gate {
    pub async fn identify(self) -> io::Result<IdentifiedGate> {
        // The child writes its PID as a native-endian u32.
        let mut bytes = [0; size_of::<u32>()];
        let mut offset = 0;
        while offset < bytes.len() {
            let mut ready = self.socket.readable().await?;
            match ready.try_io(|socket| socket.get_ref().read(&mut bytes[offset..])) {
                Ok(Ok(0)) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(Ok(count)) => offset += count,
                Ok(Err(error)) => return Err(error),
                Err(_) => continue,
            }
        }
        let pid = u32::from_ne_bytes(bytes);
        let identity = super::child_identity(pid)?;
        Ok(IdentifiedGate {
            gate: self,
            identity,
        })
    }
}

impl IdentifiedGate {
    pub fn pid(&self) -> u32 {
        self.identity.pid.get()
    }

    pub fn admit(self) -> io::Result<()> {
        self.gate.socket.get_ref().write_all(&[GATE_ADMIT])?;
        // A native spawn is not proof of admission: a pre_exec child killed by
        // SIGPIPE also closes std's exec-error pipe without reporting an errno.
        // Publish the saved, inert identity only after opening the gate; the
        // spawning thread waits for this handoff or for Gate drop to cancel it.
        self.gate
            .admitted
            .send(self.identity)
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        // shutdown also disconnects the copy held alive by the spawning thread.
        let _ = self.socket.get_ref().shutdown(Shutdown::Both);
    }
}

fn spawn(mut command: CommandWrap) -> io::Result<(Gate, JoinHandle<io::Result<Child>>)> {
    let (parent, child) = UnixStream::pair()?;
    parent.set_nonblocking(true)?;
    let (admitted, admission) = mpsc::channel();
    let gate = Gate {
        socket: Arc::new(AsyncFd::new(parent)?),
        admitted,
    };
    let parent = gate.socket.clone();
    let mut inherited = descriptors::Inherited::reserve();
    // SAFETY: the forked child uses only async-signal-safe syscalls, stack data and the
    // memory reserved above. Both descriptors stay alive until spawn completes; CLOEXEC
    // closes the child endpoint on exec. Closing the inherited parent endpoint makes EOF
    // meaningful. The other runs' pipes this child inherited go before it is held, so
    // that it cannot keep their output open while it waits for admission.
    unsafe {
        command.command_mut().pre_exec(move || {
            libc::close(parent.get_ref().as_raw_fd());
            let fd = child.as_raw_fd();
            inherited.release(fd);
            let pid = (libc::getpid() as u32).to_ne_bytes();
            let mut offset = 0;
            while offset < pid.len() {
                let written = libc::write(fd, pid[offset..].as_ptr().cast(), pid.len() - offset);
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
            let mut admission = 0_u8;
            loop {
                match libc::read(fd, (&mut admission as *mut u8).cast(), 1) {
                    1 if admission == GATE_ADMIT => return Ok(()),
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
    // std spawn waits for exec's error pipe, so it cannot run on the task that
    // opens the gate. Returning a guarded child also covers a dropped join handle.
    let spawning = tokio::task::spawn_blocking(move || {
        let spawned = command.spawn();
        // Close the parent's captured child endpoint before awaiting admission.
        // If pre_exec died without reporting an errno, Gate::pid must see EOF
        // rather than wait on this copy of the socket for its own cancellation.
        drop(command);
        let mut child = spawned?;
        match admission.recv() {
            Ok(group) => Ok(Child {
                child,
                group: Some(group),
                _verified: None,
            }),
            Err(_) => {
                // With no admission byte, a successful native spawn means the
                // pre_exec child died and closed the exec-error pipe. It never
                // executed user code or forked descendants. Reap its owned handle,
                // without inventing an identity or signalling a numeric PGID.
                tokio::runtime::Handle::current().block_on(child.inner_mut().wait())?;
                Err(io::Error::from_raw_os_error(libc::ECANCELED))
            }
        }
    });
    Ok((gate, spawning))
}

/// Detached Run workers own a session, including preparation commands that have no request
/// row yet. Recover all its groups, not just the worker's group. The saved start identity
/// excludes a reused session leader; group IDs remain reserved while members refer to them.
pub fn kill_saved_session(leader: super::ChildIdentity) -> io::Result<()> {
    match process_start_time(leader.pid.get()) {
        Ok(start) if start != leader.start_time => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let session = i32::try_from(leader.pid.get()).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut groups = std::collections::BTreeMap::new();
    for pid in process_ids()? {
        if pid <= 0 {
            continue;
        }
        let Ok(member_start) = process_start_time(pid as u32) else {
            continue;
        };
        // SAFETY: these read-only queries take a PID; vanished members return -1.
        let (sid, group) = unsafe { (libc::getsid(pid), libc::getpgid(pid)) };
        if sid != session || group <= 0 {
            continue;
        }
        let start = match process_start_time(group as u32) {
            Ok(start) => Some(start),
            // An orphaned group has no leader, but its members still reserve its ID.
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        if process_start_time(pid as u32).ok() == Some(member_start) {
            groups.insert(group, start);
        }
    }
    for (group, start_time) in groups {
        if process_start_time(leader.pid.get()).is_ok_and(|start| start != leader.start_time) {
            return Ok(());
        }
        // Reuse identity checks and Darwin's zombie-only group handling too.
        signal_saved_group_at(
            super::ProcessId::new(group as u32),
            start_time,
            libc::SIGKILL,
        )?;
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn process_ids() -> io::Result<Vec<i32>> {
    Ok(std::fs::read_dir("/proc")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect())
}
#[cfg(target_os = "macos")]
fn process_ids() -> io::Result<Vec<i32>> {
    // Bound the same kernel enumeration cost as the existing group-cleanup query.
    const MAX_PID_BYTES: i32 = 16 * 1024 * 1024;
    // SAFETY: a null buffer asks libproc for the PID count without writing records.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Err(io::Error::last_os_error());
    }
    let bytes = count
        .checked_mul(std::mem::size_of::<i32>() as i32)
        .ok_or_else(|| io::Error::other("process enumeration size overflow"))?;
    if bytes > MAX_PID_BYTES {
        return Err(io::Error::other("process enumeration exceeds 16 MiB"));
    }
    let mut pids = vec![0; count as usize];
    // SAFETY: the aligned PID buffer has the queried byte capacity; truncation is rejected.
    let read = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if read < 0 {
        return Err(io::Error::last_os_error());
    }
    if read >= count {
        return Err(io::Error::other("incomplete process enumeration"));
    }
    pids.truncate(read as usize);
    Ok(pids)
}

/// Recover only the saved group, never a reused leader PID. An absent leader can
/// still have live descendants; Darwin's zombie-only EPERM follows ordinary cleanup.
pub fn kill_saved_group(leader: super::ChildIdentity) -> io::Result<()> {
    signal_saved_group(leader, libc::SIGKILL)
}

fn signal_saved_group(leader: super::ChildIdentity, signal: i32) -> io::Result<()> {
    signal_saved_group_at(leader.pid, Some(leader.start_time), signal)
}

fn signal_saved_group_at(
    group: super::ProcessId,
    observed_start: Option<u64>,
    signal: i32,
) -> io::Result<()> {
    match process_start_time(group.get()) {
        Ok(start) if Some(start) != observed_start => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let pgid = i32::try_from(group.get()).map_err(|_| io::ErrorKind::InvalidInput)?;
    // SAFETY: the nonzero saved PID names a group owned by the dead artifactize owner;
    // the preceding identity check excludes a known reused leader.
    if signal_group(pgid, signal) == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    if error.raw_os_error() == Some(libc::EPERM) && process_group_exited(group.get())? {
        return Ok(());
    }
    Err(error)
}

// Observe actual OS-boundary signal attempts, not private Child fields. The
// test catches an extra syscall even when the kernel answers ESRCH successfully.

mod descriptors;

fn signal_group(pgid: i32, signal: i32) -> i32 {
    #[cfg(test)]
    GROUP_SIGNALS.with(|count| count.set(count.get() + 1));
    // SAFETY: the caller identity-checked a nonzero, owned group before signalling.
    unsafe { libc::killpg(pgid, signal) }
}

#[cfg(test)]
thread_local! { static GROUP_SIGNALS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
mod tests;
