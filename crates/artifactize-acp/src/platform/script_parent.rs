//! A private directory still needs protected ancestors when a runtime opens its files by name.
use std::{io, path::Path};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
use windows as os;

pub(super) fn verify(parent: &Path) -> io::Result<()> {
    for ancestor in parent.ancestors().collect::<Vec<_>>().into_iter().rev() {
        os::verify(&super::open_verified_worktree(ancestor)?)?;
    }
    Ok(())
}

/// Git supplies the checkout boundaries used to admit launch inputs. Check the resolved
/// image as well as the directories that keep its name bound to it.
pub(super) fn verify_program(program: &Path) -> io::Result<()> {
    verify(program.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    os::verify_program(&super::open_executable(program)?)
}

#[cfg(windows)]
pub(super) use windows::verify_runtime;

fn unprotected() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "ACP script staging requires a directory protected from other OS users",
    )
}
