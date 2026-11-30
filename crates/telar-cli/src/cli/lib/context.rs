use super::config::config_instance_name;
use super::home::{CliEnv, InstallationHome, files_for_dir};
use super::installation::CONFIG;
use super::refusal::cli_refusal;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use telar_core::case::Refusal;
use telar_core::protocol::{ExactJson, parse_exact_json};
use telar_powers::files::FilesPower;
use telar_std::host::SeatAddress;

const CONTEXT_FILE: &str = "context.json";
const CONTEXT_FORMAT: &str = "telar.context/1";
const ORDER_FIX: &str = "Set TELAR_SEAT=<instance>/<seat>, run telar under the directory of a telar.config.ts, or choose an instance with telar use <instance>.";

pub(super) enum Context {
    Seat(SeatAddress),
    Config(PathBuf),
    Active(String),
}

impl Context {
    pub(super) fn resolve(cli_env: &CliEnv) -> Result<Self, Refusal> {
        if let Some(address) = seat_address(cli_env)? {
            return Ok(Self::Seat(address));
        }
        if let Some(dir) = cli_env.cwd.as_deref().and_then(find_config) {
            return Ok(Self::Config(dir));
        }
        read_active(cli_env)?.map(Self::Active).ok_or_else(|| {
            cli_refusal(
                "NO_INSTANCE",
                "no instance resolves from this directory",
                ORDER_FIX,
            )
        })
    }

    pub(super) const fn rule(&self) -> &'static str {
        match self {
            Self::Seat(_) => "TELAR_SEAT",
            Self::Config(_) => "config",
            Self::Active(_) => "active",
        }
    }

    pub(super) const fn seat(&self) -> Option<&SeatAddress> {
        match self {
            Self::Seat(address) => Some(address),
            Self::Config(_) | Self::Active(_) => None,
        }
    }

    pub(super) fn instance(&self) -> Result<String, Refusal> {
        match self {
            Self::Seat(address) => Ok(address.installation.clone()),
            Self::Active(instance) => Ok(instance.clone()),
            Self::Config(dir) => config_instance_name(dir).map_err(|msg| {
                cli_refusal(
                    "INVALID_CONFIG",
                    msg,
                    "Fix telar.config.ts and run telar check.",
                )
            }),
        }
    }

    pub(super) fn home(&self, cli_env: &CliEnv) -> Result<InstallationHome, Refusal> {
        InstallationHome::resolve(&self.instance()?, cli_env).map_err(home_error)
    }

    pub(super) fn config_dir(&self, cli_env: &CliEnv) -> Result<Option<PathBuf>, Refusal> {
        match self {
            Self::Config(dir) => Ok(Some(dir.clone())),
            Self::Seat(address) => match cli_env.cwd.as_deref().and_then(find_config) {
                Some(dir) => same_instance(&address.installation, dir).map(Some),
                None => self.home(cli_env)?.read_config_dir().map_err(home_error),
            },
            Self::Active(_) => self.home(cli_env)?.read_config_dir().map_err(home_error),
        }
    }

    pub(super) fn require_config_dir(&self, cli_env: &CliEnv) -> Result<PathBuf, Refusal> {
        self.config_dir(cli_env)?.ok_or_else(|| {
            cli_refusal(
                "NO_CONFIG",
                format!(
                    "instance {} has no configuration directory on this machine",
                    self.instance().unwrap_or_default()
                ),
                "Run telar where its telar.config.ts is, or run telar host there once.",
            )
        })
    }
}

fn same_instance(instance: &str, dir: PathBuf) -> Result<PathBuf, Refusal> {
    let found = config_instance_name(&dir).map_err(|msg| {
        cli_refusal(
            "INVALID_CONFIG",
            msg,
            "Fix telar.config.ts and run telar check.",
        )
    })?;
    if found == instance {
        return Ok(dir);
    }
    Err(cli_refusal(
        "CONFIG_MISMATCH",
        format!(
            "TELAR_SEAT names instance {instance}, but the telar.config.ts found at {} is instance {found}",
            dir.display()
        ),
        format!(
            "Run telar outside instance {found}'s configuration, or unset TELAR_SEAT to act on {found}."
        ),
    ))
}

