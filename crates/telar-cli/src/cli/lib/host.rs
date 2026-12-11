use super::actions::execute_pending_actions;
use super::case_moves::adopt_and_move_for_host;
use super::config::{HostConfig, SeatingMode, parse_host_config_from_value};
use super::configuration::admit_config_for_host;
use super::context::refuse_seat_host;
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, live_clock, lock_for_write, open_trail_with,
    send_gate_for_spec,
};
use super::exe_watch::ExeWatch;
use super::home::{
    CHECK_ERRORS, CHECK_UNOBSERVABLE, CHECK_WAITING, CliEnv, ErrorRecord, GateFaultMap, HOST_LOCK,
    InstallationHome, SEAT_KEY_ERRORS, Unobservable, WaitingCheck, awaited_check_key,
    combine_gate_faults, files_for_dir, seat_key_error_key, try_lock_host_with_retry,
};
use super::host_openings::open_initial_cases;
use super::host_runner::{
    ActiveSeatInfo, BackoffPolicy, RoutePolicy, build_seat_work, end_and_settle_seats,
    observe_check_command, reconcile_gate_stuck_notices, run_seat_turn_pass,
    sweep_engine_closed_seats,
};
use super::installation::{CONFIG, LOCK, read_module_in, verify_locked_imports};
use super::observers::observe_in_installation;
use super::refusal::{cli_refusal, render_refusal};
use super::runner_impl::InstallationWorld;
use super::seat_identity::{is_manual_holder, manual_holder};
use super::show::{ended_seat_ids, uncovered_debts};
use super::sources::{SourceReports, poll_sources};
use super::watch::WatchEnv;
use super::{Streams, default_evaluators, default_validators};
use core::slice;
use core::time::Duration;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;
use std::rc::Rc;
use telar_core::case::{AwaitedCheck, CheckOutcome, Engine, EngineError, OpenDebt, Refusal};
use telar_core::protocol::{LabelKey, LabelValue, RoleName, data_map_to_value, sha256_bytes_hex};
use telar_core::seat::{SeatId, SeatKey, SeatLabels};
use telar_core::world::{Clock, GrantIssuer, ManualClock, PowerKind, TimestampMs};
use telar_js::VerifiedModule;
use telar_powers::clock::ClockPower;
use telar_powers::files::HeldLock;
use telar_powers::process::ExitCode;
use telar_scenario::plugin::{PluginHost, PluginSet};
use telar_scenario::runner::RunEvaluators;
use telar_std::observe::ObserverAnswer;
use telar_store::sqlite::SqliteTrailStore;

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HostMode {
    Once,
    Loop,
}

type ConfigFingerprint = BTreeMap<String, Option<String>>;

pub(super) struct LoadedHost {
    pub config: HostConfig,
    pub module: VerifiedModule,
    pub plugins: PluginSet,
    pub watched_locals: Vec<String>,
    pub fingerprint: ConfigFingerprint,
}

fn read_config_fingerprint(dir: &Path, watched_locals: &[String]) -> ConfigFingerprint {
    let mut fingerprint = BTreeMap::new();
    let files = files_for_dir(dir).ok();
    let hash_in_dir = |rel: &str| {
        files
            .as_ref()
            .and_then(|f| f.read_bytes(rel).ok())
            .map(|bytes| sha256_bytes_hex(&bytes))
    };
    fingerprint.insert(CONFIG.to_owned(), hash_in_dir(CONFIG));
    fingerprint.insert(LOCK.to_owned(), hash_in_dir(LOCK));
    for source in watched_locals {
        let hash = read_module_in(dir, source)
            .ok()
            .map(|bytes| sha256_bytes_hex(&bytes));
        fingerprint.insert(source.clone(), hash);
    }
    fingerprint
}

