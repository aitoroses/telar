mod steps;
mod types;

pub use self::types::{
    AwaitedCheckExpect, CountExpect, LoadedScenario, ResultExpect, ScenarioInput, ScenarioStep,
    ScenarioWorld, StepExpect, TrailExpect, TrailScope, UnsupportedNotice, ValidationIssue,
    WorldExpect,
};

use self::steps::{join, parse_steps};
use serde_json::{Map, Value};
use std::path::{Component, Path, PathBuf};
use telar_core::protocol::{
    InstallationSpec, StoredInstallationSpec, parse_strict_json, validate_json_schema,
};
use telar_core::world::TimestampMs;
use telar_powers::files::FilesPower;

const DEFAULT_CLOCK_START: &str = "2026-01-01T00:00:00Z";
const SCENARIO_SCHEMA_JSON: &str =
    include_str!("../../../../../docs/design/telar.scenario.v1.schema.json");
const SPEC_SCHEMA_JSON: &str = include_str!("../../../../../docs/design/telar.spec.v1.schema.json");

pub fn load_scenario(
    files: &FilesPower,
    relative_path: &str,
) -> Result<LoadedScenario, Vec<ValidationIssue>> {
    let raw = files
        .read_to_string(relative_path)
        .map_err(|err| vec![ValidationIssue::new("", err.to_string())])?;
    let base_dir = Path::new(relative_path)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or("");
    load_scenario_from_str(&raw, Some(files), base_dir)
}

pub fn load_scenario_from_str(
    raw: &str,
    files: Option<&FilesPower>,
    base_dir: &str,
) -> Result<LoadedScenario, Vec<ValidationIssue>> {
    let value =
        parse_strict_json(raw).map_err(|err| vec![ValidationIssue::new("", err.to_string())])?;
    validate_scenario_shape(&value)?;
    let Some(obj) = value.as_object() else {
        return Err(vec![ValidationIssue::new(
            "",
            "expected scenario JSON object",
        )]);
    };
    let mut issues = Vec::new();
    let spec = load_spec_field(obj, files, base_dir, &mut issues);
    let world = parse_world(obj, &mut issues);
    let steps = obj.get("steps").map_or_else(Vec::new, |raw_steps| {
        parse_steps(raw_steps, spec.as_ref(), &mut issues)
    });
    if !issues.is_empty() {
        return Err(issues);
    }
    let Some(spec) = spec else {
        return Err(vec![ValidationIssue::new("spec", "spec admission failed")]);
    };
    let id = str_field(obj, "id");
    let title = str_field(obj, "title");
    let stories = obj
        .get("stories")
        .and_then(Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        });
    Ok(LoadedScenario {
        id,
        title,
        stories,
        spec,
        config: obj.get("config").cloned(),
        world,
        steps,
    })
}

fn str_field(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn validate_scenario_shape(value: &Value) -> Result<(), Vec<ValidationIssue>> {
    let scenario_schema = parse_strict_json(SCENARIO_SCHEMA_JSON)
        .map_err(|err| vec![ValidationIssue::new("", err.to_string())])?;
    let spec_schema = parse_strict_json(SPEC_SCHEMA_JSON)
        .map_err(|err| vec![ValidationIssue::new("", err.to_string())])?;
    let externals = [("./telar.spec.v1.schema.json", &spec_schema)];
    let errs = validate_json_schema(&scenario_schema, &externals, value);
    if errs.is_empty() {
        return Ok(());
    }
    Err(errs
        .into_iter()
        .map(|e| ValidationIssue::new(&e.path, e.message))
        .collect())
}

fn load_spec_field(
    obj: &Map<String, Value>,
    files: Option<&FilesPower>,
    base_dir: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Option<InstallationSpec> {
    let raw = obj.get("spec")?;
    let spec_value = match raw {
        Value::String(rel) => load_spec_from_path(rel, files, base_dir, issues)?,
        Value::Object(_) => raw.clone(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) => return None,
    };
    match StoredInstallationSpec::from_value(spec_value).admit() {
        Ok(spec) => Some(spec),
        Err(problems) => {
            for problem in problems {
                issues.push(ValidationIssue::new(
                    &join("spec", &problem.path),
                    problem.message,
                ));
            }
            None
        }
    }
}

fn load_spec_from_path(
    rel: &str,
    files: Option<&FilesPower>,
    base_dir: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Option<Value> {
    let Some(power) = files else {
        issues.push(ValidationIssue::new(
            "spec",
            "cannot resolve relative spec path without FilesPower",
        ));
        return None;
    };
    let Some(resolved) = join_relative_path(base_dir, rel) else {
        issues.push(ValidationIssue::new(
            "spec",
            format!("invalid relative spec path {rel:?}"),
        ));
        return None;
    };
    let raw = power
        .read_to_string(&resolved)
        .map_err(|e| e.to_string())
        .and_then(|t| parse_strict_json(&t).map_err(|e| e.to_string()));
    raw.map_err(|msg| issues.push(ValidationIssue::new("spec", msg)))
        .ok()
}

fn join_relative_path(base_dir: &str, rel: &str) -> Option<String> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for comp in Path::new(base_dir)
        .components()
        .chain(rel_path.components())
    {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => parts.push(seg.to_str()?.to_owned()),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined: PathBuf = parts.iter().collect();
    joined.to_str().map(ToOwned::to_owned)
}

fn parse_world(obj: &Map<String, Value>, issues: &mut Vec<ValidationIssue>) -> ScenarioWorld {
    let default_start =
        TimestampMs::parse_iso_utc(DEFAULT_CLOCK_START).unwrap_or_else(|_err| TimestampMs::new(0));
    let Some(map) = obj.get("world").and_then(Value::as_object) else {
        return ScenarioWorld {
            clock_start: default_start,
            unsupported_fields: Vec::new(),
        };
    };
    let clock_start = map.get("clockStart").map_or(default_start, |raw| {
        raw.as_str()
            .and_then(|s| TimestampMs::parse_iso_utc(s).ok())
            .unwrap_or_else(|| {
                issues.push(ValidationIssue::new(
                    "world.clockStart",
                    "invalid UTC ISO-8601 timestamp",
                ));
                default_start
            })
    });
    let mut unsupported_fields = Vec::new();
    for key in ["checks", "actions", "seats"] {
        if map
            .get(key)
            .and_then(Value::as_object)
            .is_some_and(|inner| !inner.is_empty())
        {
            unsupported_fields.push(UnsupportedNotice {
                path: format!("world.{key}"),
                feature: format!("world.{key}"),
                reason: format!("declarative world.{key} stubs are not implemented in T2"),
            });
        }
    }
    if let Some(ext) = map.get("extensions").and_then(Value::as_object) {
        for key in ext.keys() {
            unsupported_fields.push(UnsupportedNotice {
                path: format!("world.extensions.{key}"),
                feature: format!("world.extensions.{key}"),
                reason: String::from("world extensions require a plugin (outside T2)"),
            });
        }
    }
    ScenarioWorld {
        clock_start,
        unsupported_fields,
    }
}
