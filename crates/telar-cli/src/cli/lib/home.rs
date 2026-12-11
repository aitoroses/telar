use super::config::parse_disk_budget_bytes;
use super::refusal::cli_refusal;
use anstream::ColorChoice;
use core::time::Duration;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use telar_core::case::{AwaitedCheck, EngineCheckpoint, Refusal};
use telar_core::protocol::{
    DataMap, ExactJson, canonicalize_json, data_map_to_value, is_valid_instance_name,
    parse_exact_json,
};
use telar_core::world::{GrantIssuer, PowerKind, TimestampMs};
use telar_powers::clock::ClockPower;
use telar_powers::files::{FileIdentity, FilesError, FilesPower, HeldLock};
use telar_std::host::{
    RunnerOp, SeatAddress, SeatRunnerState, StuckNotice, StuckReason, TELAR_SEAT_ENV, TurnRecord,
};
use telar_store::sqlite::{StoredNoticeReply, StuckNoticeReplyStore};

const STUCK_NOTICES: &str = "stuck-notices.json";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LegacyStuckNotice {
    pub episode: String,
    pub seat: String,
    pub role: String,
    pub cases: Vec<String>,
    pub reason: StuckReason,
    #[serde(default)]
    pub last_reply: Option<String>,
}

pub(super) type LegacyNoticeRows = Vec<(String, LegacyStuckNotice)>;

enum StoredNoticeRow {
    Current,
    Legacy(LegacyStuckNotice),
}

struct LoadedStuckNotices {
    raw: BTreeMap<String, Value>,
    legacy: LegacyNoticeRows,
    dropped_invalid: bool,
}

fn parse_stuck_notice_row(val: &Value) -> Option<StoredNoticeRow> {
    if serde_json::from_value::<StuckNotice>(val.clone()).is_ok() {
        return Some(StoredNoticeRow::Current);
    }
    if val
        .get("target")
        .and_then(|t| t.get("kind"))
        .and_then(Value::as_str)
        == Some("user")
    {
        return serde_json::from_value::<LegacyStuckNotice>(val.clone())
            .ok()
            .map(StoredNoticeRow::Legacy);
    }
    None
}

pub(super) const GATE_ERROR_BROKEN_PASSES: u32 = 2;
pub(super) const RUNNER_FAILURE_STUCK_PASSES: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RunnerErrorRecord {
    pub role: String,
    pub operation: RunnerOp,
    pub code: String,
    pub message: String,
    pub fingerprint: String,
    pub consecutive_failures: u32,
    pub first_failed_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_failed_seq: Option<u64>,
    pub last_failed_at_ms: i64,
    pub next_retry_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notified_episode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_digest: Option<String>,
}

impl RunnerErrorRecord {
    pub(super) const fn is_stuck(&self) -> bool {
        self.consecutive_failures >= RUNNER_FAILURE_STUCK_PASSES
    }
}

pub(super) fn runner_notice_key(seat: &str) -> String {
    format!("runner:{seat}")
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes a field reference"
)]
const fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ErrorRecord {
    pub code: String,
    pub message: String,
    pub fix: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub consecutive_failures: u32,
}

impl ErrorRecord {
    pub(super) const fn is_broken_gate(&self) -> bool {
        self.consecutive_failures >= GATE_ERROR_BROKEN_PASSES
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Unobservable {
    pub why: String,
    pub since: i64,
}

pub(super) type UnobservableMap = BTreeMap<String, Unobservable>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct WaitingCheck {
    pub why: String,
    pub since: i64,
}

pub(super) type WaitingCheckMap = BTreeMap<String, WaitingCheck>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GateFault {
    Unobservable(Unobservable),
    Error(ErrorRecord),
}

impl GateFault {
    pub(super) fn host_reason(&self) -> String {
        match self {
            Self::Unobservable(u) => u.why.clone(),
            Self::Error(e) => {
                let prefix = format!("{}: ", e.code);
                let msg = e.message.strip_prefix(&prefix).unwrap_or(&e.message).trim();
                if msg.is_empty() {
                    e.code.clone()
                } else {
                    format!("{}: {msg}", e.code)
                }
            }
        }
    }

    pub(super) fn scoped_reason(&self) -> &'static str {
        match self {
            Self::Unobservable(_) => "unobservable",
            Self::Error(e) => safe_fault_code(&e.code),
        }
    }

    pub(super) fn fingerprint_input(&self) -> String {
        match self {
            Self::Unobservable(u) => format!("unobservable|{}", u.why),
            Self::Error(_) => String::from("error"),
        }
    }
}

const SAFE_FAULT_CODES: &[&str] = &[
    "CHECK_ERROR",
    "FILES_ERROR",
    "GITHUB_API_ERROR",
    "GITHUB_AUTH_MISSING",
    "GITHUB_UNKNOWN_COMMIT",
    "GRANT_REFUSED",
    "HOME_ERROR",
    "INVALID_INSTANCE",
    "INVALID_NETWORK_REQUEST",
    "INVALID_OBSERVER_PARAMS",
    "INVALID_OBSERVER_RESPONSE",
    "INVALID_REGISTRATION",
    "NETWORK_ERROR",
    "OBSERVER_COMMAND_FAILED",
    "PROCESS_ERROR",
    "REPLAY_ERROR",
    "SECRET_ERROR",
    "SECRET_NOT_FOUND",
    "TRAIL_ERROR",
    "UNKNOWN_OBSERVER",
];

pub(super) fn safe_fault_code(code: &str) -> &'static str {
    SAFE_FAULT_CODES
        .iter()
        .copied()
        .find(|&c| c == code)
        .unwrap_or("OBSERVER_ERROR")
}

pub(super) type GateFaultMap = BTreeMap<String, GateFault>;

pub(super) fn combine_gate_faults(
    unobservable: &UnobservableMap,
    errors: &BTreeMap<String, ErrorRecord>,
) -> GateFaultMap {
    let mut faults = GateFaultMap::new();
    for (key, item) in unobservable {
        faults.insert(key.clone(), GateFault::Unobservable(item.clone()));
    }
    for (key, item) in errors {
        if item.is_broken_gate() {
            faults.insert(key.clone(), GateFault::Error(item.clone()));
        }
    }
    faults
}

