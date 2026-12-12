use super::super::seat_hold::sweep_seat_holds;
use super::super::turn_pool::{POLL_STEP, TurnEnd};
use super::{
    ActiveLaunchGuard, ActiveSeatInfo, BTreeSet, Clock, HostConfig, InstallationHome, OpenedTrail,
    PendingStuckNotice, RunnerRegistry, SeatPassCtx, SeatPassError, TurnMeta, TurnPool, Write,
    collect_runtime_turn, find_seat_ask_since, finish_seat_pass, host_lease,
    mark_turn_exit_unproven, pass_seat, read_seat_state, render_refusal, report_seat_failure,
    seat_runner_id,
};

pub(super) struct PassEnv<'a> {
    pub(super) config: &'a HostConfig,
    pub(super) home: &'a InstallationHome,
    pub(super) clock: &'a dyn Clock,
    pub(super) registry: &'a RunnerRegistry<'a>,
}

type SeatJob = (ActiveSeatInfo, Option<(TurnMeta, TurnEnd)>);

pub(super) fn run_one_seat(
    env: &PassEnv<'_>,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    turns: &mut TurnPool,
    (seat, collected): SeatJob,
    pending_notices: &mut Vec<PendingStuckNotice>,
) -> Result<Option<String>, String> {
    let config = env.config;
    let Some(runner_id) = seat_runner_id(config, &seat.role) else {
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
        refused: Vec::new(),
        notes: Vec::new(),
        ended_under: false,
        pending_notices: Vec::new(),
    };
    let passed = match collected {
        Some((meta, TurnEnd::Done(done))) => collect_runtime_turn(&mut ctx, meta, *done),
        Some((_, TurnEnd::Detached(pgid))) => mark_detached(&mut ctx, pgid),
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
    for (meta, done) in turns.take_finished() {
        collected.insert(meta.seat.id.clone());
        let job = (meta.seat.clone(), Some((meta, done)));
        let failed = run_one_seat(env, (&mut *trail, &mut *err), turns, job, pending_notices)?;
        pass_err = pass_err.or(failed);
    }
    let settled = pending_notices.is_empty();
    sweep_seat_holds(trail, (env.config.spec.cases(), env.home, settled), turns)?;
    for (seat, start_seq) in turns.running() {
        if find_seat_ask_since(trail.engine.store(), &seat, start_seq)?.is_some() {
            turns.cancel(&seat);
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
