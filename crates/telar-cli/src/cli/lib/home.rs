use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::path::{Path, PathBuf};
use telar_core::protocol::{
    DataMap, ExactJson, canonicalize_json, data_map_to_value, parse_exact_json,
};
use telar_core::world::{GrantIssuer, PowerKind, TimestampMs};
use telar_powers::files::FilesPower;
use telar_std::host::{NudgePhase, SeatAddress, TELAR_SEAT_ENV, ToldRecord};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ErrorRecord {
    pub code: String,
    pub message: String,
    pub fix: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LastPassRecord {
    last_pass_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SeatRunnerRoute {
    pub runner: String,
    pub options: BTreeMap<String, ExactJson>,
}

pub(super) const HOST_LOCK: &str = "host.lock";
pub(super) const CHECK_ERRORS: &str = "check-errors.json";
pub(super) const SEAT_KEY_ERRORS: &str = "seat-key-errors.json";
const LAST_PASS: &str = "last-pass.json";
const SEAT_RUNNERS: &str = "seat-runners.json";

pub(super) fn seat_key_error_key(role: &str, case_id: &str) -> String {
    format!("{role}|{case_id}")
}

pub(super) fn check_error_key(check: &str, args: &DataMap) -> String {
    let val = data_map_to_value(args);
    let canon = canonicalize_json(&val).unwrap_or_else(|_| val.to_string());
    format!("{check}|{canon}")
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct CliEnv {
    pub xdg_config_home: Option<String>,
    pub xdg_data_home: Option<String>,
    pub xdg_state_home: Option<String>,
    pub home: Option<String>,
    pub telar_seat: Option<String>,
    pub cwd: Option<PathBuf>,
}

impl CliEnv {
    pub(super) fn from_process() -> Self {
        Self {
            xdg_config_home: read_env("XDG_CONFIG_HOME"),
            xdg_data_home: read_env("XDG_DATA_HOME"),
            xdg_state_home: read_env("XDG_STATE_HOME"),
            home: read_env("HOME"),
            telar_seat: read_env(TELAR_SEAT_ENV),
            cwd: env::current_dir().ok(),
        }
    }

    pub(super) fn telar_config_root(&self) -> Result<PathBuf, String> {
        resolve_xdg(
            self.xdg_config_home.as_deref(),
            self.home.as_deref(),
            ".config",
        )
        .map(|root| root.join("telar"))
    }

    pub(super) fn seat_address(&self) -> Result<Option<SeatAddress>, String> {
        self.telar_seat
            .as_deref()
            .map(|raw| SeatAddress::parse_env(raw).map_err(|err| format!("INVALID_SEAT: {err}")))
            .transpose()
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "environment configuration is read once at the CLI edge"
)]
pub(super) fn read_env(key: &str) -> Option<String> {
    env::var(key).ok().filter(|v| !v.is_empty())
}

pub(super) const TRAIL_FILE: &str = "trail.sqlite";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct InstallationHome {
    pub name: String,
    pub config_dir: PathBuf,
    pub share_dir: PathBuf,
    pub state_dir: PathBuf,
}

impl InstallationHome {
    pub(super) fn resolve(name: &str, cli_env: &CliEnv) -> Result<Self, String> {
        validate_installation_name(name)?;
        let share_root = resolve_xdg(
            cli_env.xdg_data_home.as_deref(),
            cli_env.home.as_deref(),
            ".local/share",
        )?;
        let state_root = resolve_xdg(
            cli_env.xdg_state_home.as_deref(),
            cli_env.home.as_deref(),
            ".local/state",
        )?;
        Ok(Self {
            name: name.to_owned(),
            config_dir: cli_env.telar_config_root()?.join(name),
            share_dir: share_root.join("telar").join(name),
            state_dir: state_root.join("telar").join(name),
        })
    }

    pub(super) fn trail_path(&self) -> PathBuf {
        self.share_dir.join(TRAIL_FILE)
    }

    pub(super) fn has_trail(&self) -> bool {
        self.share_files()
            .and_then(|files| files.exists(TRAIL_FILE).map_err(|e| e.to_string()))
            .unwrap_or(false)
    }

    pub(super) fn trail_path_str(&self) -> Result<String, String> {
        self.trail_path()
            .to_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| String::from("non-UTF-8 trail path"))
    }

    pub(super) fn ensure_created(&self, config_checkout: &Path) -> Result<(), String> {
        let config_files = files_for_dir(&self.config_dir)?;
        let share_files = files_for_dir(&self.share_dir)?;
        let state_files = files_for_dir(&self.state_dir)?;
        config_files
            .ensure_root()
            .map_err(|e| format!("HOME_ERROR: {e}"))?;
        share_files
            .ensure_root()
            .map_err(|e| format!("HOME_ERROR: {e}"))?;
        state_files
            .ensure_root()
            .map_err(|e| format!("HOME_ERROR: {e}"))?;
        let checkout = config_checkout
            .to_str()
            .ok_or_else(|| String::from("non-UTF-8 config checkout path"))?;
        let meta = json!({
            "format": "telar.home/1",
            "name": self.name,
            "configDir": checkout,
        });
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?
        );
        config_files
            .write_string("host.json", &text)
            .map_err(|e| format!("HOME_ERROR: {e}"))
    }

    pub(super) fn read_config_dir(&self) -> Result<Option<PathBuf>, String> {
        let config_files = files_for_dir(&self.config_dir)?;
        if !config_files.exists("host.json").unwrap_or(false) {
            return Ok(None);
        }
        let raw = config_files
            .read_to_string("host.json")
            .map_err(|e| format!("HOME_ERROR: {e}"))?;
        let parsed =
            parse_exact_json(&raw).map_err(|e| format!("HOME_ERROR: invalid host.json: {e}"))?;
        let dir = parsed
            .get("configDir")
            .and_then(ExactJson::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| String::from("HOME_ERROR: host.json missing configDir"))?;
        Ok(Some(PathBuf::from(dir)))
    }

    pub(super) fn share_files(&self) -> Result<FilesPower, String> {
        files_for_dir(&self.share_dir)
    }

    pub(super) fn state_files(&self) -> Result<FilesPower, String> {
        files_for_dir(&self.state_dir)
    }

    pub(super) fn read_told(&self, seat: &str) -> Result<Option<ToldRecord>, String> {
        let state = self.state_files()?;
        let rel = format!("told/{seat}.json");
        if !state
            .exists(&rel)
            .map_err(|e| format!("STATE_ERROR: {e}"))?
        {
            return Ok(None);
        }
        let raw = state
            .read_to_string(&rel)
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let rec: ToldRecord = serde_json::from_str(&raw)
            .map_err(|e| format!("STATE_ERROR: invalid told record {rel}: {e}"))?;
        Ok(Some(rec))
    }

    pub(super) fn write_told(&self, record: &ToldRecord) -> Result<(), String> {
        let state = self.state_files()?;
        let rel = format!("told/{}.json", record.seat);
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(record).map_err(|e| e.to_string())?
        );
        state
            .write_string(&rel, &text)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn read_stuck_seats(
        &self,
        active: &BTreeSet<String>,
    ) -> Result<Vec<ToldRecord>, String> {
        let state = self.state_files()?;
        if !state.exists("told").unwrap_or(false) {
            return Ok(Vec::new());
        }
        let files = state
            .list_files("told")
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let mut stuck = Vec::new();
        for name in files {
            if !Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            let rel = format!("told/{name}");
            let raw = state
                .read_to_string(&rel)
                .map_err(|e| format!("STATE_ERROR: {e}"))?;
            let rec: ToldRecord = serde_json::from_str(&raw)
                .map_err(|e| format!("STATE_ERROR: invalid told record {rel}: {e}"))?;
            if rec.phase == NudgePhase::Stuck && active.contains(&rec.seat) {
                stuck.push(rec);
            }
        }
        stuck.sort_by(|a, b| a.seat.cmp(&b.seat));
        Ok(stuck)
    }

    pub(super) fn read_errors(&self, file: &str) -> Result<BTreeMap<String, ErrorRecord>, String> {
        let state = self.state_files()?;
        if !state.exists(file).unwrap_or(false) {
            return Ok(BTreeMap::new());
        }
        let raw = state
            .read_to_string(file)
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        serde_json::from_str(&raw).map_err(|e| format!("STATE_ERROR: invalid {file}: {e}"))
    }

    pub(super) fn write_errors(
        &self,
        file: &str,
        errors: &BTreeMap<String, ErrorRecord>,
    ) -> Result<(), String> {
        let state = self.state_files()?;
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(errors).map_err(|e| e.to_string())?
        );
        state
            .write_string(file, &text)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn is_host_running(&self) -> Result<bool, String> {
        let state = self.state_files()?;
        state
            .is_locked(HOST_LOCK)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn read_last_pass(&self) -> Result<Option<TimestampMs>, String> {
        let state = self.state_files()?;
        if !state.exists(LAST_PASS).unwrap_or(false) {
            return Ok(None);
        }
        let raw = state
            .read_to_string(LAST_PASS)
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let rec: LastPassRecord = serde_json::from_str(&raw)
            .map_err(|e| format!("STATE_ERROR: invalid {LAST_PASS}: {e}"))?;
        Ok(Some(TimestampMs::new(rec.last_pass_at)))
    }

    pub(super) fn write_last_pass(&self, at: TimestampMs) -> Result<(), String> {
        let state = self.state_files()?;
        let rec = LastPassRecord {
            last_pass_at: at.as_i64(),
        };
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&rec).map_err(|e| e.to_string())?
        );
        state
            .replace_string(LAST_PASS, &text)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn read_seat_runner(&self, seat: &str) -> Result<Option<SeatRunnerRoute>, String> {
        Ok(self.read_seat_runners()?.remove(seat))
    }

    pub(super) fn write_seat_runner(
        &self,
        seat: &str,
        route: &SeatRunnerRoute,
    ) -> Result<(), String> {
        let mut routes = self.read_seat_runners()?;
        if routes.get(seat) == Some(route) {
            return Ok(());
        }
        routes.insert(seat.to_owned(), route.clone());
        self.write_seat_runners(&routes)
    }

    pub(super) fn remove_seat_runner(&self, seat: &str) -> Result<(), String> {
        let mut routes = self.read_seat_runners()?;
        if routes.remove(seat).is_some() {
            self.write_seat_runners(&routes)?;
        }
        Ok(())
    }

    fn read_seat_runners(&self) -> Result<BTreeMap<String, SeatRunnerRoute>, String> {
        let share = self.share_files()?;
        if !share
            .exists(SEAT_RUNNERS)
            .map_err(|e| format!("HOME_ERROR: {e}"))?
        {
            return Ok(BTreeMap::new());
        }
        let raw = share
            .read_to_string(SEAT_RUNNERS)
            .map_err(|e| format!("HOME_ERROR: {e}"))?;
        parse_seat_runners(&raw)
    }

    fn write_seat_runners(&self, routes: &BTreeMap<String, SeatRunnerRoute>) -> Result<(), String> {
        let share = self.share_files()?;
        let mut out = Map::with_capacity(routes.len());
        for (seat, route) in routes {
            out.insert(
                seat.clone(),
                json!({
                    "runner": route.runner,
                    "options": data_map_to_value(&route.options),
                }),
            );
        }
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(out)).map_err(|e| e.to_string())?
        );
        share
            .replace_string(SEAT_RUNNERS, &text)
            .map_err(|e| format!("HOME_ERROR: {e}"))
    }
}