pub(super) fn transient_gate_errors(
    errors: &BTreeMap<String, ErrorRecord>,
) -> BTreeMap<String, ErrorRecord> {
    errors
        .iter()
        .filter(|(_, item)| item.consecutive_failures == 1)
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

pub(super) type CasePins = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct HostLastError {
    pub at: i64,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum PauseState {
    #[default]
    Active,
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Terminal {
    pub tty: bool,
    pub width: Option<u16>,
    pub height: Option<u16>,
    pub color: ColorChoice,
    pub links: Links,
    pub pager: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Links {
    #[default]
    Plain,
    Osc8,
}

impl Terminal {
    fn from_process() -> Self {
        let tty = io::stdout().is_terminal();
        let color_off = read_env("NO_COLOR").is_some()
            || read_env("CLICOLOR").is_some_and(|value| value == "0");
        let osc8 = match read_env("TELAR_HYPERLINKS").as_deref() {
            Some("0") => false,
            Some("1") => true,
            Some(_) | None => supports_hyperlinks::on(supports_hyperlinks::Stream::Stdout),
        };
        let size = terminal_size::terminal_size();
        Self {
            tty,
            width: size.map(|(width, _)| width.0),
            height: size.map(|(_, height)| height.0),
            color: if tty && !color_off {
                ColorChoice::Always
            } else {
                ColorChoice::Never
            },
            links: if tty && osc8 {
                Links::Osc8
            } else {
                Links::Plain
            },
            pager: read_env("TELAR_PAGER").or_else(|| read_env("PAGER")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HostMeta {
    pub name: Option<String>,
    pub config_dir: PathBuf,
    pub paused: PauseState,
    pub disk_budget_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Registration {
    Kept,
    Written,
    Elsewhere(PathBuf),
}

impl Registration {
    pub(super) fn notice(self, name: &str, checkout: &Path) -> Result<Option<String>, Refusal> {
        match self {
            Self::Kept => Ok(None),
            Self::Written => Ok(Some(format!(
                "REGISTERED {name} paused: run telar resume {name} to let telar host --all run it"
            ))),
            Self::Elsewhere(running) => Err(cli_refusal(
                "INSTANCE_ELSEWHERE",
                format!(
                    "instance {name} is registered and not paused at {}, not at {}",
                    running.display(),
                    checkout.display()
                ),
                format!(
                    "Run telar pause {name}, then telar check here to move it to this checkout, or give this installation another name."
                ),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RegisteredInstance {
    pub home: InstallationHome,
    pub config_dir: PathBuf,
    pub paused: PauseState,
    pub disk_budget_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RegisteredEntry {
    Valid(RegisteredInstance),
    Invalid {
        home: InstallationHome,
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LastPassRecord {
    pub last_pass_at: i64,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SeatRunnerRoute {
    pub runner: String,
    pub options: BTreeMap<String, ExactJson>,
}

pub(super) const HOST_LOCK: &str = "host.lock";
pub(super) const CHECK_ERRORS: &str = "check-errors.json";
pub(super) const CHECK_UNOBSERVABLE: &str = "check-unobservable.json";
pub(super) const CHECK_WAITING: &str = "check-waiting.json";
pub(super) const SEAT_KEY_ERRORS: &str = "seat-key-errors.json";
pub(super) const RUNNER_ERRORS: &str = "runner-errors.json";
pub(super) const CASE_PINS: &str = "case-pins.json";
pub(super) const ENGINE_CHECKPOINT: &str = "engine-checkpoint.json";
const HOST_META: &str = "host.json";
const HOST_META_LOCK: &str = "host.json.lock";
const HOST_META_LOCK_RETRIES: u32 = 200;
const HOST_META_LOCK_WAIT_MS: u64 = 10;
const HOST_LOCK_PROBE_RETRY_MS: u64 = 15;
const LAST_PASS: &str = "last-pass.json";
const LAST_ERROR: &str = "last-error.json";
const HOST_LOG: &str = "host.log";
const SEAT_RUNNERS: &str = "seat-runners.json";
const STUCK_NOTICE_REPLIES: &str = "stuck-notice-replies.sqlite";
const ARCHIVE_DIR: &str = "_archive";
const ARCHIVE_SLOTS: u32 = 1_000;

pub(super) fn seat_key_error_key(role: &str, case_id: &str) -> String {
    format!("{role}|{case_id}")
}

pub(super) fn awaited_check_key(item: &AwaitedCheck) -> String {
    let canon = |map: &DataMap| {
        let val = data_map_to_value(map);
        canonicalize_json(&val).unwrap_or_else(|_| val.to_string())
    };
    let key = format!("{}|{}", item.check(), canon(item.args()));
    match item.observe() {
        Some(o) => format!("{key}|{}|{}", o.observer, canon(&o.params)),
        None => key,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct CliEnv {
    pub xdg_config_home: Option<String>,
    pub xdg_data_home: Option<String>,
    pub xdg_state_home: Option<String>,
    pub home: Option<String>,
    pub telar_seat: Option<String>,
    pub cwd: Option<PathBuf>,
    pub explicit_instance: Option<String>,
    pub terminal: Terminal,
    pub argv: Vec<String>,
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
            explicit_instance: None,
            terminal: Terminal::from_process(),
            argv: Vec::new(),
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

pub(super) enum ConfigHome {
    Absent,
    Real(FileIdentity),
    Symlink,
}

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

    pub(super) fn sibling(&self, name: &str) -> Result<Self, String> {
        if !is_valid_instance_name(name) {
            return Err(format!(
                "INVALID_INSTANCE: invalid instance name {name:?}: expected ^[a-z][a-z0-9-]*$"
            ));
        }
        let config_root = self
            .config_dir
            .parent()
            .ok_or_else(|| String::from("HOME_ERROR: missing config root"))?;
        let share_root = self
            .share_dir
            .parent()
            .ok_or_else(|| String::from("HOME_ERROR: missing share root"))?;
        let state_root = self
            .state_dir
            .parent()
            .ok_or_else(|| String::from("HOME_ERROR: missing state root"))?;
        Ok(Self {
            name: name.to_owned(),
            config_dir: config_root.join(name),
            share_dir: share_root.join(name),
            state_dir: state_root.join(name),
        })
    }

    pub(super) fn trail_path(&self) -> PathBuf {
        self.share_dir.join(TRAIL_FILE)
    }

    pub(super) fn has_trail(&self) -> bool {
        self.probe_trail().unwrap_or(false)
    }

    pub(super) fn probe_trail(&self) -> Result<bool, String> {
        self.share_files()?
            .probe_exists(TRAIL_FILE)
            .map_err(|e| format!("TRAIL_ERROR: {e}"))
    }

    pub(super) fn trail_path_str(&self) -> Result<String, String> {
        self.trail_path()
            .to_str()
            .map(ToOwned::to_owned)
            .ok_or_else(|| String::from("non-UTF-8 trail path"))
    }

    pub(super) fn ensure_data_and_state_dirs(&self) -> Result<(), String> {
        let share_files = files_for_dir(&self.share_dir)?;
        let state_files = files_for_dir(&self.state_dir)?;
        share_files
            .ensure_root()
            .map_err(|e| format!("HOME_ERROR: {e}"))?;
        state_files
            .ensure_root()
            .map_err(|e| format!("HOME_ERROR: {e}"))
    }

    #[cfg(test)]
    pub(super) fn ensure_created(&self, config_checkout: &Path) -> Result<Registration, String> {
        self.ensure_created_with_budget(config_checkout, None)
    }

    pub(super) fn ensure_created_with_budget(
        &self,
        config_checkout: &Path,
        budget: Option<u64>,
    ) -> Result<Registration, String> {
        let config_files = files_for_dir(&self.config_dir)?;
        config_files
            .ensure_root()
            .map_err(|e| format!("HOME_ERROR: {e}"))?;
        self.ensure_data_and_state_dirs()?;
        let _meta_lock = lock_host_meta(&config_files)?;
        match self.read_host_meta().ok().flatten() {
            Some(m)
                if m.config_dir == config_checkout || same_dir(&m.config_dir, config_checkout) =>
            {
                if budget.is_some() && m.disk_budget_bytes != budget {
                    self.write_host_meta(&config_files, &m.config_dir, m.paused, budget)?;
                }
                return Ok(Registration::Kept);
            }
            Some(m) if m.paused == PauseState::Active => {
                return Ok(Registration::Elsewhere(m.config_dir));
            }
            Some(_) | None => {}
        }
        self.write_host_meta(&config_files, config_checkout, PauseState::Paused, budget)?;
        Ok(Registration::Written)
    }

    pub(super) fn record_disk_budget(&self, budget: u64) -> Result<(), String> {
        let config_files = files_for_dir(&self.config_dir)?;
        let _meta_lock = lock_host_meta(&config_files)?;
        let Some(m) = self.read_host_meta()? else {
            return Ok(());
        };
        if m.disk_budget_bytes == Some(budget) {
            return Ok(());
        }
        self.write_host_meta(&config_files, &m.config_dir, m.paused, Some(budget))
    }

    pub(super) fn read_host_meta(&self) -> Result<Option<HostMeta>, String> {
        let config_files = files_for_dir(&self.config_dir)?;
        if !config_files
            .probe_exists(HOST_META)
            .map_err(|e| format!("HOME_ERROR: {e}"))?
        {
            return Ok(None);
        }
        let raw = config_files
            .read_to_string(HOST_META)
            .map_err(|e| format!("HOME_ERROR: {e}"))?;
        parse_host_meta(&raw).map(Some)
    }

    pub(super) fn read_config_dir(&self) -> Result<Option<PathBuf>, String> {
        Ok(self.read_host_meta()?.map(|meta| meta.config_dir))
    }

    pub(super) fn set_paused(&self, paused: PauseState) -> Result<(), String> {
        let config_files = files_for_dir(&self.config_dir)?;
        let _meta_lock = lock_host_meta(&config_files)?;
        let meta = self
            .read_host_meta()?
            .ok_or_else(|| format!("HOME_ERROR: instance {} has no host.json", self.name))?;
        self.write_host_meta(
            &config_files,
            &meta.config_dir,
            paused,
            meta.disk_budget_bytes,
        )
    }

    pub(super) fn list_registered(cli_env: &CliEnv) -> Result<Vec<RegisteredEntry>, String> {
        let root = cli_env.telar_config_root()?;
        let root_files = files_for_dir(&root)?;
        let dirs = root_files
            .list_subdirs(".")
            .map_err(|e| format!("HOME_ERROR: {e}"))?;
        let mut entries = Vec::new();
        for name in dirs {
            if validate_installation_name(&name).is_err() {
                continue;
            }
            let home = Self::resolve(&name, cli_env)?;
            match home.read_host_meta() {
                Ok(Some(meta)) => entries.push(RegisteredEntry::Valid(RegisteredInstance {
                    home,
                    config_dir: meta.config_dir,
                    paused: meta.paused,
                    disk_budget_bytes: meta.disk_budget_bytes,
                })),
                Ok(None) => {}
                Err(error) => entries.push(RegisteredEntry::Invalid { home, error }),
            }
        }
        Ok(entries)
    }

    fn config_root_files(&self) -> Result<(PathBuf, FilesPower), String> {
        let root = self
            .config_dir
            .parent()
            .ok_or_else(|| String::from("HOME_ERROR: missing config root"))?;
        Ok((root.to_path_buf(), files_for_dir(root)?))
    }

    pub(super) fn archive(&self, date: &str) -> Result<PathBuf, String> {
        let (root, files) = self.config_root_files()?;
        let home_err = |e: FilesError| format!("HOME_ERROR: {e}");
        for n in 1..=ARCHIVE_SLOTS {
            let name = if n == 1 {
                format!("{}-{date}", self.name)
            } else {
                format!("{}-{date}-{n}", self.name)
            };
            let rel = format!("{ARCHIVE_DIR}/{name}");
            if files.probe_exists(&rel).map_err(home_err)? {
                continue;
            }
            files.rename_dir(&self.name, &rel).map_err(home_err)?;
            return Ok(root.join(ARCHIVE_DIR).join(name));
        }
        Err(format!(
            "HOME_ERROR: {ARCHIVE_DIR} already holds {ARCHIVE_SLOTS} archives of {} for {date}",
            self.name
        ))
    }

    pub(super) fn config_home(&self) -> Result<ConfigHome, String> {
        let (_, files) = self.config_root_files()?;
        match files.entry_identity(&self.name) {
            Ok(identity) => Ok(ConfigHome::Real(identity)),
            Err(FilesError::NotFound { .. }) => Ok(ConfigHome::Absent),
            Err(FilesError::SymlinkRejected { .. }) => Ok(ConfigHome::Symlink),
            Err(e) => Err(format!("HOME_ERROR: {e}")),
        }
    }

    pub(super) fn kept_under(
        &self,
        config_home: &ConfigHome,
        checkout: &Path,
    ) -> Result<Option<PathBuf>, String> {
        let ConfigHome::Real(archived) = config_home else {
            return Err(format!(
                "HOME_ERROR: config home {} is not a directory",
                self.config_dir.display()
            ));
        };
        let home_err = |e: FilesError| format!("HOME_ERROR: {e}");
        let share = files_for_dir(&self.share_dir)?;
        let kept = [
            (
                self.share_dir.clone(),
                share.path_identities("").map_err(home_err)?,
            ),
            (self.state_dir.clone(), path_identities(&self.state_dir)?),
            (
                self.trail_path(),
                share.path_identities(TRAIL_FILE).map_err(home_err)?,
            ),
            (checkout.to_path_buf(), path_identities(checkout)?),
        ];
        Ok(kept
            .into_iter()
            .find(|(_, identities)| identities.contains(archived))
            .map(|(path, _)| path))
    }

    pub(super) fn is_archived(&self) -> Result<bool, String> {
        let (_, files) = self.config_root_files()?;
        let dirs = files
            .list_subdirs(ARCHIVE_DIR)
            .map_err(|e| format!("HOME_ERROR: {e}"))?;
        let prefix = format!("{}-", self.name);
        Ok(dirs
            .iter()
            .filter_map(|dir| dir.strip_prefix(prefix.as_str()))
            .any(is_archive_suffix))
    }

    fn write_host_meta(
        &self,
        config_files: &FilesPower,
        checkout: &Path,
        paused: PauseState,
        disk_budget_bytes: Option<u64>,
    ) -> Result<(), String> {
        let checkout = checkout
            .to_str()
            .ok_or_else(|| String::from("non-UTF-8 config checkout path"))?;
        let mut map = Map::new();
        map.insert(String::from("format"), json!("telar.home/1"));
        map.insert(String::from("name"), json!(self.name));
        map.insert(String::from("configDir"), json!(checkout));
        if paused == PauseState::Paused {
            map.insert(String::from("paused"), json!(true));
        }
        if let Some(budget) = disk_budget_bytes {
            map.insert(String::from("diskBudgetBytes"), json!(budget));
        }
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(map)).map_err(|e| e.to_string())?
        );
        config_files
            .replace_string(HOST_META, &text)
            .map_err(|e| format!("HOME_ERROR: {e}"))
    }

    pub(super) fn share_files(&self) -> Result<FilesPower, String> {
        files_for_dir(&self.share_dir)
    }

    pub(super) fn state_files(&self) -> Result<FilesPower, String> {
        files_for_dir(&self.state_dir)
    }

    pub(super) fn read_turn(&self, seat: &str) -> Result<Option<TurnRecord>, String> {
        let state = self.state_files()?;
        let rel = format!("turns/{seat}.json");
        if !state
            .exists(&rel)
            .map_err(|e| format!("STATE_ERROR: {e}"))?
        {
            return Ok(None);
        }
        let raw = state
            .read_to_string(&rel)
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let rec: TurnRecord = serde_json::from_str(&raw)
            .map_err(|e| format!("STATE_ERROR: invalid turn record {rel}: {e}"))?;
        Ok(Some(rec))
    }

    pub(super) fn write_turn(&self, record: &TurnRecord) -> Result<(), String> {
        let state = self.state_files()?;
        let rel = format!("turns/{}.json", record.seat);
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(record).map_err(|e| e.to_string())?
        );
        state
            .write_string(&rel, &text)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn remove_turn(&self, seat: &str) -> Result<(), String> {
        let state = self.state_files()?;
        let _ = state
            .remove_file(&format!("turns/{seat}.json"))
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        Ok(())
    }

    pub(super) fn remove_seat_state(&self, seat: &str) -> Result<(), String> {
        let state = self.state_files()?;
        let _ = state
            .remove_file(&format!("seats/{seat}.json"))
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        Ok(())
    }

    pub(super) fn clean_seat_private_state(&self, seat: &str) -> Result<(), String> {
        let stuck_keys = [seat.to_owned(), runner_notice_key(seat)];
        first_err([
            self.remove_seat_state(seat),
            self.remove_turn(seat),
            self.clear_stuck_notices(&stuck_keys),
            self.remove_runner_error(seat),
            self.remove_seat_runner(seat),
        ])
    }

    pub(super) fn sweep_closed_seat_state<F>(&self, is_closed: F) -> Result<(), String>
    where
        F: Fn(&str) -> bool,
    {
        first_err([
            self.sweep_seat_dir("seats", &is_closed),
            self.sweep_seat_dir("turns", &is_closed),
            self.sweep_stuck_notices(&is_closed),
            self.sweep_runner_errors(&is_closed),
            self.sweep_seat_runners(&is_closed),
        ])
    }

    fn sweep_seat_dir(
        &self,
        subdir: &str,
        is_closed: &impl Fn(&str) -> bool,
    ) -> Result<(), String> {
        let state = self.state_files()?;
        if !state
            .probe_exists(subdir)
            .map_err(|e| format!("STATE_ERROR: {e}"))?
        {
            return Ok(());
        }
        let files = state
            .list_files(subdir)
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let mut err = None;
        for name in files {
            if let Some(seat) = name.strip_suffix(".json")
                && is_closed(seat)
                && let Err(rm_err) = state
                    .remove_file(&format!("{subdir}/{name}"))
                    .map_err(|e| format!("STATE_ERROR: {e}"))
                && err.is_none()
            {
                err = Some(rm_err);
            }
        }
        err.map_or(Ok(()), Err)
    }

    fn sweep_stuck_notices(&self, is_closed: &impl Fn(&str) -> bool) -> Result<(), String> {
        let state = self.state_files()?;
        if !state
            .probe_exists(STUCK_NOTICES)
            .map_err(|e| format!("STATE_ERROR: {e}"))?
        {
            return Ok(());
        }
        let mut loaded = self.load_stuck_notices()?;
        let before = loaded.raw.len();
        loaded.raw.retain(|key, _| {
            let seat = key.strip_prefix("runner:").unwrap_or(key.as_str());
            !is_closed(seat)
        });
        if loaded.raw.len() != before || loaded.dropped_invalid {
            self.write_state_map(STUCK_NOTICES, &loaded.raw)?;
        }
        Ok(())
    }

    fn sweep_runner_errors(&self, is_closed: &impl Fn(&str) -> bool) -> Result<(), String> {
        let state = self.state_files()?;
        if !state
            .probe_exists(RUNNER_ERRORS)
            .map_err(|e| format!("STATE_ERROR: {e}"))?
        {
            return Ok(());
        }
        let mut map: BTreeMap<String, RunnerErrorRecord> = self.read_state_map(RUNNER_ERRORS)?;
        let before = map.len();
        map.retain(|seat, _| !is_closed(seat));
        if map.len() != before {
            self.write_state_map(RUNNER_ERRORS, &map)?;
        }
        Ok(())
    }

    fn sweep_seat_runners(&self, is_closed: &impl Fn(&str) -> bool) -> Result<(), String> {
        let share = self.share_files()?;
        if !share
            .probe_exists(SEAT_RUNNERS)
            .map_err(|e| format!("HOME_ERROR: {e}"))?
        {
            return Ok(());
        }
        let mut routes = self.read_seat_runners()?;
        let before = routes.len();
        routes.retain(|seat, _| !is_closed(seat));
        if routes.len() != before {
            self.write_seat_runners(&routes)?;
        }
        Ok(())
    }

    fn load_stuck_notices(&self) -> Result<LoadedStuckNotices, String> {
        let map: BTreeMap<String, Value> = self.read_state_map(STUCK_NOTICES)?;
        let mut raw = BTreeMap::new();
        let mut legacy = Vec::new();
        let mut dropped_invalid = false;
        for (key, val) in map {
            match parse_stuck_notice_row(&val) {
                Some(StoredNoticeRow::Current) => {
                    raw.insert(key, val);
                }
                Some(StoredNoticeRow::Legacy(entry)) => {
                    legacy.push((key.clone(), entry));
                    raw.insert(key, val);
                }
                None => {
                    dropped_invalid = true;
                }
            }
        }
        Ok(LoadedStuckNotices {
            raw,
            legacy,
            dropped_invalid,
        })
    }

    pub(super) fn read_legacy_stuck_notices(&self) -> Result<LegacyNoticeRows, String> {
        let loaded = self.load_stuck_notices()?;
        if loaded.dropped_invalid {
            self.write_state_map(STUCK_NOTICES, &loaded.raw)?;
        }
        Ok(loaded.legacy)
    }

    pub(super) fn read_stuck_notices(&self) -> Result<BTreeMap<String, StuckNotice>, String> {
        let loaded = self.load_stuck_notices()?;
        if loaded.dropped_invalid {
            self.write_state_map(STUCK_NOTICES, &loaded.raw)?;
        }
        let mut out = BTreeMap::new();
        for (key, val) in loaded.raw {
            if let Ok(notice) = serde_json::from_value::<StuckNotice>(val) {
                out.insert(key, notice);
            }
        }
        Ok(out)
    }

    pub(super) fn record_stuck_notice(&self, notice: &StuckNotice) -> Result<(), String> {
        self.record_stuck_notice_at(&notice.seat, notice)
    }

    pub(super) fn record_stuck_notice_at(
        &self,
        key: &str,
        notice: &StuckNotice,
    ) -> Result<(), String> {
        let mut loaded = self.load_stuck_notices()?;
        let val = serde_json::to_value(notice).map_err(|e| e.to_string())?;
        loaded.raw.insert(key.to_owned(), val);
        self.write_state_map(STUCK_NOTICES, &loaded.raw)
    }

    pub(super) fn clear_stuck_notice(&self, seat: &str) -> Result<(), String> {
        self.clear_stuck_notices(&[seat.to_owned()])
    }

    pub(super) fn clear_stuck_notices(&self, keys: &[String]) -> Result<(), String> {
        if keys.is_empty() {
            return Ok(());
        }
        let mut loaded = self.load_stuck_notices()?;
        let mut removed = false;
        for key in keys {
            if loaded.raw.remove(key).is_some() {
                removed = true;
            }
        }
        if removed || loaded.dropped_invalid {
            self.write_state_map(STUCK_NOTICES, &loaded.raw)?;
        }
        Ok(())
    }

    pub(super) fn read_stuck_notice_replies(
        &self,
    ) -> Result<BTreeMap<String, StoredNoticeReply>, String> {
        let state = self.state_files()?;
        if !state
            .probe_exists(STUCK_NOTICE_REPLIES)
            .map_err(|e| format!("STATE_ERROR: {e}"))?
        {
            return Ok(BTreeMap::new());
        }
        let db = match state.open_existing_sqlite(STUCK_NOTICE_REPLIES) {
            Ok(db) => db,
            Err(FilesError::NotFound { .. }) => return Ok(BTreeMap::new()),
            Err(e) => return Err(format!("STATE_ERROR: {e}")),
        };
        let store =
            StuckNoticeReplyStore::open_existing(db).map_err(|e| format!("STATE_ERROR: {e}"))?;
        store.read_all().map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn record_stuck_notice_reply(
        &self,
        message_id: &str,
        binding: &str,
        reply: &str,
    ) -> Result<(), String> {
        let state = self.state_files()?;
        state
            .ensure_root()
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let db = state
            .open_sqlite(STUCK_NOTICE_REPLIES)
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let mut store = StuckNoticeReplyStore::open(db).map_err(|e| format!("STATE_ERROR: {e}"))?;
        store
            .record(message_id, binding, reply)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn remove_stuck_notice_reply(&self, message_id: &str) -> Result<(), String> {
        let state = self.state_files()?;
        if !state
            .probe_exists(STUCK_NOTICE_REPLIES)
            .map_err(|e| format!("STATE_ERROR: {e}"))?
        {
            return Ok(());
        }
        let db = match state.open_existing_sqlite_rw(STUCK_NOTICE_REPLIES) {
            Ok(db) => db,
            Err(FilesError::NotFound { .. }) => return Ok(()),
            Err(e) => return Err(format!("STATE_ERROR: {e}")),
        };
        let mut store =
            StuckNoticeReplyStore::open_existing(db).map_err(|e| format!("STATE_ERROR: {e}"))?;
        store
            .remove(message_id)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn remove_stuck_notice_reply_best_effort(
        &self,
        message_id: &str,
        err: &mut impl Write,
    ) {
        if let Err(reply_err) = self.remove_stuck_notice_reply(message_id) {
            drop(writeln!(
                err,
                "NOTE: {STUCK_NOTICE_REPLIES} delete skipped for {message_id} ({reply_err})"
            ));
        }
    }

    pub(super) fn read_turns(
        &self,
        active: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, TurnRecord>, String> {
        let state = self.state_files()?;
        if !state
            .probe_exists("turns")
            .map_err(|e| format!("STATE_ERROR: {e}"))?
        {
            return Ok(BTreeMap::new());
        }
        let files = state
            .list_files("turns")
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let mut turns = BTreeMap::new();
        for name in files {
            if !Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            {
                continue;
            }
            let rel = format!("turns/{name}");
            let raw = state
                .read_to_string(&rel)
                .map_err(|e| format!("STATE_ERROR: {e}"))?;
            let rec: TurnRecord = serde_json::from_str(&raw)
                .map_err(|e| format!("STATE_ERROR: invalid turn record {rel}: {e}"))?;
            if active.contains(&rec.seat) {
                turns.insert(rec.seat.clone(), rec);
            }
        }
        Ok(turns)
    }

    pub(super) fn read_seat_state(&self, seat: &str) -> Result<SeatRunnerState, String> {
        let state = self.state_files()?;
        let rel = format!("seats/{seat}.json");
        if !state
            .probe_exists(&rel)
            .map_err(|e| format!("STATE_ERROR: {e}"))?
        {
            return Ok(SeatRunnerState::default());
        }
        let raw = state
            .read_to_string(&rel)
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        serde_json::from_str(&raw)
            .map_err(|e| format!("STATE_ERROR: invalid seat state {rel}: {e}"))
    }

    pub(super) fn read_state_map<T: DeserializeOwned>(
        &self,
        file: &str,
    ) -> Result<BTreeMap<String, T>, String> {
        let state = self.state_files()?;
        if !state.exists(file).unwrap_or(false) {
            return Ok(BTreeMap::new());
        }
        let raw = state
            .read_to_string(file)
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        serde_json::from_str(&raw).map_err(|e| format!("STATE_ERROR: invalid {file}: {e}"))
    }

    pub(super) fn write_state_map<T: Serialize>(
        &self,
        file: &str,
        map: &BTreeMap<String, T>,
    ) -> Result<(), String> {
        let state = self.state_files()?;
        state
            .ensure_root()
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(map).map_err(|e| e.to_string())?
        );
        state
            .replace_string(file, &text)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn read_unobservable(&self, err: &mut impl Write) -> UnobservableMap {
        self.read_state_map(CHECK_UNOBSERVABLE).unwrap_or_else(|e| {
            drop(writeln!(
                err,
                "NOTE: {CHECK_UNOBSERVABLE} is unreadable and read as empty ({e})"
            ));
            BTreeMap::new()
        })
    }

    pub(super) fn read_waiting_checks(&self, err: &mut impl Write) -> WaitingCheckMap {
        self.read_state_map(CHECK_WAITING).unwrap_or_else(|e| {
            drop(writeln!(
                err,
                "NOTE: {CHECK_WAITING} is unreadable and read as empty ({e})"
            ));
            BTreeMap::new()
        })
    }

    pub(super) fn read_check_errors(&self, err: &mut impl Write) -> BTreeMap<String, ErrorRecord> {
        self.read_state_map(CHECK_ERRORS).unwrap_or_else(|e| {
            drop(writeln!(
                err,
                "NOTE: {CHECK_ERRORS} is unreadable and read as empty ({e})"
            ));
            BTreeMap::new()
        })
    }

    pub(super) fn read_runner_errors(
        &self,
        err: &mut impl Write,
    ) -> BTreeMap<String, RunnerErrorRecord> {
        self.read_state_map(RUNNER_ERRORS).unwrap_or_else(|e| {
            drop(writeln!(
                err,
                "NOTE: {RUNNER_ERRORS} is unreadable and read as empty ({e})"
            ));
            BTreeMap::new()
        })
    }

    fn remove_runner_error(&self, seat: &str) -> Result<(), String> {
        let mut map: BTreeMap<String, RunnerErrorRecord> = self.read_state_map(RUNNER_ERRORS)?;
        if map.remove(seat).is_some() {
            self.write_state_map(RUNNER_ERRORS, &map)?;
        }
        Ok(())
    }

    pub(super) fn clear_runner_failure(&self, seat: &str) -> Result<(), String> {
        self.remove_runner_error(seat)?;
        self.clear_stuck_notice(&runner_notice_key(seat))
    }

    pub(super) fn read_gate_faults(&self, err: &mut impl Write) -> GateFaultMap {
        let unobs = self.read_unobservable(err);
        let errors = self.read_check_errors(err);
        combine_gate_faults(&unobs, &errors)
    }

    pub(super) fn read_transient_gate_errors(
        &self,
        err: &mut impl Write,
    ) -> BTreeMap<String, ErrorRecord> {
        transient_gate_errors(&self.read_check_errors(err))
    }

    pub(super) fn read_case_pins(&self, err: &mut impl Write) -> CasePins {
        self.read_state_map(CASE_PINS).unwrap_or_else(|e| {
            drop(writeln!(
                err,
                "NOTE: {CASE_PINS} is unreadable and read as empty ({e})"
            ));
            BTreeMap::new()
        })
    }

    pub(super) fn is_host_running(&self) -> Result<bool, String> {
        let state = self.state_files()?;
        state
            .is_locked(HOST_LOCK)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn read_last_pass(&self) -> Result<Option<LastPassRecord>, String> {
        let state = self.state_files()?;
        if !state
            .probe_exists(LAST_PASS)
            .map_err(|e| format!("STATE_ERROR: {e}"))?
        {
            return Ok(None);
        }
        let raw = state
            .read_to_string(LAST_PASS)
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| format!("STATE_ERROR: invalid {LAST_PASS}: {e}"))
    }

    pub(super) fn write_last_pass(&self, at: TimestampMs) -> Result<(), String> {
        let state = self.state_files()?;
        let rec = LastPassRecord {
            last_pass_at: at.as_i64(),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        };
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&rec).map_err(|e| e.to_string())?
        );
        state
            .replace_string(LAST_PASS, &text)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn read_last_error(&self) -> Result<Option<HostLastError>, String> {
        let state = self.state_files()?;
        if !state
            .probe_exists(LAST_ERROR)
            .map_err(|e| format!("STATE_ERROR: {e}"))?
        {
            return Ok(None);
        }
        let raw = state
            .read_to_string(LAST_ERROR)
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let rec: HostLastError = serde_json::from_str(&raw)
            .map_err(|e| format!("STATE_ERROR: invalid {LAST_ERROR}: {e}"))?;
        Ok(Some(rec))
    }

    pub(super) fn write_last_error(&self, record: &HostLastError) -> Result<(), String> {
        let state = self.state_files()?;
        state
            .ensure_root()
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(record).map_err(|e| e.to_string())?
        );
        state
            .replace_string(LAST_ERROR, &text)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn clear_last_error(&self) -> Result<(), String> {
        let state = self.state_files()?;
        let _ = state
            .remove_file(LAST_ERROR)
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        Ok(())
    }

    pub(super) fn append_host_log(&self, text: &str) -> Result<(), String> {
        let state = self.state_files()?;
        state
            .ensure_root()
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        state
            .append_string(HOST_LOG, text)
            .map_err(|e| format!("STATE_ERROR: {e}"))
    }

    pub(super) fn read_engine_checkpoint(&self) -> Option<EngineCheckpoint> {
        let state = self.state_files().ok()?;
        if !state.probe_exists(ENGINE_CHECKPOINT).ok()? {
            return None;
        }
        let raw = state.read_to_string(ENGINE_CHECKPOINT).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub(super) fn write_engine_checkpoint(
        &self,
        checkpoint: &EngineCheckpoint,
    ) -> Result<(), String> {
        let state = self.state_files()?;
        state
            .ensure_root()
            .map_err(|e| format!("STATE_ERROR: {e}"))?;
        let text = serde_json::to_string(checkpoint).map_err(|e| e.to_string())?;
        state
            .replace_string(ENGINE_CHECKPOINT, &text)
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
            .probe_exists(SEAT_RUNNERS)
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

fn first_err<const N: usize>(results: [Result<(), String>; N]) -> Result<(), String> {
    let mut err = None;
    for res in results {
        if let Err(e) = res
            && err.is_none()
        {
            err = Some(e);
        }
    }
    err.map_or(Ok(()), Err)
}

fn is_archive_suffix(suffix: &str) -> bool {
    let mut parts = suffix.split('-');
    let digits = |part: Option<&str>, len: usize| {
        part.is_some_and(|p| p.len() == len && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let date = digits(parts.next(), 4) && digits(parts.next(), 2) && digits(parts.next(), 2);
    let slot = parts.next().is_none_or(|p| p.parse::<u32>().is_ok());
    date && slot && parts.next().is_none()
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

pub(super) fn try_lock_host_with_retry(
    state: &FilesPower,
    clock: &ClockPower,
) -> Result<Option<HeldLock>, String> {
    if let Some(held) = state
        .try_lock(HOST_LOCK)
        .map_err(|e| format!("HOME_ERROR: {e}"))?
    {
        return Ok(Some(held));
    }
    clock.wait_interval(Duration::from_millis(HOST_LOCK_PROBE_RETRY_MS));
    state
        .try_lock(HOST_LOCK)
        .map_err(|e| format!("HOME_ERROR: {e}"))
}

fn lock_host_meta(config_files: &FilesPower) -> Result<HeldLock, String> {
    let grant = GrantIssuer::new(vec![PowerKind::Clock])
        .issue(PowerKind::Clock)
        .map_err(|e| e.to_string())?;
    let clock = ClockPower::from_grant(grant).map_err(|e| e.to_string())?;
    for _ in 0..HOST_META_LOCK_RETRIES {
        if let Some(held) = config_files
            .try_lock(HOST_META_LOCK)
            .map_err(|e| format!("HOME_ERROR: {e}"))?
        {
            return Ok(held);
        }
        clock.wait_interval(Duration::from_millis(HOST_META_LOCK_WAIT_MS));
    }
    Err(format!(
        "HOME_ERROR: timed out waiting for {HOST_META_LOCK}"
    ))
}

pub(super) fn register_home(
    name: &str,
    config_checkout: &Path,
    disk_budget_bytes: Option<u64>,
    cli_env: &CliEnv,
) -> Result<Registration, String> {
    let Ok(home) = InstallationHome::resolve(name, cli_env) else {
        return Ok(Registration::Kept);
    };
    home.ensure_created_with_budget(config_checkout, disk_budget_bytes)
}

fn parse_host_meta(raw: &str) -> Result<HostMeta, String> {
    let doc = parse_exact_json(raw).map_err(|e| format!("HOME_ERROR: invalid {HOST_META}: {e}"))?;
    let name = match doc.get("name") {
        None => None,
        Some(value) => {
            let parsed = value
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("HOME_ERROR: {HOST_META} field name must be a string"))?;
            Some(parsed.to_owned())
        }
    };
    let dir = doc
        .get("configDir")
        .and_then(ExactJson::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("HOME_ERROR: {HOST_META} missing configDir"))?;
    let paused = match doc.get("paused") {
        None | Some(ExactJson::Bool(false)) => PauseState::Active,
        Some(ExactJson::Bool(true)) => PauseState::Paused,
        Some(_) => {
            return Err(format!(
                "HOME_ERROR: {HOST_META} field paused must be a boolean"
            ));
        }
    };
    let disk_budget_bytes = match doc.get("diskBudgetBytes") {
        None => None,
        Some(value) => Some(parse_disk_budget_bytes(Some(value)).map_err(|err| {
            let clean = err.strip_prefix("INVALID_CONFIG: ").unwrap_or(&err);
            format!("HOME_ERROR: {HOST_META} field {clean}")
        })?),
    };
    Ok(HostMeta {
        name,
        config_dir: PathBuf::from(dir),
        paused,
        disk_budget_bytes,
    })
}

pub(super) fn same_dir(left: &Path, right: &Path) -> bool {
    dir_identity(left).is_some_and(|id| dir_identity(right) == Some(id))
}

fn dir_identity(dir: &Path) -> Option<FileIdentity> {
    let name = dir.file_name()?.to_str()?;
    files_for_dir(dir.parent()?).ok()?.file_identity(name).ok()
}

fn path_identities(dir: &Path) -> Result<BTreeSet<FileIdentity>, String> {
    files_for_dir(dir)?
        .path_identities("")
        .map_err(|e| format!("HOME_ERROR: {e}"))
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

#[cfg(test)]
mod tests {
    use super::{
        CliEnv, ErrorRecord, GateFault, InstallationHome, LAST_PASS, PauseState, RUNNER_ERRORS,
        RegisteredEntry, Registration, RunnerErrorRecord, SeatRunnerRoute, Terminal, Unobservable,
        combine_gate_faults, runner_notice_key, transient_gate_errors,
    };
    use std::collections::BTreeMap;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use telar_core::world::TimestampMs;
    use telar_scratch::scratch;
    use telar_std::host::{RunnerOp, StuckNotice, StuckReason, StuckTarget, TurnPhase, TurnRecord};

    fn test_env(root: &Path) -> CliEnv {
        CliEnv {
            xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
            home: None,
            telar_seat: None,
            cwd: None,
            explicit_instance: None,
            terminal: Terminal::default(),
            argv: Vec::new(),
        }
    }

    #[test]
    fn list_registered_sorts_isolates_invalid_and_ignores_non_instances_and_symlinks() {
        let root = scratch("home-list-registered").unwrap();
        let env = test_env(&root);
        let beta_dir = root.join("checkout-beta");
        let alpha_dir = root.join("checkout-alpha");
        let beta = InstallationHome::resolve("beta", &env).unwrap();
        let alpha = InstallationHome::resolve("alpha", &env).unwrap();
        beta.ensure_created(&beta_dir).unwrap();
        alpha.ensure_created(&alpha_dir).unwrap();
        alpha.set_paused(PauseState::Active).unwrap();

        let cfg_root = env.telar_config_root().unwrap();
        fs::create_dir_all(cfg_root.join("_archive")).unwrap();
        fs::create_dir_all(cfg_root.join("installations")).unwrap();
        fs::create_dir_all(cfg_root.join("corrupt")).unwrap();
        fs::write(cfg_root.join("corrupt/host.json"), "{not-json").unwrap();
        fs::write(cfg_root.join("context.json"), "{}\n").unwrap();
        #[cfg(unix)]
        symlink(alpha.config_dir.as_path(), cfg_root.join("linked")).unwrap();

        let found = InstallationHome::list_registered(&env).unwrap();
        assert_eq!(found.len(), 3);
        assert!(matches!(
            &found[0],
            RegisteredEntry::Valid(r) if r.home.name == "alpha" && r.config_dir == alpha_dir && r.paused == PauseState::Active
        ));
        assert!(matches!(
            &found[1],
            RegisteredEntry::Valid(r) if r.home.name == "beta" && r.config_dir == beta_dir && r.paused == PauseState::Paused
        ));
        assert!(matches!(
            &found[2],
            RegisteredEntry::Invalid { home, .. } if home.name == "corrupt"
        ));
    }

    #[test]
    fn last_pass_carries_the_host_version_and_old_records_still_parse() {
        let root = scratch("home-last-pass").unwrap();
        let home = InstallationHome::resolve("alpha", &test_env(&root)).unwrap();
        home.ensure_created(&root.join("checkout")).unwrap();
        home.write_last_pass(TimestampMs::new(7)).unwrap();
        let record = home.read_last_pass().unwrap().unwrap();
        assert_eq!(record.version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
        home.state_files()
            .unwrap()
            .replace_string(LAST_PASS, "{\"lastPassAt\": 1}\n")
            .unwrap();
        let old = home.read_last_pass().unwrap().unwrap();
        assert_eq!((old.last_pass_at, old.version), (1, None));
    }

    #[test]
    fn ensure_created_registers_paused_keeps_an_active_entry_and_moves_a_paused_one() {
        let root = scratch("home-pause-preserve").unwrap();
        let env = test_env(&root);
        let checkout = root.join("checkout");
        let elsewhere = root.join("elsewhere");
        fs::create_dir_all(&checkout).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        let home = InstallationHome::resolve("alpha", &env).unwrap();
        assert_eq!(
            home.ensure_created(&checkout).unwrap(),
            Registration::Written
        );
        let raw_paused = fs::read_to_string(home.config_dir.join("host.json")).unwrap();
        assert!(raw_paused.contains("\"paused\": true"), "{raw_paused}");

        home.set_paused(PauseState::Active).unwrap();
        let raw_active = fs::read_to_string(home.config_dir.join("host.json")).unwrap();
        assert!(!raw_active.contains("\"paused\""), "{raw_active}");
        assert_eq!(home.ensure_created(&checkout).unwrap(), Registration::Kept);
        let respelled = root.join("link");
        symlink(&checkout, &respelled).unwrap();
        assert_eq!(home.ensure_created(&respelled).unwrap(), Registration::Kept);
        assert_eq!(
            fs::read_to_string(home.config_dir.join("host.json")).unwrap(),
            raw_active
        );
        assert_eq!(
            home.ensure_created(&elsewhere).unwrap(),
            Registration::Elsewhere(checkout)
        );
        assert_eq!(
            fs::read_to_string(home.config_dir.join("host.json")).unwrap(),
            raw_active
        );

        home.set_paused(PauseState::Paused).unwrap();
        assert_eq!(
            home.ensure_created(&elsewhere).unwrap(),
            Registration::Written
        );
        let meta = home.read_host_meta().unwrap().unwrap();
        assert_eq!(meta.config_dir, elsewhere);
        assert_eq!(meta.paused, PauseState::Paused);
    }

    #[test]
    fn error_record_tracks_consecutive_failures_backward_compatibly() {
        let legacy: ErrorRecord =
            serde_json::from_str(r#"{"code":"CHECK_ERROR","message":"boom","fix":"retry"}"#)
                .unwrap();
        assert_eq!(legacy.consecutive_failures, 0);
        assert!(!legacy.is_broken_gate());
        let encoded_legacy = serde_json::to_string(&legacy).unwrap();
        assert!(!encoded_legacy.contains("consecutiveFailures"));

        let pass1 = ErrorRecord {
            consecutive_failures: 1,
            ..legacy.clone()
        };
        assert!(!pass1.is_broken_gate());
        let encoded_p1 = serde_json::to_string(&pass1).unwrap();
        assert!(encoded_p1.contains("\"consecutiveFailures\":1"));

        let pass2 = ErrorRecord {
            consecutive_failures: 2,
            ..legacy.clone()
        };
        assert!(pass2.is_broken_gate());
        let proc_fault = GateFault::Error(ErrorRecord {
            code: String::from("PROCESS_ERROR"),
            consecutive_failures: 2,
            ..legacy.clone()
        });
        let net_fault = GateFault::Error(ErrorRecord {
            code: String::from("NETWORK_ERROR"),
            consecutive_failures: 3,
            ..legacy
        });
        assert_eq!(
            proc_fault.fingerprint_input(),
            net_fault.fingerprint_input()
        );
        assert_eq!(proc_fault.scoped_reason(), "PROCESS_ERROR");
        assert_eq!(net_fault.scoped_reason(), "NETWORK_ERROR");

        let unobs = BTreeMap::from([(
            String::from("u"),
            Unobservable {
                why: String::from("missing"),
                since: 1,
            },
        )]);
        let errs = BTreeMap::from([(String::from("p1"), pass1), (String::from("p2"), pass2)]);
        let faults = combine_gate_faults(&unobs, &errs);
        assert!(matches!(faults.get("u"), Some(GateFault::Unobservable(_))));
        assert!(!faults.contains_key("p1"));
        assert!(matches!(faults.get("p2"), Some(GateFault::Error(_))));
        let transient = transient_gate_errors(&errs);
        assert_eq!(transient.keys().collect::<Vec<_>>(), vec!["p1"]);
    }

    fn sample_runner_error() -> RunnerErrorRecord {
        RunnerErrorRecord {
            role: String::from("worker"),
            operation: RunnerOp::End,
            code: String::from("RUNNER_ERROR"),
            message: String::from("boom"),
            fingerprint: String::from("fp"),
            consecutive_failures: 1,
            first_failed_at_ms: 1,
            last_failed_at_ms: 1,
            next_retry_at_ms: 2,
            notified_episode: None,
            work_digest: None,
            first_failed_seq: None,
        }
    }

    fn seed_seat_private_state(home: &InstallationHome, seat: &str) {
        home.state_files()
            .unwrap()
            .replace_string(&format!("seats/{seat}.json"), "{}\n")
            .unwrap();
        home.write_turn(&TurnRecord {
            seat: seat.to_owned(),
            thread: String::from("t-1"),
            digest: String::from("d1"),
            told_turn: String::from("1"),
            phase: TurnPhase::Woken,
            cases: vec![String::from("c-000001")],
            debt_digests: Vec::new(),
            standing_only: false,
            standing_digests: Vec::new(),
            reason: None,
            notified_episode: None,
            started_at_ms: None,
        })
        .unwrap();
        let notice = |ep: &str| StuckNotice {
            episode: ep.to_owned(),
            seat: seat.to_owned(),
            role: String::from("worker"),
            cases: vec![String::from("c-000001")],
            reason: StuckReason::EndedIdleWithoutActing,
            last_reply: None,
            target: StuckTarget::Role {
                role: String::from("lead"),
            },
        };
        home.record_stuck_notice(&notice("ep-seat")).unwrap();
        home.record_stuck_notice_at(&runner_notice_key(seat), &notice("ep-run"))
            .unwrap();
        let mut errs: BTreeMap<String, RunnerErrorRecord> =
            home.read_state_map(RUNNER_ERRORS).unwrap();
        errs.insert(seat.to_owned(), sample_runner_error());
        home.write_state_map(RUNNER_ERRORS, &errs).unwrap();
        let route = SeatRunnerRoute {
            runner: String::from("acme/runner/r/1"),
            options: BTreeMap::new(),
        };
        home.write_seat_runner(seat, &route).unwrap();
    }

    #[test]
    fn clean_and_sweep_remove_all_five_private_state_stores_and_keep_active_seats() {
        let root = scratch("home-clean-sweep").unwrap();
        let home = InstallationHome::resolve("alpha", &test_env(&root)).unwrap();
        home.ensure_created(&root.join("checkout")).unwrap();
        seed_seat_private_state(&home, "s-000001");
        seed_seat_private_state(&home, "s-000002");

        home.clean_seat_private_state("s-000001").unwrap();
        assert!(!home.state_dir.join("seats/s-000001.json").exists());
        assert!(!home.state_dir.join("turns/s-000001.json").exists());
        assert!(home.read_seat_runner("s-000001").unwrap().is_none());
        let notices = home.read_stuck_notices().unwrap();
        assert!(!notices.contains_key("s-000001"));
        assert!(!notices.contains_key(&runner_notice_key("s-000001")));
        assert!(notices.contains_key("s-000002"));
        assert!(notices.contains_key(&runner_notice_key("s-000002")));
        let errs: BTreeMap<String, RunnerErrorRecord> = home.read_state_map(RUNNER_ERRORS).unwrap();
        assert!(!errs.contains_key("s-000001"));
        assert!(errs.contains_key("s-000002"));

        seed_seat_private_state(&home, "s-000001");
        home.sweep_closed_seat_state(|seat| seat == "s-000001")
            .unwrap();
        assert!(!home.state_dir.join("seats/s-000001.json").exists());
        assert!(!home.state_dir.join("turns/s-000001.json").exists());
        assert!(home.read_seat_runner("s-000001").unwrap().is_none());
        assert!(home.state_dir.join("seats/s-000002.json").exists());
        assert!(home.state_dir.join("turns/s-000002.json").exists());
        assert!(home.read_seat_runner("s-000002").unwrap().is_some());
    }

    #[test]
    fn clean_seat_private_state_attempts_all_five_removals_before_returning_first_error() {
        let root = scratch("home-clean-partial").unwrap();
        let outside = scratch("home-clean-partial-out").unwrap();
        let home = InstallationHome::resolve("alpha", &test_env(&root)).unwrap();
        home.ensure_created(&root.join("checkout")).unwrap();
        seed_seat_private_state(&home, "s-000001");
        fs::remove_file(home.state_dir.join("seats/s-000001.json")).unwrap();
        fs::write(outside.join("target.json"), "{}").unwrap();
        symlink(
            outside.join("target.json"),
            home.state_dir.join("seats/s-000001.json"),
        )
        .unwrap();

        let err = home.clean_seat_private_state("s-000001").unwrap_err();
        assert!(err.contains("symlink rejected"), "{err}");
        assert!(!home.state_dir.join("turns/s-000001.json").exists());
        assert!(home.read_stuck_notices().unwrap().is_empty());
        assert!(
            home.read_state_map::<RunnerErrorRecord>(RUNNER_ERRORS)
                .unwrap()
                .is_empty()
        );
        assert!(home.read_seat_runner("s-000001").unwrap().is_none());
    }
}
