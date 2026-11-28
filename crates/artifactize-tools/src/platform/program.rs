//! Literal lookup with the environment used for started programs.

use std::{
    io,
    path::{Path, PathBuf},
};

pub use artifactize_foundation::platform::program::{candidates, resolve_with};

pub fn resolve(program: &Path, cwd: &Path) -> io::Result<PathBuf> {
    resolve_with(program, cwd, super::environment::var)
}
