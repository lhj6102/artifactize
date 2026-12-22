//! Check a plugin by itself. A macro's body is otherwise read only when a project calls it, so
//! a name it cannot resolve would surface in someone else's project.

use std::{collections::BTreeSet, path::PathBuf};

use artifactize_tools::artf::lexer::{Part, SlotKind};

use super::{
    LangError, Origin,
    ast::{Arg, Block, Element, Entry, Expr, Item, Name},
    expand::Expander,
    graph::{Node, Place, Shape},
    scope::{Env, bind},
};

/// The names a macro's body adds to what its file sees.
struct Names<'a> {
    params: BTreeSet<&'a str>,
    inner: BTreeSet<&'a str>,
}

impl<'a> Expander<'a> {
    /// Every path the plugins' own files name, once every name in them resolves.
    pub(super) fn check_plugins(&self) -> Result<Vec<PathBuf>, LangError> {
        let mut paths = Vec::new();
        for plugin in self.globals.plugins.values() {
            if plugin.source.builtin {
                continue;
            }
            for (name, decl) in &plugin.space.artifacts {
                let shipped = self.expand(&Node {
                    name: plugin.source.artifact(name),
                    name_span: decl.item.name.span,
                    binding: decl.item.span,
                    place: Place::Shipped(decl.item, plugin.source.clone()),
                })?;
                if !crate::config::Uri::has_scheme(&shipped.path.0) {
                    paths.push(PathBuf::from(&shipped.path.0));
                }
                paths.extend(shipped.tips.iter().map(|tip| PathBuf::from(&tip.path)));
            }
            for decl in plugin.space.macros.values() {
                self.check_macro(decl.item, &mut paths)?;
            }
        }
        Ok(paths)
    }

    fn check_macro(&self, item: &'a Item, paths: &mut Vec<PathBuf>) -> Result<(), LangError> {
        let names = Names {
            params: item
                .params
                .iter()
                .flatten()
                .map(|param| param.name.text.as_str())
                .collect(),
            inner: Shape::of(item)?
                .iter()
                .flat_map(|shape| &shape.inner)
                .map(|inner| inner.name.text.as_str())
                .collect(),
        };
        if let Some(header) = &item.header {
            self.check_tools(header, &names)?;
        }
        self.check(&item.body, &names, paths)
    }

    fn check_tools(&self, tools: &'a Expr, names: &Names<'a>) -> Result<(), LangError> {
        match tools {
            Expr::And(terms, _) => terms
                .iter()
                .try_for_each(|term| self.check_tools(term, names)),
            Expr::Ident(name) if names.params.contains(name.text.as_str()) => Ok(()),
            other => self.toolsets(other, &Env::root()).map(drop),
        }
    }

    fn check(
        &self,
        value: &'a Expr,
        names: &Names<'a>,
        paths: &mut Vec<PathBuf>,
    ) -> Result<(), LangError> {
        match value {
            Expr::Str(literal, span) => literal
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::Slot(slot) => Some(slot),
                    Part::Text(_) => None,
                })
                .try_for_each(|slot| {
                    let (word, range) = &slot.words[0];
                    let span = super::Span::new(span.file, range.clone());
                    match slot.kind {
                        SlotKind::Param if names.params.contains(word.as_str()) => Ok(()),
                        SlotKind::Param => Err(LangError::new(
                            span,
                            format!("`@{{param {word}}}` names no parameter in scope."),
                        )),
                        SlotKind::Artf | SlotKind::Path => {
                            let name = word.split('/').next().expect("a split yields a part");
                            self.check_artifact(name, span, names)
                        }
                    }
                }),
            Expr::Array(elements, _) => elements.iter().try_for_each(|element| match element {
                Element::Value(value) | Element::Spread(value, _) => {
                    self.check(value, names, paths)
                }
            }),
            Expr::Block(block) => self.check_block(block, names, paths),
            Expr::Call { args, .. } => self.check_args(args, names, paths),
            Expr::Macro { name, args, span } => {
                let definition = self.macro_decl(name)?;
                bind(definition.item, args, &Env::root(), *span, None)?;
                self.check_args(args, names, paths)
            }
            Expr::Number(..) | Expr::Bool(..) | Expr::Ident(_) | Expr::And(..) => Ok(()),
        }
    }

    fn check_args(
        &self,
        args: &'a [Arg],
        names: &Names<'a>,
        paths: &mut Vec<PathBuf>,
    ) -> Result<(), LangError> {
        args.iter()
            .try_for_each(|arg| self.check(&arg.value, names, paths))
    }

    fn check_block(
        &self,
        block: &'a Block,
        names: &Names<'a>,
        paths: &mut Vec<PathBuf>,
    ) -> Result<(), LangError> {
        for entry in &block.entries {
            match entry {
                Entry::Field { key, value } => {
                    if let ("parts" | "deps", Expr::Array(elements, _)) = (key.text.as_str(), value)
                    {
                        for element in elements {
                            if let Element::Value(Expr::Ident(name)) = element
                                && !names.params.contains(name.text.as_str())
                            {
                                self.check_artifact(&name.text, name.span, names)?;
                            }
                        }
                    }
                    self.check(value, names, paths)?;
                }
                Entry::Declare {
                    keyword,
                    name,
                    header,
                    value,
                    ..
                } => match keyword.text.as_str() {
                    "eval" => {
                        match header {
                            Some(Expr::Ident(name))
                                if names.params.contains(name.text.as_str()) => {}
                            Some(Expr::Ident(name)) => {
                                self.profile(header.as_ref().expect("matched"), &Env::root())
                                    .map_err(|error| LangError::new(name.span, error.message))?;
                            }
                            Some(evaluator) => self.check(evaluator, names, paths)?,
                            None => {}
                        }
                        self.check(value, names, paths)?;
                    }
                    "tip" => self.check_tip(name, value, names, paths)?,
                    _ => {
                        if let Some(header) = header {
                            self.check_tools(header, names)?;
                        }
                        self.check(value, names, paths)?;
                    }
                },
                Entry::Spread(value, _) => self.check(value, names, paths)?,
            }
        }
        Ok(())
    }

    /// A tip whose path no parameter fills is one the plugin ships.
    fn check_tip(
        &self,
        name: &Name,
        value: &'a Expr,
        names: &Names<'a>,
        paths: &mut Vec<PathBuf>,
    ) -> Result<(), LangError> {
        match value {
            Expr::Str(literal, _) if literal.plain().is_some() => {
                let tip = self.tip(name, None, value, &Env::root())?;
                paths.push(PathBuf::from(tip.path));
                Ok(())
            }
            _ => self.check(value, names, paths),
        }
    }

    fn check_artifact(
        &self,
        name: &str,
        span: super::Span,
        names: &Names<'a>,
    ) -> Result<(), LangError> {
        if name == "self" || names.inner.contains(name) {
            return Ok(());
        }
        debug_assert!(matches!(self.origin(span.file), Origin::Plugin(_)));
        self.lookup(name, span, &Env::root()).map(drop)
    }
}
