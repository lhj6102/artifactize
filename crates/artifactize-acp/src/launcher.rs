//! Resolve declarative script launchers without running a shell or package runner. The
//! native image and every launch input are attested before consent and rebuilt at admission.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use artifactize_foundation::platform::executable::Executable;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

use crate::{
    catalog::{AgentSpec, AgentTier},
    platform::{self, launch_source::open_absolute},
    redactor::StreamRedactor,
    trust::{self, LauncherFingerprint},
    workspace::{self, Identity},
};

/// Bound the largest recognized text shim; a native executable is streamed separately.
const SHIM_BYTES: u64 = 64 * 1024;
/// Bound the memory/work of resolving unusually deep or aliased package trees.
const PACKAGE_FILES: usize = 100_000;
/// Limit recursive filesystem walking even on hosts that permit very deep paths.
const PACKAGE_DEPTH: usize = 128;
/// Allow large installed agents without letting one package fill the staging volume.
const PACKAGE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const UNSUPPORTED: &str = "Cannot pin this ACP launcher. Use a native ACP executable, a Node/Python entry script, or a standard package-manager shim.";

type Environment = BTreeMap<OsString, OsString>;

/// A refused launch source is a configuration error, not a request for Workspace Trust.
#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("{0}")]
    RepositorySource(String),
    #[error("{0}")]
    Other(String),
}

impl LaunchError {
    pub(crate) fn redacted(self, redactor: &StreamRedactor) -> Self {
        match self {
            Self::RepositorySource(message) => {
                Self::RepositorySource(redactor.redact_all(&message))
            }
            Self::Other(message) => Self::Other(redactor.redact_all(&message)),
        }
    }
}

impl From<String> for LaunchError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

impl From<&str> for LaunchError {
    fn from(message: &str) -> Self {
        Self::Other(message.to_owned())
    }
}

impl From<io::Error> for LaunchError {
    fn from(error: io::Error) -> Self {
        Self::Other(error.to_string())
    }
}

/// Host-read inputs must be outside the selected workspace and its repository. Unrelated
/// checkouts can provide installed toolchains. Pass-through inputs belong to the agent.
pub(crate) struct Sources {
    workspace: Option<PathBuf>,
    repository: Vec<PathBuf>,
}

impl Sources {
    pub(crate) fn discover(workspace: Option<&Path>) -> io::Result<Self> {
        let identity = workspace
            .map(workspace::launch_identity)
            .unwrap_or_default();
        Self::new(workspace, &identity)
    }

    pub(crate) fn new(workspace: Option<&Path>, identity: &Identity) -> io::Result<Self> {
        let workspace = workspace
            .map(platform::paths::canonical_target)
            .transpose()?;
        let enclosing = workspace
            .as_deref()
            .map(platform::launch_source::checkout_root)
            .transpose()?
            .flatten();
        if identity.worktree_path.is_none() && enclosing.is_some() {
            return Err(io::Error::other(
                "Cannot verify launch inputs inside the workspace’s repository without trusted Git metadata.",
            ));
        }
        let mut repository = Vec::new();
        let mut add = |path| {
            if workspace.as_ref() != Some(&path) && !repository.contains(&path) {
                repository.push(path);
            }
        };
        for path in enclosing.into_iter().chain(identity.worktree_path.clone()) {
            add(path);
        }
        if let Some(common) = &identity.common_dir {
            add(common.clone());
            for checkout in workspace::launch_worktrees(common)? {
                add(platform::canonicalize(&checkout.path)?);
            }
        }
        Ok(Self {
            workspace,
            repository,
        })
    }

    pub(crate) fn check(&self, path: &Path) -> Result<(), LaunchError> {
        self.check_with(path, platform::is_within)
    }

    fn check_with(
        &self,
        path: &Path,
        mut is_within: impl FnMut(&Path, &Path) -> bool,
    ) -> Result<(), LaunchError> {
        let mut roots = self
            .workspace
            .iter()
            .map(|root| ("workspace", root))
            .chain(self.repository.iter().map(|root| ("repository", root)));
        if let Some((kind, root)) = roots.find(|(_, root)| is_within(path, root)) {
            return Err(LaunchError::RepositorySource(format!(
                "Refusing ACP launch input {} located inside the {kind} {}. Configure an agent installed outside the workspace and its repository.",
                platform::path_text(path),
                platform::path_text(root)
            )));
        }
        Ok(())
    }

