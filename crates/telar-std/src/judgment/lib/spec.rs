use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::protocol::{EvaluatorId, is_identifier};
use thiserror::Error;

pub const ENGINE_FIELDS: [&str; 6] = [
    "question",
    "questionVersion",
    "inputHash",
    "seat",
    "rung",
    "cost",
];

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum JudgmentError {
    #[error("{what} {value:?} is not an identifier")]
    NotAnIdentifier { what: &'static str, value: String },
    #[error("record names {field:?}, which the engine supplies")]
    ReservedRecordField { field: String },
    #[error("kind field {field:?} collides with a field the generator supplies")]
    ReservedKindField { field: String },
    #[error("{0}")]
    Invalid(String),
    #[error("canonical form: {0}")]
    Canonical(String),
    #[error("the spec already holds {section} {name:?}")]
    Collision { section: &'static str, name: String },
    #[error("the spec declares no role {0:?}")]
    UnknownRole(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JudgmentSpec {
    pub question: String,
    pub input: Value,
    pub rationale: Value,
    pub kind: JudgmentKind,
    pub rungs: Vec<Rung>,
    pub policy: Policy,
    #[serde(default)]
    pub outcome_effects: BTreeMap<String, Vec<Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rung {
    pub role: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Policy {
    pub evaluator: String,
    pub params: Value,
    pub params_schema: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JudgmentKind {
    Choice(ChoiceKind),
    Custom(CustomKind),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChoiceKind {
    pub options: Vec<String>,
    #[serde(default)]
    pub evidence_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CustomKind {
    pub fields: BTreeMap<String, Value>,
    pub outcomes: Vec<String>,
    pub record: Vec<String>,
}

#[derive(Debug)]
pub(super) struct KindParts {
    pub(super) fields: BTreeMap<String, Value>,
    pub(super) outcomes: Vec<String>,
    pub(super) record: Vec<String>,
}

impl JudgmentKind {
    fn parts(&self) -> KindParts {
        match self {
            Self::Custom(kind) => KindParts {
                fields: kind.fields.clone(),
                outcomes: kind.outcomes.clone(),
                record: kind.record.clone(),
            },
            Self::Choice(kind) => choice_parts(kind),
        }
    }
}

fn choice_parts(kind: &ChoiceKind) -> KindParts {
    let typed_ref = json!({ "kind": "struct", "fields": {
        "kind": { "schema": { "kind": "string", "nonEmpty": true } },
        "id": { "schema": { "kind": "string", "nonEmpty": true } },
        "title": { "schema": { "kind": "string", "nonEmpty": true } }
    } });
    let mut evidence = json!({ "schema": { "kind": "array", "item": typed_ref } });
    if !kind.evidence_required
        && let Some(decl) = evidence.as_object_mut()
    {
        decl.insert(String::from("optional"), Value::Bool(true));
    }
    KindParts {
        fields: BTreeMap::from([
            (
                String::from("option"),
                json!({ "schema": { "kind": "enum", "values": kind.options } }),
            ),
            (
                String::from("probability"),
                json!({ "schema": { "kind": "number", "min": 0, "max": 1 } }),
            ),
            (String::from("evidence"), evidence),
        ]),
        outcomes: kind.options.clone(),
        record: vec![String::from("option"), String::from("probability")],
    }
}

fn identifier(what: &'static str, value: &str) -> Result<(), JudgmentError> {
    if is_identifier(value) {
        Ok(())
    } else {
        Err(JudgmentError::NotAnIdentifier {
            what,
            value: value.to_owned(),
        })
    }
}

fn distinct<'a>(
    what: &'static str,
    values: impl Iterator<Item = &'a str>,
) -> Result<(), JudgmentError> {
    let mut seen = BTreeSet::new();
    for value in values {
        identifier(what, value)?;
        if !seen.insert(value) {
            return Err(JudgmentError::Invalid(format!(
                "duplicate {what} {value:?}"
            )));
        }
    }
    Ok(())
}

fn validate_kind(kind: &KindParts) -> Result<(), JudgmentError> {
    if kind.outcomes.is_empty() {
        return Err(JudgmentError::Invalid(String::from(
            "a kind needs outcomes",
        )));
    }
    distinct("outcome", kind.outcomes.iter().map(String::as_str))?;
    for name in ["cost", "rationale"] {
        if kind.fields.contains_key(name) {
            return Err(JudgmentError::ReservedKindField {
                field: name.to_owned(),
            });
        }
    }
    for field in &kind.record {
        if ENGINE_FIELDS.contains(&field.as_str()) {
            return Err(JudgmentError::ReservedRecordField {
                field: field.clone(),
            });
        }
        match kind.fields.get(field) {
            Some(decl) if decl.get("optional").is_none() => {}
            _ => {
                return Err(JudgmentError::Invalid(format!(
                    "record names {field:?}, which is not a required kind field"
                )));
            }
        }
    }
    distinct("record field", kind.record.iter().map(String::as_str))
}

fn invalid(message: &str) -> JudgmentError {
    JudgmentError::Invalid(message.to_owned())
}

fn validate_rungs(rungs: &[Rung]) -> Result<(), JudgmentError> {
    if rungs.is_empty() {
        return Err(invalid("a ladder needs a rung"));
    }
    for rung in rungs {
        identifier("rung role", &rung.role)?;
        identifier("rung label", &rung.label)?;
    }
    let seats: BTreeSet<_> = rungs.iter().map(|r| (&r.role, &r.label)).collect();
    if seats.len() == rungs.len() {
        Ok(())
    } else {
        Err(invalid("two rungs share a role and a label"))
    }
}

pub(super) fn validate(spec: &JudgmentSpec) -> Result<KindParts, JudgmentError> {
    identifier("question", &spec.question)?;
    let kind = spec.kind.parts();
    validate_kind(&kind)?;
    validate_rungs(&spec.rungs)?;
    if spec.rationale.get("kind").and_then(Value::as_str) != Some("string") {
        return Err(invalid("the rationale schema must be a string schema"));
    }
    EvaluatorId::new(&spec.policy.evaluator)
        .map_err(|err| JudgmentError::Invalid(err.to_string()))?;
    spec.outcome_effects
        .keys()
        .find(|name| !kind.outcomes.contains(name))
        .map_or(Ok(kind), |name| {
            Err(JudgmentError::Invalid(format!(
                "outcomeEffects names {name:?}, which is not an outcome"
            )))
        })
}
