use super::refusal::cli_refusal;
use telar_core::case::Refusal;
use telar_core::protocol::{
    CheckKind, EvaluatorId, InstallationSpec, PluginEvaluatorId, is_action_id,
};
use telar_std::action::StdAction;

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
    if let Some(action) = StdAction::renamed_from(id) {
        return Err(cli_refusal(
            "ACTION_ID_RENAMED",
            format!("{path}: the std action {id:?} is now {:?}", action.id()),
            format!("Rename {id:?} to {:?}.", action.id()),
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