    /// PATH often contains many entries with the same prefixes. Inspect each distinct
    /// spelling once while still rejecting a repository anywhere in its alias chain.
    fn check_search_path(&self, search: &OsStr) -> Result<(), LaunchError> {
        let mut inspected = platform::paths::PathInspection::default();
        let mut aliases = platform::launch_source::PathAliases::default();
        let mut check =
            |path: &Path| self.check_with(path, |path, root| inspected.is_within(path, root));
        let mut checked = BTreeSet::new();
        for directory in std::env::split_paths(search).filter(|directory| directory.is_absolute()) {
            if !checked.insert(directory.as_os_str().to_owned()) {
                continue;
            }
            check(&directory)?;
            let target = aliases.target(&directory, &mut check)?;
            if target.as_os_str() != directory.as_os_str() {
                check(&target)?;
            }
        }
        Ok(())
    }

    /// A configured stdio MCP executable may also take code or startup configuration as
    /// arguments or environment variables. Check explicit path operands and search path
    /// entries against the same roots as its command. Do not interpret ordinary data as paths.
    pub(crate) fn check_operands(&self, cwd: &Path, value: &str) -> Result<(), LaunchError> {
        for operand in operands(value) {
            if let Some(path) = file_url(operand)? {
                self.check_operand(cwd, &path)?;
                continue;
            }
            if operand.contains("://") {
                continue;
            }
            self.check_operand(cwd, Path::new(operand))?;
            for path in platform::environment::split_search_path(operand) {
                if !path.as_os_str().is_empty() && path != Path::new(operand) {
                    self.check_operand(cwd, &path)?;
                }
            }
        }
        Ok(())
    }

    /// An agent's own configured arguments may name code or configuration by an explicit
    /// location: an absolute path or a `file:` URL. Such a location is a launch input and must
    /// lie outside the workspace and its repository. A relative operand is the agent's to
    /// interpret in its workspace (ACP-WORKSPACE-SPAWN), like a subcommand such as `acp`.
    pub(crate) fn check_explicit_operands(&self, value: &str) -> Result<(), LaunchError> {
        for operand in operands(value) {
            let path = match file_url(operand)? {
                Some(path) => path,
                None if Path::new(operand).is_absolute() => PathBuf::from(operand),
                None => continue,
            };
            self.check(&path)?;
            self.check(&platform::paths::resolve_target(&path)?)?;
            platform::launch_source::check_aliases(&path, |alias| self.check(alias))?;
        }
        Ok(())
    }

    pub(crate) fn check_environment(
        &self,
        cwd: &Path,
        key: &str,
        value: &str,
    ) -> Result<(), LaunchError> {
        use platform::environment;
        if environment::is_startup_override(key) {
            return Err(
                "Refusing a bundled ACP MCP environment override that loads startup code.".into(),
            );
        }
        if environment::is_search_path(key) {
            for path in environment::split_search_path(value) {
                if !path.is_absolute() {
                    return Err(
                        "A bundled ACP MCP search path cannot include relative entries.".into(),
                    );
                }
                self.check_operand(cwd, &path)?;
            }
            return Ok(());
        }
        self.check_operands(cwd, value)
    }

    fn check_operand(&self, cwd: &Path, path: &Path) -> Result<(), LaunchError> {
        let absolute = cwd.join(path);
        let exists = platform::entry_exists(&absolute).map_err(|error| error.to_string())?;
        if !exists && !path.is_absolute() && path.components().count() <= 1 {
            return Ok(());
        }
        self.check(&absolute)?;
        let resolved = platform::paths::resolve_target(&absolute)?;
        self.check(&resolved)?;
        // An MCP operand is handed to a separate client as text, not opened by us. Do not
        // forward aliases that could resolve somewhere else when that client invokes it.
        platform::launch_source::check_aliases(&absolute, |_| {
            Err(LaunchError::Other(
                "Refusing an aliased ACP MCP path operand. Configure its resolved path instead."
                    .into(),
            ))
        })
    }

