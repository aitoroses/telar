use super::Streams;
use super::context::refuse_seat_host;
use super::draft::fail_err;
use super::home::{
    CliEnv, HOST_LOCK, HostLastError, InstallationHome, PauseState, RegisteredInstance,
};
use super::host::{
    HostMode, LoadedHost, ensure_trail_initialized, execute_pass, load_host_state,
    mint_clock_power, reload_if_changed,
};
use super::refusal::{cli_refusal, render_refusal};
use super::sources::SourceReports;
use core::time::Duration;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::PathBuf;
use telar_core::protocol::{ExactJson, parse_exact_json};
use telar_core::world::Clock;
use telar_powers::clock::ClockPower;
use telar_powers::files::HeldLock;
use telar_powers::process::ExitCode;

const DISCOVERY_POLL_MS: i64 = 1_000;
const DISCOVERY_POLL_MS_U64: u64 = 1_000;
const MIN_WAIT_MS: i64 = 10;
const DEFAULT_BACKOFF_BASE_MS: i64 = 5_000;
const MAX_BACKOFF_MS: i64 = 60_000;

struct SupervisedInstance {
    home: InstallationHome,
    config_dir: PathBuf,
    lock: Option<HeldLock>,
    loaded: Option<LoadedHost>,
    reports: SourceReports,
    next_due_ms: i64,
    last_poll_ms: i64,
    consecutive_errors: u32,
}

impl SupervisedInstance {
    fn new(reg: RegisteredInstance) -> Self {
        Self {
            home: reg.home,
            config_dir: reg.config_dir,
            lock: None,
            loaded: None,
            reports: SourceReports::default(),
            next_due_ms: 0,
            last_poll_ms: DEFAULT_BACKOFF_BASE_MS,
            consecutive_errors: 0,
        }
    }
}

struct Supervisor {
    instances: BTreeMap<String, SupervisedInstance>,
}

impl Supervisor {
    const fn new() -> Self {
        Self {
            instances: BTreeMap::new(),
        }
    }

    fn sync_registered(&mut self, cli_env: &CliEnv) -> Result<(), String> {
        let registered = InstallationHome::list_registered(cli_env)?;
        let active: BTreeMap<String, RegisteredInstance> = registered
            .into_iter()
            .filter(|reg| reg.paused == PauseState::Active)
            .map(|reg| (reg.home.name.clone(), reg))
            .collect();
        self.instances.retain(|name, _| active.contains_key(name));
        for (name, reg) in active {
            self.upsert_registered(name, reg);
        }
        Ok(())
    }

    fn upsert_registered(&mut self, name: String, reg: RegisteredInstance) {
        let Some(existing) = self.instances.get_mut(&name) else {
            self.instances.insert(name, SupervisedInstance::new(reg));
            return;
        };
        if existing.config_dir != reg.config_dir {
            existing.config_dir = reg.config_dir;
            existing.loaded = None;
            existing.next_due_ms = 0;
        }
    }

    fn tick(&mut self, cli_env: &CliEnv, clock: &ClockPower) -> Result<(), String> {
        self.sync_registered(cli_env)?;
        for inst in self.instances.values_mut() {
            let now = clock.now_utc_ms().as_i64();
            if now < inst.next_due_ms {
                continue;
            }
            tick_instance(inst, clock);
        }
        Ok(())
    }

    fn next_wait_ms(&self, now: i64) -> u64 {
        let cap = now.saturating_add(DISCOVERY_POLL_MS);
        let earliest = self
            .instances
            .values()
            .map(|inst| inst.next_due_ms)
            .min()
            .map_or(cap, |due| due.min(cap));
        let wait = earliest.saturating_sub(now).max(MIN_WAIT_MS);
        u64::try_from(wait).unwrap_or(DISCOVERY_POLL_MS_U64)
    }
}

