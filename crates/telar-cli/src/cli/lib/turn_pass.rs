use super::{
    ActiveSeatInfo, BTreeSet, Clock, Duration, HostConfig, InstallationHome, OpenedTrail,
    PendingStuckNotice, RunnerRegistry, SeatPassCtx, TurnMeta, TurnPool, WorkerDone, Write,
    collect_runtime_turn, find_seat_ask_since, finish_seat_pass, host_lease, pass_seat,
    render_refusal, report_seat_failure, seat_runner_id,
};

pub(super) struct PassEnv<'a> {
    pub(super) config: &'a HostConfig,
    pub(super) home: &'a InstallationHome,
    pub(super) clock: &'a dyn Clock,
    pub(super) registry: &'a RunnerRegistry<'a>,
}

type SeatJob = (ActiveSeatInfo, Option<(TurnMeta, WorkerDone)>);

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
    let (id, options) = (
        seat.id.clone(),
        config.seating.effective_options(&seat.role),
    );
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
        Some((meta, done)) => collect_runtime_turn(&mut ctx, meta, done),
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
    let mut pass_err = None;
    let mut collected = BTreeSet::new();
    loop {
        let pool = (&mut *turns, &mut collected);
        let failed = collect_turns(env, (&mut *trail, &mut *err), pool, pending_notices)?;
        pass_err = pass_err.or(failed);
        if turns.is_empty() {
            return Ok(pass_err);
        }
        turns.wait(JOIN_POLL_STEP);
    }
}

const JOIN_POLL_STEP: Duration = Duration::from_millis(25);

pub(super) fn starts_no_turn(
    config: &HostConfig,
    (turns, collected): (&TurnPool, &BTreeSet<String>),
    seat: &ActiveSeatInfo,
) -> bool {
    turns.contains(&seat.id)
        || collected.contains(&seat.id)
        || (turns.is_holding() && !config.seating.effective_profiles(&seat.role).is_empty())
}
