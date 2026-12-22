//! What comes with artifactize or a plugin. A plugin is a folder with a `plugin.toml` naming
//! its namespace, `.artf` files declaring toolsets, macros and the material it ships, and
//! optionally a viewer page. It may enclose complete plugins under `plugins/`, which only its
//! own files see.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};

use super::{
    ConfigError, LogicalPath, PluginId, PluginName,
    discovery::DEFINITION_DIR,
    lang::{Origin, PluginSource, SourceFile},
};
use crate::{platform, scope};

mod provenance;
pub use provenance::Provenance;

pub(super) const DIRECTORY: &str = "plugins";
const MANIFEST: &str = "plugin.toml";
/// A viewer opens one web document. Bound what a launch copies across IPC.
const DOCUMENT_BYTES: u64 = 8 * 1024 * 1024;
/// A plugin's `.artf` files, bounded like any document a plugin carries.
const MAX_SOURCES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BuiltinViewer {
    Files,
    Markdown,
    Artifactize,
}

impl BuiltinViewer {
    // Kept as text rather than `.artf` files: any `.artf` file marks its folder as a workspace.
    const ALL: [(Self, &'static str, &'static str, &'static str); 3] = [
        (
            Self::Files,
            "files",
            "File Explorer",
            r#"// The built-in File Explorer: an Artifact's files for agents and people.
tool files = {
  agent list = builtin(op = "list")
  agent glob = builtin(op = "glob")
  agent grep = builtin(op = "grep")
  agent read = builtin(op = "read")
  human view = viewer(description = "Open @{artf self} in File Explorer.")
}
"#,
        ),
        (
            Self::Markdown,
            "markdown",
            "Markdown",
            r#"// The built-in Markdown viewer.
tool markdown = {
  agent read = builtin(op = "read")
  human view = viewer(description = "Open @{artf self} in Markdown.")
}
"#,
        ),
        (
            Self::Artifactize,
            "artifactize",
            "Artifactize Viewer",
            r#"// The built-in Artifactize Viewer of the definitions under .artifactize/.
tool artifactize = {
  agent declarations = builtin(op = "declarations", args = [])
  human view = viewer(description = "Open @{artf self} in Artifactize Viewer.")
}
"#,
        ),
    ];
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    namespace: PluginName,
    title: String,
    viewer: Option<WebEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WebEntry {
    entry: LogicalPath,
}

/// A viewer selected by its plugin, never by a path supplied by a web page.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ViewerEntry {
    Builtin { viewer: BuiltinViewer },
    Web { html: Arc<str> },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    #[serde(rename = "namespace")]
    pub name: PluginName,
    pub title: String,
    pub builtin: bool,
    pub viewer: bool,
    /// Where it was installed from, when that was a Git checkout with a remote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<Provenance>,
}

#[derive(Debug, Clone)]
pub(crate) struct Plugin {
    pub info: PluginInfo,
    pub viewer: Option<ViewerEntry>,
    /// Its `.artf` files, by their path under `plugins/<namespace>/`.
    pub sources: Vec<(PathBuf, String)>,
    /// The plugins only its own files see.
    enclosed: Vec<Plugin>,
}

impl Plugin {
    /// Its definition files, declared as the plugin `id` in `directory`.
    fn source_files(
        &self,
        id: &PluginId,
        directory: &Path,
    ) -> impl Iterator<Item = SourceFile> + use<'_> {
        let source = Arc::new(source(id, directory, self.viewer.is_some()));
        self.sources.iter().map(move |(path, text)| SourceFile {
            path: source.directory.join(path),
            text: text.clone(),
            origin: Origin::Plugin(source.clone()),
        })
    }
}

/// The plugin `id` as the source of definition files in `directory`.
pub(crate) fn source(id: &PluginId, directory: &Path, viewer: bool) -> PluginSource {
    PluginSource {
        id: id.clone(),
        directory: directory.to_owned(),
        viewer,
        builtin: BuiltinViewer::ALL
            .iter()
            .any(|(_, name, ..)| *name == id.as_str()),
    }
}