pub(super) fn load_host_state(dir: &Path) -> Result<LoadedHost, String> {
    let lock_hash = files_for_dir(dir)
        .ok()
        .and_then(|files| files.read_bytes(LOCK).ok())
        .map(|bytes| sha256_bytes_hex(&bytes));
    let admitted = admit_config_for_host(dir).map_err(|refusal| render_refusal(&refusal))?;
    verify_locked_imports(dir, &admitted.loaded_imports)
        .map_err(|refusal| render_refusal(&refusal))?;
    let watched_locals: Vec<String> = admitted.local_imports.keys().cloned().collect();
    let mut fingerprint = BTreeMap::from([
        (CONFIG.to_owned(), Some(admitted.config_hash)),
        (LOCK.to_owned(), lock_hash),
    ]);
    for (source, hash) in admitted.local_imports {
        fingerprint.insert(source, Some(hash));
    }
    let mut config =
        parse_host_config_from_value(&admitted.config, admitted.spec, dir.to_path_buf())?;
    config.js_pool = Some(admitted.js_pool);
    Ok(LoadedHost {
        config,
        module: admitted.module,
        plugins: admitted.plugins,
        watched_locals,
        fingerprint,
    })
}

pub(super) fn cmd_host<O: Write, E: Write>(
    mode: HostMode,
    dir: &Path,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if cli_env.explicit_instance.is_some()
        && let Err(refusal) = refuse_seat_host(cli_env, "host")
    {
        return streams.refused(&refusal);
    }
    let loaded = match load_host_state(dir) {
        Ok(loaded) => loaded,
        Err(msg) => return streams.failed(&msg),
    };
    let home = match InstallationHome::resolve(&loaded.config.name, cli_env) {
        Ok(h) => h,
        Err(msg) => return streams.failed(&msg),
    };
    let checkout = &loaded.config.checkout_dir;
    let registration =
        match home.ensure_created_with_budget(checkout, Some(loaded.config.disk_budget_bytes)) {
            Ok(registration) => registration,
            Err(msg) => return streams.failed(&msg),
        };
    match registration.notice(&home.name, checkout) {
        Ok(Some(line)) => writeln!(streams.err, "{line}")?,
        Ok(None) => {}
        Err(refusal) => return streams.refused(&refusal),
    }
    let _held = match hold_host_lock(&home) {
        Ok(held) => held,
        Err(refusal) => return streams.refused(&refusal),
    };
    if let Err(msg) = ensure_trail_initialized(&loaded.config, &loaded.plugins, &home) {
        return streams.failed(&msg);
    }
    match mode {
        HostMode::Once => run_once(&loaded, &home, streams),
        HostMode::Loop => run_loop(dir, loaded, (&home, cli_env), streams),
    }
}

fn run_once<O: Write, E: Write>(
    loaded: &LoadedHost,
    home: &InstallationHome,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match execute_pass(loaded, home, (&mut SourceReports::default(), streams.err)) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(msg) => streams.failed(&msg),
    }
}

pub(super) fn reload_if_changed(
    dir: &Path,
    home: &InstallationHome,
    loaded: &mut LoadedHost,
) -> Result<(), String> {
    if read_config_fingerprint(dir, &loaded.watched_locals) == loaded.fingerprint {
        return Ok(());
    }
    let next = load_host_state(dir)?;
    if next.config.name != home.name {
        return Err(render_refusal(&cli_refusal(
            "CONFIG_NAME_CHANGED",
            format!(
                "installation name changed from {} to {} while host was running",
                home.name, next.config.name
            ),
            "Stop this host before starting a host for a different installation name.",
        )));
    }
    home.record_disk_budget(next.config.disk_budget_bytes)?;
    *loaded = next;
    Ok(())
}

fn run_loop<O: Write, E: Write>(
    dir: &Path,
    mut loaded: LoadedHost,
    (home, cli_env): (&InstallationHome, &CliEnv),
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let clock = match mint_clock_power() {
        Ok(c) => c,
        Err(msg) => return streams.failed(&msg),
    };
    let mut reports = SourceReports::default();
    let mut watch = ExeWatch::start(&cli_env.argv);
    loop {
        if let Some(watch) = watch.as_mut() {
            watch.reexec_if_replaced(streams.err)?;
        }
        if let Err(msg) = reload_if_changed(dir, home, &mut loaded) {
            return streams.failed(&msg);
        }
        if let Err(msg) = execute_pass(&loaded, home, (&mut reports, streams.err)) {
            return streams.failed(&msg);
        }
        clock.wait_interval(Duration::from_millis(loaded.config.poll_interval_ms));
    }
}

