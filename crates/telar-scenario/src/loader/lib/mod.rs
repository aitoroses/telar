mod steps;
mod types;

pub use self::types::{
    AwaitedCheckExpect, CountExpect, LoadedScenario, ResultExpect, ScenarioInput, ScenarioStep,
    ScenarioWorld, StepExpect, TrailExpect, TrailScope, UnsupportedNotice, ValidationIssue,
    WorldExpect,
};

use self::steps::{check_unknown_keys, is_namespaced_kind, join, parse_steps};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use telar_core::protocol::{InstallationSpec, StoredInstallationSpec, parse_strict_json};
use telar_core::world::TimestampMs;
use telar_powers::files::FilesPower;

const DEFAULT_CLOCK_START: &str = "2026-01-01T00:00:00Z";

const TOP_KEYS: &[&str] = &[
    "format", "id", "title", "stories", "spec", "config", "world", "steps",
];

const WORLD_KEYS: &[&str] = &["clockStart", "checks", "actions", "seats", "extensions"];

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
    let Some(obj) = value.as_object() else {
        return Err(vec![ValidationIssue::new(
            "",
            "expected scenario JSON object",
        )]);
    };
    let mut issues = Vec::new();
    check_unknown_keys(obj, TOP_KEYS, "", &mut issues);
    check_format(obj, &mut issues);
    let id = parse_scenario_id(obj, &mut issues);
    let title = parse_title(obj, &mut issues);
    let stories = parse_stories(obj, &mut issues);
    let spec = load_spec_field(obj, files, base_dir, &mut issues);
    let has_config = check_config_field(obj, &mut issues);
    let world = parse_world(obj, &mut issues);
    let steps = if let Some(raw_steps) = obj.get("steps") {
        parse_steps(raw_steps, spec.as_ref(), &mut issues)
    } else {
        issues.push(ValidationIssue::new("steps", "missing required steps"));
        Vec::new()
    };
    if !issues.is_empty() {
        return Err(issues);
    }
    let Some(spec) = spec else {
        return Err(vec![ValidationIssue::new("spec", "spec admission failed")]);
    };
    Ok(LoadedScenario {
        id: id.unwrap_or_default(),
        title: title.unwrap_or_default(),
        stories,
        spec,
        has_config,
        world,
        steps,
    })
}

fn check_format(obj: &Map<String, Value>, issues: &mut Vec<ValidationIssue>) {
    if obj.get("format").and_then(Value::as_str) != Some("telar.scenario/1") {
        issues.push(ValidationIssue::new(
            "format",
            "format must be \"telar.scenario/1\"",
        ));
    }
}

fn is_scenario_id(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes.all(|b| {
        b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'/' | b'_' | b'.' | b'-')
    })
}

fn parse_scenario_id(
    obj: &Map<String, Value>,
    issues: &mut Vec<ValidationIssue>,
) -> Option<String> {
    match obj.get("id").and_then(Value::as_str) {
        Some(s) if is_scenario_id(s) => Some(s.to_owned()),
        _ => {
            issues.push(ValidationIssue::new(
                "id",
                "id must match ^[a-z0-9][a-z0-9/_.-]*$",
            ));
            None
        }
    }
}

fn parse_title(obj: &Map<String, Value>, issues: &mut Vec<ValidationIssue>) -> Option<String> {
    match obj.get("title").and_then(Value::as_str) {
        Some(s) if !s.is_empty() => Some(s.to_owned()),
        _ => {
            issues.push(ValidationIssue::new("title", "expected non-empty string"));
            None
        }
    }
}

fn parse_stories(obj: &Map<String, Value>, issues: &mut Vec<ValidationIssue>) -> Vec<String> {
    let Some(raw) = obj.get("stories") else {
        return Vec::new();
    };
    let Some(arr) = raw.as_array() else {
        issues.push(ValidationIssue::new("stories", "expected array"));
        return Vec::new();
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let spath = format!("stories[{idx}]");
        match item.as_str() {
            Some(s) if !s.is_empty() && seen.insert(s.to_owned()) => out.push(s.to_owned()),
            Some(s) if !s.is_empty() => {
                issues.push(ValidationIssue::new(
                    &spath,
                    format!("duplicate story {s:?}"),
                ));
            }
            _ => issues.push(ValidationIssue::new(&spath, "expected non-empty string")),
        }
    }
    out
}

