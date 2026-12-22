//! Acquire and recheck fingerprints from Artifact inputs and author-defined scripts.

use super::{IgnorePatterns, content, dependencies, eval_key, scratch};
use crate::{
    config::{ArtifactName, Eval, Fingerprint, RepoConfig},
    process, runtime, scope, workspace,
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::Path,
    sync::Arc,
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

/// Keep retained per-file provenance small; the content digest remains complete
/// even when the optional explain-changes manifest is too large to store.
const MANIFEST_BYTES: usize = 64 * 1024;

/// Fingerprint scripts receive version 1's Artifact identity stdin envelope. Its
/// explicit format version lets owner scripts distinguish future envelopes, not DB schemas.
const FINGERPRINT_INPUT_VERSION: u32 = 1;
/// Keep per-file change explanations compact with 8 digest bytes (16 hex characters).
/// This diagnostic prefix is not identity: artifactsum/reuse keys retain full SHA-256.
const MANIFEST_DIGEST_PREFIX_BYTES: usize = 8;

/// A prepared fingerprint; artifactsum also carries its manifest.
#[derive(Debug, Clone)]
pub struct PreparedFingerprint {
    pub value: crate::types::Fingerprint,
    pub manifest: Option<Manifest>,
}

/// What artifactsum covered, saved with executions to explain later changes.
/// A file map that would exceed 64 KiB is omitted; the fingerprint still covers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// SHA-256 over every input path and file digest: the fingerprint without its prefix.
    pub inputs: crate::types::Sha256Digest,
    /// Owner-relative path to the first 16 hex digits of its SHA-256.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<BTreeMap<scope::LogicalTarget, crate::types::DigestPrefix>>,
}

/// How many fingerprints a process computes at once: one bound shared by a Run's
/// preparation and its end-of-review rechecks, or by `status`.
#[derive(Debug, Clone)]
pub struct Parallelism {
    slots: Arc<Semaphore>,
    limit: usize,
}

impl Parallelism {
    /// At most `limit` fingerprints at a time; at least one.
    pub fn new(limit: usize) -> Result<Self, String> {
        let limit = limit.max(1);
        if limit > Semaphore::MAX_PERMITS {
            return Err(format!(
                "fingerprint jobs must be at most {}.",
                Semaphore::MAX_PERMITS
            ));
        }
        Ok(Self {
            slots: Arc::new(Semaphore::new(limit)),
            limit,
        })
    }

    /// The default bound: the CPUs available to this process.
    pub fn available() -> usize {
        std::thread::available_parallelism().map_or(1, usize::from)
    }

    pub fn limit(&self) -> usize {
        self.limit
    }
}

