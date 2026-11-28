//! Read-only observations of the test process's external effects.
use serde_json::{Value, json};
use std::io::Write;

pub fn observe(operation: &str, detail: Value) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(path) = std::env::var_os("OBSERVATIONS") {
        let mut file = std::fs::File::options()
            .append(true)
            .create(true)
            .open(path)?;
        writeln!(
            file,
            "{}",
            json!({
                "cwd": std::fs::canonicalize(std::env::current_dir()?)?,
                "operation": operation,
                "detail": detail,
                "probeDirs": probe_directories()?,
            })
        )?;
    }
    Ok(())
}

fn probe_directories() -> std::io::Result<Vec<std::path::PathBuf>> {
    let Some(parent) = std::env::var_os("ACP_CONTRACT_PROBE_PARENT") else {
        return Ok(Vec::new());
    };
    std::fs::read_dir(parent)?
        .map(|entry| std::fs::canonicalize(entry?.path()))
        .collect()
}
