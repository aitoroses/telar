use super::super::seat_hold::is_seat_held;
use super::super::turn_pool::WorkerTurn;
use super::{
    SeatPassCtx, SeatPassError, SeatRunnerState, prepare_fresh_turn, prepare_runtime_seat_dirs,
    profile_session_ref, seat_context,
};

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
