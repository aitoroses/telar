use super::installation::evaluate_locked_config_in;
use super::js_transport::JsPool;
use super::refusal::cli_refusal;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use telar_core::case::Refusal;
use telar_core::protocol::{
    ExactJson, InstallationSpec, JsonInteger, RoleName, is_valid_instance_name, parse_exact_json,
};
use telar_scenario::loader::{LiveInput, ScenarioInput};
use telar_std::host::{SourceInstance, parse_sources};

const DEFAULT_POLL_MS: u64 = 5_000;
const DEFAULT_WAKE_TIMEOUT_MS: u64 = 60_000;
const DEFAULT_POLL_TIMEOUT_MS: u64 = 30_000;
const MIN_RUNNER_TIMEOUT_MS: u64 = 1_000;
const MAX_RUNNER_TIMEOUT_MS: u64 = 300_000;
pub(super) const DEFAULT_DISK_BUDGET_BYTES: u64 = 53_687_091_200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ReplyWake {
    #[default]
    WithWork,
    Alone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SeatingMode {
    #[default]
    Auto,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProfileConfig {
    pub runtime: String,
    pub account: String,
    pub group: Option<String>,
    pub cfg: BTreeMap<String, ExactJson>,
}

impl ProfileConfig {
    pub(super) fn key(&self) -> String {
        format!("{}@{}", self.runtime, self.account)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct RoleSeatingConfig {
    pub mode: SeatingMode,
    pub runner: Option<String>,
    pub options: BTreeMap<String, ExactJson>,
    pub profiles: Vec<ProfileConfig>,
    pub profile_list: bool,
    pub machine: Option<String>,
    pub profile_hook: Option<String>,
    pub run_mode: Option<String>,
    pub surface: Option<String>,
    pub reply_wake: ReplyWake,
    pub on_stuck_role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SeatingConfig {
    pub runner: Option<String>,
    pub options: BTreeMap<String, ExactJson>,
    pub roles: BTreeMap<String, RoleSeatingConfig>,
    pub on_stuck_role: Option<String>,
    pub wake_timeout_ms: u64,
    pub poll_timeout_ms: u64,
}

impl Default for SeatingConfig {
    fn default() -> Self {
        Self {
            runner: None,
            options: BTreeMap::new(),
            roles: BTreeMap::new(),
            on_stuck_role: None,
            wake_timeout_ms: DEFAULT_WAKE_TIMEOUT_MS,
            poll_timeout_ms: DEFAULT_POLL_TIMEOUT_MS,
        }
    }
}

impl SeatingConfig {
    pub(super) fn effective_runner(&self, role: &str) -> Option<&str> {
        if !self.effective_profiles(role).is_empty() {
            return None;
        }
        self.roles
            .get(role)
            .and_then(|r| r.runner.as_deref())
            .or(self.runner.as_deref())
    }

    pub(super) fn is_live(&self, role: &str) -> bool {
        self.roles
            .get(role)
            .is_some_and(|r| r.run_mode.as_deref() == Some("live"))
    }

    pub(super) fn reply_wake(&self, role: &str) -> ReplyWake {
        self.roles.get(role).map_or_default(|r| r.reply_wake)
    }

    pub(super) fn role_surface(&self, role: &str) -> Option<&str> {
        self.roles.get(role).and_then(|r| r.surface.as_deref())
    }

    pub(super) fn effective_on_stuck_role(&self, role: &str) -> Option<&str> {
        self.roles
            .get(role)
            .and_then(|r| r.on_stuck_role.as_deref())
            .or(self.on_stuck_role.as_deref())
    }

    pub(super) fn on_stuck_role_fields(&self) -> Vec<(String, &str)> {
        let roles = self.roles.iter().filter_map(|(role, rc)| {
            let path = format!("seating.roles.{role}.onStuckRole");
            Some((path, rc.on_stuck_role.as_deref()?))
        });
        let top = self.on_stuck_role.as_deref();
        let top = top.map(|r| (String::from("seating.onStuckRole"), r));
        top.into_iter().chain(roles).collect()
    }

    pub(super) fn effective_profiles(&self, role: &str) -> &[ProfileConfig] {
        self.roles.get(role).map_or(&[], |r| r.profiles.as_slice())
    }

    pub(super) fn effective_options(&self, role: &str) -> BTreeMap<String, ExactJson> {
        if !self.effective_profiles(role).is_empty() {
            return BTreeMap::new();
        }
        let mut merged = self.options.clone();
        if let Some(rc) = self.roles.get(role) {
            for (k, v) in &rc.options {
                merged.insert(k.clone(), v.clone());
            }
        }
        merged
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SharedCacheConfig {
    pub max_bytes: u64,
}

#[derive(Debug, Clone)]
pub(super) struct HostConfig {
    pub turn_admission: super::turn_admission::TurnAdmission,
    pub name: String,
    pub checkout_dir: PathBuf,
    pub profile_config: Option<Value>,
    pub spec: InstallationSpec,
    pub initial_cases: Vec<LiveInput>,
    pub seating: SeatingConfig,
    pub surfaces: SurfaceConfigs,
    pub sources: Vec<SourceInstance>,
    pub check_command: Option<Vec<String>>,
    pub poll_interval_ms: u64,
    pub disk_budget_bytes: u64,
    pub shared_caches: BTreeMap<String, SharedCacheConfig>,
    pub js_pool: Option<Arc<JsPool>>,
}

impl HostConfig {
    pub(super) fn role_guide(&self, role: &str) -> Option<String> {
        let role = RoleName::new(role).ok()?;
        self.spec
            .cases()
            .role_guides()
            .get(&role)
            .map(|g| g.render_lenient(&BTreeMap::new()))
    }
}

pub(super) fn parse_host_config_from_value(
    raw: &Value,
    spec: InstallationSpec,
    checkout_dir: PathBuf,
) -> Result<HostConfig, String> {
    let exact =
        parse_exact_json(&raw.to_string()).map_err(|err| format!("INVALID_CONFIG: {err}"))?;
    parse_host_config(&exact, spec, checkout_dir)
}

pub(super) fn config_instance_name(dir: &Path) -> Result<String, Refusal> {
    let evaluated = evaluate_locked_config_in(dir)?;
    req_str(&evaluated.value, "name").map_err(|msg| {
        cli_refusal(
            "INVALID_CONFIG",
            msg,
            "Fix telar.config.ts and run telar check.",
        )
    })
}

fn parse_host_config(
    raw: &ExactJson,
    spec: InstallationSpec,
    checkout_dir: PathBuf,
) -> Result<HostConfig, String> {
    let name = req_str(raw, "name")?;
    let initial_cases = parse_initial_cases(raw.get("initialCases"))?;
    let seating = parse_seating(raw.get("seating"))?;
    let surfaces = parse_surfaces(raw.get("surfaces"))?;
    let sources = parse_sources(raw.get("sources")).map_err(|m| format!("INVALID_SOURCE: {m}"))?;
    let check_command = parse_check_command(raw.get("checks"))?;
    let poll_interval_ms = parse_poll_ms(raw.get("pollIntervalMs"))?;
    let disk_budget_bytes = parse_disk_budget_bytes(raw.get("diskBudgetBytes"))?;
    let shared_caches = parse_shared_caches(raw.get("sharedCaches"))?;
    let sql = raw
        .get("turnHoldsSql")
        .map(|_| req_str(raw, "turnHoldsSql"))
        .transpose()?;
    Ok(HostConfig {
        turn_admission: super::turn_admission::TurnAdmission::new(sql),
        name,
        checkout_dir,
        profile_config: seating
            .roles
            .values()
            .any(|r| r.profile_hook.is_some())
            .then(|| raw.to_value()),
        spec,
        initial_cases,
        seating,
        surfaces,
        sources,
        check_command,
        poll_interval_ms,
        disk_budget_bytes,
        shared_caches,
        js_pool: None,
    })
}

pub(super) type SurfaceConfigs = BTreeMap<String, BTreeMap<String, ExactJson>>;

pub(super) fn parse_surfaces(raw: Option<&ExactJson>) -> Result<SurfaceConfigs, String> {
    let Some(val) = raw else {
        return Ok(BTreeMap::new());
    };
    let obj = val
        .as_object()
        .ok_or("INVALID_SURFACE: surfaces must be an object")?;
    obj.iter()
        .map(|(id, e)| {
            e.as_object()
                .map(|cfg| (id.clone(), cfg.clone()))
                .ok_or_else(|| format!("INVALID_SURFACE: surfaces.{id} must be an object"))
        })
        .collect()
}

fn parse_initial_cases(raw: Option<&ExactJson>) -> Result<Vec<LiveInput>, String> {
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    let items = val
        .as_array()
        .ok_or_else(|| String::from("INVALID_CONFIG: initialCases must be an array"))?;
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let parsed = LiveInput::parse(item, &format!("initialCases[{idx}]")).map_err(|issues| {
            let joined = issues
                .into_iter()
                .map(|i| format!("{}: {}", i.path, i.message))
                .collect::<Vec<_>>()
                .join("; ");
            format!("INVALID_CONFIG: {joined}")
        })?;
        if !matches!(parsed.input(), ScenarioInput::Open { parent: None, .. }) {
            return Err(format!(
                "INVALID_CONFIG: initialCases[{idx}]: an initial case opens a root case; use kind \"open\" without parent"
            ));
        }
        out.push(parsed);
    }
    Ok(out)
}

pub(super) fn parse_seating(raw: Option<&ExactJson>) -> Result<SeatingConfig, String> {
    let mut cfg = SeatingConfig::default();
    let Some(val) = raw else {
        return Ok(cfg);
    };
    cfg.runner = opt_str(val, "runner");
    cfg.on_stuck_role = parse_opt_non_empty_str(val, "onStuckRole", "seating.onStuckRole")?;
    cfg.wake_timeout_ms = parse_runner_timeout_ms(
        val.get("wakeTimeoutMs"),
        "seating.wakeTimeoutMs",
        DEFAULT_WAKE_TIMEOUT_MS,
    )?;
    cfg.poll_timeout_ms = parse_runner_timeout_ms(
        val.get("pollTimeoutMs"),
        "seating.pollTimeoutMs",
        DEFAULT_POLL_TIMEOUT_MS,
    )?;
    cfg.options = parse_options_map("seating.options", val.get("options"))?;
    if let Some(roles_obj) = val.get("roles").and_then(ExactJson::as_object) {
        for (role, entry) in roles_obj {
            cfg.roles
                .insert(role.clone(), parse_role_seating(role, entry)?);
        }
    }
    Ok(cfg)
}

fn parse_role_seating(role: &str, val: &ExactJson) -> Result<RoleSeatingConfig, String> {
    let manual = val
        .get("manual")
        .and_then(ExactJson::as_bool)
        .unwrap_or(false);
    let options = parse_options_map(&format!("seating.roles.{role}.options"), val.get("options"))?;
    let runner = opt_str(val, "runner");
    let (profiles, profile_list) = parse_role_profiles(role, val)?;
    let run_mode = parse_run_mode(role, val.get("mode"), &profiles)?;
    if runner.is_some() && !profiles.is_empty() {
        return Err(format!(
            "INVALID_CONFIG: seating.roles.{role}: cannot set both runner and profile"
        ));
    }
    let machine =
        parse_opt_non_empty_str(val, "machine", &format!("seating.roles.{role}.machine"))?;
    let profile_hook = parse_opt_non_empty_str(
        val,
        "profileHook",
        &format!("seating.roles.{role}.profileHook"),
    )?;
    if let Some(name) = &machine {
        validate_machine_role(role, name, &profiles)?;
    } else if profile_hook.is_some() {
        return Err(format!(
            "INVALID_CONFIG: seating.roles.{role}.profileHook requires a machine"
        ));
    }
    Ok(RoleSeatingConfig {
        mode: if manual {
            SeatingMode::Manual
        } else {
            SeatingMode::Auto
        },
        runner,
        options,
        profiles,
        profile_list,
        machine,
        profile_hook,
        run_mode,
        surface: parse_opt_non_empty_str(val, "surface", &format!("seating.roles.{role}.surface"))?,
        reply_wake: parse_reply_wake(role, val)?,
        on_stuck_role: parse_opt_non_empty_str(
            val,
            "onStuckRole",
            &format!("seating.roles.{role}.onStuckRole"),
        )?,
    })
}

fn parse_reply_wake(role: &str, val: &ExactJson) -> Result<ReplyWake, String> {
    match val.get("wakeOnReply") {
        None | Some(ExactJson::Bool(false)) => Ok(ReplyWake::WithWork),
        Some(ExactJson::Bool(true)) => Ok(ReplyWake::Alone),
        Some(_) => Err(format!(
            "INVALID_CONFIG: seating.roles.{role}.wakeOnReply must be a boolean"
        )),
    }
}

fn parse_run_mode(
    role: &str,
    raw: Option<&ExactJson>,
    profiles: &[ProfileConfig],
) -> Result<Option<String>, String> {
    let path = format!("seating.roles.{role}.mode");
    match raw {
        None | Some(ExactJson::Null) => Ok(None),
        Some(ExactJson::String(s)) if s == "live" && profiles.is_empty() => Err(format!(
            "INVALID_CONFIG: {path} \"live\" needs a runtime profile"
        )),
        Some(ExactJson::String(s)) if s == "turn" || s == "live" => Ok(Some(s.clone())),
        _ => Err(format!(
            "INVALID_CONFIG: {path} must be \"turn\" or \"live\""
        )),
    }
}

fn validate_machine_role(role: &str, name: &str, profiles: &[ProfileConfig]) -> Result<(), String> {
    let path = format!("seating.roles.{role}");
    if !is_valid_instance_name(name) || profiles.is_empty() {
        return Err(format!(
            "INVALID_CONFIG: {path}.machine requires a registered installation name and runtime profiles"
        ));
    }
    let mut accounts = BTreeSet::new();
    let mut groups = BTreeMap::new();
    for (idx, p) in profiles.iter().enumerate() {
        if !accounts.insert(&p.account) {
            return Err(format!(
                "INVALID_CONFIG: {path}.profiles[{idx}].account: use a distinct account per profile"
            ));
        }
        if let Some(group) = &p.group
            && let Some((last, prior)) = groups.insert(group, (idx, p))
            && (last.checked_add(1) != Some(idx)
                || prior.runtime != p.runtime
                || prior.cfg != p.cfg)
        {
            return Err(format!(
                "INVALID_CONFIG: {path}.profiles[{idx}].group: keep equivalent profiles adjacent with the same runtime and cfg"
            ));
        }
    }
    Ok(())
}

type ParsedProfiles = (Vec<ProfileConfig>, bool);

fn parse_role_profiles(role: &str, val: &ExactJson) -> Result<ParsedProfiles, String> {
    let single = parse_profile(&format!("seating.roles.{role}.profile"), val.get("profile"))?;
    let list = parse_profiles_list(
        &format!("seating.roles.{role}.profiles"),
        val.get("profiles"),
    )?;
    if single.is_some() && list.is_some() {
        return Err(format!(
            "INVALID_CONFIG: seating.roles.{role}: cannot set both profile and profiles"
        ));
    }
    Ok(match (single, list) {
        (_, Some(ps)) => (ps, true),
        (Some(p), None) => (vec![p], false),
        (None, None) => (Vec::new(), false),
    })
}

fn parse_profiles_list(
    path: &str,
    raw: Option<&ExactJson>,
) -> Result<Option<Vec<ProfileConfig>>, String> {
    let Some(v) = raw.filter(|x| !matches!(x, ExactJson::Null)) else {
        return Ok(None);
    };
    let Some(items) = v.as_array() else {
        return Err(format!("INVALID_CONFIG: {path}: must be an array"));
    };
    if items.is_empty() {
        return Err(format!("INVALID_CONFIG: {path}: must not be empty"));
    }
    let mut out = Vec::with_capacity(items.len());
    let mut seen = BTreeSet::new();
    for (idx, item) in items.iter().enumerate() {
        let item_path = format!("{path}[{idx}]");
        let parsed = parse_profile(&item_path, Some(item))?
            .ok_or_else(|| format!("INVALID_CONFIG: {item_path}: must be an object"))?;
        let key = parsed.key();
        if !seen.insert(key.clone()) {
            return Err(format!(
                "INVALID_CONFIG: {item_path}: duplicate profile {key:?} (each entry in profiles must have a unique runtime and account)"
            ));
        }
        out.push(parsed);
    }
    Ok(Some(out))
}

fn parse_profile(path: &str, raw: Option<&ExactJson>) -> Result<Option<ProfileConfig>, String> {
    let Some(v) = raw.filter(|x| !matches!(x, ExactJson::Null)) else {
        return Ok(None);
    };
    if v.as_object().is_none() {
        return Err(format!("INVALID_CONFIG: {path}: must be an object"));
    }
    let req = |k| opt_str(v, k).ok_or_else(|| format!("INVALID_CONFIG: {path}.{k} required"));
    let cfg = parse_options_map(&format!("{path}.cfg"), v.get("cfg"))?;
    Ok(Some(ProfileConfig {
        runtime: req("runtime")?,
        account: req("account")?,
        group: parse_opt_non_empty_str(v, "group", &format!("{path}.group"))?,
        cfg,
    }))
}

fn parse_options_map(
    path: &str,
    raw: Option<&ExactJson>,
) -> Result<BTreeMap<String, ExactJson>, String> {
    let Some(val) = raw else {
        return Ok(BTreeMap::new());
    };
    if matches!(val, ExactJson::Null) {
        return Ok(BTreeMap::new());
    }
    val.as_object()
        .cloned()
        .ok_or_else(|| format!("INVALID_CONFIG: {path}: options must be an object"))
}

fn parse_check_command(raw: Option<&ExactJson>) -> Result<Option<Vec<String>>, String> {
    let Some(val) = raw else {
        return Ok(None);
    };
    let Some(cmd) = val.get("command") else {
        return Ok(None);
    };
    let list = opt_str_list(Some(cmd))?;
    if list.is_empty() {
        return Err(String::from(
            "INVALID_CONFIG: checks.command must not be empty",
        ));
    }
    Ok(Some(list))
}

fn parse_runner_timeout_ms(
    raw: Option<&ExactJson>,
    path: &str,
    default_ms: u64,
) -> Result<u64, String> {
    let Some(val) = raw else {
        return Ok(default_ms);
    };
    let Some(parsed) = JsonInteger::from_exact(val).and_then(JsonInteger::to_u64) else {
        return Err(format!(
            "INVALID_CONFIG: {path} must be an integer between {MIN_RUNNER_TIMEOUT_MS} and {MAX_RUNNER_TIMEOUT_MS} ms"
        ));
    };
    if !(MIN_RUNNER_TIMEOUT_MS..=MAX_RUNNER_TIMEOUT_MS).contains(&parsed) {
        return Err(format!(
            "INVALID_CONFIG: {path} must be between {MIN_RUNNER_TIMEOUT_MS} and {MAX_RUNNER_TIMEOUT_MS} ms (got {parsed})"
        ));
    }
    Ok(parsed)
}

fn parse_poll_ms(raw: Option<&ExactJson>) -> Result<u64, String> {
    parse_positive_u64(raw, "pollIntervalMs", DEFAULT_POLL_MS)
}

pub(super) fn is_valid_shared_cache_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    first.is_ascii_alphanumeric()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(super) fn parse_shared_caches(
    raw: Option<&ExactJson>,
) -> Result<BTreeMap<String, SharedCacheConfig>, String> {
    let Some(val) = raw.filter(|v| !matches!(v, ExactJson::Null)) else {
        return Ok(BTreeMap::new());
    };
    let obj = val
        .as_object()
        .ok_or_else(|| String::from("INVALID_CONFIG: sharedCaches must be an object"))?;
    let mut out = BTreeMap::new();
    for (name, entry) in obj {
        if !is_valid_shared_cache_name(name) {
            return Err(format!(
                "INVALID_CONFIG: sharedCaches.{name:?} has an invalid cache name"
            ));
        }
        let Some(fields) = entry.as_object() else {
            return Err(format!(
                "INVALID_CONFIG: sharedCaches.{name} must be an object with a positive integer maxBytes"
            ));
        };
        if let Some(extra) = fields.keys().find(|k| k.as_str() != "maxBytes") {
            return Err(format!(
                "INVALID_CONFIG: sharedCaches.{name}.{extra} is not a supported field"
            ));
        }
        let field = format!("sharedCaches.{name}.maxBytes");
        let Some(max_raw) = fields.get("maxBytes") else {
            return Err(format!(
                "INVALID_CONFIG: {field} is required and must be a positive integer"
            ));
        };
        let max_bytes = parse_positive_u64(Some(max_raw), &field, 0)?;
        out.insert(name.clone(), SharedCacheConfig { max_bytes });
    }
    Ok(out)
}

pub(super) fn parse_shared_caches_from_value(
    raw: &Value,
) -> Result<BTreeMap<String, SharedCacheConfig>, String> {
    let Some(field) = raw.get("sharedCaches") else {
        return Ok(BTreeMap::new());
    };
    let exact =
        parse_exact_json(&field.to_string()).map_err(|err| format!("INVALID_CONFIG: {err}"))?;
    parse_shared_caches(Some(&exact))
}

pub(super) fn parse_disk_budget_bytes(raw: Option<&ExactJson>) -> Result<u64, String> {
    parse_positive_u64(raw, "diskBudgetBytes", DEFAULT_DISK_BUDGET_BYTES)
}

pub(super) fn parse_disk_budget_bytes_from_value(raw: &Value) -> Result<u64, String> {
    let Some(field) = raw.get("diskBudgetBytes") else {
        return Ok(DEFAULT_DISK_BUDGET_BYTES);
    };
    let exact =
        parse_exact_json(&field.to_string()).map_err(|err| format!("INVALID_CONFIG: {err}"))?;
    parse_disk_budget_bytes(Some(&exact))
}

fn parse_positive_u64(raw: Option<&ExactJson>, field: &str, default: u64) -> Result<u64, String> {
    let Some(val) = raw else {
        return Ok(default);
    };
    let Some(num) = val.as_number() else {
        return Err(format!(
            "INVALID_CONFIG: {field} must be a positive integer"
        ));
    };
    let parsed: u64 = val.to_json_string().parse().map_err(|_parse| {
        format!(
            "INVALID_CONFIG: {field} must be a positive integer, got {}",
            num.as_str()
        )
    })?;
    if parsed == 0 {
        return Err(format!("INVALID_CONFIG: {field} must be greater than zero"));
    }
    Ok(parsed)
}

fn req_str(val: &ExactJson, key: &str) -> Result<String, String> {
    opt_str(val, key).ok_or_else(|| format!("INVALID_CONFIG: missing string field {key:?}"))
}

fn opt_str(val: &ExactJson, key: &str) -> Option<String> {
    val.get(key)
        .and_then(ExactJson::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn parse_opt_non_empty_str(
    val: &ExactJson,
    key: &str,
    path: &str,
) -> Result<Option<String>, String> {
    match val.get(key) {
        None | Some(ExactJson::Null) => Ok(None),
        Some(ExactJson::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        Some(_) => Err(format!("INVALID_CONFIG: {path} must be a non-empty string")),
    }
}

fn opt_str_list(raw: Option<&ExactJson>) -> Result<Vec<String>, String> {
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    let items = val
        .as_array()
        .ok_or_else(|| String::from("INVALID_CONFIG: expected string array"))?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(ToOwned::to_owned)
                .ok_or_else(|| String::from("INVALID_CONFIG: expected string item in array"))
        })
        .collect()
}

pub(super) fn is_manual_role(config: &HostConfig, role: &str) -> bool {
    config
        .seating
        .roles
        .get(role)
        .is_some_and(|r| r.mode == SeatingMode::Manual)
}