/// Every file visible to a review must still be its declared regular target.
pub(crate) fn validate_file_inputs(config: &RepoConfig, eval: &Eval) -> Result<(), String> {
    for id in dependencies(config, eval) {
        scope::validate_file_target(&config.root, &config.artifacts[id])
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The file inputs needed during planning, independent of instructions, tooling and the
/// saved Run graph. Keeping only these inputs during native launch avoids making every
/// fingerprint process inherit the memory of the expanded project.
pub(crate) struct Inputs {
    files: Arc<RepoConfig>,
    targets: BTreeSet<ArtifactName>,
    graphs: BTreeMap<ArtifactName, crate::types::Fingerprint>,
}

#[derive(Clone, Copy)]
enum Source<'a> {
    Borrowed(&'a RepoConfig),
    Snapshot(&'a RepoConfig),
    Shared(
        &'a Arc<RepoConfig>,
        &'a BTreeMap<ArtifactName, crate::types::Fingerprint>,
    ),
}

impl<'a> Source<'a> {
    fn config(self) -> &'a RepoConfig {
        match self {
            Self::Borrowed(config) | Self::Snapshot(config) => config,
            Self::Shared(config, _) => config,
        }
    }

    fn graph(self, id: &ArtifactName) -> Result<crate::types::Fingerprint, String> {
        let config = self.config();
        let owner = &config.artifacts[id];
        Ok(match self {
            Self::Borrowed(_) => {
                crate::graph_structure::read_scoped(&config.root, owner)?.fingerprint()
            }
            Self::Snapshot(_) => crate::graph_structure::scoped(config, owner)?.fingerprint(),
            Self::Shared(_, graphs) => graphs[id].clone(),
        })
    }
}

impl Inputs {
    pub(crate) fn new(config: &RepoConfig, evals: &[&Eval]) -> Result<Self, String> {
        let targets: BTreeSet<_> = evals
            .iter()
            .flat_map(|eval| dependencies(config, eval))
            .collect();
        let graphs = targets
            .iter()
            .filter(|id| matches!(config.artifacts[**id].fingerprint, Some(Fingerprint::Graph)))
            .map(|id| {
                Source::Snapshot(config)
                    .graph(id)
                    .map(|fingerprint| ((*id).clone(), fingerprint))
            })
            .collect::<Result<_, _>>()?;
        let mut needed = targets.clone();
        for id in &targets {
            match &config.artifacts[*id].fingerprint {
                Some(Fingerprint::Artifactsum { .. }) => needed.extend(config.descendants(id)),
                Some(Fingerprint::Script { args, .. }) => {
                    let argv =
                        scope::argv_scope(config, id, args).map_err(|error| error.to_string())?;
                    needed.extend(argv.artifacts.into_values().map(|artifact| &artifact.name));
                }
                _ => {}
            }
        }
        let artifacts = needed
            .into_iter()
            .map(|id| {
                let artifact = &config.artifacts[id];
                (
                    id.clone(),
                    crate::config::Artifact {
                        definition: artifact.definition.clone(),
                        authored_path: None,
                        target_error: None,
                        path: artifact.path.clone(),
                        nested: artifact.nested.clone(),
                        covering_part: artifact.covering_part.clone(),
                        parts: artifact.parts.clone(),
                        name: artifact.name.clone(),
                        tags: Vec::new(),
                        views: Default::default(),
                        tools: None,
                        toolsets: Vec::new(),
                        binding: None,
                        basis: artifact.basis,
                        fingerprint: artifact.fingerprint.clone(),
                        tips: Default::default(),
                        member: None,
                        link: None,
                    },
                )
            })
            .collect();
        Ok(Self {
            files: Arc::new(RepoConfig {
                root: config.root.clone(),
                artifacts,
                evals: Vec::new(),
                relations: Vec::new(),
                profiles: BTreeMap::new(),
                program: None,
                plugins: BTreeMap::new(),
            }),
            targets: targets.into_iter().cloned().collect(),
            graphs,
        })
    }

    pub(crate) async fn prepare(
        self,
        output_root: &Path,
        parallelism: &Parallelism,
        cancellation: CancellationToken,
        caller_env: Option<Arc<BTreeMap<OsString, OsString>>>,
    ) -> Result<BTreeMap<ArtifactName, PreparedFingerprint>, String> {
        // Missing targets are per-eval errors. The Broker revalidates and reports the
        // affected requests; other evals still prepare their keys.
        let mut fingerprints = BTreeMap::new();
        acquire_each(
            Source::Shared(&self.files, &self.graphs),
            self.targets.iter().filter(|id| {
                scope::validate_file_target(&self.files.root, &self.files.artifacts[*id]).is_ok()
            }),
            output_root,
            parallelism,
            cancellation,
            caller_env,
            |id, fingerprint| {
                fingerprints.insert(id.clone(), fingerprint);
            },
        )
        .await?;
        Ok(fingerprints)
    }

    /// Forecast a validated scope, with the same bounded blocking workers as Run preparation.
    pub(crate) async fn prepare_each<'a>(
        &self,
        targets: impl IntoIterator<Item = &'a ArtifactName>,
        output_root: &Path,
        parallelism: &Parallelism,
        cancellation: CancellationToken,
        ready: impl FnMut(&'a ArtifactName, PreparedFingerprint),
    ) -> Result<(), String> {
        acquire_each(
            Source::Shared(&self.files, &self.graphs),
            targets,
            output_root,
            parallelism,
            cancellation,
            None,
            ready,
        )
        .await
    }
}

/// Prepare only the selected dependency closure, once per Artifact, computing up to the
/// parallelism's limit of fingerprints at a time. The result does not depend on completion
/// order: a failure reports the first failing Artifact in input order, and fingerprints after
/// it are cancelled because they cannot change which failure that is.
pub async fn prepare<'a>(
    config: &RepoConfig,
    artifacts: impl IntoIterator<Item = &'a ArtifactName>,
    output_root: &Path,
    parallelism: &Parallelism,
    cancellation: CancellationToken,
) -> Result<BTreeMap<&'a ArtifactName, PreparedFingerprint>, String> {
    prepare_with_env(
        config,
        artifacts,
        output_root,
        parallelism,
        cancellation,
        None,
    )
    .await
}

