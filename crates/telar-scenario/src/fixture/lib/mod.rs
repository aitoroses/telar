use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use telar_core::protocol::{Namespace, ValidatorRegistry};
use telar_core::world::{AllowedCommand, EvaluatorRegistry, GrantIssuer, PowerKind};
use telar_powers::files::FilesPower;
use telar_powers::process::ProcessPower;

use crate::loader::load_scenario;
use crate::plugin::PluginSet;
use crate::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

/// A stdio plugin for one namespace: the executable and its arguments.
#[derive(Debug)]
pub struct Stdio<'a> {
    pub namespace: &'a str,
    pub exec: &'a str,
    pub args: &'a [&'a str],
}

/// Runs one scenario file with telar/std's validators and evaluators and the given stdio plugins.
///
/// With `trail`, the run persists to that SQLite file.
///
/// # Errors
///
/// Returns why a path or plugin could not be granted.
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

/// Runs one scenario file into `trail` and requires it to pass, for tests that only need the trail.
///
/// # Errors
///
/// Returns the outcome when the scenario does not pass, or why it could not run.
pub fn write_trail(scenario: &Path, trail: &Path, plugins: &[Stdio<'_>]) -> Result<(), String> {
    let outcome = run(scenario, Some(trail), plugins)?;
    if matches!(outcome, ScenarioOutcome::Passed { .. }) {
        Ok(())
    } else {
        Err(format!("{} did not pass: {outcome:?}", scenario.display()))
    }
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

/// The source of an installation module named `fixture` whose `install:test` returns `scenarios`.
///
/// Its spec is the first scenario's inline spec. Write it as `installation.mjs` and run
/// `telar init ./installation.mjs`; `telar test` then runs the scenarios.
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
