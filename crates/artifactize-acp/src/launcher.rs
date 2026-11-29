//! Resolve declarative script launchers without running a shell or package runner. The
//! native image and every launch input are attested before consent and rebuilt at admission.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use artifactize_foundation::platform::executable::{Executable, OpenedExecutable};
use sha2::{Digest, Sha256};

use crate::{
    catalog::AgentSpec,
    platform,
    trust::{self, LauncherFingerprint},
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
}

pub(crate) enum Selected<'a> {
    Native {
        executable: OpenedExecutable,
        args: &'a [String],
    },
    Script(Launcher),
}

impl Selected<'_> {
    pub fn attest(self) -> Result<Launcher, String> {
        match self {
            Self::Native { executable, args } => {
                let executable = executable.snapshot().map_err(|error| error.to_string())?;
                Ok(Launcher {
                    fingerprint: LauncherFingerprint::for_image(&executable, args),
                    executable,
                    args: args.iter().map(Into::into).collect(),
                    stage: None,
                })
            }
            Self::Script(launcher) => Ok(launcher),
        }
    }
}

impl Launcher {
    pub fn plan(
        spec: &AgentSpec,
        arguments: Arguments<'_>,
        cwd: &Path,
        worktree: Option<&Path>,
        env: &Environment,
        stage: bool,
    ) -> Result<Self, String> {
        Self::select(spec, arguments, cwd, worktree, env, stage)?.attest()
    }

    pub fn select<'a>(
        spec: &AgentSpec,
        arguments: Arguments<'a>,
        cwd: &Path,
        worktree: Option<&Path>,
        env: &Environment,
        stage: bool,
    ) -> Result<Selected<'a>, String> {
        let paths =
            trust::executable_paths(&spec.program, worktree, spec.reject_worktree_executable)?;
        let excluded = worktree.filter(|_| spec.reject_worktree_executable);
        let checkout = excluded.and_then(|path| crate::workspace::identify(path).worktree_path);
        Self::open(
            paths,
            arguments,
            cwd,
            checkout.as_deref().or(excluded),
            env,
            stage.then_some(worktree.unwrap_or(cwd)),
        )
    }

    fn open<'a>(
        (declared, command): (PathBuf, PathBuf),
        arguments: Arguments<'a>,
        cwd: &Path,
        excluded: Option<&Path>,
        env: &Environment,
        stage: Option<&Path>,
    ) -> Result<Selected<'a>, String> {
        check_outside(&declared, excluded)?;
        check_outside(&command, excluded)?;
        // A repository symlink can itself declare another native executable.
        check_alias_source(&declared, &command)?;
        let wrapper_source = || {
            check_wrapper_source(&declared)?;
            check_wrapper_source(&command)
        };
        let args = arguments.cli();
        let mut image = open_image(&command)?;
        if let Some(interpreter) =
            platform::image::python_zip(&mut image).map_err(|error| error.to_string())?
        {
            wrapper_source()?;
            let interpreter = resolve_runtime(&interpreter, cwd, env)?;
            if !matches!(Runtime::from_path(&interpreter), Some(Runtime::Python)) {
                return Err(UNSUPPORTED.into());
            }
            return Script {
                runtime: Runtime::Python,
                interpreter,
                entry: command.clone(),
                shim: None,
                flags: &[],
            }
            .open(command, args, excluded, stage)
            .map(Selected::Script);
        }
        if let Some(runtime) =
            Runtime::from_path(&declared).or_else(|| Runtime::from_path(&command))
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
                entry,
                shim: None,
                flags,
            }
            .open(command, arguments.script(args), excluded, stage)
            .map(Selected::Script);
        }
        if platform::image::native(&mut image).map_err(|error| error.to_string())?
            && !platform::image::batch(&command)
        {
            if platform::image::unresolved_runner(&command, args) {
                return Err(UNSUPPORTED.into());
            }
            let executable =
                OpenedExecutable::from_file(&command, image).map_err(|error| error.to_string())?;
            return Ok(Selected::Native { executable, args });
        }
        wrapper_source()?;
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
        let interpreter = resolve_runtime(&interpreter, cwd, env)?;
        let runtime = Runtime::from_path(&interpreter).ok_or(UNSUPPORTED)?;
        Script {
            runtime,
            interpreter,
            entry,
            shim: Some(bytes),
            flags: &[],
        }
        .open(command, args, excluded, stage)
        .map(Selected::Script)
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