/// Every plugin the project reads with, the enclosed ones by their own ids.
pub(crate) type Catalog = BTreeMap<PluginId, Arc<Plugin>>;

/// The definition files of every plugin of `catalog`. A built-in one's lie in no folder of the
/// workspace: they read as `plugins/<namespace>/…`.
pub(super) fn source_files(catalog: &Catalog) -> impl Iterator<Item = SourceFile> {
    catalog.iter().flat_map(|(id, plugin)| {
        let directory = if plugin.info.builtin {
            Path::new(DIRECTORY).join(id.as_str())
        } else {
            folder(id)
        };
        plugin.source_files(id, &directory)
    })
}

/// Where the plugin `id` is installed, relative to the workspace.
fn folder(id: &PluginId) -> PathBuf {
    id.as_str()
        .split('/')
        .fold(PathBuf::from(DEFINITION_DIR), |folder, name| {
            folder.join(DIRECTORY).join(name)
        })
}

/// Whether `path`, relative to the workspace, is an installed plugin's.
pub(super) fn installed(path: &Path) -> bool {
    path.starts_with(Path::new(DEFINITION_DIR).join(DIRECTORY))
}

fn insert(catalog: &mut Catalog, plugin: Plugin) {
    let id = PluginId::from(&plugin.info.name);
    for enclosed in &plugin.enclosed {
        catalog.insert(
            id.enclosing(&enclosed.info.name),
            Arc::new(enclosed.clone()),
        );
    }
    catalog.insert(id, Arc::new(plugin));
}

pub(crate) fn read_document(file: File) -> Result<String, String> {
    if !file
        .metadata()
        .map_err(|error| error.to_string())?
        .is_file()
    {
        return Err("Expected a regular text file.".into());
    }
    let mut buffer = String::new();
    file.take(DOCUMENT_BYTES + 1)
        .read_to_string(&mut buffer)
        .map_err(|error| error.to_string())?;
    if buffer.len() as u64 > DOCUMENT_BYTES {
        return Err("Viewer document exceeds 8 MiB.".into());
    }
    Ok(buffer)
}

fn builtins() -> impl Iterator<Item = Plugin> {
    BuiltinViewer::ALL
        .into_iter()
        .map(|(viewer, name, title, source)| Plugin {
            info: PluginInfo {
                name: name.parse().expect("a built-in plugin name"),
                title: title.into(),
                builtin: true,
                viewer: true,
                origin: None,
            },
            viewer: Some(ViewerEntry::Builtin { viewer }),
            sources: vec![(PathBuf::from(format!("{name}.artf")), source.into())],
            enclosed: Vec::new(),
        })
}

fn definitions(root: &Path) -> Result<PathBuf, ConfigError> {
    let root = platform::canonicalize(root).map_err(|error| ConfigError::new(root, error))?;
    let definitions = root.join(DEFINITION_DIR);
    if !platform::paths::reusable_directory(&root, DEFINITION_DIR)
        .map_err(|error| ConfigError::new(&definitions, error))?
    {
        return Err(ConfigError::new(
            &definitions,
            "Not an Artifactize project.",
        ));
    }
    Ok(definitions)
}

