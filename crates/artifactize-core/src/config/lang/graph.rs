//! A graph: an `artf!` whose body declares several Artifacts. One call makes them all, each
//! named `{call}-{inner name}`, as parts of the Artifact the call binds. Inside the body an
//! inner name means that call's Artifact everywhere; from outside only `outputs` are named.

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use super::{
    LangError, LoweredArtifact, Member, Origin, PluginSource, Tip,
    ast::{Arg, Block, Element, Entry, Expr, Item, Name, Span},
    expand::Expander,
    scope::{Decl, Env, bind, names},
};
use crate::config::{Uri, authored_target::AuthoredTarget};

/// The argument of every graph call that places its folder.
const FOLDER: &str = "path";

/// An Artifact a graph's body declares: `input NAME …` or `artf NAME …`.
pub(super) struct Inner<'a> {
    pub name: &'a Name,
    pub input: bool,
    pub header: Option<&'a Expr>,
    pub value: &'a Expr,
}

/// What a graph's body declares, before any call.
pub(super) struct Shape<'a> {
    pub block: &'a Block,
    /// In the order they are written.
    pub inner: Vec<Inner<'a>>,
    pub outputs: BTreeSet<&'a str>,
}

impl<'a> Shape<'a> {
    /// The graph `definition` declares; none for a macro that makes one Artifact.
    pub fn of(definition: &'a Item) -> Result<Option<Self>, LangError> {
        let Expr::Block(block) = &definition.body else {
            return Ok(None);
        };
        let inner: Vec<_> = block
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Declare {
                    keyword,
                    name,
                    header,
                    value,
                    ..
                } if matches!(keyword.text.as_str(), "artf" | "input") => Some(Inner {
                    name,
                    input: keyword.text == "input",
                    header: header.as_ref(),
                    value,
                }),
                _ => None,
            })
            .collect();
        if inner.is_empty() {
            return Ok(None);
        }
        let mut taken: BTreeMap<&str, Span> = BTreeMap::new();
        let params = definition.params.iter().flatten().map(|param| &param.name);
        for name in params.chain(inner.iter().map(|inner| inner.name)) {
            if name.text == FOLDER {
                return Err(LangError::new(
                    name.span,
                    "`path` places a graph's folder in every call, so nothing else in the graph takes that name.",
                ));
            }
            if name.text.contains('.') {
                return Err(LangError::new(
                    name.span,
                    "An Artifact's name is one identifier.",
                ));
            }
            if let Some(previous) = taken.insert(&name.text, name.span) {
                return Err(LangError::new(
                    name.span,
                    format!(
                        "`{}` is given twice in this graph; its parameters, inputs and Artifacts share one set of names.",
                        name.text
                    ),
                )
                .note(previous, "first given here"));
            }
        }
        let outputs = outputs(block, &inner)?;
        Ok(Some(Self {
            block,
            inner,
            outputs,
        }))
    }
}

/// `outputs = [rig, texture]`: the Artifacts others may name.
fn outputs<'a>(block: &'a Block, inner: &[Inner<'a>]) -> Result<BTreeSet<&'a str>, LangError> {
    let Some(value) = block.entries.iter().find_map(|entry| match entry {
        Entry::Field { key, value } if key.text == "outputs" => Some(value),
        _ => None,
    }) else {
        return Ok(BTreeSet::new());
    };
    let invalid = |span| {
        LangError::new(
            span,
            format!(
                "`outputs` lists Artifacts of this graph: {}.",
                names(inner.iter().map(|inner| inner.name.text.as_str()))
            ),
        )
    };
    let Expr::Array(elements, _) = value else {
        return Err(invalid(value.span()));
    };
    elements
        .iter()
        .map(|element| match element {
            Element::Value(Expr::Ident(name))
                if inner.iter().any(|inner| inner.name.text == name.text) =>
            {
                Ok(name.text.as_str())
            }
            Element::Value(other) => Err(invalid(other.span())),
            Element::Spread(_, span) => Err(invalid(*span)),
        })
        .collect()
}

/// The names one call's body resolves, whatever file its arguments come from.
pub(super) struct Instance<'a> {
    pub call: &'a str,
    pub names: BTreeSet<&'a str>,
}

impl Instance<'_> {
    pub fn artifact(&self, inner: &str) -> String {
        format!("{}-{inner}", self.call)
    }
}

/// One call of a graph: `artf hero = character!(…)`.
pub(super) struct Call<'a> {
    pub item: &'a Item,
    /// The macro as called, `studio.character` for a plugin's.
    pub name: &'a Name,
    pub span: Span,
    pub definition: &'a Item,
    pub shape: Shape<'a>,
    pub env: Rc<Env<'a>>,
    /// The folder its Artifacts lie in, unless the call places one elsewhere.
    folder: String,
    /// The paths and links the call gives its Artifacts, by inner name.
    places: BTreeMap<&'a str, &'a Arg>,
}