pub(super) fn mint_clock_power() -> Result<ClockPower, String> {
    let grant = GrantIssuer::new(vec![PowerKind::Clock])
        .issue(PowerKind::Clock)
        .map_err(|e| e.to_string())?;
    ClockPower::from_grant(grant).map_err(|e| e.to_string())
}

pub(super) fn ensure_trail_initialized(
    config: &HostConfig,
    plugin_set: &PluginSet,
    home: &InstallationHome,
) -> Result<(), String> {
    let data = home.share_files()?;
    if data
        .exists("trail.sqlite")
        .map_err(|e| format!("TRAIL_ERROR: {e}"))?
    {
        return Ok(());
    }
    let plugins = Rc::new(RefCell::new(PluginHost::new(Some(plugin_set))));
    let gate = send_gate_for_spec(&config.spec, &plugins)?;
    let db = data
        .open_sqlite("trail.sqlite")
        .map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    lock_for_write(&db)?;
    let store = SqliteTrailStore::open_granted(db).map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    let evaluators = RunEvaluators::new(default_evaluators(), Rc::clone(&plugins));
    let engine = Engine::new(
        config.spec.clone(),
        store,
        live_clock(None)?,
        default_validators(),
        (Box::new(evaluators), gate),
    )
    .map_err(|e| engine_err(&e))?;
    let commit = engine
        .store()
        .handle()
        .commit_write()
        .map_err(|e| format!("TRAIL_ERROR: {e}"));
    drop(plugins.borrow_mut().shutdown());
    commit
}

pub fn host_once_with_clock<O: Write, E: Write>(
    env: WatchEnv,
    clock: &dyn Clock,
    out: &mut O,
    err: &mut E,
) -> io::Result<ExitCode> {
    let dir = env.cwd.clone();
    let cli_env = env.into_cli_env();
    let mut streams = Streams::new(out, err, super::args::Format::Text);
    let mut run = || -> Result<(), String> {
        let loaded = load_host_state(&dir)?;
        let home = InstallationHome::resolve(&loaded.config.name, &cli_env)?;
        drop(home.ensure_created_with_budget(
            &loaded.config.checkout_dir,
            Some(loaded.config.disk_budget_bytes),
        )?);
        let _held = hold_host_lock(&home).map_err(|r| render_refusal(&r))?;
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home)?;
        let mut reports = SourceReports::default();
        execute_pass_with_clock(&loaded, &home, clock, (&mut reports, streams.err))
    };
    match run() {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(msg) => streams.failed(&msg),
    }
}

pub(super) fn execute_pass(
    loaded: &LoadedHost,
    home: &InstallationHome,
    (reports, err): (&mut SourceReports, &mut impl Write),
) -> Result<(), String> {
    let clock = mint_clock_power()?;
    execute_pass_with_clock(loaded, home, &clock, (reports, err))
}

fn execute_pass_with_clock(
    loaded: &LoadedHost,
    home: &InstallationHome,
    clock: &dyn Clock,
    (reports, err): (&mut SourceReports, &mut impl Write),
) -> Result<(), String> {
    let plugins = Rc::new(RefCell::new(PluginHost::new(Some(&loaded.plugins))));
    let mut opened = open_trail_with(
        home,
        TrailMode::ReadWrite,
        plugins,
        Some(&loaded.config.spec),
    )?;
    let outcome = if read_config_fingerprint(&loaded.config.checkout_dir, &loaded.watched_locals)
        == loaded.fingerprint
    {
        execute_opened_pass(&mut opened, loaded, home, clock, (reports, &mut *err))
    } else {
        Ok(())
    };
    drop(close_plugins(&opened.plugins, err));
    outcome
}

