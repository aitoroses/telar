use super::context::authorize_cross_instance;
use super::home::{
    CliEnv, HostLastError, InstallationHome, LastPassRecord, PauseState, RegisteredEntry,
    RegisteredInstance,
};
use super::host::mint_clock_power;
use super::query::open_readonly_store;
use super::refusal::cli_refusal;
use super::table::{OutputFormat, format_age, render_table, truncate_cell, wants_json};
use super::{default_evaluators, default_validators};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use telar_core::case::{OpenDebt, Refusal, ReplayedWorld, replay_from_store_with};
use telar_core::seat::SeatHolder;
use telar_core::world::Clock;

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

pub(super) fn cmd_status_all(format: OutputFormat, cli_env: &CliEnv) -> Result<String, Refusal> {
    authorize_cross_instance(cli_env)?;
    let entries = InstallationHome::list_registered(cli_env)
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check HOME and the XDG directories."))?;
    let items: Vec<InstanceStatus> = entries.iter().map(inspect_entry).collect();
    if wants_json(format, cli_env.terminal) {
        let rows: Vec<Value> = items.iter().map(instance_status_json).collect();
        return Ok(json!({ "instances": rows }).to_string());
    }
    let now_ms = mint_clock_power().map_or(0, |clock| clock.now_utc_ms().as_i64());
    Ok(render_status_all_table(&items, now_ms))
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

fn inspect_invalid(home: &InstallationHome, error: &str) -> InstanceStatus {
    let last_pass = home.read_last_pass().ok().flatten();
    InstanceStatus {
        instance: home.name.clone(),
        config_dir: None,
        host_status: "error",
        last_pass,
        last_error: Some(HostLastError {
            at: 0,
            code: String::from("INVALID_REGISTRATION"),
            message: error.to_owned(),
        }),
        waiting_debts: 0,
        actionable_debts: 0,
        standing_debts: 0,
        stuck_seats: Vec::new(),
        seats: Vec::new(),
    }
}

fn inspect_instance(reg: &RegisteredInstance) -> InstanceStatus {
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
    let trail = inspect_trail(&reg.home);
    if let Some(err) = trail.error {
        probe_err.get_or_insert(err);
    }
    let last_error = probe_err.clone().or(persisted_error);
    let host_status =
        classify_host_status(reg.paused, lock, probe_err.as_ref(), last_error.as_ref());
    InstanceStatus {
        instance: reg.home.name.clone(),
        config_dir: Some(reg.config_dir.clone()),
        host_status,
        last_pass,
        last_error,
        waiting_debts: trail.waiting_debts,
        actionable_debts: trail.actionable_debts,
        standing_debts: trail.standing_debts,
        stuck_seats: trail.stuck_seats,
        seats: trail.seats,
    }
}

fn probe_error(code: &str, message: String) -> HostLastError {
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

fn render_status_all_table(items: &[InstanceStatus], now_ms: i64) -> String {
    if items.is_empty() {
        return String::from("No registered instances.");
    }
    let headers = [
        "INSTANCE",
        "HOST",
        "LAST PASS",
        "VERSION",
        "WAITING",
        "SEATS",
        "ERROR",
    ];
    let rows: Vec<Vec<String>> = items
        .iter()
        .map(|item| status_table_row(item, now_ms))
        .collect();
    render_table(&headers, &rows)
}

fn status_table_row(item: &InstanceStatus, now_ms: i64) -> Vec<String> {
    let last_pass = item.last_pass.as_ref().map_or_else(
        || String::from("-"),
        |record| format_age(now_ms, record.last_pass_at),
    );
    let version = item
        .last_pass
        .as_ref()
        .and_then(|record| record.version.clone())
        .unwrap_or_else(|| String::from("-"));
    let seats = if item.stuck_seats.is_empty() {
        item.seats.len().to_string()
    } else {
        format!("{} ({} stuck)", item.seats.len(), item.stuck_seats.len())
    };
    let error = item.last_error.as_ref().map_or_else(
        || String::from("-"),
        |err| truncate_cell(&format!("{}: {}", err.code, err.message), 50),
    );
    vec![
        item.instance.clone(),
        item.host_status.to_owned(),
        last_pass,
        version,
        item.actionable_debts.to_string(),
        seats,
        error,
    ]
}

#[cfg(test)]
mod tests {
    use super::cmd_status_all;
    use crate::cli::lib::home::{
        CliEnv, HostLastError, InstallationHome, LastPassRecord, PauseState, TerminalMode,
    };
    use crate::cli::lib::table::OutputFormat;
    use serde_json::Value;
    use telar_scratch::scratch;

    #[test]
    fn status_all_renders_tty_table_and_json_flag_overrides_tty() {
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

        let table = cmd_status_all(OutputFormat::Auto, &env).unwrap();
        assert!(
            table.contains("INSTANCE")
                && table.contains("HOST")
                && table.contains("LAST PASS")
                && table.contains("WAITING")
                && table.contains("SEATS")
                && table.contains("ERROR"),
            "{table}"
        );
        assert!(
            table.contains("alpha") && table.contains("error"),
            "{table}"
        );
        assert!(
            table.contains("beta") && table.contains("paused"),
            "{table}"
        );

        let raw_json = cmd_status_all(OutputFormat::Json, &env).unwrap();
        let parsed: Value = serde_json::from_str(&raw_json).unwrap();
        assert_eq!(parsed["instances"][0]["hostStatus"], "error");
        assert_eq!(parsed["instances"][0]["actionableDebts"], 0);
        assert_eq!(parsed["instances"][0]["standingDebts"], 0);
        assert_eq!(parsed["instances"][0]["waitingDebts"], 0);
        assert_eq!(parsed["instances"][1]["hostStatus"], "paused");
    }

    #[test]
    fn status_all_table_renders_actionable_debts_not_standing_debts() {
        let calm = super::InstanceStatus {
            instance: String::from("calm"),
            config_dir: None,
            host_status: "running",
            last_pass: None,
            last_error: None,
            waiting_debts: 3,
            actionable_debts: 0,
            standing_debts: 3,
            stuck_seats: Vec::new(),
            seats: Vec::new(),
        };
        let busy = super::InstanceStatus {
            instance: String::from("busy"),
            config_dir: None,
            host_status: "running",
            last_pass: Some(LastPassRecord {
                last_pass_at: 0,
                version: Some(String::from("0.17.0")),
            }),
            last_error: None,
            waiting_debts: 4,
            actionable_debts: 1,
            standing_debts: 3,
            stuck_seats: Vec::new(),
            seats: Vec::new(),
        };
        let table = super::render_status_all_table(&[calm, busy], 0);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines.len(), 3, "{table}");
        assert!(
            lines[1].starts_with("calm") && lines[1].contains("running  -          -        0"),
            "{table}"
        );
        assert!(
            lines[2].starts_with("busy") && lines[2].contains("0.17.0   1"),
            "{table}"
        );
    }
}
