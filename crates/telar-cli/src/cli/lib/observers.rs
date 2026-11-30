use super::home::CheckErrorRecord;
use super::js_transport::JsTransport;
use super::refusal::cli_refusal;
use super::runner_impl::InstallationWorld;
use super::sources::{admit_issue, ask};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use telar_core::case::Refusal;
use telar_core::protocol::{
    CheckObserveDecl, DataMap, ExactJson, InstallationSpec, data_map_to_value,
};
use telar_std::observe::{ObserverAnswer, parse_observer_answer, resolve_observe_params};

pub(super) fn validate_observers_with_installation(
    transport: &mut JsTransport,
    spec: &InstallationSpec,
) -> Result<(), Refusal> {
    let named: Vec<(String, &CheckObserveDecl)> = spec
        .cases()
        .checks()
        .iter()
        .filter_map(|(id, decl)| decl.observe.as_ref().map(|o| (id.as_str().to_owned(), o)))
        .collect();
    if named.is_empty() {
        return Ok(());
    }
    let declared = declared_observers(transport)?;
    for (check, observe) in named {
        let path = format!("checks.{check}.observe");
        if !declared.contains(observe.observer.as_str()) {
            let ids: Vec<&str> = declared.iter().map(String::as_str).collect();
            let fix = if ids.is_empty() {
                String::from(
                    "Add the observer (such as commandObserver, httpStatusObserver, or githubChecksObserver from telar/std) to defineInstallation({ observers }).",
                )
            } else {
                format!(
                    "Use one of [{}], or add the observer to defineInstallation({{ observers }}).",
                    ids.join(", ")
                )
            };
            return Err(cli_refusal(
                "UNKNOWN_OBSERVER",
                format!("{path}.observer: no observer {}", observe.observer.as_str()),
                fix,
            ));
        }
        if !observe.params.values().any(names_check_arg) {
            admit_params(transport, observe, &path)?;
        }
    }
    Ok(())
}

fn declared_observers(transport: &mut JsTransport) -> Result<BTreeSet<String>, Refusal> {
    let value = ask(transport, "install:observers", json!({})).map_err(|m| {
        cli_refusal(
            "UNKNOWN_OBSERVER",
            m,
            "Build the installation with a telar SDK that has defineObserver.",
        )
    })?;
    Ok(value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect())
}

fn names_check_arg(value: &ExactJson) -> bool {
    match value {
        ExactJson::Object(map) => map.contains_key("$check") || map.values().any(names_check_arg),
        ExactJson::Array(items) => items.iter().any(names_check_arg),
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::String(_) => false,
    }
}

fn admit_params(
    transport: &mut JsTransport,
    observe: &CheckObserveDecl,
    path: &str,
) -> Result<(), Refusal> {
    let args = json!({
        "observer": observe.observer.as_str(),
        "params": data_map_to_value(&observe.params),
    });
    let fix = format!("Fix {path}.params in the installation spec.");
    let refuse = |message: String| cli_refusal("INVALID_OBSERVER_PARAMS", message, fix.clone());
    let value = ask(transport, "install:observer-admit", args)
        .map_err(|m| refuse(format!("{path}.params: {m}")))?;
    admit_issue(&value, "params").map_or(Ok(()), |issue| Err(refuse(format!("{path}.{issue}"))))
}

pub(super) fn observe_in_installation(
    world: Result<&mut InstallationWorld, &str>,
    observe: &CheckObserveDecl,
    check: &str,
    args: &DataMap,
) -> Result<ObserverAnswer, CheckErrorRecord> {
    let world = world.map_err(world_error)?;
    let params = resolve_observe_params(&observe.params, args).map_err(|e| CheckErrorRecord {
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
    let reply = world
        .exchange("observer:observe", request)
        .map_err(|m| world_error(&m))?;
    parse_observer_answer(&reply).map_err(|detail| CheckErrorRecord {
        code: String::from("INVALID_OBSERVER_RESPONSE"),
        message: format!("{}: {detail}", observe.observer.as_str()),
        fix: String::from("Return { ok: true | false | null, evidence? } from observe."),
    })
}

fn world_error(message: &str) -> CheckErrorRecord {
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
    CheckErrorRecord {
        code: field("code").unwrap_or_else(|| code.to_owned()),
        message: field("message").unwrap_or_else(|| rest.to_owned()),
        fix: field("fix").unwrap_or_else(|| {
            String::from("Fix the installation's observer and run telar check.")
        }),
    }
}