fn execute_opened_pass(
    opened: &mut OpenedTrail,
    loaded: &LoadedHost,
    home: &InstallationHome,
    clock: &dyn Clock,
    (reports, err): (&mut SourceReports, &mut impl Write),
) -> Result<(), String> {
    let config = &loaded.config;
    adopt_and_move_for_host(opened, (&config.spec, &loaded.module, home))?;
    let attempted_displaced = close_displaced_seats(opened, config, home, clock, &mut *err)?;
    let seats = prepare_pass_state(opened, config, home, clock, (reports, &mut *err))?;
    run_seat_turn_pass(config, home, clock, (opened, &mut *err), &seats)?;
    close_ended_seats(
        opened,
        (config, home, clock),
        &mut *err,
        &attempted_displaced,
    )?;
    home.write_last_pass(clock.now_utc_ms())?;
    home.clear_last_error()
}

fn close_displaced_seats(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
    clock: &dyn Clock,
    err: &mut impl Write,
) -> Result<BTreeSet<SeatId>, String> {
    let displaced = opened.engine.mismatched_seat_ids();
    if displaced.is_empty() {
        return Ok(BTreeSet::new());
    }
    let attempted: BTreeSet<SeatId> = displaced.iter().cloned().collect();
    opened.commit()?;
    end_and_settle_seats(
        (config, home, clock),
        (&mut *opened, err),
        (&displaced, RoutePolicy::RequireStored, BackoffPolicy::Honor),
        Engine::mismatched_seat_ids,
    )?;
    opened.begin_write()?;
    opened.sync_from_store(slice::from_ref(config.spec.cases()))?;
    Ok(attempted)
}

pub(super) fn hold_host_lock(home: &InstallationHome) -> Result<HeldLock, Refusal> {
    let state = home
        .state_files()
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check the XDG state directory."))?;
    let clock = mint_clock_power()
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check the system clock."))?;
    let held = try_lock_host_with_retry(&state, &clock)
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check the XDG state directory."))?;
    held.ok_or_else(|| {
        cli_refusal(
            "HOST_RUNNING",
            format!("another telar host holds {HOST_LOCK} for {}", home.name),
            "Stop the running host first, or read it with telar status.",
        )
    })
}

fn prepare_pass_state(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
    clock: &dyn Clock,
    (reports, err): (&mut SourceReports, &mut impl Write),
) -> Result<Vec<ActiveSeatInfo>, String> {
    advance_live_clock(opened, clock)?;
    open_initial_cases(opened, &config.initial_cases)?;
    poll_sources(opened, config, home, reports, err)?;
    let faults = observe_awaited_checks(opened, config, home, err)?;
    let _ = execute_pending_actions(opened, config, home)?;
    bind_unseated_debts(opened, config, home, err)?;
    opened.commit()?;
    reconcile_gate_stuck_notices(config, home, (opened, err), &faults)?;
    let seats = collect_active_seat_info(&opened.engine, config);
    Ok(seats)
}

fn advance_live_clock(opened: &mut OpenedTrail, clock: &dyn Clock) -> Result<(), String> {
    let wall = clock.now_utc_ms();
    let current = opened.engine.clock_mut().now_utc_ms();
    let next = TimestampMs::new(wall.as_i64().max(current.as_i64()));
    opened.engine.clock_mut().set(next);
    if opened.engine.next_deadline().is_some_and(|due| due < next) {
        drop(opened.engine.advance_clock().map_err(|e| engine_err(&e))?);
    }
    Ok(())
}