async fn prepare_with_env<'a>(
    config: &RepoConfig,
    artifacts: impl IntoIterator<Item = &'a ArtifactName>,
    output_root: &Path,
    parallelism: &Parallelism,
    cancellation: CancellationToken,
    caller_env: Option<Arc<BTreeMap<OsString, OsString>>>,
) -> Result<BTreeMap<&'a ArtifactName, PreparedFingerprint>, String> {
    let artifacts = artifacts.into_iter().collect::<Vec<_>>();
    for id in &artifacts {
        let artifact = config
            .artifacts
            .get(*id)
            .ok_or_else(|| format!("Unknown Artifact: {id}"))?;
        scope::validate_file_target(&config.root, artifact).map_err(|error| error.to_string())?;
    }
    let mut prepared = BTreeMap::new();
    acquire_each(
        Source::Borrowed(config),
        artifacts,
        output_root,
        parallelism,
        cancellation,
        caller_env,
        |id, fingerprint| {
            prepared.insert(id, fingerprint);
        },
    )
    .await?;
    Ok(prepared)
}

async fn acquire_each<'a>(
    source: Source<'_>,
    artifacts: impl IntoIterator<Item = &'a ArtifactName>,
    output_root: &Path,
    parallelism: &Parallelism,
    cancellation: CancellationToken,
    caller_env: Option<Arc<BTreeMap<OsString, OsString>>>,
    mut ready: impl FnMut(&'a ArtifactName, PreparedFingerprint),
) -> Result<(), String> {
    let config = source.config();
    let mut seen = BTreeSet::new();
    let ids: Vec<&'a ArtifactName> = artifacts
        .into_iter()
        .filter(|id| config.artifacts[*id].fingerprint.is_some() && seen.insert(*id))
        .collect();
    let tokens: Vec<_> = ids.iter().map(|_| cancellation.child_token()).collect();
    // Keep at most a window of full futures, including their process state, resident. The
    // shared semaphore also includes overlapping end-of-review rechecks.
    let batch = Batch::default();
    let fingerprint = |index: usize| {
        let id = ids[index];
        let token = &tokens[index];
        let batch = &batch;
        let caller_env = caller_env.clone();
        async move {
            let result = match parallelism.slots.acquire().await {
                Ok(_slot) if !token.is_cancelled() => {
                    compute(source, id, output_root, batch, token.clone(), caller_env).await
                }
                _ => Err(process::Error::Cancelled.to_string()),
            };
            (index, result)
        }
    };
    let mut pending = 0..ids.len();
    let mut running: FuturesUnordered<_> = pending
        .by_ref()
        .take(parallelism.limit())
        .map(&fingerprint)
        .collect();
    let mut failure: Option<(usize, String)> = None;
    while let Some((index, result)) = running.next().await {
        match result {
            Ok(fingerprint) => ready(ids[index], fingerprint),
            Err(error) if failure.as_ref().is_none_or(|(first, _)| index < *first) => {
                for token in &tokens[index + 1..] {
                    token.cancel();
                }
                failure = Some((index, error));
            }
            Err(_) => {}
        }
        if failure.is_none()
            && let Some(index) = pending.next()
        {
            running.push(fingerprint(index));
        }
    }
    drop(running);
    let cleaned = match batch.scratch.into_inner() {
        Some(scratch) => crate::task::blocking(move || scratch.close())
            .await?
            .map_err(|error| error.to_string()),
        None => Ok(()),
    };
    match failure {
        Some((_, error)) => Err(error),
        None => cleaned,
    }
}

/// Recompute the eval's key after a review: every Artifact it depends on is fingerprinted
/// again, so a change to any of them during the review is detected.
pub async fn recheck(
    config: &RepoConfig,
    eval: &Eval,
    output_root: &Path,
    parallelism: &Parallelism,
    cancellation: CancellationToken,
) -> Result<Option<crate::types::ReuseKey>, String> {
    recheck_with_env(
        config,
        eval,
        None,
        output_root,
        parallelism,
        cancellation,
        None,
    )
    .await
}

pub(crate) async fn recheck_with_env(
    config: &RepoConfig,
    eval: &Eval,
    runtime_fingerprints: Option<&BTreeMap<ArtifactName, crate::types::Fingerprint>>,
    output_root: &Path,
    parallelism: &Parallelism,
    cancellation: CancellationToken,
    caller_env: Option<Arc<BTreeMap<OsString, OsString>>>,
) -> Result<Option<crate::types::ReuseKey>, String> {
    validate_file_inputs(config, eval)?;
    let mut fresh = dependencies(config, eval);
    let mut parts = Vec::new();
    if let Some(prepared) = runtime_fingerprints
        && !config.artifacts[&eval.target].parts.is_empty()
    {
        // Only scripts included through composition alone keep this Run's value.
        // Direct inputs (including argv references) win even when they are also parts.
        let direct: BTreeSet<_> = std::iter::once(&eval.target).chain(&eval.deps).collect();
        for id in fresh.extract_if(.., |&id| {
            !direct.contains(id)
                && matches!(
                    config.artifacts[id].fingerprint,
                    Some(Fingerprint::Script { .. })
                )
        }) {
            parts.push((
                id,
                PreparedFingerprint {
                    value: prepared[id].clone(),
                    manifest: None,
                },
            ));
        }
    }
    let mut fingerprints = prepare_with_env(
        config,
        fresh,
        output_root,
        parallelism,
        cancellation,
        caller_env,
    )
    .await?;
    validate_file_inputs(config, eval)?;
    fingerprints.extend(parts);
    Ok(eval_key(config, eval, &fingerprints)
        .ok()
        .map(|key| key.value))
}

