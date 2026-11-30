use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use telar_core::case::Engine;
use telar_core::protocol::{
    Namespace, NamespacedName, StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
};
use telar_core::trail::TrailStore;
use telar_core::world::{
    AllowedCommand, Clock, EvaluatorRegistry, GateError, GrantIssuer, ManualClock, PowerKind,
    SendGate, TimestampMs,
};
use telar_powers::clock::ClockPower;
use telar_powers::files::FilesPower;
use telar_powers::process::ProcessPower;
use telar_store::sqlite::SqliteTrailStore;

use crate::loader::{LiveInput, load_scenario};
use crate::matcher::entry_to_match_value;
use crate::plugin::{PluginHost, PluginSet, StdioSendGate};
use crate::runner::{
    LiveOutcome, RunEvaluators, RunOptions, ScenarioOutcome, apply_live_input, run_loaded_scenario,
};

#[derive(Debug)]
pub struct Stdio<'a> {
    pub namespace: &'a str,
    pub exec: &'a str,
    pub args: &'a [&'a str],
}

pub fn run(
    scenario: &Path,
    trail: Option<&Path>,
    plugins: &[Stdio<'_>],
) -> Result<ScenarioOutcome, String> {
    let (files, rel) = files_for(scenario)?;
    let loaded = match load_scenario(&files, &rel) {
        Ok(loaded) => loaded,
        Err(errors) => return Ok(ScenarioOutcome::Invalid { errors }),
    };
    let mut validators = ValidatorRegistry::new();
    telar_std::register_validators(&mut validators);
    let mut evaluators = EvaluatorRegistry::new();
    telar_std::register_evaluators(&mut evaluators);
    let plugin_set = stdio_plugins(plugins)?;
    let options = RunOptions::in_memory(validators)
        .with_evaluators(evaluators)
        .with_plugins(plugin_set.as_ref());
    Ok(match trail.map(files_for).transpose()? {
        Some((trail_files, trail_rel)) => {
            run_loaded_scenario(&loaded, options.with_trail(&trail_files, &trail_rel))
        }
        None => run_loaded_scenario(&loaded, options),
    })
}

pub fn write_trail(scenario: &Path, trail: &Path, plugins: &[Stdio<'_>]) -> Result<(), String> {
    let outcome = run(scenario, Some(trail), plugins)?;
    if matches!(outcome, ScenarioOutcome::Passed { .. }) {
        Ok(())
    } else {
        Err(format!("{} did not pass: {outcome:?}", scenario.display()))
    }
}

#[derive(Debug, Default)]
pub struct Applied {
    pub entries: Vec<Value>,
    pub notices: Vec<String>,
    pub refusal: Option<String>,
}

pub fn apply(
    trail: &Path,
    spec: Option<&Value>,
    inputs: &[Value],
    plugins: &[Stdio<'_>],
) -> Result<Applied, String> {
    let inputs = live_inputs(inputs)?;
    let host = Rc::new(RefCell::new(PluginHost::new(
        stdio_plugins(plugins)?.as_ref(),
    )));
    let mut engine = open_engine(trail, spec, &host)?;
    let mut applied = Applied::default();
    for (idx, input) in inputs.iter().enumerate() {
        let live = apply_live_input(&mut engine, input, &host);
        applied
            .entries
            .extend(live.entries.iter().map(entry_to_match_value));
        match live.outcome {
            LiveOutcome::Accepted => {}
            LiveOutcome::BoundReached { reason } => {
                applied
                    .notices
                    .push(format!("BOUND_REACHED: inputs[{idx}]: {reason}"));
            }
            LiveOutcome::Refused(refused) => {
                let code = refused.code;
                applied.refusal = Some(format!("{code}: inputs[{idx}]: {}", refused.reason));
                break;
            }
        }
    }
    let committed = engine.store().handle().commit_write();
    drop(host.borrow_mut().shutdown());
    committed.map_err(|err| err.to_string())?;
    Ok(applied)
}

fn live_inputs(inputs: &[Value]) -> Result<Vec<LiveInput>, String> {
    let parse = |(idx, raw): (usize, &Value)| {
        let exact = parse_exact_json(&raw.to_string()).map_err(|err| err.to_string())?;
        LiveInput::parse(&exact, &format!("inputs[{idx}]")).map_err(|issues| format!("{issues:?}"))
    };
    inputs.iter().enumerate().map(parse).collect()
}

type Gate = Result<Option<Box<dyn SendGate>>, GateError>;

fn gate(hook: Option<&NamespacedName>, host: &Rc<RefCell<PluginHost>>) -> Gate {
    let Some(hook) = hook else {
        return Ok(None);
    };
    let gate: Box<dyn SendGate> =
        Box::new(StdioSendGate::from_host(hook.clone(), Rc::clone(host))?);
    Ok(Some(gate))
}

fn open_engine(
    trail: &Path,
    spec: Option<&Value>,
    host: &Rc<RefCell<PluginHost>>,
) -> Result<Engine<SqliteTrailStore, ManualClock>, String> {
    let (files, rel) = files_for(trail)?;
    let db = match spec {
        Some(_) => files.open_sqlite(&rel),
        None => files.open_existing_sqlite_rw(&rel),
    }
    .map_err(|err| err.to_string())?;
    db.begin_write().map_err(|err| err.to_string())?;
    let mut validators = ValidatorRegistry::new();
    telar_std::register_validators(&mut validators);
    let mut evaluators = EvaluatorRegistry::new();
    telar_std::register_evaluators(&mut evaluators);
    let evaluators = Box::new(RunEvaluators::new(evaluators, Rc::clone(host)));
    let Some(spec) = spec else {
        let store = SqliteTrailStore::open_existing_granted(db).map_err(|err| err.to_string())?;
        let last = store.read_all().map_err(|err| err.to_string())?;
        let clock = wall_clock(last.last().map(|entry| entry.at_ms))?;
        let send_gate = |hook: Option<&NamespacedName>| gate(hook, host);
        return Engine::open_existing(store, clock, validators, (evaluators, send_gate))
            .map_err(|err| err.to_string());
    };
    let exact = parse_exact_json(&spec.to_string()).map_err(|err| err.to_string())?;
    let spec = StoredInstallationSpec::from_exact(exact)
        .admit()
        .map_err(|problems| format!("{problems:?}"))?;
    let send_gate =
        gate(spec.cases().hooks().send.as_ref(), host).map_err(|err| err.to_string())?;
    let store = SqliteTrailStore::open_granted(db).map_err(|err| err.to_string())?;
    let installed = store.read_spec_artifacts().map_err(|err| err.to_string())?;
    if !installed.is_empty() {
        return Err(format!(
            "TRAIL_EXISTS: {} already holds a spec",
            trail.display()
        ));
    }
    Engine::new(
        spec,
        store,
        wall_clock(None)?,
        validators,
        (evaluators, send_gate),
    )
    .map_err(|err| err.to_string())
}

fn wall_clock(last_at_ms: Option<i64>) -> Result<ManualClock, String> {
    let grant = GrantIssuer::new(vec![PowerKind::Clock])
        .issue(PowerKind::Clock)
        .map_err(|err| err.to_string())?;
    let wall = ClockPower::from_grant(grant)
        .map_err(|err| err.to_string())?
        .now_utc_ms()
        .as_i64();
    let floor = last_at_ms.map_or(wall, |at| at.saturating_add(1));
    Ok(ManualClock::new(TimestampMs::new(wall.max(floor))))
}

fn files_for(path: &Path) -> Result<(FilesPower, String), String> {
    let missing = || format!("{} has no UTF-8 parent and file name", path.display());
    let root = path.parent().and_then(Path::to_str).ok_or_else(missing)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(missing)?;
    let kind = PowerKind::Files {
        root: root.to_owned(),
    };
    let grant = GrantIssuer::new(vec![kind.clone()])
        .issue(kind)
        .map_err(|err| err.to_string())?;
    let files = FilesPower::from_grant(grant).map_err(|err| err.to_string())?;
    Ok((files, name.to_owned()))
}

fn stdio_plugins(plugins: &[Stdio<'_>]) -> Result<Option<PluginSet>, String> {
    if plugins.is_empty() {
        return Ok(None);
    }
    let mut commands = BTreeMap::new();
    for plugin in plugins {
        let namespace = Namespace::new(plugin.namespace).map_err(|err| err.to_string())?;
        let args = plugin.args.iter().map(|arg| (*arg).to_owned()).collect();
        let command = AllowedCommand::new(plugin.exec, args).map_err(|err| err.to_string())?;
        commands.insert(namespace, command);
    }
    let kind = PowerKind::Process {
        allowed_execs: commands.values().cloned().collect(),
    };
    let grant = GrantIssuer::new(vec![kind.clone()])
        .issue(kind)
        .map_err(|err| err.to_string())?;
    let power = ProcessPower::from_grant(grant).map_err(|err| err.to_string())?;
    Ok(Some(PluginSet::new(&power, commands)))
}

#[must_use]
pub fn installation(scenarios: &[Value]) -> String {
    let tests: Vec<Value> = scenarios
        .iter()
        .map(|scenario| json!({ "scenario": scenario }))
        .collect();
    let spec = scenarios
        .first()
        .and_then(|scenario| scenario.get("spec"))
        .cloned()
        .unwrap_or(Value::Null);
    format!(
        r#"const spec = {spec};
const tests = {tests};
export const fixture = {{ config: (settings) => settings }};
export const declare = {{ type: "declare", v: 1, name: "fixture", capabilities: [], opens: [], fills: [], wraps: [] }};
export function call(frame) {{
  const answer = (value) => ({{ type: "answer", id: frame.id, value }});
  if (frame.point === "install:admit") return answer([]);
  if (frame.point === "install:spec") return answer(spec);
  if (frame.point === "install:pack") return answer([]);
  if (frame.point === "install:test") return answer(tests);
  return {{ type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point }};
}}
"#,
        tests = Value::from(tests)
    )
}

#[must_use]
pub fn bundle(name: &str, module: &str) -> String {
    let bundle = json!({
        "format": "telar.bundle/1",
        "name": name,
        "telarVersion": env!("CARGO_PKG_VERSION"),
        "module": module,
        "types": format!("declare const installation: any;\nexport {{ installation as {} }};\n", Value::from(name)),
    });
    format!("{bundle}\n")
}
