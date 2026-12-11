use serde_json::{Value, json};
use std::collections::BTreeMap;
use telar_core::protocol::{
    CheckObserveDecl, DataMap, ExactJson, data_map_to_value, parse_exact_json,
};
use telar_core::trail::Evidence;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObserverAnswer {
    pub ok: Option<bool>,
    pub evidence: Option<Evidence>,
    pub unobservable: Option<String>,
    pub waiting: Option<String>,
}

impl ObserverAnswer {
    #[must_use]
    pub const fn pending() -> Self {
        Self {
            ok: None,
            evidence: None,
            unobservable: None,
            waiting: None,
        }
    }
}

fn parse_pending_reason(exact: &ExactJson, field: &str) -> Result<Option<String>, String> {
    match exact.get(field) {
        None => Ok(None),
        Some(ExactJson::String(why)) if !why.trim().is_empty() => Ok(Some(why.clone())),
        Some(_) => Err(format!("{field} must be a non-empty string")),
    }
}

pub fn parse_observer_answer(reply: &Value) -> Result<ObserverAnswer, String> {
    let exact = parse_exact_json(&reply.to_string()).map_err(|e| e.to_string())?;
    let evidence = exact
        .get("evidence")
        .map(Evidence::from_observer_wire_json)
        .transpose()
        .map_err(|e| e.to_string())?;
    let unobservable = parse_pending_reason(&exact, "unobservable")?;
    let waiting = parse_pending_reason(&exact, "waiting")?;
    match (exact.get("ok"), evidence, unobservable, waiting) {
        (Some(ExactJson::Bool(ok)), evidence, None, None) => Ok(ObserverAnswer {
            ok: Some(*ok),
            evidence: evidence.and_then(Evidence::into_non_empty),
            unobservable: None,
            waiting: None,
        }),
        (Some(ExactJson::Bool(_)), _, Some(_), _) => Err(String::from(
            "unobservable goes only with a pending answer (ok: null)",
        )),
        (Some(ExactJson::Bool(_)), _, None, Some(_)) => Err(String::from(
            "waiting goes only with a pending answer (ok: null)",
        )),
        (Some(ExactJson::Null), None, Some(_), Some(_)) => Err(String::from(
            "waiting and unobservable are mutually exclusive",
        )),
        (Some(ExactJson::Null), None, unobservable, waiting) => Ok(ObserverAnswer {
            unobservable,
            waiting,
            ..ObserverAnswer::pending()
        }),
        (Some(ExactJson::Null), Some(_), _, _) => Err(String::from(
            "a pending answer (ok: null) carries no evidence",
        )),
        (Some(_) | None, _, _, _) => Err(String::from("ok must be true, false or null")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ObserverError {
    #[error("invalid observer params: {detail}")]
    InvalidParams { detail: String },
}

impl ObserverError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidParams { .. } => "INVALID_OBSERVER_PARAMS",
        }
    }

    #[must_use]
    pub fn fix(&self) -> String {
        match self {
            Self::InvalidParams { .. } => String::from(
                "Fix the check's observe.params in the installation spec and run telar check.",
            ),
        }
    }
}

pub fn observe_request(
    observe: &CheckObserveDecl,
    check: &str,
    args: &DataMap,
) -> Result<Value, ObserverError> {
    let params = resolve_observe_params(&observe.params, args)?;
    Ok(json!({
        "observer": observe.observer.as_str(),
        "check": check,
        "args": data_map_to_value(args),
        "params": data_map_to_value(&params),
    }))
}

fn resolve_observe_params(
    params: &DataMap,
    check_args: &DataMap,
) -> Result<DataMap, ObserverError> {
    let mut out = BTreeMap::new();
    for (key, value) in params {
        out.insert(key.clone(), resolve_value(value, check_args, key)?);
    }
    Ok(out)
}

