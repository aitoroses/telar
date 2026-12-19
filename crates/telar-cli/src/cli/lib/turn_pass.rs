use super::super::acp_client::{PreparedTurn, StartInputs, prepare_acp_turn};
use super::super::config::ProfileConfig;
use super::super::conversation_host::{Dispatch, Keys};
use super::super::host::HostMode;
use super::super::seat_hold::{is_seat_held, sweep_seat_holds};
use super::super::seat_state::read_held;
use super::super::turn_completion::has_slot;
use super::super::turn_pool::{
    CancelReason, POLL_STEP, Parked, TurnEnd, TurnLaunch, TurnOrigin, WorkerTurn,
};
use super::turn_identity::{SeatRecovery, launch_guard, withholds_hold_ready};
use super::turn_launch::fail_runtime_turn;
use super::{
    AcpRunOut, ActiveLaunchGuard, ActiveSeatInfo, BTreeSet, Clock, ExactJson, Fact, HostConfig,
    InstallationHome, OpenedTrail, PendingStuckNotice, RunnerOp, RunnerRegistry, RunnerState,
    SeatId, SeatPassCtx, SeatPassError, SeatRef, SeatRunnerState, SeatWork, Seq, StuckReason,
    TrailStore, TurnGuard, TurnMeta, TurnPhase, TurnPool, TurnRecord, Value, Write,
    collect_runtime_turn, find_seat_ask_since, finish_seat_pass, flush_pending_stuck_notices,
    hold_ref_on_trail, host_lease, is_runner_backed_off, migrate_legacy_stuck_notices, pass_seat,
    prepare_runtime_seat_dirs, profile_session_ref, read_seat_state, record_unproven_exit_stuck,
    recover_dispatched_turn, render_refusal, report_seat_failure, runtime_route, seat_case_strings,
    seat_context, seat_runner_id, sync_and_refresh_seat,
};
use telar_powers::process::StdioRequest;
use telar_std::host::{
    Relaunch, ThreadSnapshot, TurnOutcome, decide_turn, idle_retry, relaunch_wake,
};

pub(super) struct PassEnv<'a> {
    pub(super) config: &'a HostConfig,
    pub(super) home: &'a InstallationHome,
    pub(super) clock: &'a dyn Clock,
    pub(super) registry: &'a RunnerRegistry<'a>,
    pub(super) current: &'a dyn Fn() -> bool,
    pub(super) conversation: (&'a Keys, Dispatch),
}

type FreshTurn = Option<Result<PreparedTurn, String>>;
type SeatJob = (ActiveSeatInfo, Option<TurnEnd>);
type SeatTurns<'a> = (
    &'a [ActiveSeatInfo],
    &'a mut TurnPool,
    &'a dyn Fn() -> bool,
    (&'a Keys, Dispatch),
);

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
        conversation: env.conversation,
        refused: Vec::new(),
        notes: Vec::new(),
        best_effort_notes: Vec::new(),
        ended_under: false,
        pending_notices: Vec::new(),
    };
    let passed = match collected {
        Some(TurnEnd::Done(turn)) => collect_runtime_turn(&mut ctx, turn.0, turn.1),
        Some(TurnEnd::Detached(pgid, _)) => mark_detached(&mut ctx, pgid),
        Some(TurnEnd::OpenFailed(e)) => Err(SeatPassError::Runner(e)),
        None => pass_routed_seat(&mut ctx),
    };
    finish_seat_pass(err, &id, &mut ctx, passed, pending_notices)
}