impl Call<'_> {
    pub fn artifact(&self, inner: &str) -> String {
        format!("{}-{inner}", self.item.name.text)
    }

    /// What others may name of the call, for an error about what they may not.
    fn outputs(&self) -> String {
        let outputs: Vec<_> = self
            .shape
            .outputs
            .iter()
            .map(|output| self.artifact(output))
            .collect();
        if outputs.is_empty() {
            return "which declares no `outputs`".into();
        }
        format!(
            "whose outputs are {}",
            names(outputs.iter().map(String::as_str))
        )
    }

    /// The Artifact the call binds: its folder, made of every Artifact of the graph.
    pub fn whole(&self, artifact: &mut LoweredArtifact) {
        artifact.path = (self.folder.clone(), self.span);
        artifact.parts = self
            .shape
            .inner
            .iter()
            .map(|inner| (self.artifact(&inner.name.text), inner.name.span))
            .collect();
    }

    /// What the Artifact `inner` is to this call.
    pub fn member(&self, inner: &Inner<'_>, description: Option<String>) -> Member {
        Member {
            call: self.item.name.text.clone(),
            name: inner.name.text.clone(),
            input: description,
            output: self.shape.outputs.contains(inner.name.text.as_str()),
        }
    }
}

/// An Artifact to expand: a declaration of the project, a call, one of its Artifacts, or
/// material a plugin ships.
pub(super) struct Node<'a> {
    pub name: String,
    pub name_span: Span,
    pub binding: Span,
    pub place: Place<'a>,
}