fn observe_awaited_checks(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
    err: &mut impl Write,
) -> Result<GateFaultMap, String> {
    let awaited = opened.engine.awaited_checks();
    let now = opened.engine.clock_mut().now_utc_ms().as_i64();
    let previous = home.read_unobservable(err);
    let previous_waiting = home.read_waiting_checks(err);
    let previous_errors = home.read_check_errors(err);
    let (mut errors, mut unobservable, mut waiting) =
        (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    let mut observers = CheckObservers {
        config,
        home,
        world: None,
    };
    for item in awaited {
        let key = awaited_check_key(&item);
        match observers.observe(&item) {
            Ok(answer) => {
                if let Some(why) = answer.unobservable.clone()
                    && !item.advisory()
                {
                    let since = previous.get(&key).map_or(now, |p| p.since);
                    unobservable.insert(key, Unobservable { why, since });
                } else if let Some(why) = answer.waiting.clone()
                    && !item.advisory()
                {
                    let since = previous_waiting.get(&key).map_or(now, |p| p.since);
                    waiting.insert(key, WaitingCheck { why, since });
                }
                write_observed(opened, &item, &answer, err)?;
            }
            Err(mut rec) => {
                let code = super::home::safe_fault_code(&rec.code);
                code.clone_into(&mut rec.code);
                drop(writeln!(err, "{code}: check {} failed", item.check()));
                if !item.advisory() {
                    rec.consecutive_failures = previous_errors
                        .get(&key)
                        .map_or(1, |prev| prev.consecutive_failures.max(1).saturating_add(1));
                    errors.insert(key, rec);
                }
            }
        }
    }
    home.write_state_map(CHECK_UNOBSERVABLE, &unobservable)?;
    home.write_state_map(CHECK_WAITING, &waiting)?;
    home.write_state_map(CHECK_ERRORS, &errors)?;
    Ok(combine_gate_faults(&unobservable, &errors))
}

fn write_observed(
    opened: &mut OpenedTrail,
    item: &AwaitedCheck,
    answer: &ObserverAnswer,
    err: &mut impl Write,
) -> Result<(), String> {
    let outcome = match answer.ok {
        Some(true) => CheckOutcome::Passed,
        Some(false) => CheckOutcome::Failed,
        None => return Ok(()),
    };
    if let Err(e) = opened.engine.observe_check_with_evidence(
        item.check(),
        item.args(),
        outcome,
        answer.evidence.as_ref(),
    ) {
        let msg = engine_err(&e);
        if item.advisory() {
            drop(writeln!(
                err,
                "advisory check {} skipped: {msg}",
                item.check()
            ));
            return Ok(());
        }
        return Err(msg);
    }
    Ok(())
}

struct CheckObservers<'a> {
    config: &'a HostConfig,
    home: &'a InstallationHome,
    world: Option<Result<InstallationWorld, String>>,
}

impl CheckObservers<'_> {
    fn observe(&mut self, item: &AwaitedCheck) -> Result<ObserverAnswer, ErrorRecord> {
        if let Some(observe) = item.observe() {
            let (config, home) = (self.config, self.home);
            let world = self
                .world
                .get_or_insert_with(|| InstallationWorld::open(config, home));
            let world = world.as_mut().map_err(|e| e.as_str());
            return observe_in_installation(world, observe, item.check().as_str(), item.args());
        }
        let Some(cmd) = self.config.check_command.as_deref() else {
            return Ok(ObserverAnswer::pending());
        };
        let args_val = data_map_to_value(item.args());
        observe_check_command(
            cmd,
            item.check().as_str(),
            &args_val,
            &self.config.checkout_dir,
        )
        .map_err(|msg| ErrorRecord {
            code: String::from("CHECK_ERROR"),
            message: msg,
            fix: String::from("Fix the configured checks.command observer and retry."),
            consecutive_failures: 0,
        })
    }
}

type SeatRequests = Vec<(RoleName, SeatKey, SeatLabels)>;

fn bind_unseated_debts(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
    err: &mut impl Write,
) -> Result<(), String> {
    let (to_bind, errors) = resolve_seat_keys(&opened.engine);
    for rec in errors.values() {
        drop(writeln!(err, "{}: {} ({})", rec.code, rec.message, rec.fix));
    }
    home.write_state_map(SEAT_KEY_ERRORS, &errors)?;
    for request in to_bind {
        drop(
            bind_configured_seat(&mut opened.engine, config, request)
                .map_err(|e| engine_err(&e))?,
        );
    }
    Ok(())
}

pub(super) fn bind_configured_seat(
    engine: &mut TrailEngine,
    config: &HostConfig,
    (role, binding, labels): (RoleName, SeatKey, SeatLabels),
) -> Result<SeatId, EngineError> {
    let manual = is_manual_role(config, role.as_str());
    let bound = engine.bind_seat_with_labels(role, binding, labels)?;
    if manual {
        drop(engine.hold_seat(&bound.seat_id, manual_holder(), None)?);
    }
    Ok(bound.seat_id)
}

