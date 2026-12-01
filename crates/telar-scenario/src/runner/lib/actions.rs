use super::exec::ScenarioFailure;
use crate::loader::{ActionStub, LoadedScenario};
use crate::matcher::matches_subset;
use std::collections::BTreeMap;
use telar_core::case::{ActionOutcome, Engine, PendingAction};
use telar_core::protocol::{ActionId, DataMap, ExactJson, data_map_to_value};
use telar_core::trail::Entry;
use telar_core::world::ManualClock;
use telar_store::sqlite::SqliteTrailStore;

pub(super) type ActionCalls = BTreeMap<ActionId, usize>;

pub(super) fn drain_world_actions(
    idx: usize,
    scenario: &LoadedScenario,
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    calls: &mut ActionCalls,
) -> Result<Vec<Entry>, ScenarioFailure> {
    let mut emitted = Vec::new();
    for pending in engine.pending_actions() {
        let call = calls.entry(pending.action().clone()).or_insert(0);
        let output = scenario
            .world
            .actions
            .get(pending.action())
            .and_then(|stub| stub_output(stub, &pending, *call))
            .ok_or_else(|| {
                let path = format!("world.actions.{}", pending.action());
                let msg = format!(
                    "{path}: no stub answers call {} of {}",
                    *call,
                    pending.action()
                );
                ScenarioFailure::new(idx, path, msg)
            })?;
        *call = call.saturating_add(1);
        let entries = engine
            .record_action_result(
                pending.case_id(),
                pending.request(),
                ActionOutcome::Succeeded {
                    output,
                    evidence: None,
                },
            )
            .map_err(|err| {
                let path = format!("world.actions.{}", pending.action());
                ScenarioFailure::new(idx, path, err.to_string())
            })?;
        emitted.extend(entries);
    }
    Ok(emitted)
}

fn stub_output(stub: &ActionStub, pending: &PendingAction, call: usize) -> Option<ExactJson> {
    let args = data_map_to_value(pending.args());
    let chosen = stub
        .by_args
        .iter()
        .find(|(pattern, _)| matches_subset(&args, pattern))
        .map(|(_, returns)| returns)
        .or_else(|| stub.returns_sequence.get(call))
        .or(stub.returns.as_ref())?;
    Some(interpolate(chosen, pending.args()))
}

fn interpolate(value: &ExactJson, args: &DataMap) -> ExactJson {
    match value {
        ExactJson::String(text) => {
            ExactJson::String(args.iter().fold(text.clone(), |acc, (name, arg)| {
                let hole = format!("{{{{args.{name}}}}}");
                let filled = arg
                    .as_str()
                    .map_or_else(|| arg.to_json_string(), ToOwned::to_owned);
                acc.replace(&hole, &filled)
            }))
        }
        ExactJson::Array(items) => {
            ExactJson::Array(items.iter().map(|v| interpolate(v, args)).collect())
        }
        ExactJson::Object(map) => ExactJson::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), interpolate(v, args)))
                .collect(),
        ),
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) => value.clone(),
    }
}
