use super::actions::execute_pending_actions;
use super::config::{HostConfig, SeatingMode, parse_host_config_from_value};
use super::configuration::admit_config_for_host;
use super::context::refuse_seat_host;
use super::draft::{
    MaybeSendGate, OpenedTrail, TrailMode, build_send_gate, close_plugins, engine_err, fail_err,
    live_clock, lock_for_write, open_trail_with, send_gate_for_spec,
};
use super::exe_watch::ExeWatch;
use super::home::{
    CHECK_ERRORS, CHECK_UNOBSERVABLE, CliEnv, ErrorRecord, HOST_LOCK, InstallationHome,
    SEAT_KEY_ERRORS, Unobservable, check_error_key, files_for_dir, seat_key_error_key,
    try_lock_host_with_retry,
};
use super::host_openings::open_initial_cases;
use super::host_runner::{
    ActiveSeatInfo, RoutePolicy, build_seat_work, end_and_settle_seats, observe_check_command,
    run_seat_nudge_pass, verify_displaced_cleanup_routes,
};
use super::installation::{
    CONFIG, LOCK, read_module_in, verified_installation_in, verify_locked_imports,
};
use super::observers::{observe_in_installation, verify_open_case_observers};
use super::refusal::{cli_refusal, render_refusal};
use super::runner_impl::InstallationWorld;
use super::seat_identity::{is_manual_holder, manual_holder};
use super::show::{ended_seat_ids, uncovered_debts};
use super::sources::{SourceReports, poll_sources};
use super::{Streams, default_evaluators, default_validators};
use core::slice;
use core::time::Duration;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;
use std::rc::Rc;
use telar_core::case::{AwaitedCheck, CheckOutcome, Engine, EngineError, OpenDebt, Refusal};
use telar_core::protocol::{
    InstallationSpec, LabelKey, LabelValue, RoleName, data_map_to_value, sha256_bytes_hex,
};
use telar_core::seat::{SeatId, SeatKey, SeatLabels};
use telar_core::world::{Clock, GrantIssuer, ManualClock, PowerKind, TimestampMs};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HostScope {
    Single,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct HostArgs {
    pub mode: HostMode,
    pub scope: HostScope,
}

const HOST_USAGE: &str = "usage: telar host [--all] [--once]";

type ConfigFingerprint = BTreeMap<String, Option<String>>;

pub(super) struct LoadedHost {
    pub config: HostConfig,
    pub plugins: PluginSet,
    pub watched_locals: Vec<String>,
    pub fingerprint: ConfigFingerprint,
}

pub(super) fn parse_host_args(rest: &[String]) -> Result<HostArgs, String> {
    let (mut mode, mut scope) = (HostMode::Loop, HostScope::Single);
    for arg in rest {
        match arg.as_str() {
            "--once" if mode == HostMode::Loop => mode = HostMode::Once,
            "--all" if scope == HostScope::Single => scope = HostScope::All,
            other => return Err(format!("unknown argument {other}; {HOST_USAGE}")),
        }
    }
    Ok(HostArgs { mode, scope })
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
    let config = parse_host_config_from_value(&admitted.config, admitted.spec, dir.to_path_buf())?;
    Ok(LoadedHost {
        config,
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
        return fail_err(streams.err, &render_refusal(&refusal));
    }
    let loaded = match load_host_state(dir) {
        Ok(loaded) => loaded,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let home = match InstallationHome::resolve(&loaded.config.name, cli_env) {
        Ok(h) => h,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let checkout = &loaded.config.checkout_dir;
    let registration = match home.ensure_created(checkout) {
        Ok(registration) => registration,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    match registration.notice(&home.name, checkout) {
        Ok(Some(line)) => writeln!(streams.err, "{line}")?,
        Ok(None) => {}
        Err(refusal) => return fail_err(streams.err, &render_refusal(&refusal)),
    }
    let _held = match hold_host_lock(&home) {
        Ok(held) => held,
        Err(refusal) => return fail_err(streams.err, &render_refusal(&refusal)),
    };
    if let Err(msg) = ensure_trail_initialized(&loaded.config, &loaded.plugins, &home) {
        return fail_err(streams.err, &msg);
    }
    match mode {
        HostMode::Once => run_once(&loaded.config, &loaded.plugins, &home, streams),
        HostMode::Loop => run_loop(dir, loaded, (&home, cli_env), streams),
    }
}

fn run_once<O: Write, E: Write>(
    config: &HostConfig,
    plugins: &PluginSet,
    home: &InstallationHome,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match execute_pass(
        config,
        plugins,
        home,
        (&mut SourceReports::default(), streams.err),
    ) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(msg) => fail_err(streams.err, &msg),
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
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let mut reports = SourceReports::default();
    let mut watch = ExeWatch::start(&cli_env.argv);
    loop {
        if let Some(watch) = watch.as_mut() {
            watch.reexec_if_replaced(streams.err)?;
        }
        if let Err(msg) = reload_if_changed(dir, home, &mut loaded) {
            return fail_err(streams.err, &msg);
        }
        if let Err(msg) = execute_pass(
            &loaded.config,
            &loaded.plugins,
            home,
            (&mut reports, streams.err),
        ) {
            return fail_err(streams.err, &msg);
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

fn build_adopt_gate(
    opened: &OpenedTrail,
    spec: &InstallationSpec,
) -> Result<MaybeSendGate, String> {
    if spec.cases().hooks().send == opened.engine.cases_spec().hooks().send {
        return Ok(None);
    }
    build_send_gate(spec.cases().hooks().send.as_ref(), &opened.plugins).map_err(|err| {
        render_refusal(&cli_refusal(
            "PLUGIN_REQUIRED",
            err.to_string(),
            "provide a locked installation plugin that fills hooks.send",
        ))
    })
}

fn auto_adopt_spec(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
) -> Result<(), String> {
    let spec = &config.spec;
    let plan = opened
        .engine
        .plan_adoption(spec)
        .map_err(|err| render_refusal(&err.to_refusal()))?;
    if !plan.has_changes() {
        return Ok(());
    }
    verify_displaced_cleanup_routes(config, home, opened)?;
    verify_open_cases_for_adoption(opened, config)?;
    let gate = build_adopt_gate(opened, spec)?;
    drop(
        opened
            .engine
            .adopt_spec(spec.clone(), gate)
            .map_err(|err| render_refusal(&err.to_refusal()))?,
    );
    opened.commit()?;
    opened.begin_write()?;
    opened.sync_from_store(slice::from_ref(spec.cases()))
}

fn verify_open_cases_for_adoption(opened: &OpenedTrail, config: &HostConfig) -> Result<(), String> {
    let Some((_source, module)) =
        verified_installation_in(&config.checkout_dir).map_err(|r| render_refusal(&r))?
    else {
        return Ok(());
    };
    verify_open_case_observers(&module, opened)?
        .map_or(Ok(()), |refusal| Err(render_refusal(&refusal)))
}

pub(super) fn execute_pass(
    config: &HostConfig,
    plugin_set: &PluginSet,
    home: &InstallationHome,
    (reports, err): (&mut SourceReports, &mut impl Write),
) -> Result<(), String> {
    let trail = home.trail_path_str()?;
    let plugins = Rc::new(RefCell::new(PluginHost::new(Some(plugin_set))));
    let mut opened = open_trail_with(&trail, TrailMode::ReadWrite, plugins, Some(&config.spec))?;
    let outcome = execute_opened_pass(&mut opened, config, home, (reports, &mut *err));
    drop(close_plugins(&opened.plugins, err));
    outcome
}

fn execute_opened_pass(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
    (reports, err): (&mut SourceReports, &mut impl Write),
) -> Result<(), String> {
    auto_adopt_spec(opened, config, home)?;
    let attempted_displaced = close_displaced_seats(opened, config, home, &mut *err)?;
    let seats = prepare_pass_state(opened, config, home, (reports, &mut *err))?;
    run_seat_nudge_pass(config, home, (opened, &mut *err), &seats)?;
    close_ended_seats(opened, config, home, &mut *err, &attempted_displaced)?;
    home.write_last_pass(mint_clock_power()?.now_utc_ms())?;
    home.clear_last_error()
}

fn close_displaced_seats(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
    err: &mut impl Write,
) -> Result<BTreeSet<SeatId>, String> {
    let displaced = opened.engine.mismatched_seat_ids();
    if displaced.is_empty() {
        return Ok(BTreeSet::new());
    }
    let attempted: BTreeSet<SeatId> = displaced.iter().cloned().collect();
    opened.commit()?;
    end_and_settle_seats(
        config,
        home,
        (&mut *opened, err),
        (&displaced, RoutePolicy::RequireStored),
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
    (reports, err): (&mut SourceReports, &mut impl Write),
) -> Result<Vec<ActiveSeatInfo>, String> {
    advance_live_clock(opened)?;
    open_initial_cases(opened, &config.initial_cases)?;
    poll_sources(opened, config, home, reports, err)?;
    observe_awaited_checks(opened, config, home, err)?;
    let _ = execute_pending_actions(opened, config, home)?;
    bind_unseated_debts(opened, config, home, err)?;
    let seats = collect_active_seat_info(&opened.engine, config);
    opened.commit()?;
    Ok(seats)
}

fn advance_live_clock(opened: &mut OpenedTrail) -> Result<(), String> {
    let wall = mint_clock_power()?.now_utc_ms();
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
) -> Result<(), String> {
    let awaited = opened.engine.awaited_checks();
    let now = opened.engine.clock_mut().now_utc_ms().as_i64();
    let previous: BTreeMap<String, Unobservable> =
        home.read_state_map(CHECK_UNOBSERVABLE).unwrap_or_default();
    let (mut errors, mut unobservable) = (BTreeMap::new(), BTreeMap::new());
    let mut observers = CheckObservers {
        config,
        home,
        world: None,
    };
    for item in awaited {
        let key = check_error_key(item.check().as_str(), item.args());
        match observers.observe(&item) {
            Ok(answer) => {
                if let Some(why) = answer.unobservable.clone() {
                    let since = previous.get(&key).map_or(now, |p| p.since);
                    unobservable.insert(key, Unobservable { why, since });
                }
                write_observed(opened, &item, &answer)?;
            }
            Err(rec) => {
                drop(writeln!(err, "{}: {} ({})", rec.code, rec.message, rec.fix));
                errors.insert(key, rec);
            }
        }
    }
    home.write_state_map(CHECK_UNOBSERVABLE, &unobservable)?;
    home.write_state_map(CHECK_ERRORS, &errors)
}

fn write_observed(
    opened: &mut OpenedTrail,
    item: &AwaitedCheck,
    answer: &ObserverAnswer,
) -> Result<(), String> {
    let outcome = match answer.ok {
        Some(true) => CheckOutcome::Passed,
        Some(false) => CheckOutcome::Failed,
        None => return Ok(()),
    };
    drop(
        opened
            .engine
            .observe_check_with_evidence(
                item.check(),
                item.args(),
                outcome,
                answer.evidence.as_ref(),
            )
            .map_err(|e| engine_err(&e))?,
    );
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
        let ok = observe_check_command(
            cmd,
            item.check().as_str(),
            &args_val,
            &self.config.checkout_dir,
        )
        .map_err(|msg| ErrorRecord {
            code: String::from("CHECK_ERROR"),
            message: msg,
            fix: String::from("Fix the configured checks.command observer and retry."),
        })?;
        Ok(ObserverAnswer {
            ok,
            ..ObserverAnswer::pending()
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
    let mut out = Vec::new();
    for (seat_id, record) in engine.seats() {
        if record.as_active().is_none()
            || !engine.seat_matches_binding(seat_id)
            || is_manual_role(config, record.role().as_str())
            || is_manual_holder(record.holder())
        {
            continue;
        }
        let debts = engine.seat_debts(seat_id);
        let messages = engine.seat_messages(seat_id);
        let (work, debt_lines, unread_lines) = build_seat_work(seat_id.as_str(), &debts, &messages);
        out.push(ActiveSeatInfo {
            id: seat_id.as_str().to_owned(),
            role: record.role().as_str().to_owned(),
            binding: record.binding().clone(),
            work,
            debt_lines,
            unread_lines,
        });
    }
    out
}

fn close_ended_seats(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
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
        config,
        home,
        (&mut *opened, err),
        (&ended, RoutePolicy::AllowCurrentSeating),
        ended_seat_ids,
    )
}