    /// Check both the declaration (a link can itself select code) and the actual target.
    pub(crate) fn resolve(&self, path: &Path) -> Result<PathBuf, LaunchError> {
        self.check(path)?;
        let resolved = platform::canonicalize(path).map_err(|error| {
            format!(
                "Cannot locate ACP launch input {}: {error}.",
                platform::path_text(path)
            )
        })?;
        self.check(&resolved)?;
        platform::launch_source::check_aliases(path, |alias| self.check(alias))?;
        Ok(resolved)
    }
}

/// The operands of one configured argument: the whole value and its whitespace-separated
/// words, each unquoted, and a `--flag=value`'s value.
fn operands(value: &str) -> impl Iterator<Item = &str> {
    let value = value.trim_matches(['\"', '\'']);
    std::iter::once(value)
        .chain(value.split_ascii_whitespace())
        .map(|value| {
            let value = value.trim_matches(['\"', '\'']);
            value
                .split_once('=')
                .filter(|(flag, _)| flag.starts_with('-'))
                .map_or(value, |(_, operand)| operand)
        })
        .filter(|operand| !operand.is_empty())
}

/// The local path a `file:` URL names. Other URLs, and text that is not a URL, are not paths.
fn file_url(operand: &str) -> Result<Option<PathBuf>, LaunchError> {
    let Some((scheme, _)) = operand.split_once(':') else {
        return Ok(None);
    };
    if !scheme.eq_ignore_ascii_case("file") {
        return Ok(None);
    }
    url::Url::parse(operand)
        .ok()
        .and_then(|url| url.to_file_path().ok())
        .map(Some)
        .ok_or_else(|| {
            format!("An ACP launch input names a file URL that is not a local path: {operand}.")
                .into()
        })
}

/// Version probes of an explicitly declared interpreter keep its script operand, but replace
/// the agent arguments just like a native CLI's version probe.
#[derive(Clone, Copy)]
pub(crate) enum Arguments<'a> {
    Launch(&'a [String]),
    Version {
        launch: &'a [String],
        version: &'a [String],
    },
}

impl<'a> Arguments<'a> {
    fn cli(self) -> &'a [String] {
        match self {
            Self::Launch(args) => args,
            Self::Version { version, .. } => version,
        }
    }

    fn interpreter(self) -> &'a [String] {
        match self {
            Self::Launch(args) | Self::Version { launch: args, .. } => args,
        }
    }

    fn script(self, script_args: &'a [String]) -> &'a [String] {
        match self {
            Self::Launch(_) => script_args,
            Self::Version { version, .. } => version,
        }
    }
}

/// Match by the resolved process image, not the declared shim or its path on disk.
pub(crate) struct Launcher {
    pub fingerprint: LauncherFingerprint,
    pub executable: Executable,
    pub args: Vec<OsString>,
    pub stage: Option<platform::script_stage::Stage>,
    node: Option<NodeCatalogs>,
}

