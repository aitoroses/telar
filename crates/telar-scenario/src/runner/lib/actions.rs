use super::exec::ScenarioFailure;
use super::read_model::build_view_store;
use crate::loader::{ActionStub, LoadedScenario};
use crate::matcher::matches_subset;
use crate::plugin::{CallReadView, PluginError, PluginHost};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use telar_core::case::{ActionOutcome, Engine, PendingAction};
use telar_core::protocol::{
    ActionId, DataMap, ExactJson, NonEmptyString, TypeSchema, TypeSchemaKind, data_map_to_value,
    parse_exact_json, validate_value,
};
use telar_core::seat::Principal;
use telar_core::trail::{Entry, TrailStore};
use telar_core::world::{Clock, ManualClock};
use telar_store::sqlite::SqliteTrailStore;

pub(super) type ActionCalls = BTreeMap<ActionId, usize>;

pub fn validate_action_output<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    item: &PendingAction,
    output: &Value,
) -> Result<ExactJson, String> {
    let exact = parse_exact_json(&output.to_string()).map_err(|err| err.to_string())?;
    let id = item.action();
    let spec = engine.spec_for_case(item.case_id());
    let Some((spec, decl)) = spec.and_then(|s| s.actions().get(id).map(|d| (s, d))) else {
        return Err(format!("no declared output for {}", id.as_str()));
    };
    let schema = TypeSchema::new(TypeSchemaKind::Ref(decl.output_schema.clone()));
    let errors = validate_value(&schema, &exact, spec.schemas(), engine.validators());
    if errors.is_empty() {
        return Ok(exact);
    }
    let detail: Vec<String> = errors.iter().map(ToString::to_string).collect();
    Err(format!(
        "{} returned output that does not match {}: {}",
        id.as_str(),
        decl.output_schema.as_str(),
        detail.join("; ")
    ))
}

pub(super) fn drain_world_actions(
    idx: usize,
    scenario: &LoadedScenario,
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    plugins: &Rc<RefCell<PluginHost>>,
    calls: &mut ActionCalls,
) -> Result<Vec<Entry>, ScenarioFailure> {
    let mut emitted = Vec::new();
    for pending in engine.pending_actions() {
        let outcome = resolve_pending_action((idx, scenario), engine, plugins, &pending, calls)?;
        let entries = engine
            .record_action_result(pending.case_id(), pending.request(), outcome)
            .map_err(|err| {
                let path = format!("world.actions.{}", pending.action());
                ScenarioFailure::new(idx, path, err.to_string())
            })?;
        emitted.extend(entries);
    }
    Ok(emitted)
}

fn resolve_pending_action(
    (idx, scenario): (usize, &LoadedScenario),
    engine: &Engine<SqliteTrailStore, ManualClock>,
    plugins: &Rc<RefCell<PluginHost>>,
    pending: &PendingAction,
    calls: &mut ActionCalls,
) -> Result<ActionOutcome, ScenarioFailure> {
    let call = calls.entry(pending.action().clone()).or_insert(0);
    if let Some(stub) = scenario.world.actions.get(pending.action()) {
        let output =
            stub_output(stub, pending, *call).ok_or_else(|| missing_stub(idx, pending, *call))?;
        *call = call.saturating_add(1);
        return Ok(ActionOutcome::Succeeded {
            output,
            evidence: None,
        });
    }
    let fills = plugins
        .borrow_mut()
        .fills_world_point("action:run")
        .map_err(|err| {
            let path = format!("world.actions.{}", pending.action());
            ScenarioFailure::new(idx, path, err.to_string())
        })?;
    if !fills {
        return Err(missing_stub(idx, pending, *call));
    }
    *call = call.saturating_add(1);
    run_plugin_action(idx, engine, plugins, pending)
}

fn missing_stub(idx: usize, pending: &PendingAction, call: usize) -> ScenarioFailure {
    let path = format!("world.actions.{}", pending.action());
    let msg = format!(
        "{path}: no stub answers call {call} of {}",
        pending.action()
    );
    ScenarioFailure::new(idx, path, msg)
}

fn run_plugin_action(
    idx: usize,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    plugins: &Rc<RefCell<PluginHost>>,
    pending: &PendingAction,
) -> Result<ActionOutcome, ScenarioFailure> {
    let principal = Principal::Case(pending.case_id().clone());
    let snapshot = engine.read_snapshot(&principal);
    let store = build_view_store(engine.store(), &snapshot, &principal).map_err(|err| {
        let path = format!("world.actions.{}", pending.action());
        ScenarioFailure::new(idx, path, err.to_string())
    })?;
    let view = CallReadView {
        principal,
        snapshot,
        store,
        rules: data_map_to_value(engine.rules().data()),
        now_ms: engine.clock().now_utc_ms().as_i64(),
    };
    let request = json!({
        "action": pending.action().as_str(),
        "input": data_map_to_value(pending.args()),
    });
    let reply = plugins
        .borrow_mut()
        .call_world_with_view("action:run", request, Some(view));
    outcome_from_reply(idx, engine, pending, reply)
}

fn outcome_from_reply(
    idx: usize,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    pending: &PendingAction,
    reply: Result<Value, PluginError>,
) -> Result<ActionOutcome, ScenarioFailure> {
    match reply {
        Ok(value) => match validate_action_output(engine, pending, &value) {
            Ok(output) => Ok(ActionOutcome::Succeeded {
                output,
                evidence: None,
            }),
            Err(message) => failed_outcome(idx, pending, "INVALID_OUTPUT", message),
        },
        Err(
            PluginError::Reported { code, message } | PluginError::Refused { code, message, .. },
        ) => failed_outcome(idx, pending, &code, message),
        Err(
            other @ (PluginError::WireSchema { .. }
            | PluginError::BadDeclare { .. }
            | PluginError::UnregisteredPoint { .. }
            | PluginError::CallIdMismatch { .. }
            | PluginError::InvalidAnswer { .. }
            | PluginError::Process(_)
            | PluginError::PrematureEof { .. }
            | PluginError::CallbackLimit { .. }
            | PluginError::NotConfigured { .. }
            | PluginError::Canonical { .. }),
        ) => failed_outcome(idx, pending, "ACTION_ERROR", other.to_string()),
    }
}

fn failed_outcome(
    idx: usize,
    pending: &PendingAction,
    code: &str,
    message: String,
) -> Result<ActionOutcome, ScenarioFailure> {
    let code = NonEmptyString::new(code.to_owned())
        .or_else(|_| NonEmptyString::new(String::from("ACTION_ERROR")))
        .map_err(|err| {
            let path = format!("world.actions.{}", pending.action());
            ScenarioFailure::new(idx, path, err.to_string())
        })?;
    Ok(ActionOutcome::Failed {
        code,
        output: ExactJson::Object(BTreeMap::from([(
            String::from("message"),
            ExactJson::String(message),
        )])),
        evidence: None,
    })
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
