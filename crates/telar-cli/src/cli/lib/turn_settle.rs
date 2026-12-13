use super::super::super::seat_state::{is_seat_local, read_held};
use super::super::super::turn_completion::{
    Effects, Failure, Ready, StagedNotice, remove, staged_seats,
};
use super::super::{
    BTreeMap, Fact, HostConfig, InstallationHome, OpenedTrail, PendingStuckNotice, RUNNER_ERRORS,
    RunnerErrorRecord, RunnerReport, RunnerState, SeatId, SeatPassError, SeatRunnerState,
    SqliteTrailStore, TurnPool, Write, displaced_seat_ids_for_seating, flush_pending_stuck_notices,
    has_delivered_stuck_notice, host_lease, mark_runner_episode_notified, record_report,
    report_seat_failure, runner_notice_key, slice, write_seat_state,
};
use super::{Held, SeatHistory, conflict, is_wrapper, recovery_gate};
use std::collections::BTreeSet;
use telar_core::protocol::ExactJson;
use telar_core::trail::{FactId, TrailStore as _, Work};
use telar_std::host::{ActiveLease, StuckTarget, TurnRecord};

#[cfg(test)]
use super::super::super::recovery_r2_test::recovery_r2::seam::hit;

#[cfg(not(test))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "tests stop settlement at each step through the same call"
)]
const fn hit(_: &str, _: &str) -> Result<(), String> {
    Ok(())
}

pub(super) struct Settle<'a> {
    pub(super) config: &'a HostConfig,
    pub(super) home: &'a InstallationHome,
    pub(super) trail: &'a mut OpenedTrail,
    pub(super) lines: Vec<u8>,
}

fn blocked(seat: &str, detail: &str) -> SeatPassError {
    SeatPassError::Runner(conflict(seat, detail))
}

fn same_grant(
    home: &InstallationHome,
    seat: &str,
    (held, staged): (Option<&ActiveLease>, Option<&ActiveLease>),
) -> Result<bool, SeatPassError> {
    Ok(match (held, staged) {
        (None, None) => true,
        (None, Some(s)) => host_lease::returned(home, seat, s).map_err(|e| blocked(seat, &e))?,
        (Some(h), Some(s)) => (&h.machine, &h.case, &h.turn) == (&s.machine, &s.case, &s.turn),
        (Some(_), None) => false,
    })
}

fn staged_turn(home: &InstallationHome, seat: &str, ready: &Ready) -> Result<bool, String> {
    let woken = &ready.launch.woken;
    let result = match &ready.effects {
        Effects::Settled { record } => Some(&**record),
        Effects::Failed(failure) => Some(&failure.record),
        Effects::Limited { .. } => None,
    };
    Ok(home.read_turn(seat)?.is_some_and(|rec| {
        rec == *woken
            || result == Some(&rec)
            || (is_wrapper(&rec) && rec.prior.as_deref() == Some(woken))
    }))
}

fn check_slot(
    home: &InstallationHome,
    seat: &str,
    (state, ready): (&SeatRunnerState, &Ready),
) -> Result<(), SeatPassError> {
    let (launch, count) = (&ready.launch, state.completed_turns);
    let n = launch.ordinal;
    let saved = state.profile_sessions.get(&launch.profile);
    let grant = (state.lease.as_ref(), launch.grant.as_ref());
    let detail = if count != n && count.checked_add(1) != Some(n) {
        format!("the seat counts {count} but its staged turn is {n}")
    } else if !staged_turn(home, seat, ready).map_err(|e| blocked(seat, &e))? {
        String::from("its turn record is neither its launch nor its staged result")
    } else if !same_grant(home, seat, grant)? {
        String::from("its lease is not the grant its turn was staged with")
    } else if saved.is_some_and(|s| launch.session.as_ref() != Some(s)) {
        format!("another session is saved for {}", launch.profile)
    } else {
        return Ok(());
    };
    Err(blocked(seat, &detail))
}

