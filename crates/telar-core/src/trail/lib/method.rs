use super::{TrailError, check_allowed_fields, malformed, req_str};
use crate::protocol::{EvaluatorId, ExactJson};
use std::collections::BTreeMap;

const KIND: &str = "check-observed";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckMethod {
    Observed,
    ObservedInvalidArgs,
    Computed { evaluator: EvaluatorId },
    ComputedInvalidArgs { evaluator: EvaluatorId },
}

impl CheckMethod {
    #[must_use]
    pub const fn is_computed(&self) -> bool {
        matches!(
            self,
            Self::Computed { .. } | Self::ComputedInvalidArgs { .. }
        )
    }
}

pub(super) fn write_method(map: &mut BTreeMap<String, ExactJson>, method: &CheckMethod) {
    let text = |s: &str| ExactJson::String(s.to_owned());
    let (evaluator, invalid_args) = match method {
        CheckMethod::Observed => return,
        CheckMethod::ObservedInvalidArgs => {
            let body = BTreeMap::from([
                ("kind".to_owned(), text("observed")),
                ("invalid_args".to_owned(), ExactJson::Bool(true)),
            ]);
            map.insert("method".to_owned(), ExactJson::Object(body));
            return;
        }
        CheckMethod::Computed { evaluator } => (evaluator, false),
        CheckMethod::ComputedInvalidArgs { evaluator } => (evaluator, true),
    };
    let mut body = BTreeMap::from([
        ("kind".to_owned(), text("computed")),
        ("evaluator".to_owned(), text(evaluator.as_str())),
    ]);
    if invalid_args {
        body.insert("invalid_args".to_owned(), ExactJson::Bool(true));
    }
    map.insert("method".to_owned(), ExactJson::Object(body));
}

pub(super) fn parse_method(obj: &BTreeMap<String, ExactJson>) -> Result<CheckMethod, TrailError> {
    let Some(raw) = obj.get("method") else {
        return Ok(CheckMethod::Observed);
    };
    let body = raw
        .as_object()
        .ok_or_else(|| malformed(KIND, "method must be an object"))?;
    check_allowed_fields(body, &["kind", "evaluator", "invalid_args"], KIND)?;
    let invalid_args = match body.get("invalid_args") {
        None => false,
        Some(ExactJson::Bool(true)) => true,
        Some(_) => return Err(malformed(KIND, "method.invalid_args must be true")),
    };
    match req_str(body, "kind", KIND)? {
        "observed" => {
            if body.contains_key("evaluator") {
                return Err(malformed(KIND, "observed method must not carry evaluator"));
            }
            if !invalid_args {
                return Err(malformed(
                    KIND,
                    "observed method requires invalid_args: true",
                ));
            }
            Ok(CheckMethod::ObservedInvalidArgs)
        }
        "computed" => {
            let evaluator = EvaluatorId::new(req_str(body, "evaluator", KIND)?)
                .map_err(|err| malformed(KIND, err.to_string()))?;
            Ok(if invalid_args {
                CheckMethod::ComputedInvalidArgs { evaluator }
            } else {
                CheckMethod::Computed { evaluator }
            })
        }
        other => Err(malformed(KIND, format!("unknown method kind {other:?}"))),
    }
}