fn resolve_value(
    value: &ExactJson,
    check_args: &DataMap,
    path: &str,
) -> Result<ExactJson, ObserverError> {
    match value {
        ExactJson::Object(map) => {
            if let Some(target) = map.get("$check").and_then(ExactJson::as_str)
                && map.len() == 1
            {
                return check_args.get(target).cloned().ok_or_else(|| {
                    ObserverError::InvalidParams {
                        detail: format!("missing check arg {target:?} referenced at {path}"),
                    }
                });
            }
            let mut out = BTreeMap::new();
            for (k, v) in map {
                out.insert(
                    k.clone(),
                    resolve_value(v, check_args, &format!("{path}.{k}"))?,
                );
            }
            Ok(ExactJson::Object(out))
        }
        ExactJson::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, item)| resolve_value(item, check_args, &format!("{path}[{i}]")))
            .collect::<Result<Vec<_>, _>>()
            .map(ExactJson::Array),
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::String(_) => {
            Ok(value.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_observer_answer;
    use serde_json::json;
    use telar_core::trail::CanonicalUtc;

    #[test]
    fn parse_observer_answer_enforces_canonical_at_and_no_duration_reading() {
        let parse = |ev| parse_observer_answer(&json!({"ok": true, "evidence": ev}));
        let at = parse(json!({"at": "2026-11-30T10:00:00.000Z"}))
            .unwrap()
            .evidence
            .and_then(|e| e.at);
        assert_eq!(
            at.as_ref().map(CanonicalUtc::as_str),
            Some("2026-11-30T10:00:00.000Z")
        );
        for bad in [
            "2026-11-30T10:00:00Z",
            "2026-11-30T10:00:00.0Z",
            "2026-11-30T10:00:00+00:00",
        ] {
            assert!(
                parse(json!({"at": bad}))
                    .unwrap_err()
                    .contains("YYYY-MM-DDTHH:MM:SS.sssZ")
            );
        }
        assert!(
            parse(json!({"readings": {"durationMs": 12}}))
                .unwrap_err()
                .contains("use evidence.durationMs (observers)")
        );
    }

    #[test]
    fn parse_observer_answer_admits_unobservable_only_beside_ok_null() {
        let why = "no pull request has head d4606e8e in acme/api";
        let answer = parse_observer_answer(&json!({"ok": null, "unobservable": why})).unwrap();
        assert_eq!(
            (answer.ok, answer.unobservable.as_deref()),
            (None, Some(why))
        );
        assert_eq!(
            parse_observer_answer(&json!({"ok": null}))
                .unwrap()
                .unobservable,
            None
        );
        for bad in [
            json!({"ok": true, "unobservable": why}),
            json!({"ok": false, "unobservable": why}),
            json!({"ok": null, "unobservable": ""}),
            json!({"ok": null, "unobservable": 7}),
            json!({"ok": null, "unobservable": why, "evidence": {"refs": [{"kind": "pr", "id": "7"}]}}),
        ] {
            assert!(parse_observer_answer(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parse_observer_answer_admits_waiting_only_beside_ok_null() {
        let why = "release v6.3.2 is not published yet";
        let answer = parse_observer_answer(&json!({"ok": null, "waiting": why})).unwrap();
        assert_eq!(
            (
                answer.ok,
                answer.waiting.as_deref(),
                answer.unobservable.as_deref()
            ),
            (None, Some(why), None)
        );
        assert_eq!(
            parse_observer_answer(&json!({"ok": null})).unwrap().waiting,
            None
        );
        for bad in [
            json!({"ok": true, "waiting": why}),
            json!({"ok": false, "waiting": why}),
            json!({"ok": null, "waiting": ""}),
            json!({"ok": null, "waiting": "   "}),
            json!({"ok": null, "waiting": 7}),
            json!({"ok": null, "waiting": why, "unobservable": "no pull request"}),
            json!({"ok": null, "waiting": why, "evidence": {"refs": [{"kind": "pr", "id": "7"}]}}),
        ] {
            assert!(parse_observer_answer(&bad).is_err(), "{bad}");
        }
    }
}