fn frozen_report(ready: &Ready, work: Work) -> RunnerReport {
    RunnerReport {
        runner_ref: ready.launch.session.clone().unwrap_or_default(),
        state: RunnerState::Idle,
        holder: ready.holder.clone(),
        identity: None,
        work: vec![work],
        answers: Vec::new(),
        last_reply: ready.reply.clone(),
    }
}

fn append_once(
    trail: &mut OpenedTrail,
    (sid, count): (&SeatId, u64),
    (ready, work): (&Ready, &Work),
) -> Result<bool, SeatPassError> {
    let (seat, n) = (sid.as_str(), ready.launch.ordinal);
    let history = SeatHistory::read(trail.engine.store(), sid)?;
    history.later_than(seat, n)?;
    if let Some(found) = history.turns.get(&n) {
        if found == work {
            return Ok(false);
        }
        let detail = format!("turn {n} is committed as {}", found.id);
        return Err(blocked(seat, &detail));
    }
    if count == n || history.occupied.contains(work.id.as_str()) {
        return Err(blocked(
            seat,
            &format!("turn {n} is counted or used but not committed"),
        ));
    }
    hit(seat, "append")?;
    let report = frozen_report(ready, work.clone());
    let recorded = record_report(&mut trail.engine, sid, &report)
        .map_err(|e| blocked(seat, &format!("the trail refused turn {n}: {e}")))?;
    let charges = recorded.entries.iter().filter_map(|e| {
        let Fact::WorkRecorded { work: w, .. } = e.fact() else {
            return None;
        };
        Some(w == work)
    });
    if charges.collect::<Vec<_>>() != [true] {
        return Err(blocked(
            seat,
            &format!("the trail did not take turn {n} once"),
        ));
    }
    Ok(true)
}

fn verify(trail: &OpenedTrail, (sid, n): (&SeatId, u64), work: &Work) -> Result<(), SeatPassError> {
    let history = SeatHistory::read(trail.engine.store(), sid)?;
    if history.turns.get(&n) == Some(work) {
        return Ok(());
    }
    let detail = format!("TRAIL_ERROR: the commit of turn {n} of {sid} is not on the trail");
    Err(SeatPassError::Host(detail))
}

fn commit_or_verify(
    cx: &mut Settle<'_>,
    (sid, count): (&SeatId, u64),
    (ready, work): (&Ready, &Work),
) -> Result<(), SeatPassError> {
    let trail = &mut *cx.trail;
    trail.begin_write()?;
    let cases = slice::from_ref(cx.config.spec.cases());
    let appended = trail
        .sync_from_store(cases)
        .map_err(SeatPassError::Host)
        .and_then(|()| append_once(trail, (sid, count), (ready, work)))
        .and_then(|fresh| {
            hit(sid.as_str(), "commit")
                .map(|()| fresh)
                .map_err(Into::into)
        });
    if !matches!(appended, Ok(true)) {
        trail.rollback();
        return appended.map(drop);
    }
    let committed = trail.commit().and_then(|()| hit(sid.as_str(), "uncertain"));
    if committed.is_err() {
        trail.rollback();
        return verify(trail, (sid, ready.launch.ordinal), work);
    }
    Ok(())
}

fn settled_state(state: &SeatRunnerState, ready: &Ready, report: &RunnerReport) -> SeatRunnerState {
    let (mut next, launch) = (state.clone(), &ready.launch);
    next.completed_turns = launch.ordinal.saturating_sub(1);
    next.apply_wake(report);
    next.runtime_state.clone_from(&ready.runtime);
    if let Some(session) = &launch.session {
        next.profile_sessions
            .insert(launch.profile.clone(), session.clone());
    }
    if let Effects::Limited { until, next_index } = ready.effects {
        next.profile_retry_after_ms
            .insert(launch.profile.clone(), until);
        if let Some(lease) = &mut next.lease {
            lease.limited_until = Some(until);
        }
        next.active_profile_index = next_index;
    }
    next
}

fn write_turn_once(home: &InstallationHome, record: &TurnRecord) -> Result<(), String> {
    if home.read_turn(&record.seat)?.as_ref() == Some(record) {
        return Ok(());
    }
    home.write_turn(record)
}

