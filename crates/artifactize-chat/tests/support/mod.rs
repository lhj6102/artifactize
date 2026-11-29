use artifactize_chat_client::platform;
use std::{io, path::Path};

/// Install the harness-free test binary as the agent it implements.
pub fn install_self(directory: &Path, name: &str) -> io::Result<()> {
    let native = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(platform::current_executable()?, directory.join(native))?;
    Ok(())
}
