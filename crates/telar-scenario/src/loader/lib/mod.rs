mod steps;
mod types;

pub use self::types::{
    ActionStub, AwaitedCheckExpect, CountExpect, DebtExpect, FieldProblemExpect,
    InstructionFieldExpect, InstructionsExpect, LoadedScenario, NetworkStub, ProcessStub,
    ResultExpect, RoleDebts, ScenarioInput, ScenarioSeatBinding, ScenarioStep, ScenarioWaitTarget,
    ScenarioWorld, ScriptedSeatReply, SeatDebtExpect, StepBind, StepExpect, TrailExpect,
    TrailScope, UnsupportedNotice, ValidationIssue, ViewExpect, WorldExpect,
};

use self::steps::{extract_data_map, join, parse_live_input, parse_steps};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use telar_core::protocol::{
    ActionId, ExactJson, InstallationSpec, JsonInteger, PatternMatcher, RoleName, SchemaName,
    StoredInstallationSpec, is_identifier, parse_exact_json, spec_schema_value,
    validate_json_schema_with_patterns, value_content_hash,
};
use telar_core::world::{HttpMethod, NetworkScheme, TimestampMs};
use telar_powers::files::FilesPower;

const DEFAULT_CLOCK_START: &str = "2026-01-01T00:00:00Z";
const SCENARIO_SCHEMA_JSON: &str =
    include_str!("../../../../../docs/design/telar.scenario.v1.schema.json");
static SCENARIO_SCHEMA: OnceLock<ExactJson> = OnceLock::new();
static LIVE_INPUT_SCHEMA: OnceLock<ExactJson> = OnceLock::new();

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