fn same_failure(held: &RunnerErrorRecord, staged: &RunnerErrorRecord) -> bool {
    let notified = held.notified_episode.clone();
    *held
        == RunnerErrorRecord {
            notified_episode: notified,
            ..staged.clone()
        }
}

fn record_failure(
    home: &InstallationHome,
    seat: &str,
    failure: &Failure,
) -> Result<(), SeatPassError> {
    let mut map: BTreeMap<String, RunnerErrorRecord> = home.read_state_map(RUNNER_ERRORS)?;
    let held = map.get(seat);
    if held.is_some_and(|h| same_failure(h, &failure.error)) {
        return Ok(());
    }
    if held != failure.prior.as_ref() {
        return Err(blocked(
            seat,
            "its runner failure changed after its result was staged",
        ));
    }
    if failure.clears {
        home.clear_stuck_notice(&runner_notice_key(seat))?;
        home.clear_stuck_notice(seat)?;
        hit(seat, "cleared")?;
    }
    map.insert(seat.to_owned(), failure.error.clone());
    Ok(home.write_state_map(RUNNER_ERRORS, &map)?)
}

fn pending(notice: &StagedNotice) -> PendingStuckNotice {
    PendingStuckNotice {
        storage_key: notice.storage_key.clone(),
        episode: notice.episode.clone(),
        seat: notice.seat.clone(),
        seat_role: notice.role.clone(),
        cases: notice.cases.clone(),
        reason: notice.reason.clone(),
        last_reply: notice.last_reply.clone(),
        runner_episode: notice.runner_episode.clone(),
    }
}

fn committed_role(
    store: &SqliteTrailStore,
    item: &PendingStuckNotice,
) -> Result<Option<String>, String> {
    let entries = store.read_all().map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    let checked = entries
        .into_iter()
        .map(|raw| raw.check().map_err(|e| format!("TRAIL_ERROR: {e}")));
    let checked = checked.collect::<Result<Vec<_>, _>>()?;
    let delivered: BTreeSet<&FactId> = checked
        .iter()
        .filter_map(|e| {
            let Fact::MessageDelivered(d) = e.fact() else {
                return None;
            };
            Some(d.message())
        })
        .collect();
    let (episode, seat) = (
        ExactJson::String(item.episode.clone()),
        ExactJson::String(item.seat.clone()),
    );
    Ok(checked.iter().find_map(|e| {
        let Fact::MessageRecorded {
            to_role,
            message_kind,
            payload,
            ..
        } = e.fact()
        else {
            return None;
        };
        let ours = message_kind.as_str() == "stuck-notice"
            && payload.get("episode") == Some(&episode)
            && payload.get("seat") == Some(&seat)
            && delivered.contains(e.id());
        ours.then(|| to_role.as_str().to_owned())
    }))
}

fn delivered(cx: &Settle<'_>, seat: &str, item: &PendingStuckNotice) -> Result<bool, String> {
    if !has_delivered_stuck_notice(cx.home, seat, &item.episode)? {
        let Some(role) = committed_role(cx.trail.engine.store(), item)? else {
            return Ok(false);
        };
        let notice = item.to_notice(StuckTarget::Role { role });
        cx.home.record_stuck_notice_at(&item.storage_key, &notice)?;
    }
    if let Some(ep) = &item.runner_episode {
        mark_runner_episode_notified(cx.home, &item.seat, ep)?;
    }
    Ok(true)
}

fn deliver_notices(cx: &mut Settle<'_>, seat: &str, failure: &Failure) -> Result<(), String> {
    let mut due = Vec::new();
    for item in failure.notices.iter().map(pending) {
        if !delivered(cx, seat, &item)? {
            due.push(item);
        }
    }
    let io = (&mut *cx.trail, &mut cx.lines);
    flush_pending_stuck_notices(cx.config, cx.home, io, &due)
}