// Tests count actual plans on the requesting thread, not time or host subprocesses.
#[cfg(test)]
std::thread_local! {
    static PLANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn count_plans<T>(operate: impl FnOnce() -> T) -> (T, usize) {
    let previous = PLANS.replace(0);
    let result = operate();
    (result, PLANS.replace(previous))
}

impl Launcher {
    pub fn plan(
        spec: &AgentSpec,
        arguments: Arguments<'_>,
        cwd: &Path,
        sources: &Sources,
        env: &Environment,
        stage: bool,
    ) -> Result<Self, LaunchError> {
        #[cfg(test)]
        PLANS.set(PLANS.get() + 1);
        let phase = platform::e2e_trace::Phase::begin("launch plan");
        let worktree = sources.workspace.as_deref();
        let resolution = crate::workspace::isolated_probe("artifactize-resolve-", worktree)
            .map_err(|error| format!("Cannot create executable resolution tempdir: {error}."))?;
        let declared = resolve_program(&spec.program, resolution.path(), env)
            .map_err(|error| format!("Cannot find ACP executable {:?}: {error}.", spec.program))?;
        let command = sources.resolve(&declared)?;
        for value in spec
            .extra_env
            .values()
            .map(String::as_str)
            .chain(spec.secret_env.values().map(|secret| secret.expose()))
        {
            sources.check_explicit_operands(value)?;
        }
        phase.mark("sources selected");
        if let Some(search) = platform::environment::lookup(env, "PATH") {
            sources.check_search_path(search)?;
        }
        phase.mark("PATH checked");
        let plan = Self::open(
            spec,
            (declared, command),
            arguments,
            cwd,
            sources,
            env,
            stage.then_some(worktree.unwrap_or(cwd)),
        );
        phase.mark(if plan.is_ok() {
            "plan ready"
        } else {
            "plan refused"
        });
        plan
    }

    pub(crate) fn add_stage(
        &mut self,
        stage: &platform::script_stage::Stage,
    ) -> Result<(), LaunchError> {
        if let Some(node) = &mut self.node {
            node.catalogs.push(stage.catalog().clone());
            self.args[node.arg] = node.preload()?;
        }
        Ok(())
    }

    fn open(
        spec: &AgentSpec,
        (declared, command): (PathBuf, PathBuf),
        arguments: Arguments<'_>,
        cwd: &Path,
        sources: &Sources,
        env: &Environment,
        stage: Option<&Path>,
    ) -> Result<Self, LaunchError> {
        let args = arguments.cli();
        for arg in args {
            sources.check_explicit_operands(arg)?;
        }
        let mut image = open_image(&command)?;
        if let Some(interpreter) =
            platform::image::python_zip(&mut image).map_err(|error| error.to_string())?
        {
            let interpreter = resolve_program(&interpreter, cwd, env)
                .map_err(|error| format!("Cannot resolve ACP launcher interpreter: {error}."))?;
            let runtime_path = sources.resolve(&interpreter)?;
            if !matches!(
                runtime_at(&interpreter, &runtime_path),
                Some(Runtime::Python)
            ) {
                return Err(UNSUPPORTED.into());
            }
            return Script {
                runtime: Runtime::Python,
                interpreter,
                runtime_path,
                entry: command.clone(),
                shim: None,
                flags: &[],
            }
            .open(command, args, sources, stage);
        }
        if let Some(runtime) = runtime_at(&declared, &command)
            && platform::image::native(&mut image).map_err(|error| error.to_string())?
        {
            let (flags, rest) = runtime.startup_flags(arguments.interpreter());
            let (entry, args) = rest
                .split_first()
                .filter(|(entry, _)| !entry.starts_with('-'))
                .ok_or(UNSUPPORTED)?;
            let entry = cwd.join(platform::program_path(entry).map_err(|error| error.to_string())?);
            return Script {
                runtime,
                interpreter: declared,
                runtime_path: command.clone(),
                entry,
                shim: None,
                flags,
            }
            .open(command, arguments.script(args), sources, stage);
        }
        if platform::image::native(&mut image).map_err(|error| error.to_string())?
            && !platform::image::batch(&command)
        {
            if platform::image::unresolved_runner(&command, args) {
                return Err(UNSUPPORTED.into());
            }
            let executable = platform::runtime_inputs::snapshot(&command, image)?;
            // Catalog presets name the provider's direct CLI; other native entries must
            // name an independently pinned native artifact. Do not bless an arbitrary
            // launcher merely because it does not match one of the recognized wrappers.
            if spec.tier != AgentTier::Preset {
                let digest = spec.entrypoint_sha256.as_deref().ok_or(
                    "Cannot verify this agent launcher. Configure a supported script launcher or supply the SHA-256 of the agent's direct native executable.",
                )?;
                if !digest.eq_ignore_ascii_case(&executable.sha256()) {
                    return Err("Cannot verify this agent launcher. The direct executable differs from its configured SHA-256; confirm the installed artifact before replacing its pin.".into());
                }
            }
            return Ok(Self {
                fingerprint: LauncherFingerprint::for_image(&executable, args),
                executable,
                args: args.iter().map(Into::into).collect(),
                stage: None,
                node: None,
            });
        }
        let mut bytes = Vec::new();
        image
            .take(SHIM_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() as u64 > SHIM_BYTES {
            return Err(UNSUPPORTED.into());
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| UNSUPPORTED)?;
        let (interpreter, entry) = platform::launch_source::shim(text, &command, env, |path| {
            Runtime::from_path(path).is_some()
        })
        .ok_or(UNSUPPORTED)?;
        let interpreter = resolve_program(&interpreter, cwd, env)
            .map_err(|error| format!("Cannot resolve ACP launcher interpreter: {error}."))?;
        let runtime_path = sources.resolve(&interpreter)?;
        let runtime = runtime_at(&interpreter, &runtime_path).ok_or(UNSUPPORTED)?;
        Script {
            runtime,
            interpreter,
            runtime_path,
            entry,
            shim: Some(bytes),
            flags: &[],
        }
        .open(command, args, sources, stage)
    }
}

#[derive(Clone, Copy)]
enum Runtime {
    Node,
    Python,
}

impl Runtime {
    fn startup_flags(self, args: &[String]) -> (&[String], &[String]) {
        let flags = args
            .iter()
            .take_while(|flag| match self {
                Self::Node => matches!(
                    flag.as_str(),
                    "--no-warnings" | "--experimental-strip-types"
                ),
                Self::Python => matches!(flag.as_str(), "-u" | "-B"),
            })
            .count();
        args.split_at(flags)
    }

    fn from_path(path: &Path) -> Option<Self> {
        let name = platform::image::program_name(path)?;
        if matches!(name.as_str(), "node" | "nodejs") {
            Some(Self::Node)
        } else if ["python", "pypy"].into_iter().any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|tail| tail.chars().all(|ch| ch.is_ascii_digit() || ch == '.'))
        }) {
            Some(Self::Python)
        } else {
            None
        }
    }
}

