use super::config::HostConfig;
use super::draft::{OpenedTrail, engine_err};
use super::home::{InstallationHome, SeatRunnerRoute};
use super::host::{bind_configured_seat, is_manual_role};
use super::host_runner::{
    ActiveSeatInfo, WakeRequest, build_seat_work, current_telar_bin, read_seat_state,
    record_seat_report, report_relay_refusals, write_seat_state,
};
use super::runner_impl::RunnerRegistry;
use super::seat_identity::is_manual_holder;
use core::slice;
use std::io::Write;
use telar_core::case::Engine;
use telar_core::protocol::RoleName;
use telar_core::seat::{SeatId, SeatKey, SeatLabels, SeatRecord};
use telar_core::world::ManualClock;
use telar_std::host::{
    BackoffClock, NudgePhase, RunnerState, SeatAddress, SeatCli, SeatRef, SeatRunnerState,
    StuckSeatNotice, ToldRecord, WAKE_FAILURE_LIMIT, recorded_ref, start_prompt,
    stuck_notice_prompt,
};
use telar_store::sqlite::SqliteTrailStore;

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;
type PendingEntry = (ToldRecord, StuckSeatNotice);
type Delivery<'a> = (
    &'a SeatId,
    &'a str,
    &'a str,
    &'a [StuckSeatNotice],
    &'a mut SeatRunnerState,
    Option<&'a str>,
);

pub(super) fn notify_stuck_seats(
    config: &HostConfig,
    home: &InstallationHome,
    registry: &RunnerRegistry<'_>,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    (seats, clock): (&[ActiveSeatInfo], BackoffClock<'_>),
) -> Result<(), String> {
    let Some(role) = config.seating.stuck.notify_role.as_deref() else {
        return Ok(());
    };
    let Some(runner_id) = config.seating.effective_runner(role) else {
        return Ok(());
    };
    let (mut records, mut notices) = (Vec::new(), Vec::new());
    for seat in seats.iter().filter(|s| s.role != role) {
        if let Some((rec, notice)) = pending_entry(config, home, trail, seat, clock)? {
            records.push(rec);
            notices.push(notice);
        }
    }
    if records.is_empty() || is_manual_role(config, role) {
        return Ok(());
    }
    let sup = resolve_or_bind(config, trail, role)?;
    let mut state = read_seat_state(home, sup.as_str())?;
    let sup_ref = recorded_ref(&trail.engine, &sup).or_else(|| state.legacy_ref.take());
    if sup_ref.is_some() && state.last_state == RunnerState::Working {
        return Ok(());
    }
    let delivery = (
        &sup,
        role,
        runner_id,
        notices.as_slice(),
        &mut state,
        sup_ref.as_deref(),
    );
    let sent = deliver_notice(config, home, registry, (trail, err), delivery)?;
    for mut rec in records {
        rec.notified = sent;
        rec.notify_failures = if sent {
            0
        } else {
            rec.notify_failures.saturating_add(1)
        };
        home.write_told(&rec)?;
    }
    Ok(())
}

