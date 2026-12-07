use super::context::authorize_cross_instance;
use super::home::{
    CliEnv, HostLastError, InstallationHome, LastPassRecord, PauseState, RegisteredEntry,
    RegisteredInstance,
};
use super::query::open_readonly_store;
use super::refusal::cli_refusal;
use super::status_text::render_registered;
use super::table::OutputFormat;
use super::{default_evaluators, default_validators};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::PathBuf;
use telar_core::case::{OpenDebt, Refusal, ReplayedWorld, replay_from_store_with};
use telar_core::seat::SeatHolder;

struct InstanceStatus {
    instance: String,
    config_dir: Option<PathBuf>,
    host_status: &'static str,
    last_pass: Option<LastPassRecord>,
    last_error: Option<HostLastError>,
    waiting_debts: usize,
    actionable_debts: usize,
    standing_debts: usize,
    stuck_seats: Vec<Value>,
    seats: Vec<Value>,
}

struct TrailSummary {
    waiting_debts: usize,
    actionable_debts: usize,
    standing_debts: usize,
    stuck_seats: Vec<Value>,
    seats: Vec<Value>,
    error: Option<HostLastError>,
}

pub(super) struct HostState {
    pub(super) status: &'static str,
    pub(super) last_pass: Option<LastPassRecord>,
    pub(super) last_error: Option<HostLastError>,
}

