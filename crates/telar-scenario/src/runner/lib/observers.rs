use super::exec::ScenarioFailure;
use crate::loader::LoadedScenario;
use crate::plugin::{PluginError, PluginHost};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use telar_core::case::{AwaitedCheck, CheckOutcome, Engine};
use telar_core::protocol::{CheckId, DataMap, canonicalize_json, data_map_to_value};
use telar_core::trail::Entry;
use telar_core::world::ManualClock;
use telar_std::observe::{ObserverAnswer, observe_request, parse_observer_answer};
use telar_store::sqlite::SqliteTrailStore;

pub(super) type ObservedFailed = BTreeSet<(CheckId, String)>;

pub(super) fn drain_world_observers(
    idx: usize,
    scenario: &LoadedScenario,
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    plugins: &Rc<RefCell<PluginHost>>,
    observed_failed: &mut ObservedFailed,
) -> Result<Vec<Entry>, ScenarioFailure> {
    if scenario.world.network.is_empty() && scenario.world.process.is_none() {
        return Ok(Vec::new());
    }
    let mut emitted = Vec::new();
    let mut pollable = Vec::new();
    for item in engine.awaited_checks() {
        if let Some(reason) = item.invalid_args() {
            if let Ok(entries) =
                engine.observe_invalid_advisory_check(item.check(), item.args(), reason)
            {
                emitted.extend(entries);
            }
        } else {
            pollable.push(item);
        }
    }
    for item in pollable {
        let entries = observe_one(idx, &item, engine, plugins, observed_failed)?;
        emitted.extend(entries);
    }
    Ok(emitted)
}

fn call_observer(
    idx: usize,
    item: &AwaitedCheck,
    request: Value,
    plugins: &Rc<RefCell<PluginHost>>,
) -> Result<Option<ObserverAnswer>, ScenarioFailure> {
    let path = format!("world.{}", item.check());
    let reply = match plugins.borrow_mut().call_world("observer:observe", request) {
        Ok(reply) => reply,
        Err(_) if item.advisory() => return Ok(None),
        Err(err) => return Err(world_failure(idx, item.check(), &path, err)),
    };
    match parse_observer_answer(&reply) {
        Ok(answer) => Ok(Some(answer)),
        Err(_) if item.advisory() => Ok(None),
        Err(detail) => Err(ScenarioFailure::new(
            idx,
            &path,
            format!("INVALID_OBSERVER_RESPONSE: {detail}"),
        )),
    }
}

fn observe_one(
    idx: usize,
    item: &AwaitedCheck,
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    plugins: &Rc<RefCell<PluginHost>>,
    observed_failed: &mut ObservedFailed,
) -> Result<Vec<Entry>, ScenarioFailure> {
    let Some(observe) = item.observe() else {
        return Ok(Vec::new());
    };
    let key = (item.check().clone(), canonical_args_key(item.args()));
    if observed_failed.contains(&key) {
        return Ok(Vec::new());
    }
    let path = format!("world.{}", item.check());
    let request = observe_request(observe, item.check().as_str(), item.args())
        .map_err(|err| ScenarioFailure::new(idx, &path, format!("{}: {err}", err.code())))?;
    let Some(answer) = call_observer(idx, item, request, plugins)? else {
        observed_failed.insert(key);
        return Ok(Vec::new());
    };
    let Some(ok) = answer.ok else {
        return Ok(Vec::new());
    };
    if !ok {
        observed_failed.insert(key.clone());
    }
    let outcome = if ok {
        CheckOutcome::Passed
    } else {
        CheckOutcome::Failed
    };
    match engine.observe_check_with_evidence(
        item.check(),
        item.args(),
        outcome,
        answer.evidence.as_ref(),
    ) {
        Ok(entries) => Ok(entries),
        Err(_) if item.advisory() => {
            observed_failed.insert(key);
            Ok(Vec::new())
        }
        Err(err) => Err(ScenarioFailure::new(idx, &path, err.to_string())),
    }
}

fn world_failure(idx: usize, check: &CheckId, path: &str, err: PluginError) -> ScenarioFailure {
    match err {
        PluginError::Refused { by, code, message } => {
            ScenarioFailure::new(idx, format!("{by}.{check}"), format!("{code}: {message}"))
        }
        PluginError::Reported { code, message } => {
            ScenarioFailure::new(idx, path, format!("{code}: {message}"))
        }
        other @ (PluginError::WireSchema { .. }
        | PluginError::BadDeclare { .. }
        | PluginError::UnregisteredPoint { .. }
        | PluginError::CallIdMismatch { .. }
        | PluginError::InvalidAnswer { .. }
        | PluginError::Process(_)
        | PluginError::PrematureEof { .. }
        | PluginError::CallbackLimit { .. }
        | PluginError::NotConfigured { .. }
        | PluginError::Canonical { .. }) => ScenarioFailure::new(idx, path, other.to_string()),
    }
}

fn canonical_args_key(args: &DataMap) -> String {
    let val = data_map_to_value(args);
    canonicalize_json(&val).unwrap_or_else(|_| val.to_string())
}
