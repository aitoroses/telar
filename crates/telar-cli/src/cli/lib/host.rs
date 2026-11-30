use super::config::{BindingChoice, HostConfig, SeatingMode, parse_host_config_from_value};
use super::configuration::admit_config_for_host;
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, fail_err, live_clock, lock_for_write,
    open_trail_with, send_gate_for_spec,
};
use super::effect_adapters::{GrantedHttpExecutor, GrantedProcessExecutor};
use super::home::{CheckErrorRecord, CliEnv, InstallationHome, check_error_key};
use super::host_actions::execute_pending_actions;
use super::host_openings::open_initial_cases;
use super::host_runner::{
    ActiveSeatInfo, build_seat_work, end_closed_seats, observe_check_command, run_seat_nudge_pass,
};
use super::installation::verify_locked_imports;
use super::refusal::render_refusal;
use super::show::{ended_seat_ids, host_view_with_home, uncovered_debts};
use super::{Streams, default_evaluators, default_validators};
use core::slice;
use core::time::Duration;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::io::{self, Write};
use std::rc::Rc;
use telar_core::case::{AwaitedCheck, CheckOutcome, Engine, OpenDebt};
use telar_core::protocol::{
    CaseId, LabelKey, LabelValue, NonEmptyString, RoleName, data_map_to_value,
};
use telar_core::seat::{SeatBinding, SeatId, SeatLabels};
use telar_core::world::{Clock, GrantIssuer, ManualClock, PowerKind, TimestampMs};
use telar_powers::clock::ClockPower;
use telar_powers::process::ExitCode;
use telar_scenario::plugin::{PluginHost, PluginSet};
use telar_scenario::runner::RunEvaluators;
use telar_std::host::{CaseContext, CaseSeatRef, SeatContext, SeatContextBinding};
use telar_std::observe::{ObserverAnswer, ObserverContext, SecretResolver, run_observer};
use telar_store::sqlite::SqliteTrailStore;

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;
type ClosedSeat = (String, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HostMode {
    Once,
    Loop,
}

const HOST_USAGE: &str = "usage: telar host [--once]";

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
    match execute_pass(config, plugins, home, streams.err) {
        Ok(view_json) => {
            writeln!(streams.out, "{view_json}")?;
            Ok(ExitCode::SUCCESS)
        }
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
    loop {
        if let Err(msg) = execute_pass(config, plugins, home, streams.err) {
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
    err: &mut impl Write,
) -> Result<String, String> {
    let trail = home.trail_path_str()?;
    let plugins = Rc::new(RefCell::new(PluginHost::new(Some(plugin_set))));
    let mut opened = open_trail_with(
        &trail,
        TrailMode::ReadWrite,
        plugins,
        slice::from_ref(config.spec.cases()),
    )?;
    let seats = prepare_pass_state(&mut opened, config, home, err)?;
    run_seat_nudge_pass(config, home, &seats)?;
    let ended = close_ended_seats(&mut opened, config, home)?;
    end_closed_seats(config, home, &ended)?;
    let view = host_view_with_home(&opened.engine, Some(home))?;
    drop(close_plugins(&opened.plugins, err));
    Ok(view.to_string())
}

fn prepare_pass_state(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
    err: &mut impl Write,
) -> Result<Vec<ActiveSeatInfo>, String> {
    advance_live_clock(opened)?;
    open_initial_cases(opened, &config.initial_cases)?;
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
    drop(opened.engine.advance_clock().map_err(|e| engine_err(&e))?);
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
    let cmd_exec =
        GrantedProcessExecutor::new(GrantIssuer::from_roster(config.spec.roster(), "telar.std"));
    let secrets = HomeSecretResolver { home };
    let ctx = ObserverContext {
        http: Some(&http),
        command: Some(&cmd_exec),
        secrets: Some(&secrets),
        default_cwd: config.checkout_dir.to_str(),
    };
    for item in awaited {
        match observe_single_check(opened, config, &ctx, &item) {
            Ok(ObserverAnswer {
                ok: Some(ok),
                evidence,
            }) => {
                let outcome = if ok {
                    CheckOutcome::Passed
                } else {
                    CheckOutcome::Failed
                };
                drop(
                    opened
                        .engine
                        .observe_check_with_evidence(
                            item.check(),
                            item.args(),
                            outcome,
                            evidence.as_ref(),
                        )
                        .map_err(|e| engine_err(&e))?,
                );
            }
            Ok(ObserverAnswer { ok: None, .. }) => {}
            Err(rec) => {
                drop(writeln!(err, "{}: {} ({})", rec.code, rec.message, rec.fix));
                errors.insert(check_error_key(item.check().as_str(), item.args()), rec);
            }
        }
    }
    home.write_check_errors(&errors)
}

fn observe_single_check(
    opened: &OpenedTrail,
    config: &HostConfig,
    ctx: &ObserverContext<'_>,
    item: &AwaitedCheck,
) -> Result<ObserverAnswer, CheckErrorRecord> {
    let obs = opened
        .engine
        .cases_spec()
        .checks()
        .get(item.check())
        .and_then(|decl| decl.observe.clone());
    if let Some(observe) = obs {
        return run_observer(&observe, item.check().as_str(), item.args(), ctx).map_err(|e| {
            CheckErrorRecord {
                code: e.code().to_owned(),
                message: e.to_string(),
                fix: e.fix(),
            }
        });
    }
    let Some(cmd) = config.check_command.as_deref() else {
        return Ok(ObserverAnswer::pending());
    };
    let args_val = data_map_to_value(item.args());
    let ok = observe_check_command(cmd, item.check().as_str(), &args_val, &config.checkout_dir)
        .map_err(|msg| CheckErrorRecord {
            code: String::from("CHECK_ERROR"),
            message: msg,
            fix: String::from("Fix the configured checks.command observer and retry."),
        })?;
    Ok(ObserverAnswer { ok, evidence: None })
}

fn bind_unseated_debts(opened: &mut OpenedTrail, config: &HostConfig) -> Result<(), String> {
    let unseated = uncovered_debts(&opened.engine);
    if unseated.is_empty() {
        return Ok(());
    }
    let mut existing = existing_seat_keys(&opened.engine);
    let mut to_bind: Vec<(RoleName, SeatBinding, SeatLabels)> = Vec::new();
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

fn resolve_binding(engine: &TrailEngine, config: &HostConfig, debt: &OpenDebt) -> SeatBinding {
    let configured = config
        .seating
        .roles
        .get(debt.role().as_str())
        .and_then(|r| r.binding);
    match configured {
        Some(BindingChoice::All) => SeatBinding::All,
        Some(BindingChoice::Case) | None => SeatBinding::Case {
            case_id: debt.case_id().clone(),
        },
        Some(BindingChoice::Scope) => scope_for_case(engine, debt.case_id())
            .map_or(SeatBinding::All, |scope| SeatBinding::Scope { scope }),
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

fn seat_dedup_key(role: &RoleName, binding: &SeatBinding, labels: &SeatLabels) -> String {
    let bind = match binding {
        SeatBinding::All => String::from("all"),
        SeatBinding::Scope { scope } => format!("scope:{scope}"),
        SeatBinding::Case { case_id } => format!("case:{case_id}"),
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
        let context = build_seat_context(engine, config, seat_id, record.role(), record.binding());
        out.push(ActiveSeatInfo {
            id: seat_id.as_str().to_owned(),
            role: record.role().as_str().to_owned(),
            context,
            work,
            debt_lines,
            unread_lines,
        });
    }
    out
}

fn build_seat_context(
    engine: &TrailEngine,
    config: &HostConfig,
    seat_id: &SeatId,
    role: &RoleName,
    binding: &SeatBinding,
) -> SeatContext {
    let (ctx_binding, bound_case, lineage) = match binding {
        SeatBinding::All => (SeatContextBinding::All, None, Vec::new()),
        SeatBinding::Scope { scope } => (
            SeatContextBinding::Scope {
                scope: scope.as_str().to_owned(),
            },
            None,
            Vec::new(),
        ),
        SeatBinding::Case { case_id } => {
            let bound = build_case_context(engine, case_id);
            let ancestors = collect_lineage(engine, case_id);
            (
                SeatContextBinding::Case {
                    case: case_id.as_str().to_owned(),
                },
                bound,
                ancestors,
            )
        }
    };
    SeatContext {
        installation: config.name.clone(),
        seat: seat_id.as_str().to_owned(),
        role: role.as_str().to_owned(),
        binding: ctx_binding,
        case: bound_case,
        lineage,
    }
}

fn build_case_context(engine: &TrailEngine, case_id: &CaseId) -> Option<CaseContext> {
    let snap = engine.snapshot(case_id)?;
    let seats = engine
        .seats()
        .iter()
        .filter(
            |(_, r)| matches!(r.binding(), SeatBinding::Case { case_id: cid } if cid == case_id),
        )
        .map(|(sid, r)| CaseSeatRef {
            seat: sid.as_str().to_owned(),
            role: r.role().as_str().to_owned(),
            runner_ref: None,
        })
        .collect();
    Some(CaseContext {
        id: snap.id().as_str().to_owned(),
        protocol: snap.protocol().as_str().to_owned(),
        state: snap.state().as_str().to_owned(),
        data: data_map_to_value(snap.data()),
        seats,
    })
}

fn collect_lineage(engine: &TrailEngine, start: &CaseId) -> Vec<CaseContext> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::from([start.clone()]);
    let mut cursor = engine.snapshot(start).and_then(|s| s.parent().cloned());
    while let Some(cid) = cursor {
        if !seen.insert(cid.clone()) {
            break;
        }
        if let Some(ctx) = build_case_context(engine, &cid) {
            out.push(ctx);
        }
        cursor = engine.snapshot(&cid).and_then(|s| s.parent().cloned());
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