fn deliver_notice(
    config: &HostConfig,
    home: &InstallationHome,
    registry: &RunnerRegistry<'_>,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    (sup, role, runner_id, notices, state, sup_ref): Delivery<'_>,
) -> Result<bool, String> {
    let (sid, options) = (sup.as_str(), config.seating.effective_options(role));
    let addr = SeatAddress {
        installation: config.name.clone(),
        seat: sid.to_owned(),
    };
    let bin = current_telar_bin()?;
    let cli = SeatCli {
        addr: &addr,
        telar_bin: &bin,
    };
    let body = stuck_notice_prompt(cli, notices);
    let prompt = if sup_ref.is_some() {
        body
    } else {
        format!("{}\n\n{body}", start_prompt(cli))
    };
    let eng = &trail.engine;
    let (_, _, _, debts) = build_seat_work(sid, &eng.seat_debts(sup), &eng.seat_messages(sup));
    let req = WakeRequest {
        seat: SeatRef {
            installation: config.name.clone(),
            seat: sid.to_owned(),
            role: role.to_owned(),
            binding: SeatKey::All,
        },
        prompt,
        debts: &debts,
        runner_ref: sup_ref,
        continuing: sup_ref.is_some(),
        options: &options,
    };
    let report = match registry.wake(&trail.engine, runner_id, &req) {
        Ok(report) => report,
        Err(e) => {
            writeln!(err, "stuck-seat notice to {role} ({sid}) failed: {e}")
                .map_err(|io| io.to_string())?;
            return Ok(false);
        }
    };
    let runner = runner_id.to_owned();
    home.write_seat_runner(sid, &SeatRunnerRoute { runner, options })?;
    report_relay_refusals(err, sid, &record_seat_report(config, trail, sup, &report)?)?;
    state.apply_wake(&report);
    write_seat_state(home, sid, state)?;
    Ok(true)
}

fn pending_entry(
    config: &HostConfig,
    home: &InstallationHome,
    trail: &OpenedTrail,
    seat: &ActiveSeatInfo,
    clock: BackoffClock<'_>,
) -> Result<Option<PendingEntry>, String> {
    let Some(rec) = home.read_told(&seat.id)?.filter(|r| {
        r.phase == NudgePhase::Stuck && !r.notified && r.notify_failures < WAKE_FAILURE_LIMIT
    }) else {
        return Ok(None);
    };
    let seats = trail.engine.seats();
    let Some(sid) = SeatId::new(seat.id.as_str())
        .ok()
        .filter(|id| seats.get(id).and_then(SeatRecord::as_active).is_some())
    else {
        return Ok(None);
    };
    let eng = &trail.engine;
    let (work, debt_lines, unread_lines, _) =
        build_seat_work(&seat.id, &eng.seat_debts(&sid), &eng.seat_messages(&sid));
    if !work.has_work() || work.digest().map_err(|e| format!("HOST_ERROR: {e}"))? != rec.digest {
        return Ok(None);
    }
    let same = rec.wake_clock_origin.as_deref() == Some(clock.origin);
    let delay = rec.next_wake_at_ms.filter(|_| same).map_or_else(
        || config.seating.stuck.backoff.delay_ms(rec.stuck_rewakes),
        |due| due.saturating_sub(clock.now_ms).max(0),
    );
    let notice = StuckSeatNotice {
        seat: seat.id.clone(),
        role: seat.role.clone(),
        thread: (!rec.thread.is_empty()).then(|| rec.thread.clone()),
        error: rec.error.clone(),
        debt_lines,
        unread_lines,
        last_reply: read_seat_state(home, &seat.id)?.last_reply,
        next_backoff_ms: Some(delay),
    };
    Ok(Some((rec, notice)))
}

fn resolve_or_bind(
    config: &HostConfig,
    trail: &mut OpenedTrail,
    role: &str,
) -> Result<SeatId, String> {
    let find = |engine: &TrailEngine| {
        engine.seats().iter().find_map(|(sid, rec)| {
            (rec.as_active().is_some()
                && rec.role().as_str() == role
                && rec.binding() == &SeatKey::All
                && engine.seat_matches_binding(sid)
                && !is_manual_holder(rec.holder()))
            .then(|| sid.clone())
        })
    };
    if let Some(existing) = find(&trail.engine) {
        return Ok(existing);
    }
    let role_name = RoleName::new(role).map_err(|e| format!("HOST_ERROR: {e}"))?;
    trail.begin_write()?;
    trail.sync_from_store(slice::from_ref(config.spec.cases()))?;
    let key = (role_name, SeatKey::All, SeatLabels::new());
    let sid = match find(&trail.engine) {
        Some(existing) => existing,
        None => bind_configured_seat(&mut trail.engine, config, key).map_err(|e| engine_err(&e))?,
    };
    trail.commit()?;
    Ok(sid)
}