fn apply_turn(cx: &mut Settle<'_>, seat: &str, ready: &Ready) -> Result<(), SeatPassError> {
    match &ready.effects {
        Effects::Settled { record } => {
            cx.home.clear_runner_failure(seat)?;
            cx.home.clear_stuck_notice(seat)?;
            Ok(write_turn_once(cx.home, record)?)
        }
        Effects::Failed(failure) => {
            write_turn_once(cx.home, &failure.record)?;
            hit(seat, "failure")?;
            record_failure(cx.home, seat, failure)?;
            hit(seat, "notice")?;
            deliver_notices(cx, seat, failure)?;
            if let Some(logged) = &failure.logged {
                writeln!(cx.lines, "seat {seat}: {logged}").map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        Effects::Limited { .. } => Ok(()),
    }
}

pub(super) fn settle(
    cx: &mut Settle<'_>,
    sid: &SeatId,
    state: &mut SeatRunnerState,
    ready: &Ready,
) -> Result<(), SeatPassError> {
    let seat = sid.as_str();
    check_slot(cx.home, seat, (state, ready))?;
    let work = ready.work.to_work().map_err(|e| blocked(seat, &e))?;
    commit_or_verify(cx, (sid, state.completed_turns), (ready, &work))?;
    hit(seat, "state")?;
    let next = settled_state(state, ready, &frozen_report(ready, work));
    if next != *state {
        write_seat_state(cx.home, seat, &next)?;
        *state = next;
    }
    hit(seat, "turn")?;
    apply_turn(cx, seat, ready)?;
    hit(seat, "lease")?;
    host_lease::release(cx.home, seat, state).map_err(|e| {
        if e.starts_with("COMPLETION_CONFLICT") {
            SeatPassError::Runner(e)
        } else {
            SeatPassError::Host(e)
        }
    })?;
    hit(seat, "remove")?;
    remove(cx.home, seat)?;
    if state.completion_conflict.take().is_some() {
        write_seat_state(cx.home, seat, state)?;
    }
    Ok(())
}

pub(super) fn settle_saving(
    cx: &mut Settle<'_>,
    sid: &SeatId,
    state: &mut SeatRunnerState,
    ready: &Ready,
) -> Result<(), SeatPassError> {
    let settled = settle(cx, sid, state, ready);
    if let Err(SeatPassError::Runner(e)) = &settled
        && state.completion_conflict.as_ref() != Some(e)
    {
        state.completion_conflict = Some(e.clone());
        write_seat_state(cx.home, sid.as_str(), state)?;
    }
    settled
}

fn settle_listed(cx: &mut Settle<'_>, seat: &str, owned: Option<u32>) -> Result<(), SeatPassError> {
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let (_held, mut state) = read_held(cx.home, seat)?;
    let rec = cx.trail.engine.seats().get(&sid).cloned();
    let stores = (cx.trail.engine.store(), cx.home);
    if let Some(Held::Staged(ready)) =
        recovery_gate(stores, (&sid, rec.as_ref(), owned), &mut state)?
    {
        settle_saving(cx, &sid, &mut state, &ready)?;
    }
    Ok(())
}

pub(in super::super::super) fn displaced_after_settling(
    trail: &mut OpenedTrail,
    (config, home): (&HostConfig, &InstallationHome),
    err: &mut impl Write,
    turns: &TurnPool,
) -> Result<Vec<SeatId>, String> {
    let mut cx = Settle {
        config,
        home,
        trail,
        lines: Vec::new(),
    };
    for seat in staged_seats(home)? {
        if turns.contains(&seat) {
            continue;
        }
        match settle_listed(&mut cx, &seat, turns.idle_pgid(&seat)) {
            Err(SeatPassError::Runner(e)) => report_seat_failure(err, &seat, &e)?,
            Err(SeatPassError::Host(e)) if !is_seat_local(&e) => return Err(e),
            Ok(()) | Err(SeatPassError::Host(_) | SeatPassError::StuckWake) => {}
        }
    }
    err.write_all(&cx.lines).map_err(|e| e.to_string())?;
    let mut displaced = displaced_seat_ids_for_seating(&cx.trail.engine, &config.seating, home)?;
    displaced.retain(|sid| !turns.contains(sid.as_str()));
    Ok(displaced)
}

#[cfg(test)]
#[path = "recovery_r2_settle_test.rs"]
mod recovery_r2_settle;
