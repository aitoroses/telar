use super::installation::evaluate_locked_config_in;
use super::refusal::render_refusal;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use telar_core::protocol::{ExactJson, InstallationSpec, parse_exact_json};
use telar_scenario::loader::{LiveInput, ScenarioInput};
use telar_std::host::{SourceInstance, StuckBackoff, parse_sources};

const DEFAULT_POLL_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SeatingMode {
    #[default]
    Auto,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct RoleSeatingConfig {
    pub mode: SeatingMode,
    pub runner: Option<String>,
    pub options: BTreeMap<String, ExactJson>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct StuckSeatingConfig {
    pub notify_role: Option<String>,
    pub backoff: StuckBackoff,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct SeatingConfig {
    pub runner: Option<String>,
    pub options: BTreeMap<String, ExactJson>,
    pub roles: BTreeMap<String, RoleSeatingConfig>,
    pub stuck: StuckSeatingConfig,
}

impl SeatingConfig {
    pub(super) fn effective_runner(&self, role: &str) -> Option<&str> {
        self.roles
            .get(role)
            .and_then(|r| r.runner.as_deref())
            .or(self.runner.as_deref())
    }

    pub(super) fn effective_options(&self, role: &str) -> BTreeMap<String, ExactJson> {
        let mut merged = self.options.clone();
        if let Some(rc) = self.roles.get(role) {
            for (k, v) in &rc.options {
                merged.insert(k.clone(), v.clone());
            }
        }
        merged
    }
}

#[derive(Debug, Clone)]
pub(super) struct HostConfig {
    pub name: String,
    pub checkout_dir: PathBuf,
    pub spec: InstallationSpec,
    pub initial_cases: Vec<LiveInput>,
    pub seating: SeatingConfig,
    pub sources: Vec<SourceInstance>,
    pub check_command: Option<Vec<String>>,
    pub poll_interval_ms: u64,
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

pub(super) fn config_instance_name(dir: &Path) -> Result<String, String> {
    let evaluated = evaluate_locked_config_in(dir).map_err(|err| render_refusal(&err))?;
    req_str(&evaluated.value, "name")
}

fn parse_host_config(
    raw: &ExactJson,
    spec: InstallationSpec,
    checkout_dir: PathBuf,
) -> Result<HostConfig, String> {
    let name = req_str(raw, "name")?;
    let initial_cases = parse_initial_cases(raw.get("initialCases"))?;
    let seating = parse_seating(raw.get("seating"))?;
    let sources = parse_sources(raw.get("sources")).map_err(|m| format!("INVALID_SOURCE: {m}"))?;
    let check_command = parse_check_command(raw.get("checks"))?;
    let poll_interval_ms = parse_poll_ms(raw.get("pollIntervalMs"))?;
    Ok(HostConfig {
        name,
        checkout_dir,
        spec,
        initial_cases,
        seating,
        sources,
        check_command,
        poll_interval_ms,
    })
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
    cfg.options = parse_options_map("seating.options", val.get("options"))?;
    if let Some(roles_obj) = val.get("roles").and_then(ExactJson::as_object) {
        for (role, entry) in roles_obj {
            cfg.roles
                .insert(role.clone(), parse_role_seating(role, entry)?);
        }
    }
    cfg.stuck = parse_stuck_seating(val.get("stuck"))?;
    Ok(cfg)
}

fn parse_stuck_seating(raw: Option<&ExactJson>) -> Result<StuckSeatingConfig, String> {
    let Some(val) = raw.filter(|v| !matches!(v, ExactJson::Null)) else {
        return Ok(StuckSeatingConfig::default());
    };
    let bad = |msg: &str| format!("INVALID_CONFIG: seating.stuck{msg}");
    let obj = val.as_object().ok_or_else(|| bad(" must be an object"))?;
    if let Some(key) = obj.keys().find(|k| *k != "notifyRole" && *k != "backoffMs") {
        return Err(bad(&format!(
            ".{key}: unknown key; allowed: notifyRole, backoffMs"
        )));
    }
    let field = |k| obj.get(k).filter(|v| !matches!(v, ExactJson::Null));
    let notify_role = match field("notifyRole") {
        None => None,
        Some(v) => Some(
            v.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .ok_or_else(|| bad(".notifyRole must be a non-empty string"))?,
        ),
    };
    let backoff = match field("backoffMs") {
        None => StuckBackoff::default(),
        Some(v) => {
            let items = v
                .as_array()
                .ok_or_else(|| bad(".backoffMs must be a non-empty array of positive integers"))?;
            let mut values = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let n = item
                    .as_number()
                    .and_then(|_| item.to_json_string().parse::<i64>().ok())
                    .filter(|&n| n > 0)
                    .ok_or_else(|| bad(&format!(".backoffMs[{i}] must be a positive integer")))?;
                values.push(n);
            }
            if values.is_empty() {
                return Err(bad(".backoffMs must not be empty"));
            }
            StuckBackoff::new(values).ok_or_else(|| bad(".backoffMs must be non-decreasing"))?
        }
    };
    Ok(StuckSeatingConfig {
        notify_role,
        backoff,
    })
}

fn parse_role_seating(role: &str, val: &ExactJson) -> Result<RoleSeatingConfig, String> {
    let manual = val
        .get("manual")
        .and_then(ExactJson::as_bool)
        .unwrap_or(false);
    let options = parse_options_map(&format!("seating.roles.{role}.options"), val.get("options"))?;
    Ok(RoleSeatingConfig {
        mode: if manual {
            SeatingMode::Manual
        } else {
            SeatingMode::Auto
        },
        runner: opt_str(val, "runner"),
        options,
    })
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

fn parse_poll_ms(raw: Option<&ExactJson>) -> Result<u64, String> {
    let Some(val) = raw else {
        return Ok(DEFAULT_POLL_MS);
    };
    let Some(num) = val.as_number() else {
        return Err(String::from(
            "INVALID_CONFIG: pollIntervalMs must be a positive integer",
        ));
    };
    let parsed: u64 = val
        .to_json_string()
        .parse()
        .map_err(|_parse| format!("INVALID_CONFIG: invalid pollIntervalMs {}", num.as_f64()))?;
    if parsed == 0 {
        return Err(String::from(
            "INVALID_CONFIG: pollIntervalMs must be greater than zero",
        ));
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
