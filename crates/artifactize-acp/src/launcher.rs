//! Resolve declarative script launchers without running a shell or package runner. The
//! native image and every launch input are attested before consent and rebuilt at admission.

use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::{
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

/// Match by the resolved process image, not the declared shim or its path on disk.
pub(crate) struct Launcher {
    pub fingerprint: LauncherFingerprint,
    pub path: PathBuf,
    pub image: File,
    pub image_hash: String,
    pub args: Vec<OsString>,
    pub stage: Option<platform::PrivateTempDir>,
}

impl Launcher {
    pub fn open(
        (declared, command): (PathBuf, PathBuf),
        args: &[String],
        cwd: &Path,
        excluded: Option<&Path>,
        env: &Environment,
        stage: bool,
    ) -> Result<Self, String> {
        let opened = |path: &Path| -> Result<File, String> {
            if let Some(workspace) = excluded
                && platform::is_within(path, workspace)
            {
                return Err(format!(
                    "Refusing to launch built-in ACP preset executable {} located inside the workspace {}.",
                    platform::path_text(path),
                    platform::path_text(workspace)
                ));
            }
            let file = open_absolute(path).map_err(|error| {
                format!(
                    "Cannot open ACP executable {}: {error}.",
                    platform::path_text(path)
                )
            })?;
            if !file.metadata().map_err(|e| e.to_string())?.is_file() {
                return Err(UNSUPPORTED.into());
            }
            Ok(file)
        };
        let mut image = opened(&command)?;
        if let Some(interpreter) =
            platform::image::python_zip(&mut image).map_err(|error| error.to_string())?
        {
            check_wrapper_source(&command)?;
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
            .open(command, args, cwd, excluded, stage, opened);
        }
        if let Some(runtime) =
            Runtime::from_path(&declared).or_else(|| Runtime::from_path(&command))
            && platform::image::native(&mut image).map_err(|error| error.to_string())?
        {
            let (flags, rest) = runtime.startup_flags(args);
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
            .open(command, args, cwd, excluded, stage, opened);
        }
        if platform::image::native(&mut image).map_err(|error| error.to_string())?
            && !platform::image::batch(&command)
        {
            if platform::image::unresolved_runner(&command, args) {
                return Err(UNSUPPORTED.into());
            }
            let fingerprint =
                LauncherFingerprint::compute_from_file(command.clone(), &mut image, args)?;
            return Ok(Self {
                path: command,
                image,
                image_hash: fingerprint.executable_sha256.clone(),
                fingerprint,
                args: args.iter().map(Into::into).collect(),
                stage: None,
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
        let interpreter = resolve_runtime(&interpreter, cwd, env)?;
        let runtime = Runtime::from_path(&interpreter).ok_or(UNSUPPORTED)?;
        Script {
            runtime,
            interpreter,
            entry,
            shim: Some(bytes),
            flags: &[],
        }
        .open(command, args, cwd, excluded, stage, opened)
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
        cwd: &Path,
        excluded: Option<&Path>,
        stage: bool,
        open_image: impl FnOnce(&Path) -> Result<File, String>,
    ) -> Result<Launcher, String> {
        let runtime_path = platform::canonicalize(&self.interpreter)
            .map_err(|error| format!("Cannot locate ACP interpreter: {error}."))?;
        let (runtime_path, interpreter_config) = match self.runtime {
            Runtime::Node => (runtime_path, Vec::new()),
            Runtime::Python => platform::image::runtime_image(&self.interpreter, runtime_path)
                .map_err(|error| format!("Cannot resolve ACP interpreter image: {error}."))?,
        };
        let mut image = open_image(&runtime_path)?;
        if !platform::image::native(&mut image).map_err(|error| error.to_string())? {
            return Err(UNSUPPORTED.into());
        }
        let image_hash = trust::hash_file(&mut image, &runtime_path)?;
        let entry = platform::canonicalize(&self.entry)
            .map_err(|error| format!("Cannot locate ACP entry script: {error}."))?;
        let check_outside = |path: &Path| -> Result<(), String> {
            if excluded.is_some_and(|workspace| platform::is_within(path, workspace)) {
                Err(
                    "Refusing to load built-in ACP preset code located inside the workspace."
                        .into(),
                )
            } else {
                Ok(())
            }
        };
        check_outside(&entry)?;
        let stage = stage
            .then(|| crate::workspace::isolated_probe("artifactize-acp-script-", Some(cwd)))
            .transpose()
            .map_err(|error| error.to_string())?;
        let stage_root = stage.as_ref().map(|dir| dir.path());
        let mut snapshot = Snapshot::new(stage_root, &check_outside);
        snapshot.field(b"acp-script-launch-v1");
        snapshot.field(platform::path_text(&self.interpreter).as_bytes());
        snapshot.field(platform::path_text(&runtime_path).as_bytes());
        snapshot.field(image_hash.as_bytes());
        snapshot.field(&interpreter_config);
        snapshot.field(self.shim.as_deref().unwrap_or_default());
        snapshot.field(trust::hash_args(self.flags).as_bytes());
        snapshot.field(platform::path_text(&entry).as_bytes());
        let mut launch_args: Vec<OsString> = self.flags.iter().map(Into::into).collect();
        let target = match self.runtime {
            Runtime::Node => {
                launch_args.push(OsString::from("--no-global-search-paths"));
                if let Some(package) = node_root(&entry)? {
                    check_outside(&package)?;
                    let relative = entry
                        .strip_prefix(&package)
                        .map_err(|error| error.to_string())?;
                    let layout = if package.file_name() == Some(OsStr::new("node_modules")) {
                        "node_modules"
                    } else {
                        "package"
                    };
                    let package = snapshot.tree(&package, Path::new(layout))?;
                    package.join(relative)
                } else {
                    snapshot.entry(
                        &entry,
                        &Path::new("script").join(entry.file_name().ok_or(UNSUPPORTED)?),
                    )?
                }
            }
            Runtime::Python => {
                // Ignore environment paths and startup .pth/sitecustomize scripts; give the
                // interpreter only the copied entrypoint and the libraries selected below.
                launch_args.extend(["-I", "-S", "-u", "-c", PYTHON_ENTRY].map(OsString::from));
                let libraries = platform::image::python_libraries(
                    &self.interpreter,
                    &runtime_path,
                    &interpreter_config,
                )
                .map_err(|error| error.to_string())?;
                let installed = libraries
                    .iter()
                    .enumerate()
                    .map(|(index, root)| {
                        let root =
                            platform::canonicalize(root).map_err(|error| error.to_string())?;
                        snapshot.tree(&root, &Path::new("lib").join(index.to_string()))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                launch_args
                    .push(std::env::join_paths(installed).map_err(|error| error.to_string())?);
                snapshot.entry(
                    &entry,
                    &Path::new("script").join(entry.file_name().ok_or(UNSUPPORTED)?),
                )?
            }
        };
        snapshot.field(trust::hash_args(args).as_bytes());
        let digest = trust::hex_digest(&snapshot.digest.finalize());
        launch_args.push(target.into_os_string());
        launch_args.extend(args.iter().map(OsString::from));
        let fingerprint = LauncherFingerprint {
            resolved_executable: command,
            executable_sha256: digest,
            args_hash: trust::hash_args(args),
        };
        Ok(Launcher {
            fingerprint,
            path: runtime_path,
            image,
            image_hash,
            args: launch_args,
            stage,
        })
    }
}

/// Use the staged script and pinned third-party libraries rather than re-reading startup
/// configuration from a virtualenv, system site directory or workspace.
const PYTHON_ENTRY: &str = "import os, runpy, sys; libs, entry, *args = sys.argv[1:]; sys.path[:0] = [os.path.dirname(entry), *filter(None, libs.split(os.pathsep))]; sys.argv[:] = [entry, *args]; runpy.run_path(entry, run_name='__main__')";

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

/// The npm install root includes hoisted dependencies; a standalone project opts into
/// copying local imports by declaring its package root. Do not guess from workspace files.
fn node_root(entry: &Path) -> Result<Option<PathBuf>, String> {
    let ancestors = entry.ancestors().skip(1);
    if let Some(modules) = ancestors
        .clone()
        .filter(|path| path.file_name() == Some(OsStr::new("node_modules")))
        .last()
    {
        return Ok(Some(modules.to_owned()));
    }
    for ancestor in ancestors {
        if platform::entry_exists(&ancestor.join(".git")).map_err(|e| e.to_string())? {
            break;
        }
        if platform::entry_exists(&ancestor.join("package.json")).map_err(|e| e.to_string())? {
            return Ok(Some(ancestor.to_owned()));
        }
    }
    Ok(None)
}

struct Snapshot<'a> {
    destination: Option<&'a Path>,
    check_outside: &'a dyn Fn(&Path) -> Result<(), String>,
    files: usize,
    bytes: u64,
    digest: Sha256,
}

impl<'a> Snapshot<'a> {
    fn new(
        destination: Option<&'a Path>,
        check_outside: &'a dyn Fn(&Path) -> Result<(), String>,
    ) -> Self {
        Self {
            destination,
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

    fn destination(&self, target: &Path) -> PathBuf {
        self.destination
            .map_or_else(|| target.to_owned(), |dir| dir.join(target))
    }

    fn entry(&mut self, path: &Path, target: &Path) -> Result<PathBuf, String> {
        (self.check_outside)(path)?;
        let file = open_absolute(path).map_err(|error| error.to_string())?;
        if !file.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err(UNSUPPORTED.into());
        }
        self.copy(file, target)?;
        Ok(self.destination(target))
    }

    fn tree(&mut self, source: &Path, target: &Path) -> Result<PathBuf, String> {
        (self.check_outside)(source)?;
        let directory =
            platform::open_verified_worktree(source).map_err(|error| error.to_string())?;
        self.field(platform::path_text(source).as_bytes());
        self.directory(directory, source, source, target, &mut Vec::new())?;
        Ok(self.destination(target))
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
        if self.destination.is_some() {
            platform::create_private_dir_all(&self.destination(target))
                .map_err(|error| error.to_string())?;
        }
        let entries = platform::files::read_dir(&directory).map_err(|error| error.to_string())?;
        let mut names = entries
            .map(|entry| entry.map(|entry| entry.file_name().to_owned()))
            .collect::<io::Result<Vec<_>>>()
            .map_err(|error| error.to_string())?;
        names.sort_unstable();
        for name in names {
            if name == ".git" {
                continue;
            }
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
                    let opened = open_absolute(&canonical).map_err(|error| error.to_string())?;
                    (opened, canonical)
                }
                Err(error) => return Err(error.to_string()),
            };
            let (file, source) = entry;
            let kind = file.metadata().map_err(|e| e.to_string())?;
            if kind.is_dir() {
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
        self.field(platform::path_text(target).as_bytes());
        let mut output = if let Some(destination) = self.destination {
            let destination = destination.join(target);
            platform::create_private_dir_all(destination.parent().ok_or(UNSUPPORTED)?)
                .map_err(|e| e.to_string())?;
            let output =
                platform::private::create_private_file(&destination).map_err(|e| e.to_string())?;
            platform::image::preserve_execution(&file, &output).map_err(|e| e.to_string())?;
            Some(output)
        } else {
            None
        };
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
        self.field(&hash.finalize());
        Ok(())
    }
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
