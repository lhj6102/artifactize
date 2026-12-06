//! Saved definitions, kept once however many Runs use them.
//!
//! A Run's definitions are its own small head (its selection, repository path and
//! environment) and a body that changes only when declarations change: the Artifacts, evals,
//! relations, components and declaration scope, and the definition files read. The body names
//! its parts by the SHA-256 of their saved text: one record per Artifact, one per target's
//! evals, one per target's relations (the saved graph lists both by target) and one per
//! definition file. Records and bodies are saved once, so Runs over the same declarations
//! share one body, and a changed declaration or file adds only its own records and a new body.
//!
//! The files are the Run's code, which only a reader of that code asks for: assembling a
//! Run's definitions leaves them out, and [`sources`] names their records.
//!
//! The split works on the saved JSON text, not on a decoded graph: assembling a Run's
//! definitions gives back text that decodes as the text it was split from, and a saved form
//! the split does not recognize is kept whole.

use crate::types::Sha256Digest;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
};

/// The keys that depend on declarations alone. Every other key is the Run's own.
const BODY: [&str; 6] = [
    ARTIFACTS,
    EVALS,
    RELATIONS,
    SOURCES,
    "components",
    "declarationScope",
];
const ARTIFACTS: &str = "artifacts";
const EVALS: &str = "evals";
const RELATIONS: &str = "relations";
const SOURCES: &str = "sources";

/// Saved text and the SHA-256 that names it.
pub(in crate::store) struct Record<'a> {
    pub hash: Sha256Digest,
    pub text: Cow<'a, str>,
}
impl<'a> Record<'a> {
    fn new(text: Cow<'a, str>) -> Self {
        Self {
            hash: Sha256Digest::of(text.as_bytes()),
            text,
        }
    }
}

/// Definitions split into the Run's head, its body and the records the body names.
pub(in crate::store) struct Split<'a> {
    pub head: String,
    pub body: Record<'static>,
    pub records: Vec<Record<'a>>,
}

/// A body: its records by hash, in saved order, and the declaration values it keeps whole.
#[derive(Default, Serialize, Deserialize)]
struct Body<'a> {
    /// Each Artifact's name and record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    artifacts: Option<Vec<(String, Sha256Digest)>>,
    /// Records of consecutive evals with one target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    evals: Option<Vec<Sha256Digest>>,
    /// Records of consecutive relations with one target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relations: Option<Vec<Sha256Digest>>,
    /// One record per definition file, in saved order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sources: Option<Vec<Sha256Digest>>,
    #[serde(borrow, default)]
    whole: BTreeMap<String, &'a RawValue>,
}

/// A JSON object's members in saved order, duplicates included.
struct Members<'a>(Vec<(String, &'a RawValue)>);
impl<'de: 'a, 'a> Deserialize<'de> for Members<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor<'a>(std::marker::PhantomData<&'a ()>);
        impl<'de: 'a, 'a> serde::de::Visitor<'de> for Visitor<'a> {
            type Value = Members<'a>;
            fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                out.write_str("a JSON object")
            }
            fn visit_map<M: serde::de::MapAccess<'de>>(
                self,
                mut map: M,
            ) -> Result<Self::Value, M::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry::<String, &'de RawValue>()? {
                    members.push(member);
                }
                Ok(Members(members))
            }
        }
        deserializer.deserialize_map(Visitor(std::marker::PhantomData))
    }
}
impl Members<'_> {
    fn unique(&self) -> bool {
        let mut keys: Vec<_> = self.0.iter().map(|(key, _)| key).collect();
        keys.sort_unstable();
        keys.windows(2).all(|pair| pair[0] != pair[1])
    }
}

/// Append `"key":value` to `out`, after a comma unless it is the first member.
fn member(out: &mut String, key: &str, value: &str) {
    if !out.ends_with('{') {
        out.push(',');
    }
    out.push_str(&serde_json::to_string(key).expect("a string serializes"));
    out.push(':');
    out.push_str(value);
}

/// Split saved definitions, or none when they are not an object of unique members.
pub(in crate::store) fn split(text: &str) -> Option<Split<'_>> {
    let members: Members<'_> = serde_json::from_str(text).ok()?;
    if !members.unique() {
        return None;
    }
    let mut head = String::from("{");
    let mut body = Body::default();
    let mut records = Vec::new();
    for (key, value) in members.0 {
        match key.as_str() {
            ARTIFACTS => match artifacts(value) {
                Some(artifacts) => {
                    body.artifacts = Some(
                        artifacts
                            .into_iter()
                            .map(|(name, record)| {
                                let hash = record.hash.clone();
                                records.push(record);
                                (name, hash)
                            })
                            .collect(),
                    );
                }
                None => {
                    body.whole.insert(key, value);
                }
            },
            EVALS | RELATIONS => match groups(value) {
                Some(groups) => {
                    let hashes = groups.iter().map(|group| group.hash.clone()).collect();
                    records.extend(groups);
                    if key == EVALS {
                        body.evals = Some(hashes);
                    } else {
                        body.relations = Some(hashes);
                    }
                }
                None => {
                    body.whole.insert(key, value);
                }
            },
            SOURCES => match items(value) {
                Some(files) => {
                    body.sources = Some(files.iter().map(|file| file.hash.clone()).collect());
                    records.extend(files);
                }
                None => {
                    body.whole.insert(key, value);
                }
            },
            key if BODY.contains(&key) => {
                body.whole.insert(key.to_owned(), value);
            }
            key => member(&mut head, key, value.get()),
        }
    }
    head.push('}');
    let body = Record::new(Cow::Owned(
        serde_json::to_string(&body).expect("a body serializes"),
    ));
    Some(Split {
        head,
        body,
        records,
    })
}