fn runtime_at(declared: &Path, resolved: &Path) -> Option<Runtime> {
    Runtime::from_path(declared).or_else(|| Runtime::from_path(resolved))
}

pub(crate) fn is_python(path: &Path) -> bool {
    matches!(Runtime::from_path(path), Some(Runtime::Python))
}

struct Script<'a> {
    runtime: Runtime,
    interpreter: PathBuf,
    runtime_path: PathBuf,
    entry: PathBuf,
    shim: Option<Vec<u8>>,
    flags: &'a [String],
}

impl Script<'_> {
    fn open(
        self,
        command: PathBuf,
        args: &[String],
        sources: &Sources,
        stage: Option<&Path>,
    ) -> Result<Launcher, LaunchError> {
        let entry = sources.resolve(&self.entry)?;
        let (runtime_path, interpreter_config) = match self.runtime {
            Runtime::Node => (self.runtime_path, Vec::new()),
            Runtime::Python => {
                platform::image::runtime_image(&self.interpreter, self.runtime_path, |path| {
                    sources.resolve(path)
                })?
            }
        };
        if matches!(self.runtime, Runtime::Python) {
            platform::runtime_inputs::python(&runtime_path)?;
            platform::image::reject_python_path_override(&runtime_path)
                .map_err(|error| error.to_string())?;
        }
        let mut image = open_image(&runtime_path)?;
        if !platform::image::native(&mut image).map_err(|error| error.to_string())? {
            return Err(UNSUPPORTED.into());
        }
        let executable = platform::runtime_inputs::snapshot(&runtime_path, image)?;
        let draft = stage.map(platform::script_stage::Draft::new).transpose()?;
        let mut snapshot = Snapshot::new(draft, sources);
        snapshot.field(b"acp-script-launch-v3");
        snapshot.field(match self.runtime {
            Runtime::Node => NODE_RESOLVER.as_bytes(),
            Runtime::Python => PYTHON_ENTRY.as_bytes(),
        });
        snapshot.field(platform::path_text(&self.interpreter).as_bytes());
        snapshot.field(platform::path_text(&runtime_path).as_bytes());
        snapshot.field(executable.sha256().as_bytes());
        snapshot.field(&interpreter_config);
        snapshot.field(self.shim.as_deref().unwrap_or_default());
        snapshot.field(trust::hash_args(self.flags).as_bytes());
        snapshot.field(platform::path_text(&entry).as_bytes());
        let script = || -> Result<PathBuf, String> {
            Ok(Path::new("script").join(entry.file_name().ok_or(UNSUPPORTED)?))
        };
        let mut launch_args: Vec<OsString> = self.flags.iter().map(Into::into).collect();
        let (target, libraries) = match self.runtime {
            Runtime::Node => {
                launch_args.push(OsString::from("--no-global-search-paths"));
                let target = if let Some(package) = node_root(&entry, sources)? {
                    let relative = entry
                        .strip_prefix(&package)
                        .map_err(|error| error.to_string())?;
                    let layout = if package.file_name() == Some(OsStr::new("node_modules")) {
                        "node_modules"
                    } else {
                        "package"
                    };
                    snapshot.tree(&package, &package, Path::new(layout))?;
                    Path::new(layout).join(relative)
                } else {
                    let target = script()?;
                    snapshot.entry(&entry, &target)?;
                    target
                };
                (target, None)
            }
            Runtime::Python => {
                // Ignore environment paths and startup .pth/sitecustomize scripts; give the
                // interpreter only the copied entrypoint and the libraries selected below.
                launch_args
                    .extend(["-I", "-S", "-B", "-u", "-c", PYTHON_ENTRY].map(OsString::from));
                let libraries = platform::image::python_libraries(
                    &self.interpreter,
                    &runtime_path,
                    &interpreter_config,
                    |path| sources.resolve(path),
                )?;
                let installed = libraries
                    .iter()
                    .enumerate()
                    .map(|(index, library)| {
                        let target = Path::new("lib").join(index.to_string());
                        snapshot.tree(&library.root, &library.installation, &target)?;
                        Ok(target)
                    })
                    .collect::<Result<Vec<_>, LaunchError>>()?;
                let target = script()?;
                snapshot.entry(&entry, &target)?;
                (target, Some(installed))
            }
        };
        snapshot.field(trust::hash_args(args).as_bytes());
        let stage = snapshot
            .draft
            .map(platform::script_stage::Draft::finish)
            .transpose()
            .map_err(|error| error.to_string())?;
        let staged_path = |path: PathBuf| match &stage {
            Some(stage) => stage.path().join(path),
            None => path,
        };
        let node = match (&self.runtime, &stage) {
            (Runtime::Node, Some(stage)) => {
                let node = NodeCatalogs {
                    arg: launch_args.len(),
                    catalogs: vec![stage.catalog().clone()],
                };
                launch_args.push(node.preload()?);
                Some(node)
            }
            (Runtime::Python, Some(stage)) => {
                launch_args.push(stage.catalog().path.clone().into_os_string());
                launch_args.push(stage.catalog().digest.clone().into());
                None
            }
            _ => None,
        };
        if let Some(libraries) = libraries {
            launch_args.push(
                platform::paths::join_search_path(libraries.into_iter().map(staged_path))
                    .map_err(|error| error.to_string())?,
            );
        }
        let digest = trust::hex_digest(&snapshot.digest.finalize());
        launch_args.push(staged_path(target).into_os_string());
        launch_args.extend(args.iter().map(OsString::from));
        let fingerprint = LauncherFingerprint {
            resolved_executable: command,
            executable_sha256: digest,
            args_hash: trust::hash_args(args),
        };
        Ok(Launcher {
            fingerprint,
            executable,
            args: launch_args,
            stage,
            node,
        })
    }
}