fn pass_routed_seat(ctx: &mut SeatPassCtx<'_>) -> Result<(), SeatPassError> {
    let unrouted = ctx.profiles.is_empty() && has_slot(ctx.home, &ctx.seat.id)?;
    if unrouted && !matches!(recover_dispatched_turn(ctx)?, SeatRecovery::Free(_)) {
        return Ok(());
    }
    if ctx.config.turn_admission.enabled() {
        refresh_seat_work(ctx)?;
    }
    pass_seat(ctx)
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
    let withheld = |seat: &str| withholds_hold_ready(env.home, seat);
    let holds = (env.config.spec.cases(), env.home, settled);
    sweep_seat_holds(trail, holds, (turns, &withheld))?;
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
    )
    .map_err(SeatPassError::Runner)?;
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
    if let TurnOrigin::Submit(s) = &meta.origin
        && session != Some(s.session.as_str())
    {
        return Err(String::from(
            "ACP_SESSION_MISMATCH: collected submit session does not match bound session",
        ));
    }
    if let Some(sid) = session.filter(|sid| meta.sref.as_deref() != Some(*sid)) {
        let sid = sid.to_owned();
        hold_ref_on_trail(ctx, Some(&sid), state)?;
    }
    let (store, seat) = (ctx.trail.engine.store(), ctx.seat.id.as_str());
    let ask = find_seat_ask_since(store, seat, meta.start_seq)?;
    let flag = match cancelled {
        Some(CancelReason::Attach | CancelReason::Interrupt) => Some("cancelled"),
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
            payload.insert(String::from("asked"), Value::String(ask));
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

pub(super) fn guard_launch(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    profile: &Value,
    expected_session: Option<&str>,
) -> Result<Option<TurnGuard>, SeatPassError> {
    let guard = launch_guard(ctx, state)?;
    Ok(retire_stale_adapter(ctx, state, profile, expected_session)?.then_some(guard))
}

fn retire_stale_adapter(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    profile: &Value,
    expected_session: Option<&str>,
) -> Result<bool, SeatPassError> {
    let seat = ctx.seat.id.clone();
    let Some(pgid) = ctx.turns.stale_idle(&seat, profile, expected_session) else {
        return Ok(true);
    };
    let (_held, durable) = read_held(ctx.home, &seat)?;
    let owns = |s: &SeatRunnerState| s.active_pgid == Some(pgid) && !s.launch_unresolved;
    if !owns(&durable) || !owns(state) {
        let why = format!("its state does not name the idle adapter group {pgid}");
        ctx.notes.push(format!("ADAPTER_SWITCH_DEFERRED: {why}"));
        return Ok(false);
    }
    match ctx.turns.park(&seat)? {
        Some(Parked::Cleared) => state.active_pgid = None,
        Some(Parked::Unproven(old)) => {
            mark_turn_exit_unproven(ctx, state, ActiveLaunchGuard::LivePgid(old))?;
            return Ok(false);
        }
        Some(Parked::Skipped) | None => return Ok(false),
    }
    Ok((ctx.current)() && ctx.turns.admits(&seat))
}

pub(super) fn launch_runtime_turn(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (prev, digest, tb): (Option<&TurnRecord>, &str, u64),
    (meta, worker, launch): (TurnMeta, WorkerTurn, TurnLaunch),
) -> Result<(), SeatPassError> {
    let sref = meta.sref.clone();
    if let Err(e) = ctx.turns.start(meta, worker, launch) {
        return fail_runtime_turn(ctx, state, (prev, sref.as_deref(), digest), tb, &e);
    }
    ctx.registry.record_spawn();
    Ok(())
}

pub(in super::super) fn run_seat_turn_pass(
    config: &HostConfig,
    home: &InstallationHome,
    clock: &dyn Clock,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    (seats, turns, current, conversation): SeatTurns<'_>,
) -> Result<u64, String> {
    let registry = RunnerRegistry::new(config, home);
    let env = PassEnv {
        config,
        home,
        clock,
        registry: &registry,
        current,
        conversation,
    };
    let mut pending_notices = Vec::new();
    let mut collected = BTreeSet::new();
    let pool = (&mut *turns, &mut collected);
    let mut pass_err = collect_turns(&env, (&mut *trail, &mut *err), pool, &mut pending_notices);
    if matches!(pass_err, Ok(None)) {
        config
            .turn_admission
            .holds(&trail.engine, home, clock.now_utc_ms().as_i64())?;
    }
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
    (seat, profile, debts): (&SeatRef, &ProfileConfig, &[ExactJson]),
    inp: StartInputs<'_>,
) -> Result<FreshTurn, SeatPassError> {
    let owed = (seat, profile, debts);
    let prepared = prepare_acp_turn((ctx.registry, &ctx.trail.engine), owed, inp);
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
    let Some(prepared) = prepare_fresh_turn(
        ctx,
        (&seat_context(ctx), profile, &ctx.seat.wake_debts),
        inp,
    )?
    else {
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
        guard: None,
        expected_session: Some(sref.clone()),
        dispatch: None,
    };
    let launch = (pv, req, deadline, Some(sref), None);
    ctx.turns.start_open(ctx.seat.clone(), worker, launch)?;
    Ok(true)
}

pub(super) fn is_interrupted_launch(state: &SeatRunnerState, prev: Option<&TurnRecord>) -> bool {
    let launch = format!("turn:{}", state.completed_turns);
    state.last_state == RunnerState::Working
        && prev.is_none_or(|p| match p.reason {
            Some(StuckReason::TurnExitUnproven { .. }) => true,
            _ => p.phase == TurnPhase::Woken && p.told_turn == launch,
        })
}

fn is_drained_inbox(prior: &TurnRecord, work: &SeatWork) -> Result<bool, String> {
    if prior.standing_only
        || work.standing_only
        || !work.unread.is_empty()
        || prior.debt_digests.is_empty()
    {
        return Ok(false);
    }
    let current = work
        .debt_digests()
        .map_err(|e| format!("HOST_ERROR: {e}"))?;
    Ok(prior.debt_digests == current)
}

pub(super) fn drained_inbox_prior(
    prev: Option<&TurnRecord>,
    work: &SeatWork,
    completed_turns: u64,
) -> Result<Option<TurnRecord>, String> {
    let Some(prior) = prev else {
        return Ok(None);
    };
    let completed =
        prior.phase == TurnPhase::Woken && prior.told_turn != format!("turn:{completed_turns}");
    let idle_stop = prior.reason == Some(StuckReason::EndedIdleWithoutActing);
    if !(completed || idle_stop) || !is_drained_inbox(prior, work)? {
        return Ok(None);
    }
    let digest = work.digest().map_err(|e| format!("HOST_ERROR: {e}"))?;
    Ok(Some(TurnRecord {
        digest,
        ..prior.clone()
    }))
}

pub(super) fn is_read_retry_held(
    ctx: &SeatPassCtx<'_>,
    prev: Option<&TurnRecord>,
    now_ms: i64,
) -> Result<bool, String> {
    let Some(failed) = prev.filter(|p| p.is_wake_failure()) else {
        return Ok(false);
    };
    if !is_drained_inbox(failed, &ctx.seat.work)? {
        return Ok(false);
    }
    let (seat, digest) = (ctx.seat.id.as_str(), Some(failed.digest.as_str()));
    is_runner_backed_off(ctx.home, seat, RunnerOp::Wake, digest, now_ms)
}

pub(super) fn decide_pass(
    ctx: &SeatPassCtx<'_>,
    prev: Option<&TurnRecord>,
    snapshot: &ThreadSnapshot,
) -> Result<TurnOutcome, String> {
    let (work, now_ms) = (&ctx.seat.work, ctx.clock.now_utc_ms());
    let cases = seat_case_strings(&ctx.seat.cases);
    let outcome =
        decide_turn(prev, work, cases, snapshot, now_ms).map_err(|e| format!("HOST_ERROR: {e}"))?;
    if ctx.profiles.is_empty() {
        return Ok(outcome);
    }
    Ok(idle_retry(outcome, prev, work, now_ms))
}

pub(super) fn relaunch(
    ctx: &SeatPassCtx<'_>,
    launch: Option<&TurnRecord>,
    completed_turns: u64,
) -> Result<Relaunch, String> {
    let mark = (format!("turn:{completed_turns}"), ctx.clock.now_utc_ms());
    relaunch_wake(launch, &ctx.seat.work, mark).map_err(|e| format!("HOST_ERROR: {e}"))
}

pub(super) fn refresh_seat_work(ctx: &mut SeatPassCtx<'_>) -> Result<(), String> {
    let seat_id = SeatId::new(ctx.seat.id.as_str()).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let debts = ctx.trail.engine.seat_debts(&seat_id);
    let messages = ctx.trail.engine.seat_messages(&seat_id);
    let holds = ctx.config.turn_admission.holds(
        &ctx.trail.engine,
        ctx.home,
        ctx.clock.now_utc_ms().as_i64(),
    )?;
    let built = super::build_seat_work(
        &ctx.trail.engine,
        (
            seat_id.as_str(),
            ctx.config.seating.reply_wake(&ctx.seat.role),
        ),
        &debts,
        &messages,
        &holds,
    );
    ctx.seat.work = built.work;
    ctx.seat.cases = built.cases;
    ctx.seat.work_cases = built.work_cases;
    ctx.seat.debt_lines = built.debt_lines;
    ctx.seat.unread_lines = built.unread_lines;
    ctx.seat.wake_debts = built.wake_debts;
    Ok(())
}
