use super::super::acp_client::{AcpTurnOutcome, PreparedTurn, StartInputs, prepare_acp_turn};
use super::super::config::ProfileConfig;
use super::super::host::HostMode;
use super::super::seat_hold::{is_seat_held, sweep_seat_holds};
use super::super::seat_state::write_seat_state;
use super::super::turn_pool::{CancelReason, POLL_STEP, TurnEnd, TurnLaunch, WorkerTurn};
use super::{
    AcpRunOut, ActiveLaunchGuard, ActiveSeatInfo, BTreeSet, Clock, Fact, HostConfig,
    InstallationHome, OpenedTrail, PendingStuckNotice, RunnerRegistry, SeatId, SeatPassCtx,
    SeatPassError, SeatRef, SeatRunnerState, Seq, TrailStore, TurnMeta, TurnPool, TurnRecord,
    Value, Write, collect_runtime_turn, fail_runtime_turn, find_seat_ask_since, finish_seat_pass,
    flush_pending_stuck_notices, hold_ref_on_trail, host_lease, migrate_legacy_stuck_notices,
    pass_seat, prepare_runtime_seat_dirs, profile_session_ref, read_seat_state,
    record_profile_cooldown, record_unproven_exit_stuck, render_refusal, report_seat_failure,
    runtime_route, seat_case_strings, seat_context, seat_runner_id, sync_and_refresh_seat,
};
use telar_core::protocol::NonEmptyString;
use telar_powers::process::StdioRequest;
use telar_std::host::{
    RunnerState, StuckReason, ThreadSnapshot, TurnOutcome, TurnPhase, decide_runtime_turn,
    decide_turn, record_turn_wake_failure,
};

pub(super) struct PassEnv<'a> {
    pub(super) config: &'a HostConfig,
    pub(super) home: &'a InstallationHome,
    pub(super) clock: &'a dyn Clock,
    pub(super) registry: &'a RunnerRegistry<'a>,
    pub(super) current: &'a dyn Fn() -> bool,
}

type FreshTurn = Option<Result<PreparedTurn, String>>;
type SeatJob = (ActiveSeatInfo, Option<TurnEnd>);
type SeatTurns<'a> = (&'a [ActiveSeatInfo], &'a mut TurnPool, &'a dyn Fn() -> bool);

pub(super) fn run_one_seat(
    env: &PassEnv<'_>,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    turns: &mut TurnPool,
    (seat, collected): SeatJob,
    pending_notices: &mut Vec<PendingStuckNotice>,
) -> Result<Option<String>, String> {
    let config = env.config;
    let started = collected
        .as_ref()
        .and_then(TurnEnd::runtime)
        .map(str::to_owned);
    let declared = seat_runner_id(config, &seat.role);
    let Some(runner_id) = declared.or(started.as_deref()) else {
        let field = format!("seating.roles.{}.runner", seat.role);
        return Ok(Some(render_refusal(&env.registry.missing_runner(&field))));
    };
    let id = seat.id.clone();
    let options = config.seating.effective_options(&seat.role);
    let mut ctx = SeatPassCtx {
        config,
        home: env.home,
        clock: env.clock,
        trail,
        registry: env.registry,
        profiles: config.seating.effective_profiles(&seat.role),
        seat,
        runner_id,
        options: &options,
        turns,
        current: env.current,
        refused: Vec::new(),
        notes: Vec::new(),
        ended_under: false,
        pending_notices: Vec::new(),
    };
    let passed = match collected {
        Some(TurnEnd::Done(turn)) => collect_runtime_turn(&mut ctx, turn.0, turn.1),
        Some(TurnEnd::Detached(pgid, _)) => mark_detached(&mut ctx, pgid),
        Some(TurnEnd::OpenFailed(e)) => Err(SeatPassError::Runner(e)),
        None => pass_seat(&mut ctx),
    };
    finish_seat_pass(err, &id, &mut ctx, passed, pending_notices)
}