#[derive(Clone)]
pub(super) enum Place<'a> {
    Declared(&'a Item),
    Whole(Rc<Call<'a>>),
    Inner(Rc<Call<'a>>, usize),
    Shipped(&'a Item, std::sync::Arc<PluginSource>),
}

/// How the project may name an Artifact.
pub(super) enum Reach<'a> {
    Open,
    /// Inside a call that does not declare it as an output.
    Hidden(Rc<Call<'a>>),
}

/// Whether a path as written is a file, a folder or an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    File,
    Folder,
    Live,
}

impl Form {
    fn of(path: &str) -> Self {
        if Uri::has_scheme(path) {
            Self::Live
        } else if path.ends_with('/') {
            Self::Folder
        } else {
            Self::File
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::File => "a file",
            Self::Folder => "a folder, whose path ends in `/`",
            Self::Live => "an address",
        }
    }
}

/// `path` under `folder`, which ends in `/`; an address stays as it is.
fn within(folder: &str, path: &str) -> String {
    match (folder, path) {
        (_, path) if Uri::has_scheme(path) => path.to_owned(),
        (folder, "./") => folder.to_owned(),
        ("./", path) => path.to_owned(),
        (folder, path) => format!("{folder}{path}"),
    }
}

impl<'a> Expander<'a> {
    /// The graph call `decl` binds; none for any other declaration, whose own errors are
    /// reported where it is expanded.
    pub(super) fn call(&self, decl: Decl<'a>) -> Result<Option<Rc<Call<'a>>>, LangError> {
        let Expr::Macro { name, args, span } = &decl.item.body else {
            return Ok(None);
        };
        let Some(definition) = self.globals.artf_macro(self.origin(decl.file), &name.text) else {
            return Ok(None);
        };
        let definition = definition.item;
        let Some(shape) = Shape::of(definition)? else {
            return Ok(None);
        };
        let call = &decl.item.name.text;
        if let Some(header) = &decl.item.header {
            return Err(self.error(
                header.span(),
                "An Artifact made by a macro takes its tools from the macro; remove `: …` here.",
            ));
        }
        let instance = Rc::new(Instance {
            call,
            names: shape
                .inner
                .iter()
                .map(|inner| inner.name.text.as_str())
                .collect(),
        });
        let mut places = BTreeMap::new();
        for arg in args {
            if arg.name.text != FOLDER && !instance.names.contains(arg.name.text.as_str()) {
                continue;
            }
            if places.insert(arg.name.text.as_str(), arg).is_some() {
                return Err(self.error(
                    arg.name.span,
                    format!("Argument `{}` is given twice.", arg.name.text),
                ));
            }
        }
        let root = Env::root();
        let env = bind(
            definition,
            args.iter()
                .filter(|arg| !places.contains_key(arg.name.text.as_str())),
            &root,
            *span,
            Some(instance),
        )?;
        let written = shape.block.entries.iter().find_map(|entry| match entry {
            Entry::Field { key, value } if key.text == FOLDER => Some(value),
            _ => None,
        });
        let folder = match (places.remove(FOLDER), written) {
            (Some(arg), _) => self.folder(&arg.value, &root)?,
            (None, Some(value)) => self.folder(value, &env)?,
            (None, None) => format!("{call}/"),
        };
        Ok(Some(Rc::new(Call {
            item: decl.item,
            name,
            span: *span,
            definition,
            shape,
            env,
            folder,
            places,
        })))
    }

    fn folder(&self, value: &'a Expr, env: &Rc<Env<'a>>) -> Result<String, LangError> {
        let text = self.text(value, env, "`path`")?;
        let invalid = |message: String| self.error(value.span(), format!("path: {message}"));
        text.parse::<AuthoredTarget>().map_err(invalid)?;
        if Form::of(&text) != Form::Folder {
            return Err(invalid(format!(
                "a graph's Artifacts lie in {}.",
                Form::Folder.noun()
            )));
        }
        Ok(text)
    }

    /// Where the graph's Artifact `inner` is: where the call puts it, or in the call's folder.
    /// An input may instead take its content from another Artifact, which it then links to.
    pub(super) fn place(
        &self,
        call: &Call<'a>,
        inner: &Inner<'a>,
        artifact: &mut LoweredArtifact,
    ) -> Result<(), LangError> {
        let name = &inner.name.text;
        if artifact.path.0.is_empty() {
            artifact.path = (format!("{name}/"), inner.name.span);
        }
        let form = Form::of(&artifact.path.0);
        artifact.path.0 = within(&call.folder, &artifact.path.0);
        let Some(arg) = call.places.get(name.as_str()) else {
            return Ok(());
        };
        let span = arg.value.span();
        let given = match &arg.value {
            Expr::Ident(source) if inner.input => {
                let source = self.resolve(&source.text, span, &Env::root())?;
                if source == call.item.name.text
                    || call
                        .shape
                        .inner
                        .iter()
                        .any(|inner| call.artifact(&inner.name.text) == source)
                {
                    return Err(self.error(
                        span,
                        format!(
                            "Input `{name}` takes its content from outside `{}`.",
                            call.item.name.text
                        ),
                    ));
                }
                artifact.link = Some((source, span));
                return Ok(());
            }
            Expr::Ident(_) => {
                return Err(self.error(
                    span,
                    format!("`{name}` is made by this graph, so a call gives it a path; only an input takes another Artifact."),
                ));
            }
            value => self.text(value, &Env::root(), &format!("`{name}`"))?,
        };
        if Form::of(&given) != form {
            return Err(self
                .error(span, format!("`{name}` is {}.", form.noun()))
                .note(inner.name.span, "it is declared here"));
        }
        artifact.path = (given, span);
        Ok(())
    }

    /// The Artifact `name` means where it is written: one of the graph's own, then what its
    /// file sees. `None` for a project name nothing declares.
    pub(super) fn lookup(
        &self,
        name: &str,
        span: Span,
        env: &Env<'a>,
    ) -> Result<Option<String>, LangError> {
        if let Some(graph) = &env.graph
            && graph.names.contains(name)
        {
            return Ok(Some(graph.artifact(name)));
        }
        match self.origin(span.file) {
            Origin::Project => {
                self.names.borrow_mut().insert((span, name.to_owned()));
                match self.known.get(name) {
                    Some(Reach::Open) => Ok(Some(name.to_owned())),
                    Some(Reach::Hidden(call)) => Err(self
                        .error(
                            span,
                            format!(
                                "`{name}` is inside `{}`, {}.",
                                call.item.name.text,
                                call.outputs()
                            ),
                        )
                        .note(
                            call.definition.name.span,
                            "add it to the `outputs` of this graph to use it from outside",
                        )),
                    None => Ok(None),
                }
            }
            Origin::Plugin(plugin) => {
                let Some(decl) = self
                    .globals
                    .plugins
                    .get(&plugin.id)
                    .and_then(|plugin| plugin.space.artifacts.get(name))
                else {
                    return Err(self.error(
                        span,
                        format!(
                            "Plugin `{}` ships no Artifact `{name}`; its files name what it ships and the Artifacts of their own graph, never the project's.",
                            plugin.id
                        ),
                    ));
                };
                let shipped = plugin.artifact(name);
                self.shipped
                    .borrow_mut()
                    .insert(shipped.clone(), (decl.item, plugin.clone()));
                Ok(Some(shipped))
            }
        }
    }

    /// [`lookup`](Self::lookup), refusing a name nothing declares. A partial expansion may
    /// not have read what declares it, so there the name stands.
    pub(super) fn resolve(
        &self,
        name: &str,
        span: Span,
        env: &Env<'a>,
    ) -> Result<String, LangError> {
        if let Some(found) = self.lookup(name, span, env)? {
            return Ok(found);
        }
        if self.scoped {
            return Ok(name.to_owned());
        }
        let mut error = self.error(span, format!("Unknown Artifact `{name}`."));
        if let Some(definition) = self.globals.project.macros.get(name) {
            error = error.note(
                definition.item.name.span,
                format!(
                    "`{name}` is an `artf!` macro; bind an Artifact with `artf NAME = {name}!(…)`"
                ),
            );
        }
        Err(error)
    }

    /// `tip NAME = "path"`: a file, or a skill's folder, of the project or of the plugin
    /// whose file names it.
    pub(super) fn tip(
        &self,
        name: &Name,
        header: Option<&Expr>,
        value: &'a Expr,
        env: &Rc<Env<'a>>,
    ) -> Result<Tip, LangError> {
        crate::config::identifier(&name.text, "A tip's name")
            .map_err(|message| self.error(name.span, message))?;
        if let Some(header) = header {
            return Err(self.error(header.span(), "A tip is `tip NAME = \"path\"`."));
        }
        let (value, env) = self.chase(value, env.clone())?;
        let path = self.text(value, &env, "A tip's path")?;
        let invalid = |message: String| self.error(value.span(), format!("tip: {message}"));
        path.parse::<AuthoredTarget>().map_err(invalid)?;
        if Form::of(&path) == Form::Live {
            return Err(invalid("name a file, or a folder with a SKILL.md.".into()));
        }
        Ok(Tip {
            name: name.text.clone(),
            path: match self.origin(value.span().file) {
                Origin::Project => path,
                Origin::Plugin(plugin) => within(&plugin.folder(), &path),
            },
            span: value.span(),
        })
    }

    /// Material a plugin ships lies in its folder and is a basis: the project neither makes
    /// nor reviews it.
    pub(super) fn ship(
        &self,
        plugin: &PluginSource,
        artifact: &mut LoweredArtifact,
    ) -> Result<(), LangError> {
        if artifact.basis != Some(true) {
            return Err(self.error(
                artifact.name_span,
                "An Artifact a plugin ships is material for its graphs: declare it with `basis = true`.",
            ));
        }
        if Form::of(&artifact.path.0) != Form::Live {
            artifact.path.0 = within(&plugin.folder(), &artifact.path.0);
        }
        Ok(())
    }
}

/// Give each linked input the content of the Artifact it links to: its path and selection.
pub(super) fn link(artifacts: &mut [LoweredArtifact]) -> Result<(), LangError> {
    let sources: BTreeMap<String, _> = artifacts
        .iter()
        .map(|artifact| {
            (
                artifact.name.clone(),
                (
                    artifact.path.0.clone(),
                    artifact.select.clone(),
                    artifact.link.clone(),
                ),
            )
        })
        .collect();
    for artifact in artifacts {
        let Some((first, span)) = artifact.link.clone() else {
            continue;
        };
        let mut seen = BTreeSet::from([artifact.name.as_str()]);
        let mut source = first.as_str();
        let (path, select) = loop {
            if !seen.insert(source) {
                return Err(LangError::new(
                    span,
                    format!("`{}` takes its content from itself.", artifact.name),
                ));
            }
            match sources.get(source) {
                Some((_, _, Some((next, _)))) => source = next,
                Some((path, select, None)) => break (path, select),
                None => {
                    return Err(LangError::new(
                        span,
                        format!("Unknown Artifact `{source}`."),
                    ));
                }
            }
        };
        let form = Form::of(&artifact.path.0);
        if Form::of(path) != form {
            return Err(LangError::new(
                span,
                format!(
                    "`{}` is {}, and `{first}` is {}.",
                    artifact.name,
                    form.noun(),
                    Form::of(path).noun()
                ),
            ));
        }
        artifact.path = (path.clone(), span);
        if artifact.select.is_none() {
            artifact.select = select.clone();
        }
    }
    Ok(())
}

impl<'a> Node<'a> {
    /// The call and each Artifact it makes.
    pub fn of_call(call: &Rc<Call<'a>>) -> Vec<Self> {
        let whole = Self {
            name: call.item.name.text.clone(),
            name_span: call.item.name.span,
            binding: call.item.span,
            place: Place::Whole(call.clone()),
        };
        std::iter::once(whole)
            .chain(
                call.shape
                    .inner
                    .iter()
                    .enumerate()
                    .map(|(index, inner)| Self {
                        name: call.artifact(&inner.name.text),
                        name_span: inner.name.span,
                        binding: call.item.span,
                        place: Place::Inner(call.clone(), index),
                    }),
            )
            .collect()
    }

    /// How the project may name it.
    pub fn reach(&self) -> Reach<'a> {
        match &self.place {
            Place::Inner(call, index)
                if !call
                    .shape
                    .outputs
                    .contains(call.shape.inner[*index].name.text.as_str()) =>
            {
                Reach::Hidden(call.clone())
            }
            _ => Reach::Open,
        }
    }
}