pub(crate) fn is_python(path: &Path) -> bool {
    matches!(Runtime::from_path(path), Some(Runtime::Python))
}

struct Script<'a> {
    runtime: Runtime,
    interpreter: PathBuf,
    entry: PathBuf,
    shim: Option<Vec<u8>>,
    flags: &'a [String],
}

impl Script<'_> {
    fn open(
        self,
        command: PathBuf,
        args: &[String],
        excluded: Option<&Path>,
        stage: Option<&Path>,
    ) -> Result<Launcher, String> {
        let check_outside = |path: &Path| check_outside(path, excluded);
        check_outside(&self.interpreter)?;
        let runtime_path = platform::canonicalize(&self.interpreter)
            .map_err(|error| format!("Cannot locate ACP interpreter: {error}."))?;
        check_alias_source(&self.interpreter, &runtime_path)?;
        let (runtime_path, interpreter_config) = match self.runtime {
            Runtime::Node => (runtime_path, Vec::new()),
            Runtime::Python => {
                check_outside(&runtime_path)?;
                platform::image::runtime_image(&self.interpreter, runtime_path, |path| {
                    check_outside(path)
                        .map_err(|error| io::Error::new(io::ErrorKind::PermissionDenied, error))
                })
                .map_err(|error| format!("Cannot resolve ACP interpreter image: {error}."))?
            }
        };
        check_outside(&runtime_path)?;
        if matches!(self.runtime, Runtime::Python) {
            platform::image::reject_python_path_override(&runtime_path)
                .map_err(|error| error.to_string())?;
        }
        let mut image = open_image(&runtime_path)?;
        if !platform::image::native(&mut image).map_err(|error| error.to_string())? {
            return Err(UNSUPPORTED.into());
        }
        let executable = snapshot(&runtime_path, image)?;
        check_outside(&self.entry)?;
        let entry = platform::canonicalize(&self.entry)
            .map_err(|error| format!("Cannot locate ACP entry script: {error}."))?;
        check_outside(&entry)?;
        let draft = stage.map(platform::script_stage::Draft::new).transpose()?;
        let mut snapshot = Snapshot::new(draft, &check_outside);
        snapshot.field(b"acp-script-launch-v2");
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
                let target = if let Some(package) = node_root(&entry).map_err(|error| {
                    format!(
                        "Cannot find Node package root for {}: {error}.",
                        platform::path_text(&entry)
                    )
                })? {
                    check_outside(&package)?;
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
                )
                .map_err(|error| error.to_string())?;
                let installed = libraries
                    .iter()
                    .enumerate()
                    .map(|(index, library)| {
                        let target = Path::new("lib").join(index.to_string());
                        snapshot.tree(&library.root, &library.installation, &target)?;
                        Ok(target)
                    })
                    .collect::<Result<Vec<_>, String>>()?;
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
        if let Some(libraries) = libraries {
            launch_args.push(
                std::env::join_paths(libraries.into_iter().map(staged_path))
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
        })
    }
}

/// Use the staged script and pinned third-party libraries rather than re-reading startup
/// configuration from a virtualenv, system site directory or workspace.
const PYTHON_ENTRY: &str = "import os, runpy, sys; libs, entry, *args = sys.argv[1:]; sys.path[:0] = [os.path.dirname(entry), *filter(None, libs.split(os.pathsep))]; sys.argv[:] = [entry, *args]; runpy.run_path(entry, run_name='__main__')";

