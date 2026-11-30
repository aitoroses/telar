use super::config::{BindingChoice, HostConfig, SeatingMode, parse_host_config_from_value};
use super::configuration::admit_config_for_host;
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, fail_err, live_clock, lock_for_write,
    open_trail_with, send_gate_for_spec,
};
use super::effect_adapters::GrantedHttpExecutor;
use super::home::{CheckErrorRecord, CliEnv, InstallationHome, check_error_key};
use super::host_actions::execute_pending_actions;
use super::host_openings::open_initial_cases;
use super::host_runner::{
    ActiveSeatInfo, build_seat_work, end_closed_seats, observe_check_command, run_seat_nudge_pass,
};
use super::installation::verify_locked_imports;
use super::observers::observe_in_installation;
use super::refusal::{cli_refusal, render_refusal};
use super::runner_impl::InstallationWorld;
use super::show::{ended_seat_ids, uncovered_debts};
use super::sources::{SourceReports, poll_sources};
use super::{Streams, default_evaluators, default_validators};
use core::slice;
use core::time::Duration;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::io::{self, Write};
use std::rc::Rc;
use telar_core::case::{AwaitedCheck, CheckOutcome, Engine, OpenDebt, Refusal};
use telar_core::protocol::{
    CaseId, FieldName, LabelKey, LabelValue, NonEmptyString, RoleName, data_map_to_value,
};
use telar_core::seat::{LEGACY_SCOPE_FIELD, SeatId, SeatKey, SeatLabels};
use telar_core::world::{Clock, GrantIssuer, ManualClock, PowerKind, TimestampMs};
use telar_powers::clock::ClockPower;
use telar_powers::files::HeldLock;
use telar_powers::process::ExitCode;
use telar_scenario::plugin::{PluginHost, PluginSet};
use telar_scenario::runner::RunEvaluators;
use telar_std::observe::{
    ObserverAnswer, ObserverContext, SecretResolver, is_std_observer, run_observer,
};
use telar_store::sqlite::SqliteTrailStore;

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;
type ClosedSeat = (String, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HostMode {
    Once,
    Loop,
}

const HOST_USAGE: &str = "usage: telar host [--once]";
const HOST_LOCK: &str = "host.lock";

pub(super) fn parse_host_args(rest: &[String]) -> Result<HostMode, String> {
    match rest {
        [] => Ok(HostMode::Loop),
        [flag] if flag == "--once" => Ok(HostMode::Once),
        [other, ..] => Err(format!("unknown argument {other}; {HOST_USAGE}")),
    }
}

pub(super) fn cmd_host<O: Write, E: Write>(
    mode: HostMode,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let admitted = match admit_config_for_host() {
        Ok(admitted) => admitted,
        Err(refusal) => return fail_err(streams.err, &render_refusal(&refusal)),
    };
    let cwd = match env::current_dir() {
        Ok(dir) => dir,
        Err(err) => {
            return fail_err(
                streams.err,
                &format!("CONFIG_ERROR: cannot read cwd: {err}"),
            );
        }
    };
    if let Err(refusal) = verify_locked_imports(&cwd, &admitted.loaded_imports) {
        return fail_err(streams.err, &render_refusal(&refusal));
    }
    let config = match parse_host_config_from_value(&admitted.config, admitted.spec, cwd) {
        Ok(cfg) => cfg,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let home = match InstallationHome::resolve(&config.name, cli_env) {
        Ok(h) => h,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    if let Err(msg) = home.ensure_created(&config.checkout_dir) {
        return fail_err(streams.err, &msg);
    }
    let _held = match hold_host_lock(&home) {
        Ok(held) => held,
        Err(refusal) => return fail_err(streams.err, &render_refusal(&refusal)),
    };
    if let Err(msg) = ensure_trail_initialized(&config, &admitted.plugins, &home) {
        return fail_err(streams.err, &msg);
    }
    match mode {
        HostMode::Once => run_once(&config, &admitted.plugins, &home, streams),
        HostMode::Loop => run_loop(&config, &admitted.plugins, &home, streams),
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

fn run_loop<O: Write, E: Write>(
    config: &HostConfig,
    plugins: &PluginSet,
    home: &InstallationHome,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let clock = match mint_clock_power() {
        Ok(c) => c,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let interval = Duration::from_millis(config.poll_interval_ms);
    let mut reports = SourceReports::default();
    loop {
        if let Err(msg) = execute_pass(config, plugins, home, (&mut reports, streams.err)) {
            return fail_err(streams.err, &msg);
        }
        clock.wait_interval(interval);
    }
}

fn mint_clock_power() -> Result<ClockPower, String> {
    let grant = GrantIssuer::new(vec![PowerKind::Clock])
        .issue(PowerKind::Clock)
        .map_err(|e| e.to_string())?;
    ClockPower::from_grant(grant).map_err(|e| e.to_string())
}

fn ensure_trail_initialized(
    config: &HostConfig,
    plugin_set: &PluginSet,
    home: &InstallationHome,
) -> Result<(), String> {
    let data = home.data_files()?;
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

fn execute_pass(
    config: &HostConfig,
    plugin_set: &PluginSet,
    home: &InstallationHome,
    (reports, err): (&mut SourceReports, &mut impl Write),
) -> Result<(), String> {
    let trail = home.trail_path_str()?;
    let plugins = Rc::new(RefCell::new(PluginHost::new(Some(plugin_set))));
    let mut opened = open_trail_with(
        &trail,
        TrailMode::ReadWrite,
        plugins,
        slice::from_ref(config.spec.cases()),
    )?;
    let seats = prepare_pass_state(&mut opened, config, home, (reports, err))?;
    run_seat_nudge_pass(config, home, &mut opened, &seats)?;
    let ended = close_ended_seats(&mut opened, config, home)?;
    end_closed_seats(config, home, &ended)?;
    drop(close_plugins(&opened.plugins, err));
    Ok(())
}

fn hold_host_lock(home: &InstallationHome) -> Result<HeldLock, Refusal> {
    let state = home
        .state_files()
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check the XDG state directory."))?;
    let held = state.try_lock(HOST_LOCK).map_err(|err| {
        cli_refusal(
            "HOME_ERROR",
            err.to_string(),
            "Check the XDG state directory.",
        )
    })?;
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
    poll_sources(opened, config, reports, err)?;
    observe_awaited_checks(opened, config, home, err)?;
    let _ = execute_pending_actions(opened, config, home)?;
    bind_unseated_debts(opened, config)?;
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

struct HomeSecretResolver<'a> {
    home: &'a InstallationHome,
}

impl SecretResolver for HomeSecretResolver<'_> {
    fn resolve(&self, secret_ref: &str) -> Result<Option<String>, String> {
        self.home.read_secret(secret_ref)
    }
}

fn observe_awaited_checks(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
    err: &mut impl Write,
) -> Result<(), String> {
    let awaited = opened.engine.awaited_checks();
    let mut errors = BTreeMap::new();
    if awaited.is_empty() {
        return home.write_check_errors(&errors);
    }
    let http =
        GrantedHttpExecutor::new(GrantIssuer::from_roster(config.spec.roster(), "telar.std"));
    let secrets = HomeSecretResolver { home };
    let mut observers = CheckObservers {
        config,
        ctx: ObserverContext {
            http: Some(&http),
            secrets: Some(&secrets),
        },
        world: None,
    };
    for item in awaited {
        match observers.observe(opened, &item) {
            Ok(answer) => write_observed(opened, &item, &answer)?,
            Err(rec) => {
                drop(writeln!(err, "{}: {} ({})", rec.code, rec.message, rec.fix));
                errors.insert(check_error_key(item.check().as_str(), item.args()), rec);
            }
        }
    }
    home.write_check_errors(&errors)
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
    ctx: ObserverContext<'a>,
    world: Option<Result<InstallationWorld, String>>,
}

impl CheckObservers<'_> {
    fn observe(
        &mut self,
        opened: &OpenedTrail,
        item: &AwaitedCheck,
    ) -> Result<ObserverAnswer, CheckErrorRecord> {
        let obs = opened
            .engine
            .cases_spec()
            .checks()
            .get(item.check())
            .and_then(|decl| decl.observe.clone());
        if let Some(observe) = obs {
            if !is_std_observer(observe.observer.as_str()) {
                let config = self.config;
                let world = self
                    .world
                    .get_or_insert_with(|| InstallationWorld::open(config));
                let world = world.as_mut().map_err(|e| e.as_str());
                return observe_in_installation(
                    world,
                    &observe,
                    item.check().as_str(),
                    item.args(),
                );
            }
            return run_observer(&observe, item.args(), &self.ctx).map_err(|e| CheckErrorRecord {
                code: e.code().to_owned(),
                message: e.to_string(),
                fix: e.fix(),
            });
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
        .map_err(|msg| CheckErrorRecord {
            code: String::from("CHECK_ERROR"),
            message: msg,
            fix: String::from("Fix the configured checks.command observer and retry."),
        })?;
        Ok(ObserverAnswer { ok, evidence: None })
    }
}

fn bind_unseated_debts(opened: &mut OpenedTrail, config: &HostConfig) -> Result<(), String> {
    let unseated = uncovered_debts(&opened.engine);
    if unseated.is_empty() {
        return Ok(());
    }
    let mut existing = existing_seat_keys(&opened.engine);
    let mut to_bind: Vec<(RoleName, SeatKey, SeatLabels)> = Vec::new();
    for debt in &unseated {
        if !debt.is_waiting() || is_manual_role(config, debt.role().as_str()) {
            continue;
        }
        let binding = resolve_binding(&opened.engine, config, debt);
        let labels = required_labels(debt);
        let key = seat_dedup_key(debt.role(), &binding, &labels);
        if existing.insert(key) {
            to_bind.push((debt.role().clone(), binding, labels));
        }
    }
    for (role, binding, labels) in to_bind {
        drop(
            opened
                .engine
                .bind_seat_with_labels(role, binding, labels)
                .map_err(|e| engine_err(&e))?,
        );
    }
    Ok(())
}

fn is_manual_role(config: &HostConfig, role: &str) -> bool {
    config
        .seating
        .roles
        .get(role)
        .is_some_and(|r| r.mode == SeatingMode::Manual)
}

fn resolve_binding(engine: &TrailEngine, config: &HostConfig, debt: &OpenDebt) -> SeatKey {
    let configured = config
        .seating
        .roles
        .get(debt.role().as_str())
        .and_then(|r| r.binding);
    match configured {
        Some(BindingChoice::All) => SeatKey::All,
        Some(BindingChoice::Case) | None => SeatKey::Case {
            case_id: debt.case_id().clone(),
        },
        Some(BindingChoice::Scope) => scope_for_case(engine, debt.case_id())
            .zip(FieldName::new(LEGACY_SCOPE_FIELD).ok())
            .map_or(SeatKey::All, |(value, field)| SeatKey::Field {
                field,
                value,
            }),
    }
}

fn scope_for_case(engine: &TrailEngine, case_id: &CaseId) -> Option<NonEmptyString> {
    let mut current = Some(case_id.clone());
    let mut seen = BTreeSet::new();
    while let Some(cid) = current {
        if !seen.insert(cid.clone()) {
            return None;
        }
        let snap = engine.snapshot(&cid)?;
        if let Some(scope) = snap.scope() {
            return NonEmptyString::new(scope).ok();
        }
        current = snap.parent().cloned();
    }
    None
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
        .filter(|s| s.as_active().is_some())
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
        if record.as_active().is_none() || is_manual_role(config, record.role().as_str()) {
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
) -> Result<Vec<ClosedSeat>, String> {
    opened.begin_write()?;
    opened.sync_from_store(slice::from_ref(config.spec.cases()))?;
    let _ = execute_pending_actions(opened, config, home)?;
    let ended: Vec<SeatId> = ended_seat_ids(&opened.engine);
    let mut closed = Vec::with_capacity(ended.len());
    for sid in ended {
        let role = opened
            .engine
            .seats()
            .get(&sid)
            .map_or_default(|r| r.role().as_str().to_owned());
        drop(opened.engine.close_seat(&sid).map_err(|e| engine_err(&e))?);
        closed.push((sid.as_str().to_owned(), role));
    }
    opened.commit()?;
    Ok(closed)
}
