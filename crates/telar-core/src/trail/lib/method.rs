use super::{TrailError, check_allowed_fields, malformed, req_str};
use crate::protocol::{EvaluatorId, ExactJson};
use std::collections::BTreeMap;

const KIND: &str = "check-observed";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckMethod {
    Observed,
    Computed { evaluator: EvaluatorId },
}

pub(super) fn write_method(map: &mut BTreeMap<String, ExactJson>, method: &CheckMethod) {
    let CheckMethod::Computed { evaluator } = method else {
        return;
    };
    let text = |s: &str| ExactJson::String(s.to_owned());
    let body = BTreeMap::from([
        ("kind".to_owned(), text("computed")),
        ("evaluator".to_owned(), text(evaluator.as_str())),
    ]);
    map.insert("method".to_owned(), ExactJson::Object(body));
}

pub(super) fn parse_method(obj: &BTreeMap<String, ExactJson>) -> Result<CheckMethod, TrailError> {
    let Some(raw) = obj.get("method") else {
        return Ok(CheckMethod::Observed);
    };
    let body = raw
        .as_object()
        .ok_or_else(|| malformed(KIND, "method must be an object"))?;
    check_allowed_fields(body, &["kind", "evaluator"], KIND)?;
    match req_str(body, "kind", KIND)? {
        "computed" => Ok(CheckMethod::Computed {
            evaluator: EvaluatorId::new(req_str(body, "evaluator", KIND)?)
                .map_err(|err| malformed(KIND, err.to_string()))?,
        }),
        other => Err(malformed(KIND, format!("unknown method kind {other:?}"))),
    }
}
