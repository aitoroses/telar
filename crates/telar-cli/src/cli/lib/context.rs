use super::config::config_instance_name;
use super::home::{CliEnv, InstallationHome, PauseState, RegisteredEntry, files_for_dir};
use super::installation::CONFIG;
use super::query::open_readonly_store;
use super::refusal::cli_refusal;
use super::{default_evaluators, default_validators};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use telar_core::case::{Refusal, ReplayedWorld, replay_from_store_with};
use telar_core::protocol::{CasesSpec, ExactJson, ViewKind, parse_exact_json};
use telar_core::seat::{SeatId, SeatKey, SeatRecord};
use telar_core::trail::{Entry, Fact, TrailStore};
use telar_powers::files::FilesPower;
use telar_std::host::SeatAddress;
use telar_store::sqlite::SqliteTrailStore;

const CONTEXT_FILE: &str = "context.json";
const CONTEXT_FORMAT: &str = "telar.context/1";

pub(super) enum Context {
    Explicit {
        instance: String,
        seat: Option<SeatAddress>,
    },
    Seat(SeatAddress),
    Config(PathBuf),
    Active(String),
    Only(String),
}

impl Context {
    pub(super) fn resolve(cli_env: &CliEnv) -> Result<Self, Refusal> {
        if let Some(instance) = &cli_env.explicit_instance {
            return resolve_explicit(instance, cli_env);
        }
        if let Some(address) = seat_address(cli_env)? {
            return Ok(Self::Seat(address));
        }
        if let Some(dir) = cli_env.cwd.as_deref().and_then(find_config) {
            return Ok(Self::Config(dir));
        }
        if let Some(instance) = read_active(cli_env)? {
            return Ok(Self::Active(instance));
        }
        let entries = InstallationHome::list_registered(cli_env).map_err(home_error)?;
        match entries.as_slice() {
            [RegisteredEntry::Valid(only)] => Ok(Self::Only(only.home.name.clone())),
            _ => Err(no_instance(&registered_names(&entries))),
        }
    }

