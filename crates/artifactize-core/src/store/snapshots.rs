//! Saved review and validation snapshots, parsed once at the store boundary.
//! Missing and null saved fields stay distinct; owner extension fields remain JSON.

use crate::{
    config::Field,
    types::{ArtifactName, EvalId, Fingerprint, RequestStatus},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildIdentity {
    pub pid: crate::process::ProcessId,
    pub start_time: u64,
}
impl From<crate::process::ChildIdentity> for ChildIdentity {
    fn from(child: crate::process::ChildIdentity) -> Self {
        Self {
            pid: child.pid,
            start_time: child.start_time,
        }
    }
}

/// A dependency blocker is either an Artifact or a workspace-qualified Eval.
/// Its saved representation remains the original untagged string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Blocker {
    Artifact(ArtifactName),
    Eval(EvalId),
}
impl TryFrom<String> for Blocker {
    type Error = String;
    fn try_from(value: String) -> Result<Self, String> {
        if value.contains('/') {
            value.parse().map(Self::Eval)
        } else {
            value.parse().map(Self::Artifact)
        }
    }
}
impl From<Blocker> for String {
    fn from(value: Blocker) -> String {
        value.to_string()
    }
}
impl std::fmt::Display for Blocker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Artifact(id) => id.fmt(f),
            Self::Eval(id) => id.fmt(f),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HumanDefinition {
    #[serde(
        default,
        skip_serializing_if = "Field::missing",
        with = "super::definitions::path_field"
    )]
    pub repo: Field<PathBuf>,
    pub eval: HumanEval,
    #[serde(
        default,
        skip_serializing_if = "Field::missing",
        deserialize_with = "super::definitions::artifact_targets"
    )]
    pub artifacts: Field<BTreeMap<ArtifactName, super::definitions::Artifact>>,
    /// Lookup hint. Read it here for older receipts, but write it beside the definition:
    /// 0.27.2 reads unknown fields inside this definition as part of its identity.
    #[serde(default, skip_serializing)]
    pub declaration_scope: Option<crate::config::DeclarationScope>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
impl HumanDefinition {
    pub(crate) fn authored(
        repo: &std::path::Path,
        eval: &crate::config::Eval,
        scope: &crate::scope::Scope<'_>,
    ) -> Self {
        Self {
            repo: Field::Value(repo.to_path_buf()),
            eval: HumanEval::from(HumanEvalWire {
                id: Field::Value(eval.id.clone()),
                target: Field::Value(eval.target.clone()),
                references: Field::Value(eval.references.clone()),
                deps: Field::Value(eval.deps.clone()),
                declaration: Field::Value((&eval.declaration).into()),
                extra: Map::new(),
            }),
            artifacts: Field::Value(
                scope
                    .artifacts
                    .iter()
                    .map(|(name, artifact)| (name.clone(), (*artifact).into()))
                    .collect(),
            ),
            declaration_scope: None,
            extra: Map::new(),
        }
    }

    pub(crate) fn same_declaration(&self, other: &Self) -> bool {
        self.repo == other.repo
            && self.eval == other.eval
            && self.artifacts == other.artifacts
            && self.extra == other.extra
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "HumanEvalWire", into = "HumanEvalWire")]
pub struct HumanEval {
    pub id: Field<EvalId>,
    pub target: Field<ArtifactName>,
    pub references: Field<BTreeMap<crate::config::ReferenceName, ArtifactName>>,
    pub deps: Field<Vec<ArtifactName>>,
    declaration: Field<super::definitions::Declaration>,
    pub extra: Map<String, Value>,
}

impl HumanEval {
    pub(crate) fn declaration(&self) -> Option<&super::definitions::Declaration> {
        self.declaration.value()
    }
}

impl From<HumanEvalWire> for HumanEval {
    fn from(wire: HumanEvalWire) -> Self {
        Self {
            id: wire.id,
            target: wire.target,
            references: wire.references,
            deps: wire.deps,
            declaration: wire.declaration,
            extra: wire.extra,
        }
    }
}

impl From<HumanEval> for HumanEvalWire {
    fn from(eval: HumanEval) -> Self {
        Self {
            id: eval.id,
            target: eval.target,
            references: eval.references,
            deps: eval.deps,
            declaration: eval.declaration,
            extra: eval.extra,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct HumanEvalWire {
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub id: Field<EvalId>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub target: Field<ArtifactName>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub references: Field<BTreeMap<crate::config::ReferenceName, ArtifactName>>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub deps: Field<Vec<ArtifactName>>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub declaration: Field<super::definitions::Declaration>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Validation(pub Option<ValidationSnapshot>);
impl Validation {
    pub fn snapshot(&self) -> Option<&ValidationSnapshot> {
        self.0.as_ref()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidationSnapshot {
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub selection: Field<super::definitions::SavedSelection>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub recursive: Field<bool>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub force: Field<bool>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub selected_eval_ids: Field<Vec<EvalId>>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub included_eval_ids: Field<Vec<EvalId>>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub satisfied: Field<bool>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub obligations: Field<Vec<ArtifactName>>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub artifacts: Field<Vec<ArtifactValidation>>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub evals: Field<Vec<EvalValidation>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactValidation {
    pub id: ArtifactName,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub status: Field<crate::types::ArtifactValidationStatus>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub passed: Field<u64>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub total: Field<u64>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub satisfied: Field<bool>,
    #[serde(
        default,
        rename = "fingerprintKind",
        skip_serializing_if = "Field::missing"
    )]
    pub fingerprint_kind: Field<crate::types::FingerprintKind>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub fingerprint: Field<Fingerprint>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvalValidation {
    pub id: EvalId,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub status: Field<RequestStatus>,
    #[serde(default, skip_serializing_if = "Field::missing")]
    pub blocked_by: Field<Vec<Blocker>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[cfg(test)]
mod tests;