fn load_spec_field(
    obj: &Map<String, Value>,
    files: Option<&FilesPower>,
    base_dir: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Option<InstallationSpec> {
    let Some(raw) = obj.get("spec") else {
        issues.push(ValidationIssue::new("spec", "missing required spec"));
        return None;
    };
    let spec_value = match raw {
        Value::String(rel) if !rel.is_empty() => load_spec_from_path(rel, files, base_dir, issues)?,
        Value::Object(_) => raw.clone(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            issues.push(ValidationIssue::new(
                "spec",
                "spec must be a relative path string or inline object",
            ));
            return None;
        }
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
    let raw = match power.read_to_string(&resolved) {
        Ok(text) => text,
        Err(err) => {
            issues.push(ValidationIssue::new("spec", err.to_string()));
            return None;
        }
    };
    match parse_strict_json(&raw) {
        Ok(val) => Some(val),
        Err(err) => {
            issues.push(ValidationIssue::new("spec", err.to_string()));
            None
        }
    }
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

fn check_config_field(obj: &Map<String, Value>, issues: &mut Vec<ValidationIssue>) -> bool {
    let Some(raw) = obj.get("config") else {
        return false;
    };
    match raw {
        Value::String(s) if !s.is_empty() => true,
        Value::Object(_) => true,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            issues.push(ValidationIssue::new(
                "config",
                "config must be a non-empty path or object",
            ));
            true
        }
    }
}

fn parse_world(obj: &Map<String, Value>, issues: &mut Vec<ValidationIssue>) -> ScenarioWorld {
    let default_start =
        TimestampMs::parse_iso_utc(DEFAULT_CLOCK_START).unwrap_or_else(|_err| TimestampMs::new(0));
    let Some(raw) = obj.get("world") else {
        return ScenarioWorld {
            clock_start: default_start,
            unsupported_fields: Vec::new(),
        };
    };
    let Some(map) = raw.as_object() else {
        issues.push(ValidationIssue::new("world", "expected world object"));
        return ScenarioWorld {
            clock_start: default_start,
            unsupported_fields: Vec::new(),
        };
    };
    check_unknown_keys(map, WORLD_KEYS, "world", issues);
    let clock_start = parse_clock_start(map, default_start, issues);
    let mut unsupported_fields = Vec::new();
    check_unsupported_world_map(map, "checks", &mut unsupported_fields, issues);
    check_unsupported_world_map(map, "actions", &mut unsupported_fields, issues);
    check_unsupported_world_map(map, "seats", &mut unsupported_fields, issues);
    check_world_extensions(map, &mut unsupported_fields, issues);
    ScenarioWorld {
        clock_start,
        unsupported_fields,
    }
}

fn parse_clock_start(
    map: &Map<String, Value>,
    default_start: TimestampMs,
    issues: &mut Vec<ValidationIssue>,
) -> TimestampMs {
    let Some(raw) = map.get("clockStart") else {
        return default_start;
    };
    raw.as_str()
        .and_then(|s| TimestampMs::parse_iso_utc(s).ok())
        .unwrap_or_else(|| {
            issues.push(ValidationIssue::new(
                "world.clockStart",
                "invalid UTC ISO-8601 timestamp",
            ));
            default_start
        })
}

fn check_unsupported_world_map(
    map: &Map<String, Value>,
    key: &str,
    unsupported: &mut Vec<UnsupportedNotice>,
    issues: &mut Vec<ValidationIssue>,
) {
    let Some(raw) = map.get(key) else {
        return;
    };
    let wpath = format!("world.{key}");
    let Some(inner) = raw.as_object() else {
        issues.push(ValidationIssue::new(&wpath, "expected object"));
        return;
    };
    if !inner.is_empty() {
        unsupported.push(UnsupportedNotice {
            path: wpath,
            feature: format!("world.{key}"),
            reason: format!("declarative world.{key} stubs are not implemented in T2"),
        });
    }
}

fn check_world_extensions(
    map: &Map<String, Value>,
    unsupported: &mut Vec<UnsupportedNotice>,
    issues: &mut Vec<ValidationIssue>,
) {
    let Some(raw) = map.get("extensions") else {
        return;
    };
    let Some(inner) = raw.as_object() else {
        issues.push(ValidationIssue::new("world.extensions", "expected object"));
        return;
    };
    for key in inner.keys() {
        let epath = format!("world.extensions.{key}");
        if is_namespaced_kind(key) {
            unsupported.push(UnsupportedNotice {
                path: epath,
                feature: format!("world.extensions.{key}"),
                reason: String::from("world extensions require a plugin (outside T2)"),
            });
        } else {
            issues.push(ValidationIssue::new(
                &epath,
                "extension key must match <namespace>.<name>",
            ));
        }
    }
}
