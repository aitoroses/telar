use super::refusal::cli_refusal;
use telar_core::case::Refusal;
use telar_core::protocol::{InstallationSpec, is_action_id};
use telar_std::action::StdAction;

pub(super) fn admit_actions(spec: &InstallationSpec) -> Result<(), Refusal> {
    spec.cases()
        .actions()
        .keys()
        .try_for_each(|id| admit_action_id(id.as_str()))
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