/// Each Artifact's name and record, or none when the value is not an object of unique names.
fn artifacts(value: &RawValue) -> Option<Vec<(String, Record<'_>)>> {
    let members: Members<'_> = serde_json::from_str(value.get()).ok()?;
    members.unique().then(|| {
        members
            .0
            .into_iter()
            .map(|(name, artifact)| (name, Record::new(Cow::Borrowed(artifact.get()))))
            .collect()
    })
}

/// One record per item of a list, or none when the value is not a list.
fn items(value: &RawValue) -> Option<Vec<Record<'_>>> {
    let items: Vec<&RawValue> = serde_json::from_str(value.get()).ok()?;
    Some(
        items
            .into_iter()
            .map(|item| Record::new(Cow::Borrowed(item.get())))
            .collect(),
    )
}

/// Records of consecutive items with one target, or none when an item names no target.
fn groups(value: &RawValue) -> Option<Vec<Record<'static>>> {
    #[derive(Deserialize)]
    struct Target<'a> {
        #[serde(borrow)]
        target: Cow<'a, str>,
    }
    let items: Vec<&RawValue> = serde_json::from_str(value.get()).ok()?;
    let targeted = items
        .iter()
        .map(|item| {
            serde_json::from_str::<Target<'_>>(item.get())
                .ok()
                .map(|target| (target.target, item.get()))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(
        targeted
            .chunk_by(|a, b| a.0 == b.0)
            .map(|group| {
                let texts: Vec<_> = group.iter().map(|(_, text)| *text).collect();
                Record::new(Cow::Owned(format!("[{}]", texts.join(","))))
            })
            .collect(),
    )
}

/// The records of the definition files `body` names, in saved order; none when the body names
/// no files, as a Run saved before Runs kept their code.
pub(in crate::store) fn sources(body: &str) -> Result<Option<Vec<Sha256Digest>>, String> {
    let body: Body<'_> = serde_json::from_str(body).map_err(|error| error.to_string())?;
    Ok(body.sources)
}

/// The records `body` names for its definitions, each once: all but its files' (see
/// [`sources`]).
pub(in crate::store) fn named(body: &str) -> Result<Vec<Sha256Digest>, String> {
    let body: Body<'_> = serde_json::from_str(body).map_err(|error| error.to_string())?;
    let mut names: Vec<_> = body
        .artifacts
        .into_iter()
        .flatten()
        .map(|(_, hash)| hash)
        .chain(body.evals.into_iter().flatten())
        .chain(body.relations.into_iter().flatten())
        .collect();
    names.sort_unstable();
    names.dedup();
    Ok(names)
}

/// Every record hash `body` references, including its definition files (`sources`).
pub(in crate::store) fn all_referenced(body: &str) -> Result<Vec<Sha256Digest>, String> {
    let body: Body<'_> = serde_json::from_str(body).map_err(|error| error.to_string())?;
    let mut names: Vec<_> = body
        .artifacts
        .into_iter()
        .flatten()
        .map(|(_, hash)| hash)
        .chain(body.evals.into_iter().flatten())
        .chain(body.relations.into_iter().flatten())
        .chain(body.sources.into_iter().flatten())
        .collect();
    names.sort_unstable();
    names.dedup();
    Ok(names)
}

/// The definitions `head` and `body` were split from, with `records` holding what the body
/// names.
pub(in crate::store) fn assemble(
    head: &str,
    body: &str,
    records: &HashMap<Sha256Digest, String>,
) -> Result<String, String> {
    let head: Members<'_> = serde_json::from_str(head).map_err(|error| error.to_string())?;
    let body: Body<'_> = serde_json::from_str(body).map_err(|error| error.to_string())?;
    let record = |hash: &Sha256Digest| {
        records
            .get(hash)
            .map(String::as_str)
            .ok_or_else(|| format!("missing saved definition record {hash}"))
    };
    let mut out = String::from("{");
    for (key, value) in &head.0 {
        member(&mut out, key, value.get());
    }
    if let Some(artifacts) = &body.artifacts {
        let mut inner = String::from("{");
        for (name, hash) in artifacts {
            member(&mut inner, name, record(hash)?);
        }
        inner.push('}');
        member(&mut out, ARTIFACTS, &inner);
    }
    for (key, groups) in [(EVALS, &body.evals), (RELATIONS, &body.relations)] {
        let Some(groups) = groups else { continue };
        let mut inner = String::from("[");
        for hash in groups {
            let items = record(hash)?
                .strip_prefix('[')
                .and_then(|items| items.strip_suffix(']'))
                .ok_or_else(|| format!("saved definition record {hash} is not a list"))?;
            if items.is_empty() {
                continue;
            }
            if inner.len() > 1 {
                inner.push(',');
            }
            inner.push_str(items);
        }
        inner.push(']');
        member(&mut out, key, &inner);
    }
    for (key, value) in &body.whole {
        member(&mut out, key, value.get());
    }
    out.push('}');
    Ok(out)
}
