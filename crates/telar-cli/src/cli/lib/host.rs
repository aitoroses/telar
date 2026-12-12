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
    ActiveSeatInfo, BackoffPolicy, RoutePolicy, build_seat_work, displaced_seat_ids,
    end_and_settle_seats, observe_check_command, reconcile_gate_stuck_notices, run_seat_turn_pass,
    sweep_closed_seat_state, sweep_ended_seat_roots_for_engine,
};
use super::installation::{CONFIG, LOCK, read_module_in, verify_locked_imports};
use super::observers::observe_in_installation;
use super::refusal::{cli_refusal, render_refusal};
use super::runner_impl::InstallationWorld;
use super::seat_identity::{is_manual_seat, manual_holder};
use super::show::{ended_seat_ids, uncovered_debts};
use super::sources::{SourceReports, poll_sources};
use super::turn_pool::{NewTurns, TurnPool};
use super::watch::WatchEnv;
use super::{Streams, default_evaluators, default_validators};
use core::time::Duration;
use core::{fmt, slice};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use telar_core::case::{AwaitedCheck, CheckOutcome, Engine, EngineError, OpenDebt, Refusal};
use telar_core::protocol::{LabelKey, LabelValue, RoleName, data_map_to_value, sha256_bytes_hex};
use telar_core::seat::{SeatId, SeatKey, SeatLabels};
use telar_core::trail::Evidence;
use telar_core::world::{Clock, GrantIssuer, ManualClock, PowerKind, TimestampMs};
use telar_js::VerifiedModule;
use telar_powers::clock::ClockPower;
use telar_powers::files::HeldLock;
use telar_powers::process::ExitCode;
use telar_scenario::plugin::{PluginHost, PluginSet};
use telar_scenario::runner::RunEvaluators;
use telar_std::observe::ObserverAnswer;
use telar_store::sqlite::{HostPassRecord, SqliteTrailStore};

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

impl LoadedHost {
    pub(super) fn fingerprint_matches(&self) -> bool {
        read_config_fingerprint(&self.config.checkout_dir, &self.watched_locals) == self.fingerprint
    }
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

type WatchState = (i64, u64);
type DisplacedSeats = (BTreeSet<SeatId>, u64);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PassStats {
    pub facts_replayed: u64,
    pub runner_spawns: u64,
}

pub struct HostSession {
    dir: PathBuf,
    loaded: LoadedHost,
    home: InstallationHome,
    opened: Option<OpenedTrail>,
    reports: SourceReports,
    last_watch: Option<WatchState>,
    turns: TurnPool,
    mode: HostMode,
    _lock: Option<HeldLock>,
}

impl fmt::Debug for HostSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostSession")
            .field("dir", &self.dir)
            .field("last_watch", &self.last_watch)
            .finish_non_exhaustive()
    }
}

impl Drop for HostSession {
    fn drop(&mut self) {
        if let Some(opened) = self.opened.take() {
            drop(opened.plugins.borrow_mut().shutdown());
        }
    }
}

