use super::{ObserverAnswer, resolve_observe_params};
use serde_json::{Value, json};
use telar_core::protocol::{
    CheckObserveDecl, DataMap, ExactJson, data_map_to_value, parse_exact_json,
};
use telar_core::trail::CheckEvidence;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObserveFailure {
    pub code: String,
    pub message: String,
    pub fix: String,
}

pub fn observe_in_installation(
    observe: &CheckObserveDecl,
    check: &str,
    args: &DataMap,
    exchange: impl FnOnce(&str, Value) -> Result<Value, String>,
) -> Result<ObserverAnswer, ObserveFailure> {
    let params = resolve_observe_params(&observe.params, args).map_err(|e| ObserveFailure {
        code: e.code().to_owned(),
        message: e.to_string(),
        fix: e.fix(),
    })?;
    let request = json!({
        "observer": observe.observer.as_str(),
        "check": check,
        "args": data_map_to_value(args),
        "params": data_map_to_value(&params),
    });
    let reply = exchange("observer:observe", request).map_err(|m| world_failure(&m))?;
    parse_answer(&reply).map_err(|detail| ObserveFailure {
        code: String::from("INVALID_OBSERVER_RESPONSE"),
        message: format!("{}: {detail}", observe.observer.as_str()),
        fix: String::from("Return { ok: true | false | null, evidence? } from observe."),
    })
}

#[must_use]
pub fn world_failure(message: &str) -> ObserveFailure {
    let refusal = serde_json::from_str::<Value>(message).ok();
    let field = |key: &str| {
        refusal
            .as_ref()
            .and_then(|r| r.get(key))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let (code, rest) = message
        .split_once(": ")
        .unwrap_or(("OBSERVER_ERROR", message));
    ObserveFailure {
        code: field("code").unwrap_or_else(|| code.to_owned()),
        message: field("message").unwrap_or_else(|| rest.to_owned()),
        fix: field("fix").unwrap_or_else(|| {
            String::from("Fix the installation's observer and run telar check.")
        }),
    }
}

fn parse_answer(reply: &Value) -> Result<ObserverAnswer, String> {
    let exact = parse_exact_json(&reply.to_string()).map_err(|e| e.to_string())?;
    let evidence = exact
        .get("evidence")
        .map(CheckEvidence::from_exact_json)
        .transpose()
        .map_err(|e| e.to_string())?;
    match (exact.get("ok"), evidence) {
        (Some(ExactJson::Bool(ok)), evidence) => Ok(ObserverAnswer {
            ok: Some(*ok),
            evidence: evidence.and_then(CheckEvidence::into_non_empty),
        }),
        (Some(ExactJson::Null), None) => Ok(ObserverAnswer::pending()),
        (Some(ExactJson::Null), Some(_)) => Err(String::from(
            "a pending answer (ok: null) carries no evidence",
        )),
        (Some(_) | None, _) => Err(String::from("ok must be true, false or null")),
    }
}