/// Read one plugin folder: its manifest, its viewer page, its `.artf` files and the plugins
/// it encloses.
pub(super) fn read(directory: &Path) -> Result<Plugin, ConfigError> {
    let mut plugin = read_one(directory)?;
    plugin.info.origin = provenance::read(directory)?;
    let folder = directory.join(DIRECTORY);
    for path in folders(directory)? {
        let enclosed = read_one(&path)?;
        let name = &enclosed.info.name;
        named_after(&path, name)?;
        if *name == plugin.info.name {
            return Err(ConfigError::new(
                &path,
                "An enclosed plugin has a namespace of its own.",
            ));
        }
        if !folders(&path)?.is_empty() {
            return Err(ConfigError::new(
                path.join(DIRECTORY),
                "An enclosed plugin encloses no other; put them side by side.",
            ));
        }
        plugin.enclosed.push(enclosed);
    }
    if plugin.sources.is_empty() {
        return Err(ConfigError::new(
            folder.parent().expect("a plugin's folder"),
            format!(
                "Plugin {} declares nothing: add an .artf file with a toolset or an `artf!` macro.",
                plugin.info.name
            ),
        ));
    }
    Ok(plugin)
}

fn read_one(directory: &Path) -> Result<Plugin, ConfigError> {
    let manifest_path = directory.join(MANIFEST);
    let source = scope::open_scoped(directory, MANIFEST)
        .map_err(|error| ConfigError::new(&manifest_path, error))?;
    let source = read_document(source).map_err(|error| ConfigError::new(&manifest_path, error))?;
    let table: toml::Table =
        toml::from_str(&source).map_err(|error| ConfigError::new(&manifest_path, error))?;
    if table.contains_key("type") || table.contains_key("views") {
        return Err(ConfigError::new(
            &manifest_path,
            "This plugin.toml is from before 0.27: it names its `namespace` now and declares its tools in an .artf file. Run artifactize config migrate in a project that has it installed, or update the plugin.",
        ));
    }
    let manifest: Manifest = table
        .try_into()
        .map_err(|error| ConfigError::new(&manifest_path, error))?;
    super::validation::text(&manifest.title, "Plugin title")
        .map_err(|error| ConfigError::new(&manifest_path, error))?;
    let viewer = manifest
        .viewer
        .map(|web| {
            if Path::new(web.entry.as_str())
                .extension()
                .is_none_or(|extension| extension != "html")
            {
                return Err(
                    "viewer.entry must name an .html file in the plugin directory.".to_owned(),
                );
            }
            let file = scope::open_scoped(directory, web.entry.as_str())
                .map_err(|error| format!("viewer.entry {}: {error}", web.entry))?;
            Ok(ViewerEntry::Web {
                html: read_document(file)?.into(),
            })
        })
        .transpose()
        .map_err(|error| ConfigError::new(&manifest_path, error))?;
    let opened =
        platform::open_directory(directory).map_err(|error| ConfigError::new(directory, error))?;
    let mut sources = Vec::new();
    for entry in platform::read_dir(&opened).map_err(|error| ConfigError::new(directory, error))? {
        let entry = entry.map_err(|error| ConfigError::new(directory, error))?;
        let name = entry.file_name();
        if !name.as_encoded_bytes().ends_with(b".artf") {
            continue;
        }
        let path = directory.join(&name);
        if entry
            .file_type()
            .map_err(|error| ConfigError::new(&path, error))?
            != platform::FileKind::File
        {
            return Err(ConfigError::new(
                &path,
                "A plugin's definition must be a regular file.",
            ));
        }
        let text = super::discovery::read_regular_text(&path)
            .map_err(|error| ConfigError::new(&path, error))?;
        sources.push((PathBuf::from(name), text));
    }
    if sources.len() > MAX_SOURCES {
        return Err(ConfigError::new(
            directory,
            format!("A plugin holds at most {MAX_SOURCES} .artf files."),
        ));
    }
    sources.sort();
    Ok(Plugin {
        info: PluginInfo {
            name: manifest.namespace,
            title: manifest.title,
            builtin: false,
            viewer: viewer.is_some(),
            origin: None,
        },
        viewer,
        sources,
        enclosed: Vec::new(),
    })
}