fn check_outside(path: &Path, excluded: Option<&Path>) -> Result<(), String> {
    if let Some(workspace) = excluded
        && platform::is_within(path, workspace)
    {
        return Err(format!(
            "Refusing to load built-in ACP preset launch input {} located inside the workspace {}.",
            platform::path_text(path),
            platform::path_text(workspace)
        ));
    }
    Ok(())
}

fn open_image(path: &Path) -> Result<File, String> {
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

fn check_alias_source(declared: &Path, resolved: &Path) -> Result<(), String> {
    if !platform::paths_equal(declared, resolved) {
        check_wrapper_source(declared)?;
    }
    Ok(())
}

fn check_wrapper_source(path: &Path) -> Result<(), String> {
    if !platform::launch_source::outside_repository(path).map_err(|error| error.to_string())? {
        return Err("ACP launch declarations must be stored outside repositories. Configure the interpreter and script explicitly.".into());
    }
    Ok(())
}

fn resolve_runtime(program: &str, cwd: &Path, env: &Environment) -> Result<PathBuf, String> {
    let path = platform::program_path(program).map_err(|error| error.to_string())?;
    let resolved = platform::program::resolve_with(&path, cwd, |name| {
        platform::environment::lookup(env, name).map(ToOwned::to_owned)
    })
    .map_err(|error| format!("Cannot resolve ACP launcher interpreter: {error}."))?;
    // Preserve an absolute virtualenv interpreter spelling until runtime layout is resolved.
    Ok(resolved)
}

/// The npm install root includes hoisted dependencies; a standalone install opts into
/// copying local imports by declaring its package root. A repository entrypoint can be
/// selected explicitly, but only its own bytes are staged, never its package metadata.
fn node_root(entry: &Path) -> Result<Option<PathBuf>, String> {
    if !platform::launch_source::outside_repository(entry).map_err(|e| e.to_string())? {
        return Ok(None);
    }
    let ancestors = entry.ancestors().skip(1);
    if let Some(modules) = ancestors
        .clone()
        .filter(|path| path.file_name() == Some(OsStr::new("node_modules")))
        .last()
    {
        return Ok(Some(modules.to_owned()));
    }
    for ancestor in ancestors {
        if platform::entry_exists(&ancestor.join("package.json")).map_err(|e| e.to_string())? {
            return Ok(Some(ancestor.to_owned()));
        }
    }
    Ok(None)
}

struct Snapshot<'a> {
    draft: Option<platform::script_stage::Draft>,
    check_outside: &'a dyn Fn(&Path) -> Result<(), String>,
    files: usize,
    bytes: u64,
    digest: Sha256,
}

impl<'a> Snapshot<'a> {
    fn new(
        draft: Option<platform::script_stage::Draft>,
        check_outside: &'a dyn Fn(&Path) -> Result<(), String>,
    ) -> Self {
        Self {
            draft,
            check_outside,
            files: 0,
            bytes: 0,
            digest: Sha256::new(),
        }
    }

    fn field(&mut self, bytes: &[u8]) {
        self.digest.update((bytes.len() as u64).to_le_bytes());
        self.digest.update(bytes);
    }

