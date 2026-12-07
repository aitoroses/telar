use super::js_transport::JsTransport;
use super::refusal::cli_refusal;
use super::sources::ask;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use telar_core::case::Refusal;

use telar_core::protocol::{
    ActionId, CheckKind, EvaluatorId, InstallationSpec, PluginEvaluatorId, is_action_id,
};
use telar_scenario::plugin::StdioFrame;
use telar_std::action::renamed_action;

pub(super) fn admit_seam_ids(spec: &InstallationSpec) -> Result<(), Refusal> {
    let cases = spec.cases();
    cases
        .actions()
        .keys()
        .try_for_each(|id| admit_action_id(id.as_str()))?;
    cases
        .checks()
        .iter()
        .try_for_each(|(check, decl)| match &decl.kind {
            CheckKind::Computed(EvaluatorId::Plugin(id)) if id.is_retired() => {
                Err(retired_evaluator(check.as_str(), id))
            }
            CheckKind::Computed(_) | CheckKind::Observed => Ok(()),
        })
}

fn admit_action_id(id: &str) -> Result<(), Refusal> {
    let path = format!("spec.actions[{id:?}]");
    if let Some(renamed) = renamed_action(id) {
        return Err(cli_refusal(
            "ACTION_ID_RENAMED",
            format!("{path}: the std action {id:?} is now {renamed:?}"),
            format!("Rename {id:?} to {renamed:?}."),
        ));
    }
    if is_action_id(id) {
        return Ok(());
    }
    Err(cli_refusal(
        "INVALID_ACTION_ID",
        format!("{path}: {id:?} is not an action id"),
        "Name the action <installation>/action/<name>/<version>, or use a std action telar.std/action/<name>/1.",
    ))
}

fn retired_evaluator(check: &str, id: &PluginEvaluatorId) -> Refusal {
    let (id, renamed) = (id.as_str(), id.current().to_string());
    cli_refusal(
        "EVALUATOR_ID_RENAMED",
        format!("spec.checks[{check:?}].evaluator: the evaluator id {id:?} is retired"),
        format!(
            "Declare it with defineEvaluator({{ id: {renamed:?} }}), list it in defineInstallation({{ evaluators }}) and name it in the check."
        ),
    )
}

pub(super) fn admit_installation_actions(
    transport: &mut JsTransport,
    spec: &InstallationSpec,
) -> Result<(), Refusal> {
    let named: Vec<&str> = spec
        .cases()
        .actions()
        .keys()
        .map(ActionId::as_str)
        .collect();
    if named.is_empty() {
        return Ok(());
    }
    let declared = declared_actions(transport)?;
    let Some(missing) = named.into_iter().find(|id| !declared.contains(*id)) else {
        return Ok(());
    };
    let known: Vec<&str> = declared.iter().map(String::as_str).collect();
    Err(cli_refusal(
        "UNKNOWN_ACTION",
        format!("spec.actions[{missing:?}]: nothing runs the action {missing:?}"),
        format!(
            "Declare it with defineAction and list it in defineInstallation({{ actions }}); a std action such as stdActions.gitFetch is listed the same way. Actions that run now: [{}].",
            known.join(", ")
        ),
    ))
}

pub(super) fn admit_installation_upcasters(
    transport: &JsTransport,
    spec: &InstallationSpec,
) -> Result<(), Refusal> {
    let StdioFrame::Declare { fills, .. } = transport.declaration() else {
        return Ok(());
    };
    let named = (spec.cases().protocols().iter())
        .filter_map(|(name, proto)| Some((name, proto.upcaster.as_ref()?)));
    let Some((protocol, missing)) = named
        .into_iter()
        .find(|(_, id)| !fills.contains(&format!("upcaster:{id}")))
    else {
        return Ok(());
    };
    Err(cli_refusal(
        "UNKNOWN_UPCASTER",
        format!(
            "spec.protocols[{:?}].upcaster: nothing runs the upcaster {:?}",
            protocol.as_str(),
            missing.as_str()
        ),
        "Declare it with defineUpcaster and list it in defineInstallation({ upcasters }).",
    ))
}

fn declared_actions(transport: &mut JsTransport) -> Result<BTreeSet<String>, Refusal> {
    let value = ask(transport, "install:actions", json!({})).map_err(|m| {
        cli_refusal(
            "UNKNOWN_ACTION",
            m,
            "Build the installation with a telar SDK that has defineAction.",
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