/// Keyless Live reviews retain and compare every available admitted snapshot too.
pub(crate) async fn recheck_observations(
    config: &RepoConfig,
    expected: &BTreeMap<ArtifactName, crate::types::Fingerprint>,
    output: &Path,
    parallelism: &Parallelism,
    cancellation: CancellationToken,
) -> Result<bool, String> {
    recheck_observations_with_env(config, expected, output, parallelism, cancellation, None).await
}

pub(crate) async fn recheck_observations_with_env(
    config: &RepoConfig,
    expected: &BTreeMap<ArtifactName, crate::types::Fingerprint>,
    output: &Path,
    parallelism: &Parallelism,
    cancellation: CancellationToken,
    caller_env: Option<Arc<BTreeMap<OsString, OsString>>>,
) -> Result<bool, String> {
    let current = prepare_with_env(
        config,
        expected.keys(),
        output,
        parallelism,
        cancellation,
        caller_env,
    )
    .await?;
    Ok(expected.iter().all(|(name, value)| {
        current
            .get(name)
            .is_some_and(|current| current.value == *value)
    }))
}

/// A scan owns its hash memo and one leased scratch root. Each script gets private
/// runtime directories inside that root and cleans them up after it finishes.
#[derive(Default)]
struct Batch {
    memo: Arc<content::Memo>,
    scratch: tokio::sync::OnceCell<scratch::Scratch>,
}

async fn compute(
    source: Source<'_>,
    id: &ArtifactName,
    output_root: &Path,
    batch: &Batch,
    cancellation: CancellationToken,
    caller_env: Option<Arc<BTreeMap<OsString, OsString>>>,
) -> Result<PreparedFingerprint, String> {
    let config = source.config();
    scope::validate_file_target(&config.root, &config.artifacts[id])
        .map_err(|error| error.to_string())?;
    let result = match &config.artifacts[id].fingerprint {
        // What the definitions bound under its target declare once expanded, not their bytes.
        Some(Fingerprint::Graph) => Ok(PreparedFingerprint {
            value: source.graph(id)?,
            manifest: None,
        }),
        Some(Fingerprint::Artifactsum { files, ignore }) => {
            content(config, id, files, ignore, batch.memo.clone(), &cancellation)
                .await
                .map_err(|error| format!("Artifactsum for Artifact {id} failed: {error}"))
        }
        Some(Fingerprint::Script { .. }) => Ok(PreparedFingerprint {
            value: script(source, id, output_root, batch, cancellation, caller_env)
                .await
                .map_err(|error| format!("Fingerprint script for Artifact {id} failed: {error}"))?,
            manifest: None,
        }),
        None => Err(format!("Artifact {id} declares fingerprint: false.")),
    }?;
    scope::validate_file_target(&config.root, &config.artifacts[id])
        .map_err(|error| error.to_string())?;
    Ok(result)
}

/// The built-in hash of the Artifact's own input files, nothing else.
async fn content(
    config: &RepoConfig,
    id: &ArtifactName,
    inputs: &[crate::config::LogicalPath],
    ignore: &IgnorePatterns,
    memo: Arc<content::Memo>,
    cancellation: &CancellationToken,
) -> Result<PreparedFingerprint, String> {
    let files = content::files(config, id, inputs, ignore, memo, cancellation).await?;
    Ok(artifactsum(files))
}

fn artifactsum(files: content::Files) -> PreparedFingerprint {
    let mut manifest = Manifest {
        inputs: files.digest.clone(),
        files: Some(
            files
                .files
                .iter()
                .map(|(path, file)| {
                    (
                        path.clone(),
                        content::hex(&file.as_bytes()[..MANIFEST_DIGEST_PREFIX_BYTES])
                            .parse()
                            .expect("eight-byte SHA-256 prefix"),
                    )
                })
                .collect(),
        ),
    };
    if serde_json::to_vec(&manifest)
        .expect("manifest is JSON")
        .len()
        > MANIFEST_BYTES
    {
        manifest.files = None;
    }
    PreparedFingerprint {
        value: format!("artifactsum:{}", files.digest)
            .parse()
            .expect("artifactsum digest is a fingerprint"),
        manifest: Some(manifest),
    }
}