impl HostSession {
    pub fn open(env: WatchEnv) -> Result<Self, String> {
        let dir = env.cwd.clone();
        let cli_env = env.into_cli_env();
        let loaded = load_host_state(&dir)?;
        let home = InstallationHome::resolve(&loaded.config.name, &cli_env)?;
        drop(home.ensure_created_with_budget(
            &loaded.config.checkout_dir,
            Some(loaded.config.disk_budget_bytes),
        )?);
        let held = hold_host_lock(&home).map_err(|r| render_refusal(&r))?;
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home)?;
        Ok(Self::from_loaded(dir, loaded, home, Some(held)))
    }

    pub(super) fn from_loaded(
        dir: PathBuf,
        loaded: LoadedHost,
        home: InstallationHome,
        lock: Option<HeldLock>,
    ) -> Self {
        Self {
            dir,
            loaded,
            home,
            opened: None,
            reports: SourceReports::default(),
            last_watch: None,
            turns: TurnPool::default(),
            mode: HostMode::Loop,
            _lock: lock,
        }
    }

    #[must_use]
    pub const fn join_turns(mut self) -> Self {
        self.mode = HostMode::Once;
        self
    }

    pub(super) fn has_turns(&self) -> bool {
        !self.turns.is_empty()
    }

    pub(super) const fn hold_turns(&mut self, new_turns: NewTurns) {
        let _held = self.turns.hold(new_turns);
    }

    pub(super) fn collect_turns(
        &mut self,
        clock: &dyn Clock,
        err: &mut impl Write,
        mode: HostMode,
    ) -> Result<(), String> {
        if self.turns.is_empty() {
            return Ok(());
        }
        let collected = self.collect_held(clock, err, mode);
        if collected.is_err() {
            drop(self.close(err));
        }
        collected
    }

    fn collect_held(
        &mut self,
        clock: &dyn Clock,
        err: &mut impl Write,
        mode: HostMode,
    ) -> Result<(), String> {
        let _ = self.sync_or_open(err)?;
        let Some(opened) = self.opened.as_mut() else {
            return Err(String::from("HOST_ERROR: host trail session is not open"));
        };
        let before = self.turns.hold(NewTurns::Hold);
        let pass = (&[][..], &mut self.turns, mode);
        let collected =
            run_seat_turn_pass(&self.loaded.config, &self.home, clock, (opened, err), pass);
        let _held = self.turns.hold(before);
        collected.map(drop)
    }

    pub(super) const fn poll_interval_ms(&self) -> u64 {
        self.loaded.config.poll_interval_ms
    }

    pub fn close(&mut self, err: &mut impl Write) -> io::Result<()> {
        self.last_watch = None;
        if let Some(opened) = self.opened.take() {
            close_plugins(&opened.plugins, err)?;
        }
        Ok(())
    }

    pub(super) fn reload_if_changed(&mut self, err: &mut impl Write) -> Result<bool, String> {
        let reloaded = reload_if_changed(&self.dir, &self.home, &mut self.loaded)?;
        if reloaded {
            self.close(err).map_err(|e| e.to_string())?;
            ensure_trail_initialized(&self.loaded.config, &self.loaded.plugins, &self.home)?;
        }
        Ok(reloaded)
    }

    pub(super) fn run_pass(&mut self, err: &mut impl Write) -> Result<PassStats, String> {
        let clock = mint_clock_power()?;
        self.run_pass_with_clock(&clock, err)
    }

    pub fn run_pass_with_clock(
        &mut self,
        clock: &dyn Clock,
        err: &mut impl Write,
    ) -> Result<PassStats, String> {
        if self.has_turns() && !self.loaded.fingerprint_matches() {
            return self
                .collect_turns(clock, err, self.mode)
                .map(|()| PassStats::default());
        }
        let _ = self.reload_if_changed(err)?;
        self.run_loaded_pass_with_clock(clock, err)
    }

    pub(super) fn run_loaded_pass_with_clock(
        &mut self,
        clock: &dyn Clock,
        err: &mut impl Write,
    ) -> Result<PassStats, String> {
        let started_ms = clock.now_utc_ms().as_i64();
        if !self.loaded.fingerprint_matches() {
            return Ok(PassStats::default());
        }
        let replayed_before = match self.sync_or_open(err) {
            Ok(before) => before,
            Err(msg) => {
                drop(self.close(err));
                return Err(msg);
            }
        };
        let Some(opened) = self.opened.as_mut() else {
            return Err(String::from("HOST_ERROR: host trail session is not open"));
        };
        match execute_opened_pass(
            opened,
            (&self.loaded, &self.home, clock),
            (&mut self.reports, err),
            self.last_watch,
            (&mut self.turns, self.mode),
        ) {
            Ok(runner_spawns) => {
                let facts_replayed = opened
                    .engine
                    .facts_replayed()
                    .saturating_sub(replayed_before);
                let watch = opened.watch_state()?;
                self.last_watch = Some(watch);
                let end_ms = clock.now_utc_ms().as_i64();
                let record = HostPassRecord {
                    at_ms: end_ms,
                    duration_ms: end_ms.saturating_sub(started_ms).max(0),
                    facts_replayed: i64::try_from(facts_replayed).unwrap_or(i64::MAX),
                    runner_spawns: i64::try_from(runner_spawns).unwrap_or(i64::MAX),
                    trail_head_seq: i64::try_from(opened.engine.last_seq()).unwrap_or(i64::MAX),
                };
                drop(self.home.record_host_pass(&record));
                Ok(PassStats {
                    facts_replayed,
                    runner_spawns,
                })
            }
            Err(msg) => {
                drop(self.close(err));
                Err(msg)
            }
        }
    }

    fn sync_or_open(&mut self, err: &mut impl Write) -> Result<u64, String> {
        if let Some(before) = self.try_sync_live(err)? {
            return Ok(before);
        }
        let plugins = Rc::new(RefCell::new(PluginHost::new(Some(&self.loaded.plugins))));
        let opened = open_trail_with(
            &self.home,
            TrailMode::ReadWriteLazy,
            plugins,
            Some(&self.loaded.config.spec),
        )?;
        sweep_ended_seat_roots_for_engine(&opened.engine, &self.home, &self.turns)?;
        self.last_watch = Some(opened.watch_state()?);
        self.opened = Some(opened);
        Ok(0)
    }

    fn try_sync_live(&mut self, err: &mut impl Write) -> Result<Option<u64>, String> {
        let Some(opened) = self.opened.as_mut() else {
            return Ok(None);
        };
        let replayed_before = opened.engine.facts_replayed();
        let watch = opened.watch_state()?;
        if watch.1 < opened.engine.last_seq() {
            self.close(err).map_err(|e| e.to_string())?;
            return Ok(None);
        }
        if Some(watch) != self.last_watch || watch.1 != opened.engine.last_seq() {
            let known = slice::from_ref(self.loaded.config.spec.cases());
            opened.sync_from_store(known)?;
            self.last_watch = Some(opened.watch_state()?);
        }
        Ok(Some(replayed_before))
    }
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
    let held = match hold_host_lock(&home) {
        Ok(held) => held,
        Err(refusal) => return streams.refused(&refusal),
    };
    if let Err(msg) = ensure_trail_initialized(&loaded.config, &loaded.plugins, &home) {
        return streams.failed(&msg);
    }
    let session = HostSession::from_loaded(dir.to_path_buf(), loaded, home, Some(held));
    match mode {
        HostMode::Once => run_once(session.join_turns(), streams),
        HostMode::Loop => run_loop(session, cli_env, streams),
    }
}