fn notice(feature: String, reason: impl Into<String>) -> UnsupportedNotice {
    UnsupportedNotice {
        path: feature.clone(),
        feature,
        reason: reason.into(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LiveInput(ScenarioInput);

impl LiveInput {
    pub fn parse(raw: &ExactJson, path: &str) -> Result<Self, Vec<ValidationIssue>> {
        validate_live_shape(raw, path)?;
        parse_live_input(raw, path).map(Self)
    }

    #[must_use]
    pub const fn input(&self) -> &ScenarioInput {
        &self.0
    }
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

fn join_prefix(prefix: &str, path: &str) -> String {
    if path.is_empty() {
        prefix.to_owned()
    } else if path.starts_with('[') {
        format!("{prefix}{path}")
    } else {
        format!("{prefix}.{path}")
    }
}

type SpecSlot = Arc<Mutex<Option<InstallationSpec>>>;
type SpecCacheMap = HashMap<[u8; 32], SpecSlot>;

#[derive(Debug, Default)]
pub struct SpecAdmissionCache {
    by_hash: Mutex<SpecCacheMap>,
}

impl SpecAdmissionCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn slot(&self, key: [u8; 32]) -> SpecSlot {
        let mut slots = self.by_hash.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(slots.entry(key).or_default())
    }

    fn get(&self, key: [u8; 32]) -> Option<InstallationSpec> {
        self.slot(key)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

const ADMITTED_SPEC_PATH: &str = "cached.json";

pub fn load_pack_scenario(
    mut scenario: serde_json::Map<String, Value>,
    spec: &InstallationSpec,
    config: &Value,
) -> Result<LoadedScenario, Vec<ValidationIssue>> {
    scenario.insert(
        String::from("spec"),
        Value::String(String::from(ADMITTED_SPEC_PATH)),
    );
    scenario.insert(String::from("config"), config.clone());
    let value = ExactJson::from_value(&Value::Object(scenario))
        .map_err(|e| err_one(e.path(), e.detail()))?;
    validate_scenario_shape(&value)?;
    finish_loaded_scenario(&value, Some(spec.clone()), (None, ""), None, Vec::new())
}

fn validate_with_cached_spec(
    obj: &BTreeMap<String, ExactJson>,
) -> Result<(), Vec<ValidationIssue>> {
    let mut shallow = BTreeMap::new();
    for (k, v) in obj {
        let entry = if k == "spec" {
            ExactJson::String(String::from(ADMITTED_SPEC_PATH))
        } else {
            v.clone()
        };
        shallow.insert(k.clone(), entry);
    }
    validate_scenario_shape(&ExactJson::Object(shallow))
}

pub fn load_scenario_from_str(
    raw: &str,
    files: Option<&FilesPower>,
    base_dir: &str,
) -> Result<LoadedScenario, Vec<ValidationIssue>> {
    let value = parse_exact_json(raw).map_err(|e| err_one(e.path(), e.detail()))?;
    load_scenario_exact(&value, files, base_dir, None)
}

pub fn load_scenario_from_value_cached(
    raw: &Value,
    cache: &SpecAdmissionCache,
) -> Result<LoadedScenario, Vec<ValidationIssue>> {
    if let Some(obj) = raw.as_object()
        && let Some(spec_val @ Value::Object(_)) = obj.get("spec")
    {
        let shallow = exact_without_inline_spec(obj)?;
        let shape = validate_scenario_shape(&shallow);
        let slot = cache.slot(value_content_hash(spec_val));
        let mut issues = Vec::new();
        let spec = {
            let mut cached = slot.lock().unwrap_or_else(PoisonError::into_inner);
            let fresh = cached
                .is_none()
                .then(|| ExactJson::from_value(spec_val))
                .transpose()
                .map_err(|e| err_one(&join_prefix("spec", e.path()), e.detail()))?;
            shape?;
            if let Some(exact) = fresh {
                *cached = admit_spec_exact(exact, "spec", &mut issues);
            }
            cached.clone()
        };
        return finish_loaded_scenario(&shallow, spec, (None, ""), Some(cache), issues);
    }
    let value = ExactJson::from_value(raw).map_err(|e| err_one(e.path(), e.detail()))?;
    load_scenario_exact(&value, None, "", Some(cache))
}

fn exact_without_inline_spec(
    obj: &serde_json::Map<String, Value>,
) -> Result<ExactJson, Vec<ValidationIssue>> {
    let mut out = BTreeMap::new();
    for (k, v) in obj {
        let exact = if k == "spec" {
            ExactJson::String(String::from(ADMITTED_SPEC_PATH))
        } else {
            ExactJson::from_value(v).map_err(|e| err_one(&join_prefix(k, e.path()), e.detail()))?
        };
        out.insert(k.clone(), exact);
    }
    Ok(ExactJson::Object(out))
}

fn admit_spec_exact(
    spec_exact: ExactJson,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Option<InstallationSpec> {
    StoredInstallationSpec::from_exact(spec_exact)
        .admit()
        .map_err(|ps| {
            issues.extend(
                ps.into_iter().map(|p| {
                    ValidationIssue::coded(&join(path, &p.path), p.kind.code(), p.message)
                }),
            );
        })
        .ok()
}

fn load_scenario_exact(
    value: &ExactJson,
    files: Option<&FilesPower>,
    base_dir: &str,
    cache: Option<&SpecAdmissionCache>,
) -> Result<LoadedScenario, Vec<ValidationIssue>> {
    let cached_spec = cache.and_then(|spec_cache| {
        let spec_obj = value.as_object()?.get("spec")?;
        matches!(spec_obj, ExactJson::Object(_))
            .then(|| spec_cache.get(spec_obj.content_hash()))
            .flatten()
    });
    if cached_spec.is_some()
        && let Some(obj) = value.as_object()
    {
        validate_with_cached_spec(obj)?;
    } else {
        validate_scenario_shape(value)?;
    }
    let Some(obj) = value.as_object() else {
        return Err(err_one("", "expected scenario JSON object"));
    };
    let mut issues = Vec::new();
    let spec = cached_spec.or_else(|| load_spec_field(obj, files, base_dir, cache, &mut issues));
    finish_loaded_scenario(value, spec, (files, base_dir), cache, issues)
}

fn finish_loaded_scenario(
    value: &ExactJson,
    spec: Option<InstallationSpec>,
    (files, base_dir): (Option<&FilesPower>, &str),
    cache: Option<&SpecAdmissionCache>,
    mut issues: Vec<ValidationIssue>,
) -> Result<LoadedScenario, Vec<ValidationIssue>> {
    let Some(obj) = value.as_object() else {
        return Err(err_one("", "expected scenario JSON object"));
    };
    let config = load_config_field(obj, files, base_dir, &mut issues);
    let (steps, case_aliases) = obj.get("steps").map_or_else(
        || (Vec::new(), BTreeSet::new()),
        |s| {
            parse_steps(
                s,
                (spec.as_ref(), (files, base_dir), config.as_ref()),
                cache,
                &mut issues,
            )
        },
    );
    let world = parse_world(obj, spec.as_ref(), &case_aliases, &mut issues);
    if !issues.is_empty() {
        return Err(issues);
    }
    let Some(spec) = spec else {
        return Err(err_one("spec", "spec admission failed"));
    };
    Ok(build_loaded_scenario(obj, spec, config, world, steps))
}

fn build_loaded_scenario(
    obj: &BTreeMap<String, ExactJson>,
    spec: InstallationSpec,
    config: Option<Value>,
    world: ScenarioWorld,
    steps: Vec<ScenarioStep>,
) -> LoadedScenario {
    let stories = obj
        .get("stories")
        .and_then(ExactJson::as_array)
        .map_or_default(|a| {
            a.iter()
                .filter_map(ExactJson::as_str)
                .map(String::from)
                .collect()
        });
    let str_at = |k| {
        obj.get(k)
            .and_then(ExactJson::as_str)
            .unwrap_or("")
            .to_owned()
    };
    LoadedScenario {
        id: str_at("id"),
        title: str_at("title"),
        stories,
        spec,
        config,
        world,
        steps,
    }
}

fn scenario_schema() -> Result<&'static ExactJson, Vec<ValidationIssue>> {
    if let Some(v) = SCENARIO_SCHEMA.get() {
        return Ok(v);
    }
    let p = parse_exact_json(SCENARIO_SCHEMA_JSON).map_err(|e| err_one("", e.to_string()))?;
    Ok(SCENARIO_SCHEMA.get_or_init(|| p))
}

fn validate_scenario_shape(value: &ExactJson) -> Result<(), Vec<ValidationIssue>> {
    validate_against(scenario_schema()?, value, "")
}

fn validate_live_shape(value: &ExactJson, path: &str) -> Result<(), Vec<ValidationIssue>> {
    let sc = if let Some(v) = LIVE_INPUT_SCHEMA.get() {
        v
    } else {
        let mut defs = scenario_schema()?
            .get("$defs")
            .cloned()
            .ok_or_else(|| err_one("", "scenario schema has no $defs"))?;
        make_alias_optional(&mut defs);
        let root = BTreeMap::from([
            (String::from("$defs"), defs),
            (
                String::from("$ref"),
                ExactJson::String(String::from("#/$defs/input")),
            ),
        ]);
        LIVE_INPUT_SCHEMA.get_or_init(|| ExactJson::Object(root))
    };
    validate_against(sc, value, path)
}

fn make_alias_optional(schema: &mut ExactJson) {
    match schema {
        ExactJson::Object(map) => {
            for (key, value) in map.iter_mut() {
                if let (true, ExactJson::Array(required)) = (key == "required", &mut *value) {
                    required.retain(|r| r.as_str() != Some("as"));
                } else {
                    make_alias_optional(value);
                }
            }
        }
        ExactJson::Array(items) => items.iter_mut().for_each(make_alias_optional),
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::String(_) => {}
    }
}

fn validate_against(
    sc: &ExactJson,
    value: &ExactJson,
    path: &str,
) -> Result<(), Vec<ValidationIssue>> {
    let spec_sc = spec_schema_value().map_err(|e| err_one("", e))?;
    let ext = [("./telar.spec.v1.schema.json", spec_sc)];
    let patterns: [(&str, PatternMatcher); 3] = [
        ("^[a-z0-9][a-z0-9/_.-]*$", is_scenario_id),
        ("^[a-z][a-z0-9-]*\\.[a-z][a-z0-9-]*$", is_namespaced_kind),
        (
            "^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\\.[0-9]{3}Z$",
            |v| TimestampMs::parse_canonical_iso_utc(v).is_ok(),
        ),
    ];
    let errs = validate_json_schema_with_patterns(sc, &ext, &patterns, value);
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs
            .into_iter()
            .map(|e| {
                let at = if e.path.is_empty() {
                    path.to_owned()
                } else {
                    join(path, &e.path)
                };
                ValidationIssue::new(&at, e.message)
            })
            .collect())
    }
}

fn load_config_field(
    obj: &BTreeMap<String, ExactJson>,
    files: Option<&FilesPower>,
    base_dir: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Option<Value> {
    match obj.get("config")? {
        ExactJson::String(rel) => {
            let loaded = match (files, join_relative_path(base_dir, rel)) {
                (None, _) => Err((
                    String::new(),
                    String::from("cannot resolve relative config path without FilesPower"),
                )),
                (Some(_), None) => Err((
                    String::new(),
                    format!("invalid relative config path {rel:?}"),
                )),
                (Some(p), Some(r)) => p
                    .read_to_string(&r)
                    .map_err(|e| (String::new(), e.to_string()))
                    .and_then(|t| {
                        parse_exact_json(&t).map_err(|e| (e.path().to_owned(), e.detail()))
                    }),
            };
            let exact = loaded
                .map_err(|(sub, m)| {
                    issues.push(ValidationIssue::new(&join_prefix("config", &sub), m));
                })
                .ok()?;
            if exact.as_object().is_none() {
                issues.push(ValidationIssue::new(
                    "config",
                    "relative config file must contain a JSON object",
                ));
                return None;
            }
            Some(exact.to_value())
        }
        v @ ExactJson::Object(_) => Some(v.to_value()),
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::Array(_) => None,
    }
}

fn load_spec_field(
    obj: &BTreeMap<String, ExactJson>,
    files: Option<&FilesPower>,
    base_dir: &str,
    cache: Option<&SpecAdmissionCache>,
    issues: &mut Vec<ValidationIssue>,
) -> Option<InstallationSpec> {
    admit_spec_value((obj.get("spec")?, "spec"), (files, base_dir), cache, issues)
}

fn load_relative_spec(
    rel: &str,
    path: &str,
    (files, base_dir): (Option<&FilesPower>, &str),
    issues: &mut Vec<ValidationIssue>,
) -> Option<ExactJson> {
    let loaded = match (files, join_relative_path(base_dir, rel)) {
        (None, _) => Err((
            String::new(),
            String::from("cannot resolve relative spec path without FilesPower"),
        )),
        (Some(_), None) => Err((String::new(), format!("invalid relative spec path {rel:?}"))),
        (Some(p), Some(r)) => p
            .read_to_string(&r)
            .map_err(|e| (String::new(), e.to_string()))
            .and_then(|t| parse_exact_json(&t).map_err(|e| (e.path().to_owned(), e.detail()))),
    };
    loaded
        .map_err(|(sub, m)| {
            issues.push(ValidationIssue::new(&join_prefix(path, &sub), m));
        })
        .ok()
}

pub(super) fn admit_spec_value(
    (raw, path): (&ExactJson, &str),
    source: (Option<&FilesPower>, &str),
    cache: Option<&SpecAdmissionCache>,
    issues: &mut Vec<ValidationIssue>,
) -> Option<InstallationSpec> {
    match raw {
        ExactJson::String(rel) => {
            let exact = load_relative_spec(rel, path, source, issues)?;
            admit_spec_exact(exact, path, issues)
        }
        v @ ExactJson::Object(_) => {
            let Some(cache) = cache else {
                return admit_spec_exact(v.clone(), path, issues);
            };
            let slot = cache.slot(v.content_hash());
            let mut cached = slot.lock().unwrap_or_else(PoisonError::into_inner);
            if cached.is_none() {
                *cached = admit_spec_exact(v.clone(), path, issues);
            }
            cached.clone()
        }
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::Array(_) => None,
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
    (!parts.is_empty())
        .then(|| parts.iter().collect::<PathBuf>())?
        .to_str()
        .map(ToOwned::to_owned)
}

fn parse_world(
    obj: &BTreeMap<String, ExactJson>,
    spec: Option<&InstallationSpec>,
    case_aliases: &BTreeSet<String>,
    issues: &mut Vec<ValidationIssue>,
) -> ScenarioWorld {
    let def =
        TimestampMs::parse_iso_utc(DEFAULT_CLOCK_START).unwrap_or_else(|_| TimestampMs::new(0));
    let Some(map) = obj.get("world").and_then(ExactJson::as_object) else {
        return ScenarioWorld {
            clock_start: def,
            seats: BTreeMap::new(),
            actions: BTreeMap::new(),
            network: Vec::new(),
            process: None,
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
    let seats = map
        .get("seats")
        .and_then(ExactJson::as_object)
        .map_or_default(|m| parse_world_seats(m, spec, case_aliases, issues));
    let actions = map
        .get("actions")
        .and_then(ExactJson::as_object)
        .map_or_default(|m| parse_world_actions(m, spec, issues));
    let network = map
        .get("network")
        .and_then(ExactJson::as_array)
        .map_or_default(|items| parse_world_network(items, issues));
    let process = map
        .get("process")
        .and_then(ExactJson::as_array)
        .map(|items| items.iter().filter_map(parse_process_stub).collect());
    ScenarioWorld {
        clock_start,
        seats,
        actions,
        network,
        process,
        unsupported_fields: world_notices(map),
    }
}

fn parse_process_stub(item: &ExactJson) -> Option<ProcessStub> {
    let obj = item.as_object()?;
    let text = |key: &str| {
        obj.get(key)
            .and_then(ExactJson::as_str)
            .map(ToOwned::to_owned)
    };
    let args = obj.get("args").and_then(ExactJson::as_array).map(|list| {
        list.iter()
            .filter_map(ExactJson::as_str)
            .map(ToOwned::to_owned)
            .collect()
    });
    let exit_code = obj
        .get("exitCode")
        .and_then(JsonInteger::from_exact)
        .map_or(Some(0), |n| i32::try_from(n.as_i64()).ok())?;
    Some(ProcessStub {
        executable: text("executable")?,
        args,
        stdin: text("stdin"),
        exit_code,
        stdout: text("stdout")?,
        stderr: text("stderr").unwrap_or_default(),
    })
}

fn world_notices(map: &BTreeMap<String, ExactJson>) -> Vec<UnsupportedNotice> {
    let mut unsup = Vec::new();
    if map
        .get("checks")
        .and_then(ExactJson::as_object)
        .is_some_and(|m| !m.is_empty())
    {
        unsup.push(notice(
            String::from("world.checks"),
            "declarative world.checks stubs are not implemented yet",
        ));
    }
    if let Some(ext) = map.get("extensions").and_then(ExactJson::as_object) {
        for key in ext.keys() {
            unsup.push(notice(
                format!("world.extensions.{key}"),
                "world extensions require a plugin",
            ));
        }
    }
    unsup
}

fn parse_world_network(items: &[ExactJson], issues: &mut Vec<ValidationIssue>) -> Vec<NetworkStub> {
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let base = format!("world.network[{idx}]");
        if let Some(stub) = parse_network_stub(item, &base, issues) {
            out.push(stub);
        }
    }
    out
}

fn parse_network_stub(
    item: &ExactJson,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Option<NetworkStub> {
    let obj = item.as_object()?;
    let scheme = obj
        .get("scheme")
        .and_then(ExactJson::as_str)
        .and_then(NetworkScheme::parse);
    let authority = obj
        .get("authority")
        .and_then(ExactJson::as_str)
        .map(ToOwned::to_owned);
    let Some(method) = obj
        .get("method")
        .and_then(ExactJson::as_str)
        .and_then(HttpMethod::parse)
    else {
        issues.push(ValidationIssue::new(
            &join(path, "method"),
            "invalid HTTP method",
        ));
        return None;
    };
    let path_val = obj.get("path").and_then(ExactJson::as_str)?.to_owned();
    let status = obj
        .get("status")
        .and_then(JsonInteger::from_exact)
        .and_then(|n| u16::try_from(n.as_i64()).ok())?;
    let body = match obj.get("body")? {
        ExactJson::String(text) => text.clone(),
        other @ (ExactJson::Null
        | ExactJson::Bool(_)
        | ExactJson::Number(_)
        | ExactJson::Array(_)
        | ExactJson::Object(_)) => other.to_json_string(),
    };
    Some(NetworkStub {
        scheme,
        authority,
        method,
        path: path_val,
        status,
        body,
    })
}

fn parse_world_actions(
    map: &BTreeMap<String, ExactJson>,
    spec: Option<&InstallationSpec>,
    issues: &mut Vec<ValidationIssue>,
) -> BTreeMap<ActionId, ActionStub> {
    let mut out = BTreeMap::new();
    for (raw_id, raw_stub) in map {
        let path = format!("world.actions.{raw_id}");
        let Ok(id) = ActionId::new(raw_id) else {
            issues.push(ValidationIssue::new(&path, "invalid action identifier"));
            continue;
        };
        if spec.is_some_and(|s| !s.cases().actions().contains_key(&id)) {
            issues.push(ValidationIssue::new(&path, format!("unknown action {id}")));
            continue;
        }
        let stub = raw_stub.as_object();
        let field = |key: &str| stub.and_then(|o| o.get(key));
        let by_args = field("byArgs")
            .and_then(ExactJson::as_array)
            .map_or_default(|items| {
                items
                    .iter()
                    .filter_map(ExactJson::as_object)
                    .filter_map(|o| Some((o.get("match")?.to_value(), o.get("returns")?.clone())))
                    .collect()
            });
        out.insert(
            id,
            ActionStub {
                returns: field("returns").cloned(),
                returns_sequence: field("returnsSequence")
                    .and_then(ExactJson::as_array)
                    .map_or_default(<[ExactJson]>::to_vec),
                by_args,
            },
        );
    }
    out
}

fn parse_world_seats(
    map: &BTreeMap<String, ExactJson>,
    spec: Option<&InstallationSpec>,
    case_aliases: &BTreeSet<String>,
    issues: &mut Vec<ValidationIssue>,
) -> BTreeMap<RoleName, Vec<ScriptedSeatReply>> {
    let mut out = BTreeMap::new();
    for (raw_role, raw_replies) in map {
        let rpath = format!("world.seats.{raw_role}");
        let Ok(role) = RoleName::new(raw_role) else {
            issues.push(ValidationIssue::new(&rpath, "invalid role identifier"));
            continue;
        };
        if spec.is_some_and(|s| !s.cases().roles().contains_key(&role)) {
            issues.push(ValidationIssue::new(&rpath, format!("unknown role {role}")));
            continue;
        }
        let Some(arr) = raw_replies.as_array() else {
            continue;
        };
        let mut replies = Vec::with_capacity(arr.len());
        for (idx, item) in arr.iter().enumerate() {
            if let Some(reply) =
                parse_seat_reply(item, &format!("{rpath}[{idx}]"), spec, case_aliases, issues)
            {
                replies.push(reply);
            }
        }
        out.insert(role, replies);
    }
    out
}

fn parse_seat_reply(
    item: &ExactJson,
    path: &str,
    spec: Option<&InstallationSpec>,
    case_aliases: &BTreeSet<String>,
    issues: &mut Vec<ValidationIssue>,
) -> Option<ScriptedSeatReply> {
    let obj = item.as_object()?;
    let on_case = obj.get("onCase").and_then(ExactJson::as_str).map(|s| {
        if !s
            .strip_prefix('$')
            .is_some_and(|a| case_aliases.contains(a))
        {
            issues.push(ValidationIssue::new(
                &join(path, "onCase"),
                format!("unbound case alias {s:?}"),
            ));
        }
        s.to_owned()
    });
    let on_shape = obj.get("onShape").and_then(ExactJson::as_str).map(|s| {
        let valid = matches!(s, "bound-resolution" | "ack")
            || SchemaName::new(s)
                .is_ok_and(|sn| spec.is_none_or(|sp| sp.cases().schemas().contains_key(&sn)));
        if !valid {
            issues.push(ValidationIssue::new(
                &join(path, "onShape"),
                format!("unknown answer shape {s:?}"),
            ));
        }
        s.to_owned()
    });
    Some(ScriptedSeatReply {
        on_case,
        on_shape,
        payload: extract_data_map(obj.get("payload")),
    })
}
