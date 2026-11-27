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
use std::sync::OnceLock;
use telar_core::protocol::{
    InstallationSpec, PatternMatcher, StoredInstallationSpec, is_identifier, parse_strict_json,
    spec_schema_value, validate_json_schema_with_patterns,
};
use telar_core::world::TimestampMs;
use telar_powers::files::FilesPower;

const DEFAULT_CLOCK_START: &str = "2026-01-01T00:00:00Z";
const SCENARIO_SCHEMA_JSON: &str =
    include_str!("../../../../../docs/design/telar.scenario.v1.schema.json");
static SCENARIO_SCHEMA: OnceLock<Value> = OnceLock::new();

fn is_scenario_id(v: &str) -> bool {
    let mut b = v.bytes();
    let ok = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    b.next().is_some_and(ok) && b.all(|c| ok(c) || matches!(c, b'/' | b'_' | b'.' | b'-'))
}

fn is_namespaced_kind(v: &str) -> bool {
    v.split_once('.')
        .is_some_and(|(a, b)| is_identifier(a) && is_identifier(b))
}

fn err_one(path: &str, msg: impl Into<String>) -> Vec<ValidationIssue> {
    vec![ValidationIssue::new(path, msg)]
}

pub fn load_scenario(
    files: &FilesPower,
    relative_path: &str,
) -> Result<LoadedScenario, Vec<ValidationIssue>> {
    let raw = files
        .read_to_string(relative_path)
        .map_err(|e| err_one("", e.to_string()))?;
    let base = Path::new(relative_path)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or("");
    load_scenario_from_str(&raw, Some(files), base)
}

pub fn load_scenario_from_str(
    raw: &str,
    files: Option<&FilesPower>,
    base_dir: &str,
) -> Result<LoadedScenario, Vec<ValidationIssue>> {
    let value = parse_strict_json(raw).map_err(|e| err_one("", e.to_string()))?;
    validate_scenario_shape(&value)?;
    let Some(obj) = value.as_object() else {
        return Err(err_one("", "expected scenario JSON object"));
    };
    let mut issues = Vec::new();
    let spec = load_spec_field(obj, files, base_dir, &mut issues);
    let world = parse_world(obj, &mut issues);
    let steps = obj
        .get("steps")
        .map_or_else(Vec::new, |s| parse_steps(s, spec.as_ref(), &mut issues));
    if !issues.is_empty() {
        return Err(issues);
    }
    let Some(spec) = spec else {
        return Err(err_one("spec", "spec admission failed"));
    };
    let stories = obj
        .get("stories")
        .and_then(Value::as_array)
        .map_or_default(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        });
    let get = |k| obj.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    Ok(LoadedScenario {
        id: get("id"),
        title: get("title"),
        stories,
        spec,
        config: obj.get("config").cloned(),
        world,
        steps,
    })
}

fn validate_scenario_shape(value: &Value) -> Result<(), Vec<ValidationIssue>> {
    let sc = if let Some(v) = SCENARIO_SCHEMA.get() {
        v
    } else {
        let p = parse_strict_json(SCENARIO_SCHEMA_JSON).map_err(|e| err_one("", e.to_string()))?;
        SCENARIO_SCHEMA.get_or_init(|| p)
    };
    let ext = [(
        "./telar.spec.v1.schema.json",
        spec_schema_value().map_err(|e| err_one("", e))?,
    )];
    let pats: [(&str, PatternMatcher); 2] = [
        ("^[a-z0-9][a-z0-9/_.-]*$", is_scenario_id),
        ("^[a-z][a-z0-9-]*\\.[a-z][a-z0-9-]*$", is_namespaced_kind),
    ];
    let errs = validate_json_schema_with_patterns(sc, &ext, &pats, value);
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
    let spec_value = match obj.get("spec")? {
        Value::String(rel) => {
            let loaded = match (files, join_relative_path(base_dir, rel)) {
                (None, _) => Err(String::from(
                    "cannot resolve relative spec path without FilesPower",
                )),
                (Some(_), None) => Err(format!("invalid relative spec path {rel:?}")),
                (Some(p), Some(r)) => p
                    .read_to_string(&r)
                    .map_err(|e| e.to_string())
                    .and_then(|t| parse_strict_json(&t).map_err(|e| e.to_string())),
            };
            loaded
                .map_err(|m| issues.push(ValidationIssue::new("spec", m)))
                .ok()?
        }
        v @ Value::Object(_) => v.clone(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) => return None,
    };
    StoredInstallationSpec::from_value(spec_value)
        .admit()
        .map_err(|ps| {
            issues.extend(
                ps.into_iter()
                    .map(|p| ValidationIssue::new(&join("spec", &p.path), p.message)),
            );
        })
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
    (!parts.is_empty())
        .then(|| parts.iter().collect::<PathBuf>())?
        .to_str()
        .map(ToOwned::to_owned)
}

fn notice(feature: String, reason: impl Into<String>) -> UnsupportedNotice {
    UnsupportedNotice {
        path: feature.clone(),
        feature,
        reason: reason.into(),
    }
}

fn parse_world(obj: &Map<String, Value>, issues: &mut Vec<ValidationIssue>) -> ScenarioWorld {
    let def =
        TimestampMs::parse_iso_utc(DEFAULT_CLOCK_START).unwrap_or_else(|_| TimestampMs::new(0));
    let Some(map) = obj.get("world").and_then(Value::as_object) else {
        return ScenarioWorld {
            clock_start: def,
            unsupported_fields: Vec::new(),
        };
    };
    let clock_start = map.get("clockStart").map_or(def, |raw| {
        raw.as_str()
            .and_then(|s| TimestampMs::parse_iso_utc(s).ok())
            .unwrap_or_else(|| {
                issues.push(ValidationIssue::new(
                    "world.clockStart",
                    "invalid UTC ISO-8601 timestamp",
                ));
                def
            })
    });
    let mut unsupported_fields = Vec::new();
    for key in ["checks", "actions", "seats"] {
        if map
            .get(key)
            .and_then(Value::as_object)
            .is_some_and(|m| !m.is_empty())
        {
            let f = format!("world.{key}");
            let r = format!("declarative {f} stubs are not implemented in T2");
            unsupported_fields.push(notice(f, r));
        }
    }
    if let Some(ext) = map.get("extensions").and_then(Value::as_object) {
        for key in ext.keys() {
            unsupported_fields.push(notice(
                format!("world.extensions.{key}"),
                "world extensions require a plugin (outside T2)",
            ));
        }
    }
    ScenarioWorld {
        clock_start,
        unsupported_fields,
    }
}