pub(super) fn cmd_status_all(
    format: OutputFormat,
    cli_env: &CliEnv,
    err: &mut impl Write,
) -> Result<String, Refusal> {
    authorize_cross_instance(cli_env)?;
    let entries = InstallationHome::list_registered(cli_env)
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check HOME and the XDG directories."))?;
    if format == OutputFormat::Auto {
        return Ok(render_registered(&entries, err));
    }
    let rows: Vec<Value> = entries
        .iter()
        .map(|entry| instance_status_json(&inspect_entry(entry)))
        .collect();
    Ok(json!({ "instances": rows }).to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LockState {
    Held,
    Free,
}

fn inspect_entry(entry: &RegisteredEntry) -> InstanceStatus {
    match entry {
        RegisteredEntry::Valid(reg) => inspect_instance(reg),
        RegisteredEntry::Invalid { home, error } => inspect_invalid(home, error),
    }
}

pub(super) fn invalid_state(home: &InstallationHome, error: &str) -> HostState {
    HostState {
        status: "error",
        last_pass: home.read_last_pass().ok().flatten(),
        last_error: Some(probe_error("INVALID_REGISTRATION", error.to_owned())),
    }
}

fn inspect_invalid(home: &InstallationHome, error: &str) -> InstanceStatus {
    let host = invalid_state(home, error);
    InstanceStatus {
        instance: home.name.clone(),
        config_dir: None,
        host_status: host.status,
        last_pass: host.last_pass,
        last_error: host.last_error,
        waiting_debts: 0,
        actionable_debts: 0,
        standing_debts: 0,
        stuck_seats: Vec::new(),
        seats: Vec::new(),
    }
}

fn inspect_instance(reg: &RegisteredInstance) -> InstanceStatus {
    let trail = inspect_trail(&reg.home);
    let host = host_state(reg, trail.error);
    InstanceStatus {
        instance: reg.home.name.clone(),
        config_dir: Some(reg.config_dir.clone()),
        host_status: host.status,
        last_pass: host.last_pass,
        last_error: host.last_error,
        waiting_debts: trail.waiting_debts,
        actionable_debts: trail.actionable_debts,
        standing_debts: trail.standing_debts,
        stuck_seats: trail.stuck_seats,
        seats: trail.seats,
    }
}

pub(super) fn host_state(
    reg: &RegisteredInstance,
    trail_error: Option<HostLastError>,
) -> HostState {
    let mut probe_err: Option<HostLastError> = None;
    let lock = match reg.home.is_host_running() {
        Ok(true) => LockState::Held,
        Ok(false) => LockState::Free,
        Err(msg) => {
            probe_err = Some(probe_error("STATE_ERROR", msg));
            LockState::Free
        }
    };
    let last_pass = match reg.home.read_last_pass() {
        Ok(record) => record,
        Err(msg) => {
            probe_err.get_or_insert_with(|| probe_error("STATE_ERROR", msg));
            None
        }
    };
    let persisted_error = match reg.home.read_last_error() {
        Ok(err) => err,
        Err(msg) => {
            probe_err.get_or_insert_with(|| probe_error("STATE_ERROR", msg));
            None
        }
    };
    if let Some(err) = trail_error {
        probe_err.get_or_insert(err);
    }
    let last_error = probe_err.clone().or(persisted_error);
    HostState {
        status: classify_host_status(reg.paused, lock, probe_err.as_ref(), last_error.as_ref()),
        last_pass,
        last_error,
    }
}

pub(super) fn probe_error(code: &str, message: String) -> HostLastError {
    HostLastError {
        at: 0,
        code: code.to_owned(),
        message,
    }
}

fn classify_host_status(
    paused: PauseState,
    lock: LockState,
    live_probe_error: Option<&HostLastError>,
    last_error: Option<&HostLastError>,
) -> &'static str {
    if live_probe_error.is_some() {
        "error"
    } else if paused == PauseState::Paused {
        "paused"
    } else if last_error.is_some() {
        "error"
    } else if lock == LockState::Held {
        "running"
    } else {
        "stopped"
    }
}

fn inspect_trail(home: &InstallationHome) -> TrailSummary {
    match home.probe_trail() {
        Ok(false) => {
            return TrailSummary {
                waiting_debts: 0,
                actionable_debts: 0,
                standing_debts: 0,
                stuck_seats: Vec::new(),
                seats: Vec::new(),
                error: None,
            };
        }
        Ok(true) => {}
        Err(msg) => return trail_error("TRAIL_ERROR", msg),
    }
    let store = match open_readonly_store(home) {
        Ok(store) => store,
        Err((code, message)) => return trail_error(code, message),
    };
    let world =
        match replay_from_store_with(&store, &default_validators(), &mut default_evaluators()) {
            Ok(world) => world,
            Err(err) => return trail_error("REPLAY_ERROR", err.to_string()),
        };
    let (actionable_debts, standing_debts) = count_waiting_debts(&world);
    let waiting_debts = actionable_debts.saturating_add(standing_debts);
    let (active_ids, seats) = collect_active_seats(&world);
    let (stuck_seats, stuck_err) = match home.read_stuck_seats(&active_ids) {
        Ok(records) => (
            records
                .into_iter()
                .map(|rec| json!({"seat": rec.seat, "thread": rec.thread, "digest": rec.digest}))
                .collect(),
            None,
        ),
        Err(msg) => (Vec::new(), Some(probe_error("STATE_ERROR", msg))),
    };
    TrailSummary {
        waiting_debts,
        actionable_debts,
        standing_debts,
        stuck_seats,
        seats,
        error: stuck_err,
    }
}

fn count_waiting_debts(world: &ReplayedWorld) -> (usize, usize) {
    let mut actionable = 0usize;
    let mut standing = 0usize;
    for debt in world.cases().keys().flat_map(|cid| world.debts(cid)) {
        if !OpenDebt::is_waiting(debt) {
            continue;
        }
        if debt.is_standing() {
            standing = standing.saturating_add(1);
        } else {
            actionable = actionable.saturating_add(1);
        }
    }
    (actionable, standing)
}

fn collect_active_seats(world: &ReplayedWorld) -> (BTreeSet<String>, Vec<Value>) {
    let mut active_ids = BTreeSet::new();
    let mut seats = Vec::new();
    for (id, rec) in world.seats() {
        if rec.as_active().is_none() {
            continue;
        }
        active_ids.insert(id.as_str().to_owned());
        seats.push(json!({
            "seat": id.as_str(),
            "role": rec.role().as_str(),
            "holder": holder_value(rec.holder()),
        }));
    }
    (active_ids, seats)
}

fn trail_error(code: &str, message: String) -> TrailSummary {
    TrailSummary {
        waiting_debts: 0,
        actionable_debts: 0,
        standing_debts: 0,
        stuck_seats: Vec::new(),
        seats: Vec::new(),
        error: Some(probe_error(code, message)),
    }
}

fn holder_value(holder: &SeatHolder) -> Value {
    let map: Map<String, Value> = holder
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), json!(v.as_str())))
        .collect();
    Value::Object(map)
}