fn resolve_seat_keys(engine: &TrailEngine) -> (SeatRequests, BTreeMap<String, ErrorRecord>) {
    let mut existing = existing_seat_keys(engine);
    let mut to_bind = SeatRequests::new();
    let mut errors = BTreeMap::new();
    for debt in uncovered_debts(engine) {
        if !debt.is_waiting() && !debt.is_optional() {
            continue;
        }
        let binding = match engine.seat_key_for(debt.role(), debt.case_id()) {
            Ok(key) => key,
            Err(e) => {
                let key = seat_key_error_key(debt.role().as_str(), debt.case_id().as_str());
                let rec = ErrorRecord {
                    code: e.code().to_owned(),
                    message: e.to_string(),
                    fix: e.fix(),
                    consecutive_failures: 0,
                };
                errors.insert(key, rec);
                continue;
            }
        };
        let labels = required_labels(&debt);
        if existing.insert(seat_dedup_key(debt.role(), &binding, &labels)) {
            to_bind.push((debt.role().clone(), binding, labels));
        }
    }
    (to_bind, errors)
}

pub(super) fn is_manual_role(config: &HostConfig, role: &str) -> bool {
    config
        .seating
        .roles
        .get(role)
        .is_some_and(|r| r.mode == SeatingMode::Manual)
}

fn required_labels(debt: &OpenDebt) -> SeatLabels {
    let mut labels = SeatLabels::new();
    if let Some(req) = debt.seat_label()
        && let Some(first) = req.values().first()
    {
        labels.insert(req.key().clone(), first.clone());
    }
    labels
}

fn existing_seat_keys(engine: &TrailEngine) -> BTreeSet<String> {
    engine
        .seats()
        .values()
        .filter(|s| s.as_active().is_some() && engine.seat_matches_binding(s.id()))
        .map(|s| seat_dedup_key(s.role(), s.binding(), s.labels()))
        .collect()
}

fn seat_dedup_key(role: &RoleName, binding: &SeatKey, labels: &SeatLabels) -> String {
    let bind = match binding {
        SeatKey::All => String::from("all"),
        SeatKey::Case { case_id } => format!("case:{case_id}"),
        SeatKey::Field { field, value } => format!("field:{field}={value}"),
        SeatKey::Ancestor { protocol, case_id } => format!("ancestor:{protocol}:{case_id}"),
    };
    let lbls: Vec<String> = labels
        .iter()
        .map(|(k, v): (&LabelKey, &LabelValue)| format!("{k}={v}"))
        .collect();
    format!("{role}|{bind}|{}", lbls.join(","))
}

fn collect_active_seat_info(engine: &TrailEngine, config: &HostConfig) -> Vec<ActiveSeatInfo> {
    let ended: BTreeSet<SeatId> = ended_seat_ids(engine).into_iter().collect();
    let mut out = Vec::new();
    for (seat_id, record) in engine.seats() {
        if record.as_active().is_none()
            || !engine.seat_matches_binding(seat_id)
            || ended.contains(seat_id)
            || is_manual_role(config, record.role().as_str())
            || is_manual_holder(record.holder())
        {
            continue;
        }
        let debts = engine.seat_debts(seat_id);
        let messages = engine.seat_messages(seat_id);
        let built = build_seat_work(engine, seat_id.as_str(), &debts, &messages);
        out.push(ActiveSeatInfo {
            id: seat_id.as_str().to_owned(),
            role: record.role().as_str().to_owned(),
            binding: record.binding().clone(),
            work: built.work,
            cases: built.cases,
            debt_lines: built.debt_lines,
            unread_lines: built.unread_lines,
            wake_debts: built.wake_debts,
        });
    }
    out
}