pub(super) fn collect_turns(
    env: &PassEnv<'_>,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    (turns, collected): (&mut TurnPool, &mut BTreeSet<String>),
    pending_notices: &mut Vec<PendingStuckNotice>,
) -> Result<Option<String>, String> {
    let mut pass_err = None;
    for (seat, end) in turns.take_finished() {
        collected.insert(seat.id.clone());
        let job = (seat, Some(end));
        let failed = run_one_seat(env, (&mut *trail, &mut *err), turns, job, pending_notices)?;
        pass_err = pass_err.or(failed);
    }
    let settled = pending_notices.is_empty();
    sweep_seat_holds(trail, (env.config.spec.cases(), env.home, settled), turns)?;
    for (seat, start_seq) in turns.running() {
        if find_seat_ask_since(trail.engine.store(), &seat, start_seq)?.is_some() {
            turns.cancel(&seat, CancelReason::Ask);
        }
    }
    let now = env.clock.now_utc_ms().as_i64();
    for (seat, lease) in turns.leases_mut() {
        if let Err(e) = host_lease::heartbeat(env.home, seat, lease, now) {
            report_seat_failure(err, seat, &e)?;
        }
    }
    Ok(pass_err)
}

pub(super) fn join_turns(
    env: &PassEnv<'_>,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    turns: &mut TurnPool,
    pending_notices: &mut Vec<PendingStuckNotice>,
) -> Result<Option<String>, String> {
    let (mut pass_err, mut collected) = (None, BTreeSet::new());
    while !turns.is_empty() {
        turns.wait(POLL_STEP);
        let (pool, io) = ((&mut *turns, &mut collected), (&mut *trail, &mut *err));
        pass_err = pass_err.or(collect_turns(env, io, pool, pending_notices)?);
    }
    Ok(pass_err)
}

fn mark_detached(ctx: &mut SeatPassCtx<'_>, pgid: Option<u32>) -> Result<(), SeatPassError> {
    let state = read_seat_state(ctx.home, &ctx.seat.id)?;
    let guard = pgid.map_or(ActiveLaunchGuard::Unresolved, ActiveLaunchGuard::LivePgid);
    mark_turn_exit_unproven(ctx, &state, guard)
}

pub(super) fn mark_turn_exit_unproven(
    ctx: &mut SeatPassCtx<'_>,
    state: &SeatRunnerState,
    guard: ActiveLaunchGuard,
) -> Result<(), SeatPassError> {
    let _ = sync_and_refresh_seat(ctx)?;
    let cases = if ctx.seat.cases.is_empty() {
        SeatId::new(ctx.seat.id.as_str())
            .ok()
            .map_or_else(Vec::new, |sid| {
                seat_case_strings(&ctx.trail.engine.seat_cases(&sid))
            })
    } else {
        seat_case_strings(&ctx.seat.cases)
    };
    let digest = ctx.seat.work.digest().ok();
    let session = ctx
        .profiles
        .get(state.active_profile_index)
        .and_then(|profile| state.profile_sessions.get(&profile.key()))
        .cloned();
    let notice = record_unproven_exit_stuck(
        ctx.home,
        (&ctx.seat.id, &ctx.seat.role, state, guard),
        (cases, digest, Some(&ctx.seat.work), session),
    )?;
    ctx.pending_notices.extend(notice);
    Ok(())
}

pub(super) fn adopt_collected_turn(
    ctx: &mut SeatPassCtx<'_>,
    meta: &TurnMeta,
    (state, cancelled): (&mut SeatRunnerState, Option<CancelReason>),
    out: &mut AcpRunOut,
) -> Result<(), String> {
    let session = out.2.get("session").and_then(Value::as_str);
    if let Some(sid) = session.filter(|sid| meta.sref.as_deref() != Some(*sid)) {
        let sid = sid.to_owned();
        hold_ref_on_trail(ctx, Some(&sid), state)?;
    }
    let (store, seat) = (ctx.trail.engine.store(), ctx.seat.id.as_str());
    let ask = find_seat_ask_since(store, seat, meta.start_seq)?;
    let flag = match cancelled {
        Some(CancelReason::Attach) => Some("cancelled"),
        Some(CancelReason::SeatEnded) if seat_answered_since(ctx, meta.start_seq)? => {
            Some("settled")
        }
        Some(
            CancelReason::Ask
            | CancelReason::SeatEnded
            | CancelReason::Deadline
            | CancelReason::FatalDrain,
        )
        | None => None,
    };
    if let Some(payload) = out.2.as_object_mut() {
        if let Some(ask) = ask {
            payload.insert(String::from("asked"), Value::String(ask.question));
        }
        if let Some(flag) = flag {
            payload.insert(String::from(flag), Value::Bool(true));
        }
    }
    Ok(())
}