const NODE_RESOLVER: &str = include_str!("launcher/node-loader.mjs");
const PYTHON_ENTRY: &str = include_str!("launcher/python-loader.py");

struct NodeCatalogs {
    arg: usize,
    catalogs: Vec<platform::script_stage::Catalog>,
}

impl NodeCatalogs {
    fn preload(&self) -> Result<OsString, LaunchError> {
        let catalogs = self
            .catalogs
            .iter()
            .map(|catalog| {
                platform::os_unicode(catalog.path.as_os_str())
                    .map(|path| (path, &catalog.digest))
                    .ok_or("Cannot verify a staged Node path that is not Unicode.")
            })
            .collect::<Result<Vec<_>, _>>()?;
        let catalogs = serde_json::to_string(&catalogs).expect("a list of strings serializes");
        let source = format!("const sealedCatalogs = {catalogs};\n{NODE_RESOLVER}");
        Ok(format!(
            "--import=data:text/javascript;base64,{}",
            STANDARD.encode(source)
        )
        .into())
    }
}

fn open_image(path: &Path) -> Result<File, LaunchError> {
    let file = open_absolute(path).map_err(|error| {
        format!(
            "Cannot open ACP executable {}: {error}.",
            platform::path_text(path)
        )
    })?;
    if !file
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err(UNSUPPORTED.into());
    }
    Ok(file)
}

