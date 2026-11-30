use super::exec::ScenarioFailure;
use crate::loader::LoadedScenario;
use crate::plugin::{PluginError, PluginHost};
use serde_json::json;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use telar_core::case::{AwaitedCheck, CheckOutcome, Engine};
use telar_core::protocol::{CheckId, DataMap, canonicalize_json, data_map_to_value};
use telar_core::trail::Entry;
use telar_core::world::ManualClock;
use telar_std::observe::{parse_observer_answer, resolve_observe_params};
use telar_store::sqlite::SqliteTrailStore;

pub(super) type ObservedFailed = BTreeSet<(CheckId, String)>;

pub(super) fn drain_world_network(
    idx: usize,
    scenario: &LoadedScenario,
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    plugins: &Rc<RefCell<PluginHost>>,
    observed_failed: &mut ObservedFailed,
) -> Result<Vec<Entry>, ScenarioFailure> {
    if scenario.world.network.is_empty() {
        return Ok(Vec::new());
    }
    let mut emitted = Vec::new();
    for item in engine.awaited_checks() {
        let entries = observe_one(idx, &item, engine, plugins, observed_failed)?;
        emitted.extend(entries);
    }
    Ok(emitted)
}

fn observe_one(
    idx: usize,
    item: &AwaitedCheck,
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    plugins: &Rc<RefCell<PluginHost>>,
    observed_failed: &mut ObservedFailed,
) -> Result<Vec<Entry>, ScenarioFailure> {
    let obs = engine
        .cases_spec()
        .checks()
        .get(item.check())
        .and_then(|decl| decl.observe.clone());
    let Some(observe) = obs else {
        return Ok(Vec::new());
    };
    let key = (item.check().clone(), canonical_args_key(item.args()));
    if observed_failed.contains(&key) {
        return Ok(Vec::new());
    }
    let path = format!("world.network.{}", item.check());
    let params = resolve_observe_params(&observe.params, item.args())
        .map_err(|err| ScenarioFailure::new(idx, &path, format!("{}: {err}", err.code())))?;
    let request = json!({
        "observer": observe.observer.as_str(),
        "check": item.check().as_str(),
        "args": data_map_to_value(item.args()),
        "params": data_map_to_value(&params),
    });
    let reply = plugins
        .borrow_mut()
        .call_world("observer:observe", request)
        .map_err(|err| {
            let msg = if let PluginError::Reported { code, message } = err {
                format!("{code}: {message}")
            } else {
                err.to_string()
            };
            ScenarioFailure::new(idx, &path, msg)
        })?;
    let answer = parse_observer_answer(&reply).map_err(|detail| {
        ScenarioFailure::new(idx, &path, format!("INVALID_OBSERVER_RESPONSE: {detail}"))
    })?;
    let Some(ok) = answer.ok else {
        return Ok(Vec::new());
    };
    if !ok {
        observed_failed.insert(key);
    }
    let outcome = if ok {
        CheckOutcome::Passed
    } else {
        CheckOutcome::Failed
    };
    engine
        .observe_check_with_evidence(item.check(), item.args(), outcome, answer.evidence.as_ref())
        .map_err(|err| ScenarioFailure::new(idx, &path, err.to_string()))
}

fn canonical_args_key(args: &DataMap) -> String {
    let val = data_map_to_value(args);
    canonicalize_json(&val).unwrap_or_else(|_| val.to_string())
}