    fn entry(&mut self, path: &Path, target: &Path) -> Result<(), String> {
        (self.check_outside)(path)?;
        let file = open_absolute(path).map_err(|error| error.to_string())?;
        if !file.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err(UNSUPPORTED.into());
        }
        self.copy(file, target)
    }

    fn tree(&mut self, source: &Path, link_root: &Path, target: &Path) -> Result<(), String> {
        (self.check_outside)(source)?;
        let directory = platform::open_verified_worktree(source).map_err(|error| {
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
    ) -> Result<(), String> {
        let identity = platform::file_identity(&directory).map_err(|e| e.to_string())?;
        if seen.len() >= PACKAGE_DEPTH {
            return Err("ACP launch package is nested too deeply to pin.".into());
        }
        if seen.contains(&identity) {
            return Err("ACP launch package contains a cyclic directory link.".into());
        }
        seen.push(identity);
        self.field(b"directory");
        self.field(target.as_os_str().as_encoded_bytes());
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
        if names.iter().any(|name| name.eq_ignore_ascii_case(".git")) {
            return Err("ACP launch packages must not contain repositories.".into());
        }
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
                    let canonical =
                        platform::canonicalize(&next_source).map_err(|error| error.to_string())?;
                    if !platform::is_within(&canonical, root) {
                        return Err("ACP launch package links outside its pinned root.".into());
                    }
                    (self.check_outside)(&canonical)?;
                    // System Python packages may link nonlocal assets under their installed
                    // prefix (for example locale data). Pin those bytes too, but never pull
                    // another repository into the install via such a link.
                    check_wrapper_source(&canonical)?;
                    let opened = open_absolute(&canonical).map_err(|error| error.to_string())?;
                    (opened, canonical)
                }
                Err(error) => return Err(inspect(&next_source, error)),
            };
            let (file, source) = entry;
            let kind = file.metadata().map_err(|e| e.to_string())?;
            if kind.is_dir() {
                // An outside package can enclose the workspace. Check the boundary on descent;
                // ordinary files inherit their directory's verdict, and links were checked above.
                (self.check_outside)(&source)?;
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

    fn copy(&mut self, mut file: File, target: &Path) -> Result<(), String> {
        // Hash bytes while copying them without allocating a second package in memory.
        const CHUNK_BYTES: usize = 64 * 1024;
        self.field(b"file");
        self.field(target.as_os_str().as_encoded_bytes());
        let executable = platform::image::executable(&file).map_err(|e| e.to_string())?;
        self.field(&[u8::from(executable)]);
        let mut output = self
            .draft
            .as_mut()
            .map(|draft| draft.create(target, executable))
            .transpose()
            .map_err(|e| e.to_string())?;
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
            draft.record(target, digest, self.bytes - before, executable);
        }
        Ok(())
    }
}

fn snapshot(path: &Path, file: File) -> Result<Executable, String> {
    Executable::from_file(path, file).map_err(|error| {
        format!(
            "Cannot read ACP executable {}: {error}.",
            platform::path_text(path)
        )
    })
}

fn open_absolute(path: &Path) -> io::Result<File> {
    use platform::files::{EntryName, open_entry, split_root};
    let (root, names) = split_root(path).ok_or(io::ErrorKind::InvalidInput)?;
    names
        .into_iter()
        .try_fold(platform::open_verified_worktree(root)?, |dir, component| {
            let name = EntryName::new(component).ok_or(io::ErrorKind::InvalidInput)?;
            open_entry(&dir, &name)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn node_never_selects_a_package_root_from_a_repository() {
        let base = crate::test_os::tempdir();
        let repo = base.path().join("checkout");
        let package = repo.join("packages").join("agent");
        let modules = package.join("node_modules");
        fs::create_dir_all(&modules).unwrap();
        fs::write(repo.join(".git"), "gitdir: ../linked-worktree").unwrap();
        for manifest in [&repo, &package] {
            fs::write(manifest.join("package.json"), "{}").unwrap();
        }
        for parent in [&repo, &package, &modules] {
            let entry = parent.join("agent.mjs");
            fs::write(&entry, "export {};").unwrap();
            // Custom entries here may only be staged as standalone files.
            assert_eq!(node_root(&entry).unwrap(), None);
        }
    }

    #[test]
    fn node_package_snapshot_refuses_an_enclosed_repository() {
        let base = crate::test_os::tempdir();
        let package = base.path().canonicalize().unwrap();
        let repo = package.join("checkout");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join("package.json"), "{}").unwrap();
        let mut snapshot = Snapshot::new(None, &|_| Ok(()));
        let error = snapshot
            .tree(&package, &package, Path::new("package"))
            .unwrap_err();
        assert!(error.contains("must not contain repositories"));
    }
}