async fn script(
    source: Source<'_>,
    artifact_id: &ArtifactName,
    output_root: &Path,
    batch: &Batch,
    cancellation: CancellationToken,
    caller_env: Option<Arc<BTreeMap<OsString, OsString>>>,
) -> Result<crate::types::Fingerprint, String> {
    if cancellation.is_cancelled() {
        return Err(process::Error::Cancelled.to_string());
    }
    let scratch = batch
        .scratch
        .get_or_try_init(|| async {
            let output_root = output_root.to_owned();
            let workspace = source.config().root.clone();
            crate::task::blocking(move || {
                let output_root = workspace::prepare_directory(&output_root, &workspace)?;
                scratch::Scratch::create(&output_root)
            })
            .await?
            .map_err(|error| error.to_string())
        })
        .await?;
    let command = match source {
        Source::Borrowed(config) | Source::Snapshot(config) => {
            prepare_script(config, artifact_id, scratch.path(), caller_env.as_deref())?
        }
        Source::Shared(config, _) => {
            let config = config.clone();
            let id = artifact_id.clone();
            let root = scratch.path().to_owned();
            crate::task::blocking(move || {
                prepare_script(&config, &id, &root, caller_env.as_deref())
            })
            .await??
        }
    };
    let directory = command.directory().to_owned();
    let input = json!({"version":FINGERPRINT_INPUT_VERSION,"artifactId":artifact_id})
        .to_string()
        .into_bytes();
    let result = run_fingerprint(command.into_process(), input, cancellation.clone()).await;
    let cleaned = match source {
        Source::Borrowed(_) | Source::Snapshot(_) => crate::platform::remove_tree(&directory),
        Source::Shared(_, _) => {
            crate::task::blocking(move || crate::platform::remove_tree(&directory)).await?
        }
    };
    if cancellation.is_cancelled() {
        return Err(process::Error::Cancelled.to_string());
    }
    let value = result?;
    cleaned.map_err(|_| "Fingerprint validation failed.".to_owned())?;
    Ok(value)
}

async fn run_fingerprint(
    command: process::Command,
    input: Vec<u8>,
    cancellation: CancellationToken,
) -> Result<crate::types::Fingerprint, String> {
    let output = process::run_fingerprint(command, input, cancellation)
        .await
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "Fingerprint command exited with {}.",
            output.status
        ));
    }
    if output.truncated {
        return Err("Fingerprint command output exceeded its limit.".into());
    }
    validate_output(&output.stdout)
}

fn prepare_script(
    config: &RepoConfig,
    artifact_id: &ArtifactName,
    output_root: &Path,
    caller_env: Option<&BTreeMap<OsString, OsString>>,
) -> Result<runtime::Command, String> {
    let artifact = &config.artifacts[artifact_id];
    let Some(Fingerprint::Script {
        command,
        args,
        files,
        timeout_ms,
    }) = &artifact.fingerprint
    else {
        unreachable!("fingerprint script")
    };
    let cwd = scope::scoped_path(&config.root, artifact.folder()).map_err(|e| e.to_string())?;
    for input in files {
        scope::scoped_path(&cwd, Path::new(input)).map_err(|e| e.to_string())?;
    }
    let scope = scope::argv_scope(config, artifact_id, args).map_err(|e| e.to_string())?;
    let program = scope::executable(&config.root, &scope, artifact_id, command)
        .map_err(|error| format!("Fingerprint executable could not be spawned: {error}"))?;
    let args = scope::resolve_argv(config, &scope, artifact_id, args).map_err(|e| e.to_string())?;
    let mut command = runtime::Command::prepare_with_env(
        program,
        args.into_iter().map(Into::into).collect(),
        &config.root,
        output_root,
        *timeout_ms,
        caller_env,
    )
    .map_err(|e| e.to_string())?;
    command.cwd = cwd;
    Ok(command)
}

fn validate_output(stdout: &[u8]) -> Result<crate::types::Fingerprint, String> {
    let (value, endings) = crate::platform::fingerprint_line_ending(stdout);
    if !(1..=crate::types::MAX_FINGERPRINT_BYTES).contains(&value.len())
        || !value
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
    {
        return Err(format!(
            "stdout must contain 1–128 characters from [A-Za-z0-9._:-], with at most one trailing {endings}."
        ));
    }
    String::from_utf8(value.to_vec())
        .map_err(|error| error.to_string())?
        .parse()
}