fn seat_answered_since(ctx: &SeatPassCtx<'_>, start_seq: u64) -> Result<bool, String> {
    let store = ctx.trail.engine.store();
    let stored = Seq::new(start_seq)
        .map_or_else(|| store.read_all(), |after| store.read_since(after))
        .map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    Ok(stored.into_iter().filter_map(|raw| raw.check().ok()).any(|entry| {
        matches!(entry.fact(), Fact::AnswerRecorded { seat_id, .. } if seat_id.as_str() == ctx.seat.id)
    }))
}

pub(super) fn pin_lease_account(
    req: &mut StdioRequest,
    state: &SeatRunnerState,
    profile: &ProfileConfig,
) {
    if state.lease.is_some() {
        req.env.retain(|(key, _)| key != "TELAR_ACCOUNT");
        req.env
            .push((String::from("TELAR_ACCOUNT"), profile.account.clone()));
    }
}

pub(super) fn launch_runtime_turn(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (prev, digest, tb): (Option<&TurnRecord>, &str, u64),
    (meta, worker, launch): (TurnMeta, WorkerTurn, TurnLaunch),
) -> Result<(), SeatPassError> {
    let sref = meta.sref.clone();
    if let Err(e) = ctx.turns.start(meta, worker, launch) {
        return fail_runtime_turn(ctx, state, (prev, sref.as_deref(), digest), tb, &e).map(drop);
    }
    ctx.registry.record_spawn();
    Ok(())
}

pub(in super::super) fn run_seat_turn_pass(
    config: &HostConfig,
    home: &InstallationHome,
    clock: &dyn Clock,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    (seats, turns, current): SeatTurns<'_>,
) -> Result<u64, String> {
    let registry = RunnerRegistry::new(config, home);
    let env = PassEnv {
        config,
        home,
        clock,
        registry: &registry,
        current,
    };
    let mut pending_notices = Vec::new();
    let mut collected = BTreeSet::new();
    let pool = (&mut *turns, &mut collected);
    let mut pass_err = collect_turns(&env, (&mut *trail, &mut *err), pool, &mut pending_notices);
    for seat in seats {
        if !matches!(pass_err, Ok(None)) {
            break;
        }
        let held = turns.is_holding() && !config.seating.effective_profiles(&seat.role).is_empty();
        if held || turns.contains(&seat.id) || collected.contains(&seat.id) {
            continue;
        }
        if !current() {
            break;
        }
        let (job, io) = ((seat.clone(), None), (&mut *trail, &mut *err));
        pass_err = run_one_seat(&env, io, turns, job, &mut pending_notices);
    }
    if turns.mode() == HostMode::Once {
        let joined = join_turns(&env, (&mut *trail, &mut *err), turns, &mut pending_notices);
        pass_err = pass_err.and_then(|first| joined.map(|later| first.or(later)));
    }
    let migrated = migrate_legacy_stuck_notices(config, home, (trail, err));
    let flushed = flush_pending_stuck_notices(config, home, (trail, err), &pending_notices);
    if let Some(err) = pass_err? {
        return Err(err);
    }
    migrated.and(flushed).map(|()| registry.runner_spawns())
}

pub(super) fn prepare_fresh_turn(
    ctx: &SeatPassCtx<'_>,
    (seat, profile): (&SeatRef, &ProfileConfig),
    inp: StartInputs<'_>,
) -> Result<FreshTurn, SeatPassError> {
    let prepared = prepare_acp_turn((ctx.registry, &ctx.trail.engine), (seat, profile), inp);
    if !(ctx.current)() {
        return Ok(None);
    }
    ctx.home
        .write_seat_runner(&ctx.seat.id, &runtime_route(profile))?;
    Ok(Some(prepared))
}