pub(crate) fn resolve_program(program: &str, cwd: &Path, env: &Environment) -> io::Result<PathBuf> {
    let path = platform::program_path(program)?;
    platform::program::resolve_with(&path, cwd, |name| {
        platform::environment::lookup(env, name).map(ToOwned::to_owned)
    })
}

/// The npm install root includes hoisted dependencies; a standalone install opts into
/// copying local imports by declaring its package root outside the session's repository.
fn node_root(entry: &Path, sources: &Sources) -> Result<Option<PathBuf>, LaunchError> {
    let ancestors = entry.ancestors().skip(1);
    if let Some(modules) = ancestors
        .clone()
        .filter(|path| path.file_name() == Some(OsStr::new("node_modules")))
        .last()
    {
        return Ok(Some(modules.to_owned()));
    }
    for ancestor in ancestors {
        let manifest = ancestor.join("package.json");
        if platform::entry_exists(&manifest)? {
            sources.resolve(&manifest)?;
            return Ok(Some(ancestor.to_owned()));
        }
    }
    Ok(None)
}

struct Snapshot<'a> {
    draft: Option<platform::script_stage::Draft>,
    sources: &'a Sources,
    files: usize,
    bytes: u64,
    digest: Sha256,
}

impl<'a> Snapshot<'a> {
    fn new(draft: Option<platform::script_stage::Draft>, sources: &'a Sources) -> Self {
        Self {
            draft,
            sources,
            files: 0,
            bytes: 0,
            digest: Sha256::new(),
        }
    }

    fn field(&mut self, bytes: &[u8]) {
        self.digest.update((bytes.len() as u64).to_le_bytes());
        self.digest.update(bytes);
    }

