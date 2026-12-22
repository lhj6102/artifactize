//! Which names a file sees. The project's files share one scope of `artf`, `artf!`, `tool`
//! and profile names, read from every file before anything resolves. A plugin's files share
//! their own: they see each other, the plugins enclosed in theirs and the built-in ones, and
//! never the project. Parameters shadow both inside a macro's body; arguments are read in
//! their caller's scope.

use std::{collections::BTreeMap, rc::Rc, sync::Arc};

use super::{
    LangError, Origin, PluginSource, Sources,
    ast::{Arg, Expr, FileId, Item, ItemKind, ProfileItem, Span},
    graph::Instance,
};
use crate::config::PluginId;

/// A declaration with the file it came from.
#[derive(Clone, Copy)]
pub(super) struct Decl<'a> {
    pub item: &'a Item,
    pub file: FileId,
}

/// A profile with the file it came from.
#[derive(Clone, Copy)]
pub(super) struct ProfileDecl<'a> {
    pub item: &'a ProfileItem,
    pub file: FileId,
}

/// What the project's files, or one plugin's, declare.
#[derive(Default)]
pub(super) struct Space<'a> {
    pub artifacts: BTreeMap<&'a str, Decl<'a>>,
    pub macros: BTreeMap<&'a str, Decl<'a>>,
    pub tools: BTreeMap<&'a str, Decl<'a>>,
}

/// A plugin with what its files declare.
pub(super) struct Plugin<'a> {
    pub source: Arc<PluginSource>,
    pub space: Space<'a>,
}

#[derive(Default)]
pub(super) struct Globals<'a> {
    pub project: Space<'a>,
    pub plugins: BTreeMap<PluginId, Plugin<'a>>,
    pub profiles: BTreeMap<&'a str, ProfileDecl<'a>>,
}

/// The names one scope has taken, each with what took it.
type Taken<'a> = BTreeMap<&'a str, (String, Span)>;

fn claim<'a>(
    taken: &mut Taken<'a>,
    name: &'a str,
    what: String,
    span: Span,
) -> Result<(), LangError> {
    match taken.insert(name, (what, span)) {
        Some((previous, previous_span)) => Err(LangError::new(
            span,
            format!("`{name}` is already declared as {previous}; a name is declared once across `artf`, `tool` and profiles."),
        )
        .note(previous_span, format!("the {previous}"))),
        None => Ok(()),
    }
}

impl<'a> Globals<'a> {
    /// Pass one: every declaration of every file. A name is declared once across every kind,
    /// so what follows `:` or `&` reads unambiguously where it stands.
    pub fn collect(
        sources: &Sources,
        parsed: &'a [(FileId, Vec<Item>)],
        profiles: &'a [(FileId, Vec<ProfileItem>)],
    ) -> Result<Self, LangError> {
        let mut globals = Self::default();
        let mut taken: BTreeMap<Option<&PluginId>, Taken<'a>> = BTreeMap::new();
        for (file, items) in parsed {
            let plugin = match &sources.file(*file).origin {
                Origin::Project => None,
                Origin::Plugin(source) => Some(source),
            };
            for item in items {
                if let Some(plugin) = plugin {
                    plugin_item(item, plugin.id.namespace())?;
                }
                let bang = if item.params.is_some() { "!" } else { "" };
                let what = format!("`{}{bang} {}`", item.kind.keyword(), item.name.text);
                claim(
                    taken.entry(plugin.map(|source| &source.id)).or_default(),
                    &item.name.text,
                    what.clone(),
                    item.name.span,
                )?;
                // The project composes a plugin's toolset by its own name, so neither may
                // take the other's.
                if item.kind == ItemKind::Tool && plugin.is_some_and(|source| !source.enclosed()) {
                    claim(
                        taken.entry(None).or_default(),
                        &item.name.text,
                        what,
                        item.name.span,
                    )?;
                }
                let space = match plugin {
                    None => &mut globals.project,
                    Some(source) => {
                        &mut globals
                            .plugins
                            .entry(source.id.clone())
                            .or_insert_with(|| Plugin {
                                source: source.clone(),
                                space: Space::default(),
                            })
                            .space
                    }
                };
                let table = match (item.kind, item.params.is_some()) {
                    (ItemKind::Tool, _) => &mut space.tools,
                    (ItemKind::Artf, true) => &mut space.macros,
                    (ItemKind::Artf, false) => &mut space.artifacts,
                };
                table.insert(&item.name.text, Decl { item, file: *file });
            }
        }
        for (file, items) in profiles {
            for item in items {
                claim(
                    taken.entry(None).or_default(),
                    &item.name.text,
                    format!("`profile {}`", item.name.text),
                    item.name.span,
                )?;
                globals
                    .profiles
                    .insert(&item.name.text, ProfileDecl { item, file: *file });
            }
        }
        Ok(globals)
    }