pub(super) fn seat_address(cli_env: &CliEnv) -> Result<Option<SeatAddress>, Refusal> {
    cli_env
        .seat_address()
        .map_err(|msg| cli_refusal("INVALID_SEAT", msg, "Set TELAR_SEAT=<instance>/<seat>."))
}

fn find_config(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|dir| {
            files_for_dir(dir)
                .and_then(|files| files.exists(CONFIG).map_err(|e| e.to_string()))
                .unwrap_or(false)
        })
        .map(Path::to_path_buf)
}

fn read_active(cli_env: &CliEnv) -> Result<Option<String>, Refusal> {
    let files = config_root_files(cli_env)?;
    if !files.exists(CONTEXT_FILE).unwrap_or(false) {
        return Ok(None);
    }
    let raw = files
        .read_to_string(CONTEXT_FILE)
        .map_err(|e| context_error(&e.to_string()))?;
    let parsed = parse_exact_json(&raw).map_err(|e| context_error(&e.to_string()))?;
    let format = parsed.get("format").and_then(ExactJson::as_str);
    let instance = parsed.get("instance").and_then(ExactJson::as_str);
    match (format, instance) {
        (Some(CONTEXT_FORMAT), Some(instance)) if !instance.is_empty() => {
            Ok(Some(instance.to_owned()))
        }
        _ => Err(context_error(&format!(
            "expected {{\"format\":\"{CONTEXT_FORMAT}\",\"instance\":<name>}}"
        ))),
    }
}

pub(super) fn use_instance(instance: &str, cli_env: &CliEnv) -> Result<String, Refusal> {
    let home = InstallationHome::resolve(instance, cli_env).map_err(home_error)?;
    if home.read_config_dir().ok().flatten().is_none() {
        return Err(cli_refusal(
            "UNKNOWN_INSTANCE",
            format!("instance {instance} has no home on this machine"),
            "Run telar host once where its telar.config.ts is, then telar use <instance>.",
        ));
    }
    let files = config_root_files(cli_env)?;
    let text = format!(
        "{}\n",
        json!({"format": CONTEXT_FORMAT, "instance": instance})
    );
    files
        .ensure_root()
        .and_then(|()| files.replace_string(CONTEXT_FILE, &text))
        .map_err(|e| context_error(&e.to_string()))?;
    Ok(format!("USING {instance}"))
}

pub(super) fn describe(cli_env: &CliEnv) -> Result<String, Refusal> {
    let context = Context::resolve(cli_env)?;
    let home = context.home(cli_env)?;
    let mut out = Map::new();
    out.insert(String::from("instance"), json!(home.name));
    if let Some(address) = context.seat() {
        out.insert(String::from("seat"), json!(address.seat));
    }
    out.insert(String::from("rule"), json!(context.rule()));
    if let Some(dir) = context.config_dir(cli_env)? {
        out.insert(String::from("configDir"), json!(dir));
    }
    out.insert(String::from("trail"), json!(home.trail_path()));
    Ok(Value::Object(out).to_string())
}

fn config_root_files(cli_env: &CliEnv) -> Result<FilesPower, Refusal> {
    cli_env
        .telar_config_root()
        .and_then(|root| files_for_dir(&root))
        .map_err(home_error)
}

fn home_error(msg: String) -> Refusal {
    cli_refusal("HOME_ERROR", msg, "Check HOME and the XDG directories.")
}

fn context_error(msg: &str) -> Refusal {
    cli_refusal(
        "INVALID_CONTEXT",
        format!("{CONTEXT_FILE}: {msg}"),
        "Run telar use <instance> to rewrite it.",
    )
}