pub(super) fn cmd_host_all<O: Write, E: Write>(
    mode: HostMode,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if let Err(refusal) = refuse_seat_host(cli_env) {
        return fail_err(streams.err, &render_refusal(&refusal));
    }
    let clock = match mint_clock_power() {
        Ok(clock) => clock,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let mut supervisor = Supervisor::new();
    match mode {
        HostMode::Once => match supervisor.tick(cli_env, &clock) {
            Ok(()) => Ok(ExitCode::SUCCESS),
            Err(msg) => fail_err(streams.err, &msg),
        },
        HostMode::Loop => loop {
            if let Err(msg) = supervisor.tick(cli_env, &clock) {
                writeln!(streams.err, "{msg}")?;
            }
            let wait_ms = supervisor.next_wait_ms(clock.now_utc_ms().as_i64());
            clock.wait_interval(Duration::from_millis(wait_ms));
        },
    }
}

fn tick_instance(inst: &mut SupervisedInstance, clock: &ClockPower) {
    if !acquire_lock(inst, clock) {
        return;
    }
    let mut log_buf = Vec::new();
    let result = run_instance_pass(inst, &mut log_buf);
    if !log_buf.is_empty() {
        let text = String::from_utf8_lossy(&log_buf);
        drop(inst.home.append_host_log(&text));
    }
    match result {
        Ok(poll_ms) => {
            inst.consecutive_errors = 0;
            inst.last_poll_ms = i64::try_from(poll_ms).unwrap_or(DEFAULT_BACKOFF_BASE_MS);
            drop(inst.home.clear_last_error());
            inst.next_due_ms = clock
                .now_utc_ms()
                .as_i64()
                .saturating_add(inst.last_poll_ms);
        }
        Err(msg) => {
            inst.loaded = None;
            record_fault(inst, clock, &msg);
        }
    }
}

fn acquire_lock(inst: &mut SupervisedInstance, clock: &ClockPower) -> bool {
    if inst.lock.is_some() {
        return true;
    }
    let state = match inst.home.state_files() {
        Ok(state) => state,
        Err(msg) => {
            record_fault(inst, clock, &msg);
            return false;
        }
    };
    if let Err(err) = state.ensure_root() {
        record_fault(inst, clock, &format!("HOME_ERROR: {err}"));
        return false;
    }
    match state.try_lock(HOST_LOCK) {
        Ok(Some(held)) => {
            inst.lock = Some(held);
            true
        }
        Ok(None) => {
            inst.next_due_ms = clock
                .now_utc_ms()
                .as_i64()
                .saturating_add(DISCOVERY_POLL_MS);
            false
        }
        Err(err) => {
            record_fault(inst, clock, &format!("HOME_ERROR: {err}"));
            false
        }
    }
}

fn run_instance_pass(inst: &mut SupervisedInstance, log: &mut impl Write) -> Result<u64, String> {
    if let Some(loaded) = inst.loaded.as_mut() {
        reload_if_changed(&inst.config_dir, &inst.home, loaded)?;
    } else {
        let loaded = load_host_state(&inst.config_dir)?;
        if loaded.config.name != inst.home.name {
            return Err(render_refusal(&cli_refusal(
                "CONFIG_NAME_CHANGED",
                format!(
                    "host.json names {} but telar.config.ts names {}",
                    inst.home.name, loaded.config.name
                ),
                "Run telar check in the configuration directory to re-register it.",
            )));
        }
        inst.home.ensure_created(&loaded.config.checkout_dir)?;
        inst.loaded = Some(loaded);
    }
    let Some(loaded) = inst.loaded.as_ref() else {
        return Err(String::from("HOST_ERROR: host state failed to load"));
    };
    ensure_trail_initialized(&loaded.config, &loaded.plugins, &inst.home)?;
    execute_pass(
        &loaded.config,
        &loaded.plugins,
        &inst.home,
        (&mut inst.reports, log),
    )?;
    Ok(loaded.config.poll_interval_ms)
}

fn record_fault(inst: &mut SupervisedInstance, clock: &ClockPower, msg: &str) {
    let now = clock.now_utc_ms().as_i64();
    inst.consecutive_errors = inst.consecutive_errors.saturating_add(1);
    let (code, message) = parse_error_parts(msg);
    let record = HostLastError {
        at: now,
        code,
        message,
    };
    drop(inst.home.write_last_error(&record));
    drop(
        inst.home
            .append_host_log(&format!("[{now}] {}: {}\n", record.code, record.message)),
    );
    let shift = inst.consecutive_errors.saturating_sub(1).min(4);
    let base = inst
        .last_poll_ms
        .clamp(MIN_WAIT_MS, DEFAULT_BACKOFF_BASE_MS);
    let factor = 1_i64.checked_shl(shift).unwrap_or(16);
    let backoff = base.saturating_mul(factor).min(MAX_BACKOFF_MS);
    inst.next_due_ms = now.saturating_add(backoff);
}

fn parse_error_parts(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if let Ok(parsed) = parse_exact_json(trimmed)
        && let (Some(code), Some(message)) = (
            parsed.get("code").and_then(ExactJson::as_str),
            parsed.get("message").and_then(ExactJson::as_str),
        )
    {
        return (code.to_owned(), message.to_owned());
    }
    if let Some((head, rest)) = trimmed.split_once(": ")
        && !head.is_empty()
        && head
            .chars()
            .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
    {
        return (head.to_owned(), rest.to_owned());
    }
    (String::from("HOST_ERROR"), trimmed.to_owned())
}