fn close_ended_seats(
    opened: &mut OpenedTrail,
    (config, home, clock): (&HostConfig, &InstallationHome, &dyn Clock),
    err: &mut impl Write,
    skip: &BTreeSet<SeatId>,
) -> Result<(), String> {
    opened.begin_write()?;
    opened.sync_from_store(slice::from_ref(config.spec.cases()))?;
    let _ = execute_pending_actions(opened, config, home)?;
    let ended: Vec<SeatId> = ended_seat_ids(&opened.engine)
        .into_iter()
        .filter(|sid| !skip.contains(sid))
        .collect();
    opened.commit()?;
    end_and_settle_seats(
        (config, home, clock),
        (&mut *opened, err),
        (
            &ended,
            RoutePolicy::AllowCurrentSeating,
            BackoffPolicy::Honor,
        ),
        ended_seat_ids,
    )?;
    sweep_engine_closed_seats(home, &opened.engine)
}

#[cfg(test)]
mod tests {
    use super::{ensure_trail_initialized, execute_pass, load_host_state};
    use crate::cli::lib::Streams;
    use crate::cli::lib::args::Format;
    use crate::cli::lib::config_update::cmd_update;
    use crate::cli::lib::draft::{TrailMode, open_home_trail};
    use crate::cli::lib::home::{CliEnv, InstallationHome, Terminal};
    use crate::cli::lib::sources::SourceReports;
    use serde_json::json;
    use std::fs;
    use std::path::Path;
    use telar_core::protocol::CaseId;
    use telar_powers::process::ExitCode;
    use telar_scratch::scratch;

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

    fn race_module(finish_step: &str) -> String {
        let spec = json!({
            "format": "telar.spec/1",
            "name": "race-demo",
            "schemas": {"empty": {"kind": "struct", "fields": {}}},
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"], "start": "open", "final": ["done"],
                    "data": "empty", "children": [],
                    "steps": [{"name": finish_step, "from": "open", "to": "done",
                        "needs": [{"kind": "answer", "roles": ["lead"], "shape": "empty"}], "then": []}]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        format!(
            "export const declare = {{ type: \"declare\", v: 1, name: \"race-demo\", capabilities: [], opens: [], fills: [], wraps: [] }};\nexport const demo = {{ config: (c) => c }};\nexport {{ demo as \"race-demo\" }};\nexport function call(frame) {{\n  if (frame.point === \"install:admit\" || frame.point === \"install:pack\") return {{ type: \"answer\", id: frame.id, value: [] }};\n  if (frame.point === \"install:spec\") return {{ type: \"answer\", id: frame.id, value: {spec} }};\n  return {{ type: \"error\", id: frame.id, code: \"UNKNOWN\", message: frame.point }};\n}}\n"
        )
    }

    #[test]
    fn stale_loaded_host_pass_does_not_revert_concurrent_update() {
        let root = scratch("host-race-guard").unwrap();
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        let cfg = "import { demo } from \"./installation.mjs\";\nexport default demo.config({ name: \"race-demo\", initialCases: [{ kind: \"open\", protocol: \"work\", data: {} }], seating: { roles: { lead: { manual: true } } } });\n";
        fs::write(team.join("telar.config.ts"), cfg).unwrap();
        fs::write(team.join("installation.mjs"), race_module("finish-v1")).unwrap();
        let env = test_env(&root);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("race-demo", &env).unwrap();
        home.ensure_created(&team).unwrap();
        let stale = load_host_state(&team).unwrap();
        ensure_trail_initialized(&stale.config, &stale.plugins, &home).unwrap();
        let mut reports = SourceReports::default();
        execute_pass(&stale, &home, (&mut reports, &mut err)).unwrap();

        fs::write(team.join("installation.mjs"), race_module("finish-v2")).unwrap();
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let v2 = load_host_state(&team).unwrap();
        let v2_hash = v2.config.spec.cases().cases_hash().clone();

        execute_pass(&stale, &home, (&mut reports, &mut err)).unwrap();
        let opened = open_home_trail(&home, TrailMode::ReadOnly).unwrap();
        assert_eq!(opened.engine.cases_spec().cases_hash(), &v2_hash);
        let c1 = CaseId::new("c-000001").unwrap();
        assert_eq!(
            opened.engine.snapshot(&c1).unwrap().spec_version(),
            &v2_hash
        );
    }
}