/// The plugin folders under `parent/plugins/`, in name order; none without that folder.
fn folders(parent: &Path) -> Result<Vec<PathBuf>, ConfigError> {
    let directory = parent.join(DIRECTORY);
    if !platform::paths::reusable_directory(parent, DIRECTORY)
        .map_err(|error| ConfigError::new(&directory, error))?
    {
        return Ok(Vec::new());
    }
    let opened = platform::open_directory(&directory)
        .map_err(|error| ConfigError::new(&directory, error))?;
    let mut folders = Vec::new();
    for entry in platform::read_dir(&opened).map_err(|error| ConfigError::new(&directory, error))? {
        let entry = entry.map_err(|error| ConfigError::new(&directory, error))?;
        let name = entry.file_name();
        if name.as_encoded_bytes().starts_with(b".") {
            continue; // Installer staging, not a discoverable plugin name.
        }
        let path = directory.join(&name);
        match entry
            .file_type()
            .map_err(|error| ConfigError::new(&path, error))?
        {
            platform::FileKind::File => {}
            platform::FileKind::Directory => folders.push(path),
            _ => {
                return Err(ConfigError::new(
                    &path,
                    "A plugin must be a real directory, not a link or special file.",
                ));
            }
        }
    }
    folders.sort();
    Ok(folders)
}

/// A plugin is found by its folder's name; the built-in ones have no folder to find.
fn named_after(path: &Path, name: &PluginName) -> Result<(), ConfigError> {
    if path
        .file_name()
        .is_none_or(|folder| folder != name.as_str())
    {
        return Err(ConfigError::new(
            path,
            "The directory name must match the plugin's namespace.",
        ));
    }
    if builtins().any(|builtin| builtin.info.name == *name) {
        return Err(ConfigError::new(
            path,
            "Built-in plugin namespaces are reserved.",
        ));
    }
    Ok(())
}

/// The built-in plugins alone.
pub(crate) fn builtin_catalog() -> Catalog {
    let mut catalog = Catalog::new();
    for plugin in builtins() {
        insert(&mut catalog, plugin);
    }
    catalog
}

/// The built-in plugins and those installed under `.artifactize/plugins/`.
pub(crate) fn catalog(root: &Path) -> Result<Catalog, ConfigError> {
    let mut plugins = builtin_catalog();
    let definitions = root.join(DEFINITION_DIR);
    if !platform::paths::reusable_directory(root, DEFINITION_DIR)
        .map_err(|error| ConfigError::new(&definitions, error))?
    {
        return Ok(plugins);
    }
    for path in folders(&definitions)? {
        let plugin = read(&path)?;
        named_after(&path, &plugin.info.name)?;
        insert(&mut plugins, plugin);
    }
    Ok(plugins)
}

pub fn list(root: &Path) -> Result<Vec<PluginInfo>, ConfigError> {
    let directory = definitions(root)?;
    let plugins = catalog(directory.parent().expect("workspace root"))?;
    Ok(plugins
        .iter()
        .filter(|(id, _)| id.parent().is_none())
        .map(|(_, plugin)| plugin.info.clone())
        .collect())
}

/// A plugin must read on its own, with only the built-in ones beside it, and hold every file
/// it names in `folder`.
fn validate(plugin: &Plugin, folder: &Path) -> Result<(), ConfigError> {
    let mut catalog = builtin_catalog();
    insert(&mut catalog, plugin.clone());
    // Every name of a macro's body is checked here, before a project calls it; only the
    // paths it ships are left to look at.
    for path in super::lang::check_plugins(source_files(&catalog).collect())
        .map_err(|(sources, error)| sources.error(error))?
    {
        let within = path
            .strip_prefix(self::folder(&PluginId::from(&plugin.info.name)))
            .expect("a plugin's file is under its folder");
        if platform::path_kind(&folder.join(within)).is_err() {
            return Err(ConfigError::new(
                folder.join(within),
                "The plugin names this path but does not ship it.",
            ));
        }
    }
    Ok(())
}

