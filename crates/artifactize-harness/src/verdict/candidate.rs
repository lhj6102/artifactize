//! Recognize the raw answer corresponding to an authoritative verdict.

use super::{MAX_RESPONSE_BYTES, Verdict};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A possible verdict in raw Agent output. Only matching the accepted result distinguishes
/// it from an example or an answer that failed validation.
#[derive(Debug)]
pub struct Candidate {
    /// `None` for issues, whose verdict the answer does not carry.
    verdict: Option<Verdict>,
    fields: BTreeMap<String, OwnerValue>,
}

impl Candidate {
    /// Recognize current issues-only output and earlier Agent verdict formats.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > MAX_RESPONSE_BYTES {
            return None;
        }
        let Value::Object(mut fields) = serde_json::from_str(text).ok()? else {
            return None;
        };
        // Conversations saved before the envelope moved to the root wrap it in `result`.
        if !["verdict", "issues", "findings"]
            .iter()
            .any(|key| fields.contains_key(*key))
        {
            if fields.len() != 1 {
                return None;
            }
            fields = object(fields.remove("result")?)?;
        }
        if fields.len() == 2
            && let Some(wrapped) = fields.remove("verdictFields")
        {
            let verdict = fields.remove("verdict")?;
            fields = object(wrapped)?;
            if fields.get("verdict").is_some_and(|value| value != &verdict) {
                return None;
            }
            fields.insert("verdict".into(), verdict);
        }
        let verdict = fields
            .remove("verdict")
            .map(serde_json::from_value)
            .transpose()
            .ok()?;
        Some(Self {
            verdict,
            fields: fields
                .into_iter()
                .map(|(key, value)| (key, OwnerValue::from_json(value)))
                .collect(),
        })
    }

    /// Compare with the accepted verdict and its answer fields (excluding `verdict`).
    pub fn matches(&self, verdict: Verdict, fields: &Map<String, Value>) -> bool {
        self.verdict.is_none_or(|candidate| candidate == verdict)
            && owner_fields_match(&self.fields, fields)
    }
}

fn object(value: Value) -> Option<Map<String, Value>> {
    match value {
        Value::Object(fields) => Some(fields),
        Value::String(text) => serde_json::from_str(&text).ok(),
        _ => None,
    }
}

/// Older providers sometimes encoded owner values a second time. Keep the literal
/// string and its structural interpretation, both decoded before the End event.
#[derive(Debug)]
enum OwnerValue {
    Scalar(Value),
    Text {
        literal: String,
        decoded: Option<Box<Self>>,
    },
    Object(BTreeMap<String, Self>),
    Array(Vec<Self>),
}

impl OwnerValue {
    fn from_json(value: Value) -> Self {
        match value {
            Value::String(literal) => {
                let decoded = serde_json::from_str(&literal)
                    .ok()
                    .map(Self::from_json)
                    .map(Box::new);
                Self::Text { literal, decoded }
            }
            Value::Object(fields) => Self::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| (key, Self::from_json(value)))
                    .collect(),
            ),
            Value::Array(items) => Self::Array(items.into_iter().map(Self::from_json).collect()),
            value => Self::Scalar(value),
        }
    }

    fn matches(&self, result: &Value) -> bool {
        match (self, result) {
            (Self::Scalar(value), result) => value == result,
            (Self::Text { literal, decoded }, result) => {
                result.as_str() == Some(literal.as_str())
                    || decoded.as_ref().is_some_and(|value| value.matches(result))
            }
            (Self::Object(wire), Value::Object(result)) => owner_fields_match(wire, result),
            (Self::Array(wire), Value::Array(result)) => {
                wire.len() == result.len()
                    && wire
                        .iter()
                        .zip(result)
                        .all(|(wire, result)| wire.matches(result))
            }
            _ => false,
        }
    }
}

fn owner_fields_match(wire: &BTreeMap<String, OwnerValue>, result: &Map<String, Value>) -> bool {
    result
        .iter()
        .all(|(key, value)| wire.get(key).is_some_and(|wire| wire.matches(value)))
        && wire.iter().all(|(key, value)| {
            result.contains_key(key) || matches!(value, OwnerValue::Scalar(Value::Null))
        })
}
