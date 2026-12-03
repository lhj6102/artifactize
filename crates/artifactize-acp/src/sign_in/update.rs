//! Update the installed CLI, never a workspace agent or a Registry installation.

use super::{AgentId, AgentSpec, Inventory, Path, SHOWN_OUTPUT_BYTES, preset, read_version};
use crate::{catalog::invalidate_probe_cache, platform, process, wire::bound_text, workspace};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Allow time for a package download and install, but do not hold Chat indefinitely.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Run the listed built-in CLI's own update, then read the installed version afresh.
/// The owner of Chat admission must keep new turns out until this operation returns.
pub async fn update(
    agent: &AgentId,
    repo: Option<&Path>,
    inventory: &Inventory,
    cancel: CancellationToken,
) -> Result<String, String> {
    let preset = preset(agent)?;
    let spec = AgentSpec::of_cli(preset);
    let args = preset.agent().update.ok_or_else(|| {
        format!(
            "{} has no built-in update command. {}",
            spec.name, spec.install_hint
        )
    })?;
    let dir = workspace::isolated_probe("artifactize-acp-update-", repo).map_err(|error| {
        format!(
            "Cannot create a directory to update {}: {error}.",
            spec.name
        )
    })?;
    let result = process::run_update(
        &spec,
        args,
        dir.path(),
        repo,
        &spec.managed_env(inventory),
        UPDATE_TIMEOUT,
        cancel.clone(),
    )
    .await;
    // Even an unsuccessful update may change the installation before exiting.
    invalidate_probe_cache(&spec.id);
    let output = result
        .map_err(|error| inventory.scrub(&format!("Cannot update {}: {error}.", spec.name)))?;
    if !output.status.success() {
        let said = [&output.stderr, &output.stdout]
            .into_iter()
            .map(|bytes| inventory.scrub(&platform::clean_program_text(bytes)))
            .find(|text| !text.trim().is_empty());
        return Err(match said {
            Some(text) => format!(
                "{} could not update: {}",
                spec.name,
                bound_text(text.trim(), SHOWN_OUTPUT_BYTES).0
            ),
            None => format!("{} could not update ({}).", spec.name, output.status),
        });
    }
    // Re-resolve PATH in a fresh directory. Some installers repoint a shim rather than
    // replacing the old executable: neither the old executable nor the update output is authoritative.
    let dir = workspace::isolated_probe("artifactize-acp-version-", repo).map_err(|error| {
        format!(
            "{} finished updating, but its version could not be checked: {error}.",
            spec.name
        )
    })?;
    match read_version(&spec, dir.path(), repo, inventory, cancel).await {
        Ok(Some(version)) => Ok(version),
        _ => Err(format!(
            "{} finished updating, but its installed version could not be read.",
            spec.name
        )),
    }
}