fn parse_seat_runners(raw: &str) -> Result<BTreeMap<String, SeatRunnerRoute>, String> {
    let parsed =
        parse_exact_json(raw).map_err(|e| format!("HOME_ERROR: invalid {SEAT_RUNNERS}: {e}"))?;
    let obj = parsed
        .as_object()
        .ok_or_else(|| format!("HOME_ERROR: invalid {SEAT_RUNNERS}: expected object"))?;
    let mut routes = BTreeMap::new();
    for (seat, entry) in obj {
        let runner = entry
            .get("runner")
            .and_then(ExactJson::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                format!("HOME_ERROR: invalid {SEAT_RUNNERS}: missing runner for {seat}")
            })?
            .to_owned();
        let options = match entry.get("options") {
            None | Some(ExactJson::Null) => BTreeMap::new(),
            Some(ExactJson::Object(map)) => map.clone(),
            Some(_) => {
                return Err(format!(
                    "HOME_ERROR: invalid {SEAT_RUNNERS}: options for {seat} must be an object"
                ));
            }
        };
        routes.insert(seat.clone(), SeatRunnerRoute { runner, options });
    }
    Ok(routes)
}

pub(super) fn files_for_dir(dir: &Path) -> Result<FilesPower, String> {
    let root = dir
        .to_str()
        .ok_or_else(|| String::from("non-UTF-8 directory path"))?
        .to_owned();
    let kind = PowerKind::Files { root };
    let grant = GrantIssuer::new(vec![kind.clone()])
        .issue(kind)
        .map_err(|e| e.to_string())?;
    FilesPower::from_grant(grant).map_err(|e| e.to_string())
}

fn validate_installation_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.chars().any(char::is_control)
    {
        return Err(format!(
            "INVALID_CONFIG: invalid installation name {name:?}"
        ));
    }
    Ok(())
}

fn resolve_xdg(
    explicit: Option<&str>,
    home: Option<&str>,
    suffix: &str,
) -> Result<PathBuf, String> {
    if let Some(dir) = explicit {
        return Ok(PathBuf::from(dir));
    }
    let Some(home_dir) = home else {
        return Err(String::from(
            "HOME_ERROR: set HOME or XDG_CONFIG_HOME/XDG_DATA_HOME/XDG_STATE_HOME",
        ));
    };
    Ok(PathBuf::from(home_dir).join(suffix))
}