pub(super) fn reopen_live_seat(
    ctx: &mut SeatPassCtx<'_>,
    state: &SeatRunnerState,
) -> Result<bool, SeatPassError> {
    let seat = ctx.seat.id.as_str();
    let due = ctx.config.seating.is_live(&ctx.seat.role)
        && !ctx.seat.work.has_work()
        && !ctx.turns.is_holding()
        && ctx.turns.wants_open(seat);
    let index = state.active_profile_index.checked_rem(ctx.profiles.len());
    let Some(profile) = index.and_then(|i| ctx.profiles.get(i)).filter(|_| due) else {
        return Ok(false);
    };
    let Some(sref) = profile_session_ref(ctx, state, profile) else {
        return Ok(false);
    };
    let held = (ctx.config.spec.cases(), ctx.home, seat);
    if is_seat_held(ctx.trail, held)? {
        return Ok(false);
    }
    let (root, caches) = prepare_runtime_seat_dirs(ctx.home, seat, ctx.config)?;
    let timeout = ctx.config.seating.wake_timeout_ms;
    let inp = (Some(sref.as_str()), "", &root, &caches, timeout);
    let Some(prepared) = prepare_fresh_turn(ctx, (&seat_context(ctx), profile), inp)? else {
        return Ok(true);
    };
    let (pv, req, deadline, _) = prepared?;
    ctx.registry.record_spawn();
    let worker = WorkerTurn {
        home: ctx.home.clone(),
        seat: seat.to_owned(),
        profile_key: profile.key(),
        state: state.clone(),
        live: true,
    };
    let launch = (pv, req, deadline, Some(sref), None);
    ctx.turns.start_open(ctx.seat.clone(), worker, launch)?;
    Ok(true)
}

pub(super) fn settle_orphan_working(
    ctx: &SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    prev: Option<&TurnRecord>,
) -> Result<bool, String> {
    if state.last_state != RunnerState::Working {
        return Ok(false);
    }
    let recorded = launch_work_recorded(ctx, state);
    if recorded {
        state.completed_turns = state.completed_turns.saturating_add(1);
    }
    (state.last_state, state.in_flight_cases) = (RunnerState::Idle, Vec::new());
    write_seat_state(ctx.home, &ctx.seat.id, state)?;
    let launched = format!("turn:{}", state.completed_turns);
    Ok(!recorded
        && prev.is_some_and(|p| {
            let unproven = matches!(p.reason, Some(StuckReason::TurnExitUnproven { .. }));
            unproven || (p.phase == TurnPhase::Woken && p.told_turn == launched)
        }))
}

fn launch_work_recorded(ctx: &SeatPassCtx<'_>, state: &SeatRunnerState) -> bool {
    let Some(seat) = SeatId::new(ctx.seat.id.as_str())
        .ok()
        .and_then(|sid| ctx.trail.engine.seats().get(&sid))
    else {
        return false;
    };
    let session = ctx
        .profiles
        .get(state.active_profile_index)
        .and_then(|profile| state.profile_sessions.get(&profile.key()));
    let turn = state.completed_turns.saturating_add(1);
    [session.map(String::as_str), Some(ctx.seat.id.as_str())]
        .into_iter()
        .flatten()
        .filter_map(|owner| NonEmptyString::new(format!("{owner}:turn-{turn}")).ok())
        .any(|id| seat.has_work(&id))
}

pub(super) fn fail_before_recording(
    ctx: &SeatPassCtx<'_>,
    (state, profile): (&mut SeatRunnerState, &ProfileConfig),
    launched: &TurnRecord,
    outcome: &AcpTurnOutcome,
) -> Result<(), String> {
    let (AcpTurnOutcome::Failed { reason } | AcpTurnOutcome::Limited { reason, .. }) = outcome
    else {
        return Ok(());
    };
    if let AcpTurnOutcome::Limited { retry_after_ms, .. } = outcome {
        let idx = state.active_profile_index;
        record_profile_cooldown(ctx, state, profile, idx, *retry_after_ms)?;
    }
    let mark = (launched.thread.clone(), launched.told_turn.clone());
    let cases = seat_case_strings(&ctx.seat.cases);
    let failed = record_turn_wake_failure(None, &ctx.seat.work, cases, mark, reason)
        .map_err(|e| format!("HOST_ERROR: {e}"))?;
    ctx.home.write_turn(&failed.record)
}

pub(super) fn decide_for_seat(
    ctx: &SeatPassCtx<'_>,
    prev: Option<&TurnRecord>,
    snapshot: &ThreadSnapshot,
) -> Result<TurnOutcome, String> {
    let decide = if ctx.profiles.is_empty() {
        decide_turn
    } else {
        decide_runtime_turn
    };
    let (cases, now_ms) = (seat_case_strings(&ctx.seat.cases), ctx.clock.now_utc_ms());
    decide(prev, &ctx.seat.work, cases, snapshot, now_ms).map_err(|e| format!("HOST_ERROR: {e}"))
}
