use super::draft::OpenedTrail;
use super::home::ErrorRecord;
use super::js_transport::JsTransport;
use super::refusal::cli_refusal;
use super::runner_impl::InstallationWorld;
use super::sources::{admit_issue, ask};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{AwaitedCheck, CaseMove, CasePhase, Refusal};
use telar_core::protocol::{
    CaseId, CasesSpec, CheckObserveDecl, DataMap, ExactJson, InstallationSpec, data_map_to_value,
};
use telar_js::VerifiedModule;
use telar_powers::process::CallDeadline;
use telar_std::observe::{ObserverAnswer, observe_request, parse_observer_answer};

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
                    "Add the observer (such as commandObserver, httpStatusObserver, githubChecksObserver, githubPullObserver, or instanceCaseObserver from telar/std) to defineInstallation({ observers }).",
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
            let params = data_map_to_value(&observe.params);
            admit_params(transport, observe.observer.as_str(), &params, &path)?;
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
    observer: &str,
    params: &Value,
    path: &str,
) -> Result<(), Refusal> {
    let args = json!({ "observer": observer, "params": params });
    let fix = format!("Fix {path}.params in the installation spec.");
    let refuse = |message: String| cli_refusal("INVALID_OBSERVER_PARAMS", message, fix.clone());
    let value = ask(transport, "install:observer-admit", args)
        .map_err(|m| refuse(format!("{path}.params: {m}")))?;
    admit_issue(&value, "params").map_or(Ok(()), |issue| Err(refuse(format!("{path}.{issue}"))))
}

pub(super) fn verify_open_case_observers(
    module: &VerifiedModule,
    opened: &OpenedTrail,
) -> Result<Option<Refusal>, String> {
    let mut guard = OpenCaseGuard { module, open: None };
    let open_cases = opened
        .engine
        .snapshots()
        .into_values()
        .filter(|case| case.phase() == CasePhase::Open);
    for case in open_cases {
        for item in opened.engine.case_awaited_checks(case.id()) {
            if item.invalid_args().is_some() {
                continue;
            }
            let Some(observe) = item.observe() else {
                continue;
            };
            if let Err(reason) = guard.admit(observe, &item)? {
                let id = case.id().as_str();
                return Ok(Some(cli_refusal(
                    "OBSERVER_BREAKS_OPEN_CASE",
                    format!(
                        "case {id} check {} under spec {}: {reason}",
                        item.check().as_str(),
                        case.spec_version().as_str()
                    ),
                    format!(
                        "Keep the observer accepting these params until case {id} ends, or end the case, then retry."
                    ),
                )));
            }
        }
    }
    Ok(None)
}

pub(super) fn moved_check_refusals(
    module: &VerifiedModule,
    opened: &OpenedTrail,
    (cases, next): (&[CaseMove], &CasesSpec),
) -> Result<BTreeMap<CaseId, String>, String> {
    let mut guard = OpenCaseGuard { module, open: None };
    let mut refused = BTreeMap::new();
    for mv in cases {
        let case = &mv.case;
        for item in opened.engine.moved_awaited_checks(mv, next) {
            if item.invalid_args().is_some() {
                continue;
            }
            let Some(observe) = item.observe() else {
                continue;
            };
            if let Err(reason) = guard.admit(observe, &item)? {
                let check = item.check().as_str();
                refused.insert(
                    case.clone(),
                    format!("observer refuses check {check}: {reason}"),
                );
                break;
            }
        }
    }
    Ok(refused)
}

type ObserverRunner = (JsTransport, BTreeSet<String>);

struct OpenCaseGuard<'a> {
    module: &'a VerifiedModule,
    open: Option<ObserverRunner>,
}

impl OpenCaseGuard<'_> {
    fn admit(
        &mut self,
        observe: &CheckObserveDecl,
        item: &AwaitedCheck,
    ) -> Result<Result<(), String>, String> {
        if self.open.is_none() {
            let mut transport = JsTransport::open(self.module, CallDeadline::default_call())
                .map_err(|e| e.to_string())?;
            match declared_observers(&mut transport) {
                Ok(declared) => self.open = Some((transport, declared)),
                Err(refusal) => return Ok(Err(refusal.message().to_owned())),
            }
        }
        let Some((transport, declared)) = self.open.as_mut() else {
            return Err(String::from("RUNNER_ERROR: failed to initialize JS runner"));
        };
        let check = item.check().as_str();
        if !declared.contains(observe.observer.as_str()) {
            return Ok(Err(format!("no observer {}", observe.observer.as_str())));
        }
        let request = match observe_request(observe, check, item.args()) {
            Ok(request) => request,
            Err(e) => return Ok(Err(format!("{}: {e}", e.code()))),
        };
        let params = request.get("params").unwrap_or(&Value::Null);
        let path = format!("checks.{check}.observe");
        Ok(
            admit_params(transport, observe.observer.as_str(), params, &path)
                .map_err(|r| r.message().to_owned()),
        )
    }
}

pub(super) fn observe_in_installation(
    world: Result<&mut InstallationWorld, &str>,
    observe: &CheckObserveDecl,
    check: &str,
    args: &DataMap,
) -> Result<ObserverAnswer, ErrorRecord> {
    let world = world.map_err(world_error)?;
    let request = observe_request(observe, check, args).map_err(|e| ErrorRecord {
        code: e.code().to_owned(),
        message: e.to_string(),
        fix: e.fix(),
        consecutive_failures: 0,
    })?;
    let reply = world
        .exchange("observer:observe", request)
        .map_err(|m| world_error(&m))?;
    parse_observer_answer(&reply).map_err(|detail| ErrorRecord {
        code: String::from("INVALID_OBSERVER_RESPONSE"),
        message: format!("{}: {detail}", observe.observer.as_str()),
        fix: String::from(
            "Return { ok: true | false | null, evidence? }, { ok: null, waiting: \"<why>\" }, or { ok: null, unobservable: \"<why>\" } with canonical UTC evidence.at (YYYY-MM-DDTHH:MM:SS.sssZ) and use evidence.durationMs (observers).",
        ),
        consecutive_failures: 0,
    })
}

fn world_error(message: &str) -> ErrorRecord {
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
    ErrorRecord {
        code: field("code").unwrap_or_else(|| code.to_owned()),
        message: field("message").unwrap_or_else(|| rest.to_owned()),
        fix: field("fix").unwrap_or_else(|| {
            String::from("Fix the installation's observer and run telar check.")
        }),
        consecutive_failures: 0,
    }
}