fn run_once<O: Write, E: Write>(
    mut session: HostSession,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let outcome = mint_clock_power()
        .and_then(|clock| session.run_loaded_pass_with_clock(&clock, streams.err));
    session.close(streams.err)?;
    match outcome {
        Ok(_) => Ok(ExitCode::SUCCESS),
        Err(msg) => streams.failed(&msg),
    }
}

pub(super) fn reload_if_changed(
    dir: &Path,
    home: &InstallationHome,
    loaded: &mut LoadedHost,
) -> Result<bool, String> {
    if read_config_fingerprint(dir, &loaded.watched_locals) == loaded.fingerprint {
        return Ok(false);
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
    Ok(true)
}

fn run_loop<O: Write, E: Write>(
    mut session: HostSession,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let clock = match mint_clock_power() {
        Ok(c) => c,
        Err(msg) => return streams.failed(&msg),
    };
    let mut watch = ExeWatch::start(&cli_env.argv);
    loop {
        if let Some(watch) = watch.as_mut() {
            let new_turns = watch.reexec_if_replaced(streams.err, || session.has_turns())?;
            session.hold_turns(new_turns);
        }
        if let Err(msg) = session.run_pass_with_clock(&clock, streams.err) {
            if let Err(lost) = session.collect_turns(&clock, streams.err, HostMode::Once) {
                writeln!(streams.err, "{lost}")?;
            }
            session.close(streams.err)?;
            return streams.failed(&msg);
        }
        clock.wait_interval(Duration::from_millis(session.poll_interval_ms()));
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
    let mut streams = Streams::new(out, err, super::args::Format::Text);
    let run = || -> Result<(), String> {
        let mut session = HostSession::open(env)?.join_turns();
        let outcome = session.run_loaded_pass_with_clock(clock, streams.err);
        drop(session.close(streams.err));
        outcome.map(|_| ())
    };
    match run() {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(msg) => streams.failed(&msg),
    }
}

fn execute_opened_pass(
    opened: &mut OpenedTrail,
    (loaded, home, clock): (&LoadedHost, &InstallationHome, &dyn Clock),
    (reports, err): (&mut SourceReports, &mut impl Write),
    last_watch: Option<WatchState>,
    (turns, mode): (&mut TurnPool, HostMode),
) -> Result<u64, String> {
    let config = &loaded.config;
    let keep_going = adopt_and_move_for_host(opened, (&config.spec, &loaded.module, home), || {
        loaded.fingerprint_matches()
    })?;
    if !keep_going {
        return Ok(0);
    }
    let (attempted_displaced, displaced_spawns) =
        close_displaced_seats(opened, (config, home, clock), &mut *err, turns)?;
    let Some(seats) = prepare_pass_state(
        opened,
        loaded,
        home,
        (clock, &attempted_displaced),
        (reports, &mut *err),
    )?
    else {
        return Ok(displaced_spawns);
    };
    let pass_turns = (seats.as_slice(), &mut *turns, mode);
    let turn_spawns = run_seat_turn_pass(config, home, clock, (opened, &mut *err), pass_turns)?;
    let ended_spawns = close_ended_seats(
        opened,
        (config, home, clock),
        &mut *err,
        (&attempted_displaced, turns),
        last_watch,
    )?;
    opened.persist_checkpoint_if_needed();
    home.write_last_pass(clock.now_utc_ms())?;
    home.clear_last_error()?;
    Ok(displaced_spawns
        .saturating_add(turn_spawns)
        .saturating_add(ended_spawns))
}

fn close_displaced_seats(
    opened: &mut OpenedTrail,
    (config, home, clock): (&HostConfig, &InstallationHome, &dyn Clock),
    err: &mut impl Write,
    turns: &TurnPool,
) -> Result<DisplacedSeats, String> {
    let mut displaced = displaced_seat_ids(&opened.engine, config, home)?;
    displaced.retain(|sid| !turns.contains(sid.as_str()));
    if displaced.is_empty() {
        return Ok((BTreeSet::new(), 0));
    }
    let attempted: BTreeSet<SeatId> = displaced.iter().cloned().collect();
    let spawns = end_and_settle_seats(
        (config, home, clock),
        (&mut *opened, err),
        (&displaced, RoutePolicy::RequireStored, BackoffPolicy::Honor),
        |engine| displaced_seat_ids(engine, config, home).unwrap_or_default(),
    )?;
    Ok((attempted, spawns))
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
    loaded: &LoadedHost,
    home: &InstallationHome,
    (clock, skip_seats): (&dyn Clock, &BTreeSet<SeatId>),
    (reports, err): (&mut SourceReports, &mut impl Write),
) -> Result<Option<Vec<ActiveSeatInfo>>, String> {
    let config = &loaded.config;
    advance_live_clock(opened, config, clock)?;
    open_initial_cases(
        opened,
        &config.initial_cases,
        slice::from_ref(config.spec.cases()),
    )?;
    if !poll_sources(opened, loaded, home, reports, err)? {
        return Ok(None);
    }
    let Some(faults) = observe_awaited_checks(opened, loaded, home, err)? else {
        return Ok(None);
    };
    let _ = execute_pending_actions(opened, config, home)?;
    bind_unseated_debts(opened, config, home, err)?;
    opened.commit_if_writing()?;
    reconcile_gate_stuck_notices(config, home, (opened, err), &faults)?;
    let seats = collect_active_seat_info(home, &opened.engine, config, skip_seats);
    Ok(Some(seats))
}

fn advance_live_clock(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    clock: &dyn Clock,
) -> Result<(), String> {
    let wall = clock.now_utc_ms();
    let current = opened.engine.clock_mut().now_utc_ms();
    let next = TimestampMs::new(wall.as_i64().max(current.as_i64()));
    opened.engine.clock_mut().set(next);
    if !opened.engine.clock_due(next) {
        return Ok(());
    }
    opened.ensure_write(slice::from_ref(config.spec.cases()))?;
    let synced = opened.engine.clock_mut().now_utc_ms();
    let next = TimestampMs::new(next.as_i64().max(synced.as_i64()));
    opened.engine.clock_mut().set(next);
    if opened.engine.clock_due(next) {
        drop(opened.engine.advance_clock().map_err(|e| engine_err(&e))?);
    }
    Ok(())
}

type PendingObservation = (AwaitedCheck, bool, Option<Evidence>);
type PendingInvalidAdvisory = (AwaitedCheck, String);

#[derive(Default)]
struct ObservedCheckState {
    unobservable: BTreeMap<String, Unobservable>,
    waiting: BTreeMap<String, WaitingCheck>,
    errors: BTreeMap<String, ErrorRecord>,
    invalid_advisory: Vec<PendingInvalidAdvisory>,
    observed: Vec<PendingObservation>,
}

impl ObservedCheckState {
    fn record_answer(
        &mut self,
        (item, key, now): (AwaitedCheck, String, i64),
        answer: ObserverAnswer,
        prev_unobs: &BTreeMap<String, Unobservable>,
        prev_wait: &BTreeMap<String, WaitingCheck>,
    ) {
        if let Some(why) = answer.unobservable
            && !item.advisory()
        {
            let since = prev_unobs.get(&key).map_or(now, |p| p.since);
            self.unobservable.insert(key, Unobservable { why, since });
        } else if let Some(why) = answer.waiting
            && !item.advisory()
        {
            let since = prev_wait.get(&key).map_or(now, |p| p.since);
            self.waiting.insert(key, WaitingCheck { why, since });
        }
        if let Some(ok) = answer.ok {
            self.observed.push((item, ok, answer.evidence));
        }
    }

    fn record_error(
        &mut self,
        (item, key): (&AwaitedCheck, String),
        mut rec: ErrorRecord,
        previous_errors: &BTreeMap<String, ErrorRecord>,
        err: &mut impl Write,
    ) {
        let code = super::home::safe_fault_code(&rec.code);
        code.clone_into(&mut rec.code);
        drop(writeln!(err, "{code}: check {} failed", item.check()));
        if !item.advisory() {
            rec.consecutive_failures = previous_errors
                .get(&key)
                .map_or(1, |prev| prev.consecutive_failures.max(1).saturating_add(1));
            self.errors.insert(key, rec);
        }
    }
}

fn observe_awaited_checks(
    opened: &mut OpenedTrail,
    loaded: &LoadedHost,
    home: &InstallationHome,
    err: &mut impl Write,
) -> Result<Option<GateFaultMap>, String> {
    let config = &loaded.config;
    let awaited = opened.engine.awaited_checks();
    let had_awaited = !awaited.is_empty();
    if had_awaited {
        opened.commit_if_writing()?;
    }
    let now = opened.engine.clock_mut().now_utc_ms().as_i64();
    let (prev_unobs, prev_wait, prev_errors) = (
        home.read_unobservable(err),
        home.read_waiting_checks(err),
        home.read_check_errors(err),
    );
    let mut state = ObservedCheckState::default();
    let mut observers = CheckObservers {
        config,
        home,
        world: None,
    };
    for item in awaited {
        if let Some(reason) = item.invalid_args().map(ToOwned::to_owned) {
            state.invalid_advisory.push((item, reason));
            continue;
        }
        let key = awaited_check_key(&item);
        match observers.observe(&item) {
            Ok(answer) => state.record_answer((item, key, now), answer, &prev_unobs, &prev_wait),
            Err(rec) => state.record_error((&item, key), rec, &prev_errors, err),
        }
    }
    let no_writes = state.invalid_advisory.is_empty() && state.observed.is_empty();
    if (had_awaited && no_writes && !loaded.fingerprint_matches())
        || !write_observed_batch(
            opened,
            loaded,
            (state.invalid_advisory, state.observed),
            err,
        )?
    {
        return Ok(None);
    }
    home.write_state_map_if_changed(CHECK_UNOBSERVABLE, &state.unobservable)?;
    home.write_state_map_if_changed(CHECK_WAITING, &state.waiting)?;
    home.write_state_map_if_changed(CHECK_ERRORS, &state.errors)?;
    Ok(Some(combine_gate_faults(
        &state.unobservable,
        &state.errors,
    )))
}

fn write_observed_batch(
    opened: &mut OpenedTrail,
    loaded: &LoadedHost,
    (invalid_advisory, observed): (Vec<PendingInvalidAdvisory>, Vec<PendingObservation>),
    err: &mut impl Write,
) -> Result<bool, String> {
    if invalid_advisory.is_empty() && observed.is_empty() {
        return Ok(true);
    }
    opened.ensure_write(slice::from_ref(loaded.config.spec.cases()))?;
    if !loaded.fingerprint_matches() {
        opened.commit_if_writing()?;
        return Ok(false);
    }
    for (item, reason) in invalid_advisory {
        if let Err(e) =
            opened
                .engine
                .observe_invalid_advisory_check(item.check(), item.args(), &reason)
        {
            drop(writeln!(
                err,
                "advisory check {} skipped: {}",
                item.check(),
                engine_err(&e)
            ));
        }
    }
    for (item, ok, evidence) in observed {
        let outcome = if ok {
            CheckOutcome::Passed
        } else {
            CheckOutcome::Failed
        };
        if let Err(e) = opened.engine.observe_check_with_evidence(
            item.check(),
            item.args(),
            outcome,
            evidence.as_ref(),
        ) {
            let msg = engine_err(&e);
            if item.advisory() {
                drop(writeln!(
                    err,
                    "advisory check {} skipped: {msg}",
                    item.check()
                ));
                continue;
            }
            return Err(msg);
        }
    }
    Ok(true)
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
    home.write_state_map_if_changed(SEAT_KEY_ERRORS, &errors)?;
    if to_bind.is_empty() {
        return Ok(());
    }
    opened.ensure_write(slice::from_ref(config.spec.cases()))?;
    let (to_bind, _) = resolve_seat_keys(&opened.engine);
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

fn collect_active_seat_info(
    home: &InstallationHome,
    engine: &TrailEngine,
    config: &HostConfig,
    skip: &BTreeSet<SeatId>,
) -> Vec<ActiveSeatInfo> {
    let ended: BTreeSet<SeatId> = ended_seat_ids(engine).into_iter().collect();
    let mut out = Vec::new();
    for (seat_id, record) in engine.seats() {
        if record.as_active().is_none()
            || !engine.seat_matches_binding(seat_id)
            || ended.contains(seat_id)
            || skip.contains(seat_id)
            || is_manual_role(config, record.role().as_str())
            || is_manual_seat(home, seat_id.as_str(), record.holder())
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
            work_cases: built.work_cases,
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
    (skip, turns): (&BTreeSet<SeatId>, &TurnPool),
    last_watch: Option<WatchState>,
) -> Result<u64, String> {
    let watch = opened.watch_state()?;
    if Some(watch) != last_watch || watch.1 != opened.engine.last_seq() {
        opened.sync_from_store(slice::from_ref(config.spec.cases()))?;
    }
    let _ = execute_pending_actions(opened, config, home)?;
    let ended: Vec<SeatId> = ended_seat_ids(&opened.engine)
        .into_iter()
        .filter(|sid| !skip.contains(sid))
        .inspect(|sid| turns.cancel(sid.as_str()))
        .filter(|sid| !turns.contains(sid.as_str()))
        .collect();
    if ended.is_empty() {
        sweep_closed_seat_state(&opened.engine, home, turns)?;
        return Ok(0);
    }
    let spawns = end_and_settle_seats(
        (config, home, clock),
        (&mut *opened, err),
        (
            &ended,
            RoutePolicy::AllowCurrentSeating,
            BackoffPolicy::Honor,
        ),
        ended_seat_ids,
    )?;
    sweep_closed_seat_state(&opened.engine, home, turns)?;
    Ok(spawns)
}

#[cfg(test)]
mod tests {
    use super::{HostSession, ensure_trail_initialized, load_host_state, mint_clock_power};
    use crate::cli::lib::Streams;
    use crate::cli::lib::args::Format;
    use crate::cli::lib::config_update::cmd_update;
    use crate::cli::lib::draft::{TrailMode, open_home_trail};
    use crate::cli::lib::home::{CliEnv, InstallationHome, Terminal};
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
        let clock = mint_clock_power().unwrap();
        let mut session = HostSession::from_loaded(team.clone(), stale, home.clone(), None);
        session
            .run_loaded_pass_with_clock(&clock, &mut err)
            .unwrap();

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

        session
            .run_loaded_pass_with_clock(&clock, &mut err)
            .unwrap();
        session.close(&mut err).unwrap();
        let opened = open_home_trail(&home, TrailMode::ReadOnly).unwrap();
        assert_eq!(opened.engine.cases_spec().cases_hash(), &v2_hash);
        let c1 = CaseId::new("c-000001").unwrap();
        assert_eq!(
            opened.engine.snapshot(&c1).unwrap().spec_version(),
            &v2_hash
        );
    }
}
