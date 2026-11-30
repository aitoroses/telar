use super::installation::evaluate_locked_config;
use super::refusal::render_refusal;
use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use telar_core::protocol::{ExactJson, InstallationSpec, StoredInstallationSpec};
use telar_scenario::loader::{LiveInput, ScenarioInput};
use telar_std::host::{BbProjection, ClaudeCodeRunner, SeatRunnerKind};

const DEFAULT_POLL_MS: u64 = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BindingChoice {
    All,
    Scope,
    Case,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SeatingMode {
    #[default]
    Auto,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct RoleSeatingConfig {
    pub binding: Option<BindingChoice>,
    pub mode: SeatingMode,
    pub thread_id: Option<String>,
    pub runner: Option<SeatRunnerKind>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SeatingConfig {
    pub runner: SeatRunnerKind,
    pub bb_bin: String,
    pub claude_bin: String,
    pub project: Option<String>,
    pub parent_thread: Option<String>,
    pub environment: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub options: Vec<String>,
    pub roles: BTreeMap<String, RoleSeatingConfig>,
}

#[derive(Debug, Clone)]
pub(super) struct HostConfig {
    pub name: String,
    pub checkout_dir: PathBuf,
    pub spec: InstallationSpec,
    pub initial_cases: Vec<LiveInput>,
    pub seating: SeatingConfig,
    pub check_command: Option<Vec<String>>,
    pub poll_interval_ms: u64,
}

pub(super) fn load_config_from_cwd() -> Result<HostConfig, String> {
    let cwd = env::current_dir().map_err(|e| format!("CONFIG_ERROR: cannot read cwd: {e}"))?;
    let evaluated = evaluate_locked_config().map_err(|err| render_refusal(&err))?;
    parse_host_config(&evaluated.value, cwd)
}

pub(super) fn load_installation_name_from_cwd() -> Result<String, String> {
    let evaluated = evaluate_locked_config().map_err(|err| render_refusal(&err))?;
    req_str(&evaluated.value, "name")
}

fn parse_host_config(raw: &ExactJson, checkout_dir: PathBuf) -> Result<HostConfig, String> {
    let name = req_str(raw, "name")?;
    let spec_raw = raw
        .get("spec")
        .cloned()
        .ok_or_else(|| String::from("INVALID_CONFIG: missing spec"))?;
    let spec = StoredInstallationSpec::from_exact(spec_raw)
        .admit()
        .map_err(|problems| {
            let detail = problems
                .into_iter()
                .map(|p| format!("{}: {}", p.path, p.message))
                .collect::<Vec<_>>()
                .join("; ");
            format!("INVALID_SPEC: {detail}")
        })?;
    let initial_cases = parse_initial_cases(raw.get("initialCases"))?;
    let seating = parse_seating(raw.get("seating"))?;
    let check_command = parse_check_command(raw.get("checks"))?;
    let poll_interval_ms = parse_poll_ms(raw.get("pollIntervalMs"))?;
    Ok(HostConfig {
        name,
        checkout_dir,
        spec,
        initial_cases,
        seating,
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
    let mut cfg = SeatingConfig {
        runner: SeatRunnerKind::Bb,
        bb_bin: BbProjection::DEFAULT_BIN.to_owned(),
        claude_bin: ClaudeCodeRunner::DEFAULT_BIN.to_owned(),
        project: None,
        parent_thread: None,
        environment: None,
        provider: None,
        model: None,
        effort: None,
        options: Vec::new(),
        roles: BTreeMap::new(),
    };
    let Some(val) = raw else {
        return Ok(cfg);
    };
    if let Some(runner) = opt_str(val, "runner") {
        cfg.runner = parse_runner_kind("seating.runner", &runner)?;
    }
    if let Some(bin) = opt_str(val, "bbBin") {
        cfg.bb_bin = bin;
    }
    if let Some(bin) = opt_str(val, "claudeBin") {
        cfg.claude_bin = bin;
    }
    cfg.project = opt_str(val, "project");
    cfg.parent_thread = opt_str(val, "parentThread");
    cfg.environment = opt_str(val, "environment");
    cfg.provider = opt_str(val, "provider");
    cfg.model = opt_str(val, "model");
    cfg.effort = opt_str(val, "effort");
    cfg.options = opt_str_list(val.get("options"))?;
    if let Some(roles_obj) = val.get("roles").and_then(ExactJson::as_object) {
        for (role, entry) in roles_obj {
            cfg.roles
                .insert(role.clone(), parse_role_seating(role, entry)?);
        }
    }
    Ok(cfg)
}

fn parse_role_seating(role: &str, val: &ExactJson) -> Result<RoleSeatingConfig, String> {
    let binding = match opt_str(val, "binding").as_deref() {
        None => None,
        Some("all") => Some(BindingChoice::All),
        Some("scope") => Some(BindingChoice::Scope),
        Some("case") => Some(BindingChoice::Case),
        Some(other) => {
            return Err(format!(
                "INVALID_CONFIG: seating.roles.{role}.binding: unknown binding {other:?}"
            ));
        }
    };
    let manual = val
        .get("manual")
        .and_then(ExactJson::as_bool)
        .unwrap_or(false);
    let runner = opt_str(val, "runner")
        .map(|s| parse_runner_kind(&format!("seating.roles.{role}.runner"), &s))
        .transpose()?;
    Ok(RoleSeatingConfig {
        binding,
        mode: if manual {
            SeatingMode::Manual
        } else {
            SeatingMode::Auto
        },
        thread_id: opt_str(val, "threadId"),
        runner,
        provider: opt_str(val, "provider"),
        model: opt_str(val, "model"),
        effort: opt_str(val, "effort"),
        options: opt_str_list(val.get("options"))?,
    })
}

fn parse_runner_kind(path: &str, raw: &str) -> Result<SeatRunnerKind, String> {
    match raw {
        "bb" => Ok(SeatRunnerKind::Bb),
        "claude" | "claude-code" => Ok(SeatRunnerKind::ClaudeCode),
        other => Err(format!("INVALID_CONFIG: {path}: unknown runner {other:?}")),
    }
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