    fn entry(&mut self, path: &Path, target: &Path) -> Result<(), LaunchError> {
        self.sources.check(path)?;
        let file = open_absolute(path).map_err(|error| error.to_string())?;
        if !file.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err(UNSUPPORTED.into());
        }
        self.copy(file, target)
    }

    fn tree(&mut self, source: &Path, link_root: &Path, target: &Path) -> Result<(), LaunchError> {
        self.sources.check(source)?;
        let directory = open_absolute(source).map_err(|error| {
            format!(
                "Cannot open ACP launch package directory {}: {error}.",
                platform::path_text(source)
            )
        })?;
        self.field(platform::path_text(source).as_bytes());
        self.directory(directory, link_root, source, target, &mut Vec::new())
    }

    fn directory(
        &mut self,
        directory: File,
        root: &Path,
        source: &Path,
        target: &Path,
        seen: &mut Vec<platform::FileIdentity>,
    ) -> Result<(), LaunchError> {
        let identity = platform::file_identity(&directory).map_err(|e| e.to_string())?;
        if seen.len() >= PACKAGE_DEPTH {
            return Err("ACP launch package is nested too deeply to pin.".into());
        }
        if seen.contains(&identity) {
            return Err("ACP launch package contains a cyclic directory link.".into());
        }
        seen.push(identity);
        self.field(b"directory");
        self.field(platform::paths::fingerprint_bytes(target));
        if let Some(draft) = &mut self.draft {
            draft.directory(target).map_err(|error| error.to_string())?;
        }
        let inspect = |path: &Path, error: io::Error| {
            format!(
                "Cannot inspect ACP launch package entry {}: {error}.",
                platform::path_text(path)
            )
        };
        let entries = platform::files::read_dir(&directory).map_err(|error| {
            format!(
                "Cannot enumerate ACP launch package directory {}: {error}.",
                platform::path_text(source)
            )
        })?;
        let mut names = entries
            .map(|entry| entry.map(|entry| entry.file_name().to_owned()))
            .collect::<io::Result<Vec<_>>>()
            .map_err(|error| inspect(source, error))?;
        names.sort_unstable();
        for name in names {
            self.files += 1;
            if self.files > PACKAGE_FILES {
                return Err("ACP launch package has too many entries to pin.".into());
            }
            let next_target = target.join(&name);
            let next_source = source.join(&name);
            let component = platform::files::EntryName::new(&name).ok_or(UNSUPPORTED)?;
            let entry = match platform::files::open_entry(&directory, &component) {
                Ok(entry) => (entry, next_source),
                Err(error) if platform::files::is_link_refusal(&error) => {
                    let canonical = self.sources.resolve(&next_source)?;
                    if !platform::is_within(&canonical, root) {
                        return Err("ACP launch package links outside its pinned root.".into());
                    }
                    let opened = open_absolute(&canonical).map_err(|error| error.to_string())?;
                    (opened, canonical)
                }
                Err(error) => return Err(inspect(&next_source, error).into()),
            };
            let (file, source) = entry;
            let kind = file.metadata().map_err(|e| e.to_string())?;
            if kind.is_dir() {
                // An outside package can enclose the workspace. Check the boundary on descent;
                // ordinary files inherit their directory's verdict, and links were checked above.
                self.sources.check(&source)?;
                self.directory(file, root, &source, &next_target, seen)?;
            } else if kind.is_file() {
                self.copy(file, &next_target)?;
            } else {
                return Err("ACP launch package contains a nonregular entry.".into());
            }
        }
        seen.pop();
        Ok(())
    }

    fn copy(&mut self, mut file: File, target: &Path) -> Result<(), LaunchError> {
        // Hash bytes while copying them without allocating a second package in memory.
        const CHUNK_BYTES: usize = 64 * 1024;
        self.field(b"file");
        self.field(platform::paths::fingerprint_bytes(target));
        let executable = platform::image::executable(&file).map_err(|e| e.to_string())?;
        self.field(&[u8::from(executable)]);
        // Compiled helpers cannot be re-checked by the source loader at execution time.
        // A Python self-extracting entry is the exception: its pinned ZIP bytes are read
        // as data by the loader, and the native stub is never run.
        if platform::image::native(&mut file)? && !target.starts_with("script") {
            if target.starts_with("lib") {
                // Unrelated Python site packages can contain native extensions. Omit
                // those files; the loader will refuse a non-source import that needs one.
                self.field(b"excluded native Python extension");
                return Ok(());
            }
            return Err("Cannot verify a native helper in the staged agent package. Use the provider's direct native executable or a source-only launcher.".into());
        }
        let mut output = self
            .draft
            .as_mut()
            .map(|draft| draft.create(target, false))
            .transpose()?;
        let before = self.bytes;
        let mut hash = Sha256::new();
        let mut bytes = [0; CHUNK_BYTES];
        file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        loop {
            let count = file.read(&mut bytes).map_err(|e| e.to_string())?;
            if count == 0 {
                break;
            }
            self.bytes += count as u64;
            if self.bytes > PACKAGE_BYTES {
                return Err("ACP launch package is too large to pin.".into());
            }
            hash.update(&bytes[..count]);
            if let Some(out) = &mut output {
                out.write_all(&bytes[..count]).map_err(|e| e.to_string())?;
            }
        }
        let digest: [u8; 32] = hash.finalize().into();
        self.field(&digest);
        if let Some(draft) = &mut self.draft {
            draft.record(target, digest, self.bytes - before, false);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