    pub(super) const fn rule(&self) -> &'static str {
        match self {
            Self::Explicit { .. } => "explicit",
            Self::Seat(_) => "TELAR_SEAT",
            Self::Config(_) => "config",
            Self::Active(_) => "active",
            Self::Only(_) => "only",
        }
    }

    pub(super) const fn seat(&self) -> Option<&SeatAddress> {
        match self {
            Self::Seat(address)
            | Self::Explicit {
                seat: Some(address),
                ..
            } => Some(address),
            Self::Explicit { seat: None, .. }
            | Self::Config(_)
            | Self::Active(_)
            | Self::Only(_) => None,
        }
    }

    pub(super) fn instance(&self) -> Result<String, Refusal> {
        match self {
            Self::Explicit { instance, .. } | Self::Active(instance) | Self::Only(instance) => {
                Ok(instance.clone())
            }
            Self::Seat(address) => Ok(address.installation.clone()),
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
            Self::Explicit { .. } | Self::Active(_) | Self::Only(_) => {
                self.home(cli_env)?.read_config_dir().map_err(home_error)
            }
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

fn resolve_explicit(instance: &str, cli_env: &CliEnv) -> Result<Context, Refusal> {
    let mut same_seat = None;
    if let Some(address) = seat_address(cli_env)? {
        if address.installation == instance {
            same_seat = Some(address);
        } else {
            require_all_view_seat(&address, cli_env)?;
        }
    }
    drop(InstallationHome::resolve(instance, cli_env).map_err(home_error)?);
    Ok(Context::Explicit {
        instance: instance.to_owned(),
        seat: same_seat,
    })
}

fn registered_names(entries: &[RegisteredEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| match entry {
            RegisteredEntry::Valid(registered) => registered.home.name.clone(),
            RegisteredEntry::Invalid { home, .. } => home.name.clone(),
        })
        .collect()
}

fn no_instance(names: &[String]) -> Refusal {
    if names.is_empty() {
        return cli_refusal(
            "NO_INSTANCE",
            "no instance resolves from this directory; none registered",
            "Start one with telar init <installation>.",
        );
    }
    cli_refusal(
        "NO_INSTANCE",
        format!(
            "no instance resolves from this directory; registered: {}",
            names.join(", ")
        ),
        "Pick one with telar use <instance>, or pass -i <instance>.",
    )
}

pub(super) fn unresolved_names(cli_env: &CliEnv) -> Option<Vec<String>> {
    match Context::resolve(cli_env) {
        Err(refusal) if refusal.code() == "NO_INSTANCE" => {
            InstallationHome::list_registered(cli_env)
                .ok()
                .map(|entries| registered_names(&entries))
                .filter(|names| !names.is_empty())
        }
        Ok(_) | Err(_) => None,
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

pub(super) fn pause_instance(target: Option<&str>, cli_env: &CliEnv) -> Result<String, Refusal> {
    set_instance_pause(target, PauseState::Paused, cli_env)
}

pub(super) fn resume_instance(target: Option<&str>, cli_env: &CliEnv) -> Result<String, Refusal> {
    set_instance_pause(target, PauseState::Active, cli_env)
}

fn set_instance_pause(
    target: Option<&str>,
    state: PauseState,
    cli_env: &CliEnv,
) -> Result<String, Refusal> {
    authorize_cross_instance(cli_env)?;
    let instance = match target {
        Some(name) => name.to_owned(),
        None => Context::resolve(cli_env)?.instance()?,
    };
    let home = InstallationHome::resolve(&instance, cli_env).map_err(home_error)?;
    if home.read_config_dir().ok().flatten().is_none() {
        return Err(cli_refusal(
            "UNKNOWN_INSTANCE",
            format!("instance {instance} has no home on this machine"),
            "Run telar check or telar host once where its telar.config.ts is.",
        ));
    }
    home.set_paused(state).map_err(home_error)?;
    let verb = match state {
        PauseState::Paused => "PAUSED",
        PauseState::Active => "RESUMED",
    };
    Ok(format!("{verb} {instance}"))
}

pub(super) fn authorize_cross_instance(cli_env: &CliEnv) -> Result<(), Refusal> {
    if let Some(address) = seat_address(cli_env)? {
        require_all_view_seat(&address, cli_env)?;
    }
    Ok(())
}

pub(super) fn refuse_seat_host(cli_env: &CliEnv, verb: &str) -> Result<(), Refusal> {
    if let Some(address) = seat_address(cli_env)? {
        return Err(cli_refusal(
            "SEAT_VIEW_REFUSED",
            format!(
                "seat {}/{} cannot run telar {verb}, which acts on whole installations",
                address.installation, address.seat
            ),
            format!("Run telar {verb} without TELAR_SEAT."),
        ));
    }
    Ok(())
}

pub(super) fn forget_active(instance: &str, cli_env: &CliEnv) -> Result<(), Refusal> {
    if read_active(cli_env).ok().flatten().as_deref() != Some(instance) {
        return Ok(());
    }
    config_root_files(cli_env)?
        .remove_file(CONTEXT_FILE)
        .map(drop)
        .map_err(|e| context_error(&e.to_string()))
}

fn require_all_view_seat(address: &SeatAddress, cli_env: &CliEnv) -> Result<(), Refusal> {
    if seat_has_all_view(address, cli_env) {
        return Ok(());
    }
    Err(cli_refusal(
        "SEAT_VIEW_REFUSED",
        format!(
            "seat {}/{} does not hold view \"all\" and cannot access sibling instances",
            address.installation, address.seat
        ),
        "Run without TELAR_SEAT, or from an active seat whose role declares view \"all\".",
    ))
}

fn seat_has_all_view(address: &SeatAddress, cli_env: &CliEnv) -> bool {
    let Ok(home) = InstallationHome::resolve(&address.installation, cli_env) else {
        return false;
    };
    let Ok(seat_id) = SeatId::new(&address.seat) else {
        return false;
    };
    let Ok(store) = open_readonly_store(&home) else {
        return false;
    };
    let Ok(world) =
        replay_from_store_with(&store, &default_validators(), &mut default_evaluators())
    else {
        return false;
    };
    let Some(seat) = world.seats().get(&seat_id) else {
        return false;
    };
    if seat.as_active().is_none() {
        return false;
    }
    let Some(spec) = active_cases_spec(&store, world.entries()) else {
        return false;
    };
    role_has_all_view(&spec, &world, seat)
}

fn active_cases_spec(store: &SqliteTrailStore, entries: &[Entry]) -> Option<CasesSpec> {
    let active_hash = entries
        .iter()
        .rev()
        .find(|entry| matches!(entry.fact(), Fact::SpecAdopted { .. }))
        .or_else(|| entries.last())
        .map(Entry::spec_version)?;
    let artifacts = store.read_spec_artifacts().ok()?;
    for raw in artifacts {
        let Ok(checked) = raw.check() else {
            continue;
        };
        if checked.cases_hash() != active_hash {
            continue;
        }
        let Ok(spec) = CasesSpec::from_canonical_json(checked.canonical_json()) else {
            return None;
        };
        if spec.cases_hash() == active_hash {
            return Some(spec);
        }
    }
    None
}

fn role_has_all_view(spec: &CasesSpec, world: &ReplayedWorld, seat: &SeatRecord) -> bool {
    let base_all = spec
        .roles()
        .get(seat.role())
        .is_some_and(|policy| policy.kind() == ViewKind::All);
    if !base_all {
        return false;
    }
    let anchor = match seat.binding() {
        SeatKey::Case { case_id } | SeatKey::Ancestor { case_id, .. } => Some(case_id),
        SeatKey::All | SeatKey::Field { .. } => None,
    };
    anchor
        .and_then(|cid| world.cases().get(cid))
        .is_none_or(|snapshot| {
            spec.effective_role_view(snapshot.protocol(), seat.role())
                .is_some_and(|policy| policy.kind() == ViewKind::All)
        })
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
