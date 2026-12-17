use super::super::super::conversation_auth::{Binding, hex};
use super::super::super::conversation_requests::{
    Commit, CommitInterrupt, ConversationRequests, SubmitLink,
};
use super::super::super::seat_state::{is_seat_local, read_held};
use super::super::super::turn_completion::{
    Effects, Failure, InterruptLocator, LaunchOrigin, Ready, StagedNotice, remove, staged_seats,
};
use super::super::{
    BTreeMap, Fact, HostConfig, InstallationHome, OpenedTrail, PendingStuckNotice, RUNNER_ERRORS,
    RunnerErrorRecord, RunnerReport, RunnerState, SeatId, SeatPassError, SeatRunnerState, TurnPool,
    Write, displaced_seat_ids_for_seating, flush_pending_stuck_notices, has_committed_stuck_notice,
    has_delivered_stuck_notice, host_lease, mark_runner_episode_notified, record_report,
    report_seat_failure, runner_notice_key, slice, write_seat_state,
};
use super::{
    Held, SeatHistory, checked_slot, conflict, deferred_mismatch, is_wrapper, recovery_gate,
};
use sha2::{Digest, Sha256};
use telar_core::case::CasePhase;
use telar_core::protocol::CaseId;
use telar_core::trail::{Work, WorkOutcome};
use telar_std::host::{ActiveLease, StuckTarget, TurnRecord};
use telar_store::sqlite::SqliteTrailStore;

#[cfg(test)]
pub(in super::super) use super::super::super::recovery_r2_test::recovery_r2::seam::hit;