fn instance_status_json(item: &InstanceStatus) -> Value {
    let mut map = Map::new();
    map.insert(String::from("instance"), json!(item.instance));
    map.insert(String::from("configDir"), json!(item.config_dir));
    map.insert(String::from("hostStatus"), json!(item.host_status));
    let last_pass = item.last_pass.as_ref();
    map.insert(
        String::from("lastPassAt"),
        json!(last_pass.map(|record| record.last_pass_at)),
    );
    map.insert(
        String::from("lastPassVersion"),
        json!(last_pass.and_then(|record| record.version.as_deref())),
    );
    if let Some(err) = &item.last_error {
        map.insert(String::from("lastError"), json!(err));
    }
    map.insert(String::from("waitingDebts"), json!(item.waiting_debts));
    map.insert(
        String::from("actionableDebts"),
        json!(item.actionable_debts),
    );
    map.insert(String::from("standingDebts"), json!(item.standing_debts));
    map.insert(
        String::from("stuckSeats"),
        Value::Array(item.stuck_seats.clone()),
    );
    map.insert(String::from("seats"), Value::Array(item.seats.clone()));
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::cmd_status_all;
    use crate::cli::lib::home::{
        CliEnv, HostLastError, InstallationHome, PauseState, TerminalMode,
    };
    use crate::cli::lib::table::OutputFormat;
    use serde_json::Value;
    use telar_scratch::scratch;

    #[test]
    fn status_all_renders_text_on_a_tty_and_json_with_the_flag() {
        let root = scratch("status-all-tty").unwrap();
        let env = CliEnv {
            xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
            home: None,
            telar_seat: None,
            cwd: None,
            explicit_instance: None,
            terminal: TerminalMode::Tty,
            argv: Vec::new(),
        };
        let alpha = InstallationHome::resolve("alpha", &env).unwrap();
        alpha.ensure_created(&root.join("team-alpha")).unwrap();
        alpha.set_paused(PauseState::Active).unwrap();
        let beta = InstallationHome::resolve("beta", &env).unwrap();
        beta.ensure_created(&root.join("team-beta")).unwrap();
        beta.set_paused(PauseState::Paused).unwrap();
        alpha
            .write_last_error(&HostLastError {
                at: 1_700_000_000_000,
                code: String::from("CONFIG_TYPES"),
                message: String::from("bad config"),
            })
            .unwrap();

        let text = cmd_status_all(OutputFormat::Auto, &env, &mut Vec::new()).unwrap();
        let cli = env!("CARGO_PKG_VERSION");
        assert_eq!(
            text,
            format!(
                "alpha  host error  telar -  (cli {cli})\nimports  -\nerror  CONFIG_TYPES: bad config\nwaiting on you\n  nothing\nworking now\n  nothing\n\nbeta  host paused  telar -  (cli {cli})\nimports  -\nwaiting on you\n  nothing\nworking now\n  nothing"
            )
        );

        let raw_json = cmd_status_all(OutputFormat::Json, &env, &mut Vec::new()).unwrap();
        let parsed: Value = serde_json::from_str(&raw_json).unwrap();
        assert_eq!(parsed["instances"][0]["hostStatus"], "error");
        assert_eq!(parsed["instances"][0]["actionableDebts"], 0);
        assert_eq!(parsed["instances"][0]["standingDebts"], 0);
        assert_eq!(parsed["instances"][0]["waitingDebts"], 0);
        assert_eq!(parsed["instances"][1]["hostStatus"], "paused");
    }
}