    /// What the files of `origin` declare; none for a plugin without declarations.
    pub fn space(&self, origin: &Origin) -> Option<&Space<'a>> {
        match origin {
            Origin::Project => Some(&self.project),
            Origin::Plugin(source) => self.plugins.get(&source.id).map(|plugin| &plugin.space),
        }
    }

    /// The other plugins a file of `origin` names by their namespace: for the project the
    /// installed ones, for a plugin those enclosed in it, and for both the built-in ones.
    pub fn visible(&self, origin: &Origin) -> impl Iterator<Item = &Plugin<'a>> {
        let own = match origin {
            Origin::Project => None,
            Origin::Plugin(source) => Some(source.id.clone()),
        };
        self.plugins.values().filter(move |plugin| match &own {
            None => !plugin.source.enclosed(),
            Some(own) => {
                plugin.source.id != *own
                    && (plugin.source.builtin || plugin.source.id.parent() == Some(own.as_str()))
            }
        })
    }

    /// The toolset `name` as a file of `origin` sees it.
    pub fn tool(&self, origin: &Origin, name: &str) -> Option<Decl<'a>> {
        self.space(origin)
            .into_iter()
            .chain(self.visible(origin).map(|plugin| &plugin.space))
            .find_map(|space| space.tools.get(name).copied())
    }

    /// Every toolset a file of `origin` may compose.
    pub fn tools(&self, origin: &Origin) -> Vec<&'a str> {
        let mut names: Vec<_> = self
            .space(origin)
            .into_iter()
            .chain(self.visible(origin).map(|plugin| &plugin.space))
            .flat_map(|space| space.tools.keys().copied())
            .collect();
        names.sort_unstable();
        names
    }

    /// The macro `name` as a file of `origin` calls it: its own by name, another plugin's as
    /// `namespace.name`.
    pub fn artf_macro(&self, origin: &Origin, name: &str) -> Option<Decl<'a>> {
        match name.split_once('.') {
            None => self.space(origin)?.macros.get(name).copied(),
            Some((namespace, name)) => self
                .visible(origin)
                .find(|plugin| plugin.source.id.namespace() == namespace)?
                .space
                .macros
                .get(name)
                .copied(),
        }
    }
}

/// A plugin contributes its namespace's toolsets, `artf!` macros, and the material they ship
/// as basis Artifacts: nothing of the project's own.
fn plugin_item(item: &Item, namespace: &str) -> Result<(), LangError> {
    let within = item.name.text == namespace
        || item
            .name
            .text
            .strip_prefix(namespace)
            .is_some_and(|rest| rest.starts_with('.'));
    if item.kind == ItemKind::Tool && !within {
        return Err(LangError::new(
            item.name.span,
            format!("A plugin declares tools under its namespace `{namespace}`."),
        ));
    }
    Ok(())
}

/// A parameter's value: its expression and the scope to read it in.
#[derive(Clone)]
pub(super) struct Bound<'a> {
    pub expr: &'a Expr,
    pub env: Rc<Env<'a>>,
}

/// The parameters in scope, and the graph whose Artifacts its body names. The root scope has
/// neither: identifiers there are what their file sees.
#[derive(Default)]
pub(super) struct Env<'a> {
    pub params: BTreeMap<&'a str, Bound<'a>>,
    pub graph: Option<Rc<Instance<'a>>>,
}

impl<'a> Env<'a> {
    pub fn root() -> Rc<Self> {
        Rc::new(Self::default())
    }

    pub fn get(&self, name: &str) -> Option<&Bound<'a>> {
        self.params.get(name)
    }
}

/// Bind a macro's parameters to a call's arguments; defaults read in the root scope. A
/// graph's body also names the Artifacts of `graph`.
pub(super) fn bind<'a>(
    definition: &'a Item,
    args: impl IntoIterator<Item = &'a Arg>,
    caller: &Rc<Env<'a>>,
    call: Span,
    graph: Option<Rc<Instance<'a>>>,
) -> Result<Rc<Env<'a>>, LangError> {
    let params = definition.params.as_deref().unwrap_or_default();
    let mut bound = BTreeMap::new();
    for arg in args {
        if !params.iter().any(|param| param.name.text == arg.name.text) {
            return Err(LangError::new(
                arg.name.span,
                format!(
                    "`{}!` has no parameter `{}`; its {} {}.",
                    definition.name.text,
                    arg.name.text,
                    if graph.is_some() {
                        "parameters, inputs and Artifacts are"
                    } else {
                        "parameters are"
                    },
                    names(
                        params
                            .iter()
                            .map(|param| param.name.text.as_str())
                            .chain(graph.iter().flat_map(|graph| graph.names.iter().copied()))
                    )
                ),
            )
            .note(definition.name.span, "the macro is declared here"));
        }
        if bound
            .insert(
                arg.name.text.as_str(),
                Bound {
                    expr: &arg.value,
                    env: caller.clone(),
                },
            )
            .is_some()
        {
            return Err(LangError::new(
                arg.name.span,
                format!("Argument `{}` is given twice.", arg.name.text),
            ));
        }
    }
    for param in params {
        if bound.contains_key(param.name.text.as_str()) {
            continue;
        }
        let Some(default) = &param.default else {
            return Err(LangError::new(
                call,
                format!(
                    "`{}!` needs the argument `{}`, which has no default.",
                    definition.name.text, param.name.text
                ),
            )
            .note(param.name.span, "the parameter is declared here"));
        };
        bound.insert(
            param.name.text.as_str(),
            Bound {
                expr: default,
                env: Env::root(),
            },
        );
    }
    Ok(Rc::new(Env {
        params: bound,
        graph,
    }))
}

pub(super) fn names<'b>(names: impl Iterator<Item = &'b str>) -> String {
    let listed: Vec<_> = names.map(|name| format!("`{name}`")).collect();
    if listed.is_empty() {
        "none".into()
    } else {
        listed.join(", ")
    }
}