#[cfg(not(test))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "tests stop settlement at each step through the same call"
)]
pub(in super::super) const fn hit(_: &str, _: &str) -> Result<(), String> {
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

fn grant_problem(
    home: &InstallationHome,
    seat: &str,
    (held, staged): (Option<&ActiveLease>, Option<&ActiveLease>),
) -> Result<Option<String>, SeatPassError> {
    let phase = |s| host_lease::owned_phase(home, seat, s).map_err(|e| blocked(seat, &e));
    let other = || {
        Some(String::from(
            "its lease is not the grant its turn was staged with",
        ))
    };
    Ok(match (held, staged) {
        (None, None) => None,
        (None, Some(s)) => (phase(s)? != Some(CasePhase::Closed)).then(other).flatten(),
        (Some(h), Some(s)) if (&h.machine, &h.case, &h.turn) == (&s.machine, &s.case, &s.turn) => {
            let gone = format!("its lease {} is missing or owned by another", s.case);
            phase(s)?.is_none().then_some(gone)
        }
        (Some(_), _) => other(),
    })
}

fn staged_turn(home: &InstallationHome, seat: &str, ready: &Ready) -> Result<bool, String> {
    let current = home.read_turn(seat)?;
    match ready.launch.origin()? {
        LaunchOrigin::Wake(woken) => {
            let result = match &ready.effects {
                Effects::Settled { record } => Some(&**record),
                Effects::Failed(failure) => Some(&failure.record),
                Effects::Limited { .. } | Effects::Submit { .. } => None,
            };
            Ok(current.is_some_and(|rec| {
                rec == *woken
                    || result == Some(&rec)
                    || (is_wrapper(&rec) && rec.prior.as_deref() == Some(woken))
            }))
        }
        LaunchOrigin::Submit(_) => {
            let Effects::Submit(submit) = &ready.effects else {
                return Ok(false);
            };
            let prior = ready.launch.prior.as_ref();
            let expected = submit.record.as_deref();
            Ok(current.as_ref() == prior
                || current.as_ref() == expected
                || current
                    .as_ref()
                    .is_some_and(|rec| is_wrapper(rec) && rec.prior.as_deref() == prior))
        }
    }
}

pub(super) fn submit_journal_ok(
    home: &InstallationHome,
    seat: &str,
    ready: &Ready,
) -> Result<bool, String> {
    let LaunchOrigin::Submit(submit) = ready.launch.origin()? else {
        return Ok(true);
    };
    let binding = submit.binding(&ready.launch.instance, seat);
    let session = ready.launch.session.as_deref().unwrap_or_default();
    ConversationRequests::for_home(home).has_executing_match(
        (&binding, &submit.request_id),
        (&submit.launch, &ready.work.id),
        (ready.launch.ordinal, &ready.launch.profile, session),
    )
}

fn failure_unchanged(home: &InstallationHome, seat: &str, ready: &Ready) -> Result<bool, String> {
    let Effects::Failed(failure) = &ready.effects else {
        return Ok(true);
    };
    let map: BTreeMap<String, RunnerErrorRecord> = home.read_state_map(RUNNER_ERRORS)?;
    let held = map.get(seat);
    Ok(held.is_some_and(|h| same_failure(h, &failure.error)) || held == failure.prior.as_ref())
}

fn deferred_blocked(
    home: &InstallationHome,
    seat: &str,
    (state, ready, committed): (&SeatRunnerState, &Ready, bool),
) -> Result<Option<String>, SeatPassError> {
    if !ready.deferred || committed || state.completed_turns == ready.launch.ordinal {
        return Ok(None);
    }
    let slot = checked_slot(home, seat).map_err(SeatPassError::Runner)?;
    deferred_mismatch(home, seat, (state, ready, slot.as_ref()), None)
        .map_err(|e| blocked(seat, &e))
}

fn preflight(
    home: &InstallationHome,
    seat: &str,
    (state, ready, committed): (&SeatRunnerState, &Ready, bool),
) -> Result<(), SeatPassError> {
    let (launch, count) = (&ready.launch, state.completed_turns);
    let n = launch.ordinal;
    let saved = state.profile_sessions.get(&launch.profile);
    let grant = (state.lease.as_ref(), launch.grant.as_ref());
    let deferred = deferred_blocked(home, seat, (state, ready, committed))?;
    let detail = if let Some(found) = deferred {
        found
    } else if count != n && count.checked_add(1) != Some(n) {
        format!("the seat counts {count} but its staged turn is {n}")
    } else if !staged_turn(home, seat, ready).map_err(|e| blocked(seat, &e))? {
        String::from("its turn record is neither its launch nor its staged result")
    } else if let Some(problem) = grant_problem(home, seat, grant)? {
        problem
    } else if !failure_unchanged(home, seat, ready).map_err(|e| blocked(seat, &e))? {
        String::from("its runner failure changed after its result was staged")
    } else if !submit_journal_ok(home, seat, ready).map_err(|e| blocked(seat, &e))? {
        String::from("its request journal does not match the staged submit")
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
    match &ready.effects {
        Effects::Limited { until, next_index } => {
            next.profile_retry_after_ms
                .insert(launch.profile.clone(), *until);
            if let Some(lease) = &mut next.lease {
                lease.limited_until = Some(*until);
            }
            next.active_profile_index = *next_index;
        }
        Effects::Submit(submit) => {
            if let Some(until) = submit.limited_until {
                next.profile_retry_after_ms
                    .insert(launch.profile.clone(), until);
                if let Some(lease) = &mut next.lease {
                    lease.limited_until = Some(until);
                }
            }
        }
        Effects::Settled { .. } | Effects::Failed(_) => {}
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

fn delivered(cx: &Settle<'_>, item: &PendingStuckNotice, after: u64) -> Result<bool, String> {
    let (seat, episode) = (item.seat.as_str(), item.episode.as_str());
    if !has_delivered_stuck_notice(cx.home, seat, episode)? {
        let committed = has_committed_stuck_notice(&cx.trail.engine, seat, episode, after)?;
        let Some(role) = committed else {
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

fn deliver_notices(cx: &mut Settle<'_>, failure: &Failure, after: u64) -> Result<(), String> {
    let mut due = Vec::new();
    for item in failure.notices.iter().map(pending) {
        if !delivered(cx, &item, after)? {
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
            deliver_notices(cx, failure, ready.launch.start_seq)?;
            if let Some(logged) = &failure.logged {
                writeln!(cx.lines, "seat {seat}: {logged}").map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        Effects::Limited { .. } => Ok(()),
        Effects::Submit(submit) => match &submit.record {
            Some(rec) => Ok(write_turn_once(cx.home, rec)?),
            None => Ok(()),
        },
    }
}

pub(super) fn work_digest(work: &Work) -> String {
    let evidence = work
        .evidence
        .as_ref()
        .map(|e| e.to_exact_json().to_value().to_string());
    let cases: Vec<&str> = work.cases.iter().map(CaseId::as_str).collect();
    let fields = [
        work.id.as_str().to_owned(),
        work.started_at.as_str().to_owned(),
        work.ended_at.as_str().to_owned(),
        evidence.unwrap_or_default(),
        cases.join(","),
        work.outcome.map_or("", WorkOutcome::as_str).to_owned(),
        work.profile.as_ref().map_or("", |p| p.as_str()).to_owned(),
        work.session.as_ref().map_or("", |p| p.as_str()).to_owned(),
    ];
    let mut hash = Sha256::new();
    for field in &fields {
        hash.update(u64::try_from(field.len()).unwrap_or(u64::MAX).to_be_bytes());
        hash.update(field.as_bytes());
    }
    hex(&hash.finalize())
}

fn commit_submit_work(
    home: &InstallationHome,
    seat: &str,
    ready: &Ready,
    work: &Work,
) -> Result<(), SeatPassError> {
    let Some(outcome) = work.outcome else {
        return Ok(());
    };
    let interrupt = ready.launch.interrupt.as_ref();
    let commit = Commit {
        work_id: work.id.as_str().to_owned(),
        ordinal: ready.launch.ordinal,
        work: work_digest(work),
        outcome: outcome.as_str().to_owned(),
        interrupt: interrupt.map(|i| CommitInterrupt {
            surface: i.surface.clone(),
            generation: i.generation.clone(),
            request_id: i.request_id.clone(),
            attempt: i.attempt.clone(),
            sent: i.sent,
        }),
    };
    let journal = ConversationRequests::for_home(home);
    if let LaunchOrigin::Submit(submit) = ready.launch.origin().map_err(|e| blocked(seat, &e))? {
        let binding = submit.binding(&ready.launch.instance, seat);
        journal
            .commit_work((&binding, &submit.request_id, &submit.launch), &commit)
            .map_err(|e| blocked(seat, &e))?;
    }
    if let Some(i) = interrupt {
        let binding = interrupt_binding(&ready.launch.instance, seat, i);
        journal
            .commit_control((&binding, &i.request_id), &commit)
            .map_err(|e| blocked(seat, &e))?;
    }
    Ok(())
}

fn interrupt_binding(instance: &str, seat: &str, i: &InterruptLocator) -> Binding {
    Binding {
        instance: instance.to_owned(),
        surface: i.surface.clone(),
        seat: seat.to_owned(),
        generation: i.generation.clone(),
    }
}

fn apply_control(
    journal: &ConversationRequests,
    (binding, id): (&Binding, &str),
    (attempt, sent): (&str, bool),
    (work, outcome): (&str, WorkOutcome),
) -> Result<(), String> {
    if sent {
        journal
            .settle_control((binding, id), attempt, (work, outcome))
            .map(drop)
    } else {
        journal.refuse_control((binding, id)).map(drop)
    }
}

struct Commitment {
    submit: Option<(Binding, String, SubmitLink)>,
    commit: Commit,
    control: Option<Binding>,
}

fn gather_commitments(
    journal: &ConversationRequests,
    seat: &str,
) -> Result<Vec<Commitment>, String> {
    let mut items = Vec::new();
    for (binding, id, link, commit) in journal.committed(seat)? {
        let control = commit.interrupt.as_ref().map(|i| Binding {
            surface: i.surface.clone(),
            generation: i.generation.clone(),
            ..binding.clone()
        });
        items.push(Commitment {
            submit: Some((binding, id, link)),
            commit,
            control,
        });
    }
    for (binding, id, attempt, commit) in journal.committed_controls(seat)? {
        let covered = items.iter().any(|c| {
            c.commit
                .interrupt
                .as_ref()
                .is_some_and(|i| i.request_id == id && i.attempt == attempt)
        });
        if !covered {
            items.push(Commitment {
                submit: None,
                commit,
                control: Some(binding),
            });
        }
    }
    Ok(items)
}

fn proves_commitment(
    (history, seat): (&SeatHistory, &str),
    state: &SeatRunnerState,
    item: &Commitment,
) -> Option<WorkOutcome> {
    let commit = &item.commit;
    let work = history.turns.get(&commit.ordinal)?;
    let linked = item.submit.as_ref().is_none_or(|(_, _, link)| {
        let expected = (commit.work_id.as_str(), commit.ordinal);
        (link.work.as_str(), link.ordinal) == expected
    });
    let proven = linked
        && work.id.as_str() == commit.work_id
        && work_digest(work) == commit.work
        && history.later_than(seat, commit.ordinal).is_ok()
        && state.completed_turns == commit.ordinal
        && state.lease.is_none()
        && state.last_state != RunnerState::Working;
    proven
        .then(|| WorkOutcome::parse(&commit.outcome))
        .flatten()
}

pub(super) fn repair_committed(
    home: &InstallationHome,
    store: &SqliteTrailStore,
    seat: &str,
    state: &SeatRunnerState,
) -> Result<(), SeatPassError> {
    let journal = ConversationRequests::for_home(home);
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let fail = |e: String| blocked(seat, &e);
    for item in gather_commitments(&journal, seat).map_err(fail)? {
        let history = SeatHistory::read(store, &sid)?;
        if !history.turns.contains_key(&item.commit.ordinal) {
            continue;
        }
        let Some(outcome) = proves_commitment((&history, seat), state, &item) else {
            return Err(blocked(
                seat,
                "its committed work does not match its recorded commitment or effects",
            ));
        };
        let work_id = item.commit.work_id.as_str();
        if let (Some(i), Some(binding)) = (&item.commit.interrupt, &item.control) {
            let call = (binding, i.request_id.as_str());
            apply_control(&journal, call, (&i.attempt, i.sent), (work_id, outcome))
                .map_err(fail)?;
        }
        if let Some((binding, id, link)) = &item.submit {
            journal
                .resolve_settled((binding, id), (&link.launch, &link.work), outcome, None)
                .map_err(fail)?;
        }
    }
    Ok(())
}

fn settle_interrupt_journal(
    home: &InstallationHome,
    seat: &str,
    ready: &Ready,
    outcome: Option<WorkOutcome>,
) -> Result<(), SeatPassError> {
    let Some(i) = &ready.launch.interrupt else {
        return Ok(());
    };
    let outcome = outcome.ok_or_else(|| blocked(seat, "its interrupt has no outcome"))?;
    hit(seat, "interrupt")?;
    let binding = interrupt_binding(&ready.launch.instance, seat, i);
    let journal = ConversationRequests::for_home(home);
    apply_control(
        &journal,
        (&binding, &i.request_id),
        (&i.attempt, i.sent),
        (&ready.work.id, outcome),
    )
    .map_err(|e| blocked(seat, &e))
}

fn settle_submit_journal(
    home: &InstallationHome,
    seat: &str,
    ready: &Ready,
    outcome: Option<WorkOutcome>,
) -> Result<(), SeatPassError> {
    let LaunchOrigin::Submit(submit) = ready.launch.origin().map_err(|e| blocked(seat, &e))? else {
        return Ok(());
    };
    let echo = match &ready.effects {
        Effects::Submit(s) => s.echo.clone(),
        Effects::Settled { .. } | Effects::Failed(_) | Effects::Limited { .. } => None,
    };
    let outcome = outcome.ok_or_else(|| blocked(seat, "its submit charge has no outcome"))?;
    hit(seat, "receipt")?;
    let binding = submit.binding(&ready.launch.instance, seat);
    ConversationRequests::for_home(home)
        .resolve_settled(
            (&binding, &submit.request_id),
            (&submit.launch, &ready.work.id),
            outcome,
            echo,
        )
        .map(drop)
        .map_err(|e| blocked(seat, &e))
}

pub(super) fn settle(
    cx: &mut Settle<'_>,
    sid: &SeatId,
    state: &mut SeatRunnerState,
    ready: &Ready,
) -> Result<(), SeatPassError> {
    let seat = sid.as_str();
    let work = ready.work.to_work().map_err(|e| blocked(seat, &e))?;
    let committed = SeatHistory::read(cx.trail.engine.store(), sid)?
        .turns
        .get(&ready.launch.ordinal)
        == Some(&work);
    preflight(cx.home, seat, (state, ready, committed))?;
    let outcome = work.outcome;
    commit_submit_work(cx.home, seat, ready, &work)?;
    commit_or_verify(cx, (sid, state.completed_turns), (ready, &work))?;
    hit(seat, "state")?;
    let mut next = settled_state(state, ready, &frozen_report(ready, work));
    next.completion_conflict = None;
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
    settle_interrupt_journal(cx.home, seat, ready, outcome)?;
    settle_submit_journal(cx.home, seat, ready, outcome)?;
    if state.completion_conflict.take().is_some() {
        write_seat_state(cx.home, seat, state)?;
    }
    hit(seat, "remove")?;
    Ok(remove(cx.home, seat)?)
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