/// Install a complete folder, so readers can never observe a half-written plugin.
pub fn add(root: &Path, source: &Path) -> Result<PluginInfo, ConfigError> {
    let definitions = definitions(root)?;
    let directory = definitions.join(DIRECTORY);
    let source = platform::canonicalize(source).map_err(|error| ConfigError::new(source, error))?;
    let plugin = read(&source)?;
    validate(&plugin, &source)?;
    let installed = directory.join(plugin.info.name.as_str());
    if builtins().any(|builtin| builtin.info.name == plugin.info.name) {
        return Err(ConfigError::new(
            &installed,
            "Built-in plugin namespaces are reserved.",
        ));
    }
    if platform::is_within(&source, &directory) || platform::is_within(&directory, &source) {
        return Err(ConfigError::new(
            &source,
            "The source must be outside the installed plugins directory and cannot contain it.",
        ));
    }
    platform::paths::ensure_directory(&definitions, DIRECTORY)
        .map_err(|error| ConfigError::new(&directory, error))?;
    if platform::paths::reusable_directory(&directory, plugin.info.name.as_str())
        .map_err(|error| ConfigError::new(&installed, error))?
    {
        return Err(ConfigError::new(
            &installed,
            "Plugin already installed; remove it before adding a replacement.",
        ));
    }
    let staged = platform::private_tempdir_in(".install-", &directory)
        .map_err(|error| ConfigError::new(&directory, error))?;
    let payload = staged.path().join("plugin");
    let opened =
        platform::open_directory(&source).map_err(|error| ConfigError::new(&source, error))?;
    platform::paths::copy_portable_tree(&opened, &payload, &[OsStr::new(".git")])
        .map_err(|error| ConfigError::new(&installed, error))?;
    provenance::write(&source, &payload)?;
    let validated = read(&payload)?;
    if validated.info.name != plugin.info.name {
        return Err(ConfigError::new(
            &installed,
            "Plugin namespace changed during installation.",
        ));
    }
    platform::paths::rename_open_file(&payload, &installed)
        .map_err(|error| ConfigError::new(&installed, error))?;
    Ok(validated.info)
}

/// Remove an installed package, even if its manifest is no longer valid.
pub fn remove(root: &Path, name: &PluginName) -> Result<(), ConfigError> {
    let definitions = definitions(root)?;
    let directory = definitions.join(DIRECTORY);
    let path = directory.join(name.as_str());
    if builtins().any(|builtin| builtin.info.name == *name) {
        return Err(ConfigError::new(
            &path,
            "A built-in plugin cannot be removed.",
        ));
    }
    if !platform::paths::reusable_directory(&definitions, DIRECTORY)
        .and_then(|exists| {
            if exists {
                platform::paths::reusable_directory(&directory, name.as_str())
            } else {
                Ok(false)
            }
        })
        .map_err(|error| ConfigError::new(&path, error))?
    {
        return Err(ConfigError::new(&path, "Plugin is not installed."));
    }
    let staged = platform::private_tempdir_in(".remove-", &directory)
        .map_err(|error| ConfigError::new(&path, error))?;
    platform::paths::rename_open_file(&path, &staged.path().join("plugin"))
        .map_err(|error| ConfigError::new(&path, error))?;
    staged
        .close()
        .map_err(|error| ConfigError::new(&path, error))
}

