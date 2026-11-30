use super::evidence::{parse_evidence_field_in, write_evidence};
use super::{
    Fact, FactId, TrailError, check_allowed_fields, malformed, opt_str, req_data_map, req_str,
};
use crate::protocol::{ActionId, CaseId, ExactJson, NonEmptyString, StepName};
use core::fmt::Display;
use std::collections::BTreeMap;

type Obj = BTreeMap<String, ExactJson>;

fn text(v: &str) -> ExactJson {
    ExactJson::String(v.to_owned())
}

fn id<'a, T, E: Display>(
    obj: &'a Obj,
    key: &str,
    kind: &str,
    f: impl FnOnce(&'a str) -> Result<T, E>,
) -> Result<T, TrailError> {
    f(req_str(obj, key, kind)?).map_err(|e| malformed(kind, e.to_string()))
}

pub(super) fn parse_action_fact(kind: &str, obj: &Obj) -> Option<Result<Fact, TrailError>> {
    let parsed = match kind {
        "action-requested" => parse_action_requested(obj),
        "action-completed" => parse_action_completed(obj),
        _ => return None,
    };
    Some(parsed)
}

fn parse_action_requested(obj: &Obj) -> Result<Fact, TrailError> {
    const KIND: &str = "action-requested";
    check_allowed_fields(obj, &["case_id", "step", "action", "args"], KIND)?;
    Ok(Fact::ActionRequested {
        case_id: id(obj, "case_id", KIND, CaseId::new)?,
        step: id(obj, "step", KIND, StepName::new)?,
        action: id(obj, "action", KIND, ActionId::new)?,
        args: req_data_map(obj, "args", KIND)?,
    })
}

fn parse_action_completed(obj: &Obj) -> Result<Fact, TrailError> {
    const KIND: &str = "action-completed";
    check_allowed_fields(
        obj,
        &[
            "case_id", "request", "action", "ok", "code", "output", "evidence",
        ],
        KIND,
    )?;
    let ok = obj
        .get("ok")
        .and_then(ExactJson::as_bool)
        .ok_or_else(|| malformed(KIND, "missing boolean field ok"))?;
    let code = opt_str(obj, "code", KIND)?
        .map(|s| NonEmptyString::new(s).map_err(|e| malformed(KIND, e.to_string())))
        .transpose()?;
    let output = obj
        .get("output")
        .cloned()
        .ok_or_else(|| malformed(KIND, "missing field output"))?;
    let evidence = parse_evidence_field_in(obj, KIND)?;
    Ok(Fact::ActionCompleted {
        case_id: id(obj, "case_id", KIND, CaseId::new)?,
        request: id(obj, "request", KIND, FactId::new)?,
        action: id(obj, "action", KIND, ActionId::new)?,
        ok,
        code,
        output,
        evidence,
    })
}

pub(super) fn write_action_fields(fact: &Fact, map: &mut Obj) {
    if let Fact::ActionRequested {
        case_id,
        step,
        action,
        args,
    } = fact
    {
        map.insert("case_id".to_owned(), text(case_id.as_str()));
        map.insert("step".to_owned(), text(step.as_str()));
        map.insert("action".to_owned(), text(action.as_str()));
        map.insert("args".to_owned(), ExactJson::Object(args.clone()));
        return;
    }
    if let Fact::ActionCompleted {
        case_id,
        request,
        action,
        ok,
        code,
        output,
        evidence,
    } = fact
    {
        map.insert("case_id".to_owned(), text(case_id.as_str()));
        map.insert("request".to_owned(), text(request.as_str()));
        map.insert("action".to_owned(), text(action.as_str()));
        map.insert("ok".to_owned(), ExactJson::Bool(*ok));
        if let Some(code) = code {
            map.insert("code".to_owned(), text(code.as_str()));
        }
        map.insert("output".to_owned(), output.clone());
        write_evidence(map, evidence.as_ref());
    }
}