/// The plugins a migration reads with: the built-ins, the current ones as installed, and each
/// one installed before 0.27 converted in memory. Returns the files a converted plugin is
/// written as: its new manifest and its toolset.
pub(super) fn migrate(root: &Path) -> Result<(Catalog, Vec<(PathBuf, String)>), ConfigError> {
    let mut plugins = builtin_catalog();
    let mut writes = Vec::new();
    let directory = root.join(DEFINITION_DIR).join(DIRECTORY);
    if !platform::paths::reusable_directory(root, DEFINITION_DIR)
        .map_err(|error| ConfigError::new(root.join(DEFINITION_DIR), error))?
        || !platform::paths::reusable_directory(&root.join(DEFINITION_DIR), DIRECTORY)
            .map_err(|error| ConfigError::new(&directory, error))?
    {
        return Ok((plugins, writes));
    }
    let opened = platform::open_directory(&directory)
        .map_err(|error| ConfigError::new(&directory, error))?;
    for entry in platform::read_dir(&opened).map_err(|error| ConfigError::new(&directory, error))? {
        let entry = entry.map_err(|error| ConfigError::new(&directory, error))?;
        let name = entry.file_name();
        let path = directory.join(&name);
        if name.as_encoded_bytes().starts_with(b".")
            || entry
                .file_type()
                .map_err(|error| ConfigError::new(&path, error))?
                != platform::FileKind::Directory
        {
            continue;
        }
        let manifest_path = path.join(MANIFEST);
        let source = super::discovery::read_regular_text(&manifest_path)
            .map_err(|error| ConfigError::new(&manifest_path, error))?;
        let table: toml::Table =
            toml::from_str(&source).map_err(|error| ConfigError::new(&manifest_path, error))?;
        if !table.contains_key("type") && !table.contains_key("views") {
            insert(&mut plugins, read(&path)?);
            continue;
        }
        let invalid = |message: &str| ConfigError::new(&manifest_path, message);
        let namespace: PluginName = table
            .get("type")
            .and_then(toml::Value::as_str)
            .ok_or_else(|| invalid("An old plugin.toml names its `type`."))?
            .parse()
            .map_err(|error: String| invalid(&error))?;
        let title = table
            .get("title")
            .and_then(toml::Value::as_str)
            .ok_or_else(|| invalid("A plugin.toml has a `title`."))?
            .to_owned();
        let entry = table
            .get("viewer")
            .and_then(|viewer| viewer.get("entry"))
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let views = serde_json::to_value(
            table
                .get("views")
                .cloned()
                .unwrap_or_else(|| toml::Table::new().into()),
        )
        .expect("TOML is JSON");
        let tools = super::convert::toolset_text(namespace.as_str(), &views, entry.is_some())
            .map_err(|error| invalid(&error))?;
        let mut manifest = toml::Table::new();
        manifest.insert("namespace".into(), namespace.to_string().into());
        manifest.insert("title".into(), title.clone().into());
        if let Some(entry) = &entry {
            let mut viewer = toml::Table::new();
            viewer.insert("entry".into(), entry.clone().into());
            manifest.insert("viewer".into(), viewer.into());
        }
        let viewer = entry
            .map(|entry| {
                let file = scope::open_scoped(&path, &entry)
                    .map_err(|error| invalid(&format!("viewer.entry {entry}: {error}")))?;
                Ok::<_, ConfigError>(ViewerEntry::Web {
                    html: read_document(file).map_err(|error| invalid(&error))?.into(),
                })
            })
            .transpose()?;
        let file = PathBuf::from(format!("{namespace}.artf"));
        let name = file.as_os_str();
        let destination = path.join(&file);
        platform::paths::portable_component(name)
            .map_err(|error| ConfigError::new(&destination, error))?;
        if platform::paths::conflicting_entry(&path, name, None)
            .map_err(|error| ConfigError::new(&path, error))?
        {
            return Err(ConfigError::new(
                &destination,
                "A plugin file of this name already exists; rename it before migrating.",
            ));
        }
        let plugin = Plugin {
            info: PluginInfo {
                name: namespace.clone(),
                title,
                builtin: false,
                viewer: viewer.is_some(),
                origin: None,
            },
            viewer,
            sources: vec![(file.clone(), tools.clone())],
            enclosed: Vec::new(),
        };
        validate(&plugin, &path)?;
        writes.push((
            manifest_path.clone(),
            toml::to_string(&manifest).expect("a manifest is TOML"),
        ));
        writes.push((destination, tools));
        insert(&mut plugins, plugin);
    }
    Ok((plugins, writes))
}
