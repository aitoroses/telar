pub(in super::super) use self::turn_settle::displaced_after_settling;
pub(super) use self::turn_settle::hit as hit_seam;
use self::turn_settle::{Settle, settle_saving, submit_journal_ok};
pub(super) use self::turn_stage::stage_collected;
use super::super::acp_client::{AcpTurnOutcome, turn_work_id};
use super::super::conversation_admit::{ApprovedSubmit, RequestDecision, inspect_for_dispatch};
use super::super::conversation_host::Dispatch;
use super::super::conversation_requests::ConversationRequests;
use super::super::draft::OpenedTrail;
use super::super::seat_state::{SeatGuard, deferred, guard_seat, is_seat_local, read_held};
use super::super::turn_completion::{
    LaunchOrigin, Ready, Staged, completion_conflict as conflict, load,
};
use super::turn_pass::mark_turn_exit_unproven;
use super::{
    ActiveLaunchGuard, BTreeMap, BTreeSet, Engine, Fact, HostConfig, InstallationHome, ManualClock,
    NonEmptyString, RunnerOp, RunnerState, SeatId, SeatPassCtx, SeatPassError, SeatRecord,
    SeatRunnerState, SqliteTrailStore, StuckReason, TurnPhase, TurnPool, TurnRecord, WorkOutcome,
    Write, current_unproven_launch, host_lease, is_pgid_gone, is_seat_busy, is_seat_ended_in_trail,
    profile_session_ref, read_seat_state, report_seat_failure, seat_has_runtime_provenance,
    write_seat_state,
};
use std::io;
use telar_core::trail::Work;
use telar_std::host::ActiveLease;

#[derive(Default)]
struct SeatHistory {
    occupied: BTreeSet<String>,
    turns: BTreeMap<u64, Work>,
}

pub(in super::super) struct TurnGuard {
    next: u64,
    occupied: BTreeSet<String>,
}

impl TurnGuard {
    pub(in super::super) fn check(&self, seat: &str, owner: &str) -> Result<(), String> {
        let id = turn_work_id(owner, self.next);
        if self.occupied.contains(&id) {
            return Err(conflict(
                seat,
                &format!("work {id} is already on the trail"),
            ));
        }
        Ok(())
    }
}

fn acp_ordinal(seat: &SeatId, work: &Work) -> Option<u64> {
    work.profile.as_ref()?;
    work.outcome?;
    let (_, raw) = work.id.as_str().rsplit_once(":turn-")?;
    let n = raw.parse::<u64>().ok().filter(|n| *n > 0)?;
    let owner = work
        .session
        .as_ref()
        .map_or(seat.as_str(), NonEmptyString::as_str);
    (turn_work_id(owner, n) == work.id.as_str()).then_some(n)
}

impl SeatHistory {
    fn read(store: &SqliteTrailStore, seat: &SeatId) -> Result<Self, SeatPassError> {
        let entries = store
            .read_seat_work(seat)
            .map_err(|e| SeatPassError::Host(format!("TRAIL_ERROR: {e}")))?;
        let mut history = Self::default();
        for entry in entries {
            let Fact::WorkRecorded { work, .. } = entry.fact() else {
                continue;
            };
            history.occupied.insert(work.id.as_str().to_owned());
            let Some(n) = acp_ordinal(seat, work) else {
                continue;
            };
            if let Some(prior) = history.turns.insert(n, work.clone()) {
                let detail = format!("{} and {} both claim turn {n}", prior.id, work.id);
                return Err(SeatPassError::Runner(conflict(seat.as_str(), &detail)));
            }
        }
        Ok(history)
    }

    fn later_than(&self, seat: &str, count: u64) -> Result<(), SeatPassError> {
        let Some((n, work)) = count
            .checked_add(1)
            .and_then(|from| self.turns.range(from..).next())
        else {
            return Ok(());
        };
        let detail = format!(
            "turn {n} is committed as {} but the seat counts {count}",
            work.id
        );
        Err(SeatPassError::Runner(conflict(seat, &detail)))
    }

    fn guard(&self, seat: &str, completed: u64) -> Result<TurnGuard, SeatPassError> {
        let next = completed.checked_add(1).ok_or_else(|| {
            SeatPassError::Runner(conflict(seat, "the turn counter cannot advance"))
        })?;
        self.later_than(seat, completed)?;
        let suffix = format!(":turn-{next}");
        let occupied = self.occupied.iter().filter(|id| id.ends_with(&suffix));
        Ok(TurnGuard {
            next,
            occupied: occupied.cloned().collect(),
        })
    }
}

pub(super) fn check_submit_ordinal(
    tr: &OpenedTrail,
    seat: &str,
    session: &str,
    completed: u64,
) -> Result<u64, String> {
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let guard = SeatHistory::read(tr.engine.store(), &sid)
        .and_then(|h| h.guard(seat, completed))
        .map_err(|e| match e {
            SeatPassError::Runner(m) | SeatPassError::Host(m) => m,
            SeatPassError::StuckWake => conflict(seat, "the seat is stuck"),
        })?;
    let record = tr.engine.seats().get(&sid);
    for owner in [session, seat] {
        guard.check(seat, owner)?;
        let id = NonEmptyString::new(turn_work_id(owner, guard.next)).ok();
        if id.is_some_and(|id| record.is_some_and(|r| r.has_work(&id))) {
            let detail = format!("work {owner}:turn-{} is already recorded", guard.next);
            return Err(conflict(seat, &detail));
        }
    }
    Ok(guard.next)
}

pub(super) fn launch_guard(
    ctx: &SeatPassCtx<'_>,
    state: &SeatRunnerState,
) -> Result<TurnGuard, SeatPassError> {
    let seat = ctx.seat.id.as_str();
    if let Some(blocked) = &state.completion_conflict {
        return Err(SeatPassError::Runner(blocked.clone()));
    }
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let guard =
        SeatHistory::read(ctx.trail.engine.store(), &sid)?.guard(seat, state.completed_turns)?;
    let record = ctx.trail.engine.seats().get(&sid);
    let sessions = ctx
        .profiles
        .iter()
        .filter_map(|profile| profile_session_ref(ctx, state, profile));
    for owner in sessions.chain([seat.to_owned()]) {
        guard.check(seat, &owner).map_err(SeatPassError::Runner)?;
        let id = NonEmptyString::new(turn_work_id(&owner, guard.next)).ok();
        if id.is_some_and(|id| record.is_some_and(|r| r.has_work(&id))) {
            let detail = format!("work {owner}:turn-{} is already recorded", guard.next);
            return Err(SeatPassError::Runner(conflict(seat, &detail)));
        }
    }
    Ok(guard)
}

fn told(n: u64) -> String {
    format!("turn:{n}")
}

fn project(launch: &TurnRecord, work: &Work, n: u64) -> TurnRecord {
    let mut rec = launch.clone();
    rec.thread = work
        .session
        .as_ref()
        .map_or_else(String::new, |s| s.as_str().to_owned());
    match work.outcome {
        Some(WorkOutcome::Asked) => {
            (rec.phase, rec.told_turn, rec.started_at_ms) = (TurnPhase::Asked, told(n), None);
        }
        Some(outcome @ (WorkOutcome::Failed | WorkOutcome::Limited)) => {
            let ended = format!("COMPLETION_RECOVERED: turn {n} ended {}", outcome.as_str());
            (rec.phase, rec.reason) = (TurnPhase::WakeFailed, Some(StuckReason::WakeFailed(ended)));
            rec.notified_episode = None;
        }
        Some(WorkOutcome::Done | WorkOutcome::Cancelled) | None => {}
    }
    rec
}

const fn settled_phase(work: &Work) -> TurnPhase {
    match work.outcome {
        Some(WorkOutcome::Asked) => TurnPhase::Asked,
        Some(WorkOutcome::Failed | WorkOutcome::Limited) => TurnPhase::WakeFailed,
        Some(WorkOutcome::Done | WorkOutcome::Cancelled) | None => TurnPhase::Woken,
    }
}

fn explains(launch: &TurnRecord, work: &Work, n: u64) -> bool {
    launch.phase == TurnPhase::Woken
        || (launch.phase == settled_phase(work) && project(launch, work, n) == *launch)
}

fn is_launch_of(rec: &TurnRecord, n: u64, last: RunnerState) -> bool {
    let working = last == RunnerState::Working;
    let before = told(n.saturating_sub(1));
    match rec.phase {
        TurnPhase::Woken => rec.told_turn == before,
        TurnPhase::Asked => working && rec.told_turn == told(n),
        TurnPhase::WakeFailed => {
            working
                && rec.told_turn == before
                && matches!(&rec.reason, Some(StuckReason::WakeFailed(e)) if e.starts_with("COMPLETION_RECOVERED"))
        }
        TurnPhase::Clear | TurnPhase::Stuck => false,
    }
}

fn cooled(state: &SeatRunnerState, profile: &str, launch: &TurnRecord) -> bool {
    let saved = state.profile_retry_after_ms.get(profile).copied();
    let fresh = saved
        .zip(launch.started_at_ms)
        .is_some_and(|(until, at)| until > at);
    fresh
        && state
            .lease
            .as_ref()
            .is_none_or(|l| l.limited_until == saved)
}

fn check_match(
    seat: &str,
    state: &SeatRunnerState,
    (launch, work): (&TurnRecord, &Work),
) -> Result<(), SeatPassError> {
    let profile = work.profile.as_ref().map_or("", NonEmptyString::as_str);
    let session = work.session.as_ref().map(NonEmptyString::as_str);
    let saved = state.profile_sessions.get(profile);
    let detail = if let Some(saved) = saved.filter(|s| Some(s.as_str()) != session) {
        format!("{} ran on another session than {saved}", work.id)
    } else if work.outcome == Some(WorkOutcome::Limited) && !cooled(state, profile, launch) {
        format!("{} was limited and its cooldown was not saved", work.id)
    } else {
        return Ok(());
    };
    Err(SeatPassError::Runner(conflict(seat, &detail)))
}

fn clear_settled_failure(
    home: &InstallationHome,
    seat: &str,
    launch: &TurnRecord,
) -> Result<(), String> {
    let errors = home.read_runner_errors(&mut io::sink());
    let ended = errors.get(seat).is_some_and(|failure| {
        failure.operation == RunnerOp::Wake
            && launch
                .started_at_ms
                .is_some_and(|at| failure.last_failed_at_ms <= at)
    });
    if ended {
        home.clear_runner_failure(seat)?;
    }
    home.clear_stuck_notice(seat)
}

fn apply_repair(
    home: &InstallationHome,
    (seat, n): (&str, u64),
    (state, launch, work): (&mut SeatRunnerState, &TurnRecord, &Work),
) -> Result<(), SeatPassError> {
    let projected = project(launch, work, n);
    if matches!(
        work.outcome,
        Some(WorkOutcome::Done | WorkOutcome::Asked | WorkOutcome::Cancelled)
    ) {
        clear_settled_failure(home, seat, launch)?;
    }
    if state.last_state != RunnerState::Working && projected == *launch {
        return Ok(());
    }
    home.write_turn(&projected)?;
    if let (Some(profile), Some(session)) = (&work.profile, &work.session) {
        let (key, sid) = (profile.as_str().to_owned(), session.as_str().to_owned());
        state.profile_sessions.insert(key, sid);
    }
    (state.last_state, state.completed_turns) = (RunnerState::Idle, n);
    state.in_flight_cases.clear();
    Ok(write_seat_state(home, seat, state)?)
}

fn recover_turn(
    (store, home): (&SqliteTrailStore, &InstallationHome),
    (sid, rec): (&SeatId, &SeatRecord),
    state: &mut SeatRunnerState,
) -> Result<(), SeatPassError> {
    let seat = sid.as_str();
    if !seat_has_runtime_provenance(rec, state) {
        return Ok(());
    }
    let working = state.last_state == RunnerState::Working;
    let Some(n) = state.completed_turns.checked_add(u64::from(working)) else {
        let detail = "the turn counter cannot advance";
        return Err(SeatPassError::Runner(conflict(seat, detail)));
    };
    let prev = checked_slot(home, seat).map_err(SeatPassError::Runner)?;
    if prev.is_none() && !working {
        return Ok(());
    }
    let launch = prev.filter(|p| is_launch_of(p, n, state.last_state));
    let history = SeatHistory::read(store, sid)?;
    history.later_than(seat, n)?;
    if (!working && launch.is_none()) || n == 0 {
        return Ok(());
    }
    let block = |detail: String| Err(SeatPassError::Runner(conflict(seat, &detail)));
    let Some(work) = history.turns.get(&n) else {
        let unproven = format!("turn {n} is counted but no work commits it");
        return if working { Ok(()) } else { block(unproven) };
    };
    let Some(launch) = launch.filter(|l| explains(l, work, n)) else {
        return block(format!(
            "{} is committed without its launch record",
            work.id
        ));
    };
    check_match(seat, state, (&launch, work))?;
    apply_repair(home, (seat, n), (state, &launch, work))
}

const fn exits(rec: &TurnRecord) -> bool {
    matches!(rec.reason, Some(StuckReason::TurnExitUnproven { .. }))
}

fn is_wrapper(rec: &TurnRecord) -> bool {
    exits(rec) && rec.phase == TurnPhase::Stuck
}

pub(super) fn checked_slot(
    home: &InstallationHome,
    seat: &str,
) -> Result<Option<TurnRecord>, String> {
    let Some(rec) = home.read_turn(seat).map_err(|e| conflict(seat, &e))? else {
        return Ok(None);
    };
    let prior = rec.prior.as_deref();
    if let Some(other) = [Some(&rec), prior]
        .into_iter()
        .flatten()
        .find(|r| r.seat != seat)
    {
        let detail = format!("its turn record names seat {}", other.seat);
        return Err(conflict(seat, &detail));
    }
    if exits(&rec) != is_wrapper(&rec) {
        return Err(conflict(seat, "its unproven-exit record is not stuck"));
    }
    if prior.is_some_and(|p| !is_wrapper(&rec) || exits(p) || p.prior.is_some()) {
        return Err(conflict(seat, "its turn record carries a malformed prior"));
    }
    Ok(Some(rec))
}

fn exit_unproven(
    state: &SeatRunnerState,
    slot: Option<&TurnRecord>,
    owned: Option<u32>,
) -> Option<ActiveLaunchGuard> {
    if state.launch_unresolved {
        return Some(ActiveLaunchGuard::Unresolved);
    }
    let kept = slot.and_then(|r| match r.reason {
        Some(StuckReason::TurnExitUnproven { pgid }) => pgid,
        _ => None,
    });
    let groups = [state.active_pgid, kept].into_iter().flatten();
    let mut foreign = groups.filter(|pgid| owned != Some(*pgid));
    foreign
        .find(|pgid| !is_pgid_gone(*pgid))
        .map(ActiveLaunchGuard::LivePgid)
}

fn prove_exit(
    home: &InstallationHome,
    (seat, owned): (&str, Option<u32>),
    (state, slot): (&mut SeatRunnerState, Option<&TurnRecord>),
) -> Result<Option<ActiveLaunchGuard>, String> {
    if let Some(guard) = exit_unproven(state, slot, owned) {
        return Ok(Some(guard));
    }
    if state.active_pgid.is_some_and(|pgid| owned != Some(pgid)) {
        state.active_pgid = None;
        write_seat_state(home, seat, state)?;
    }
    Ok(None)
}

fn restore_wrapped(
    (store, home): (&SqliteTrailStore, &InstallationHome),
    (sid, completed): (&SeatId, u64),
    slot: Option<TurnRecord>,
) -> Result<(), SeatPassError> {
    let Some(wrapper) = slot.filter(is_wrapper) else {
        return Ok(());
    };
    let seat = sid.as_str();
    let unlaunched = || SeatHistory::read(store, sid).map(|h| h.turns.is_empty());
    match wrapper.prior {
        Some(prior) => home.write_turn(&prior)?,
        None if completed == 0 && unlaunched()? => home.remove_turn(seat)?,
        None => {
            let detail = "its unproven-exit record keeps no prior turn";
            return Err(SeatPassError::Runner(conflict(seat, detail)));
        }
    }
    Ok(home.clear_stuck_notice(seat)?)
}

type GateSeat<'a> = (&'a SeatId, Option<&'a SeatRecord>, Option<u32>);

pub(super) enum Held {
    Unproven(ActiveLaunchGuard),
    Staged(Box<Ready>),
}

fn open_gate(
    stores: (&SqliteTrailStore, &InstallationHome),
    (sid, rec, owned): GateSeat<'_>,
    state: &mut SeatRunnerState,
) -> Result<Option<Held>, SeatPassError> {
    let seat = sid.as_str();
    let runner = NonEmptyString::new("runner").ok();
    let polled = rec.is_some_and(|r| runner.is_some_and(|k| r.holder().get(&k).is_some()));
    let slot = if polled {
        None
    } else {
        checked_slot(stores.1, seat).map_err(SeatPassError::Runner)?
    };
    if let Some(guard) = prove_exit(stores.1, (seat, owned), (state, slot.as_ref()))? {
        return Ok(Some(Held::Unproven(guard)));
    }
    match load(stores.1, seat).map_err(SeatPassError::Runner)? {
        Some(Staged::Ready(ready)) => return Ok(Some(Held::Staged(ready))),
        Some(Staged::Resolving(_)) => {
            let detail = "its paid result is still resolving";
            return Err(SeatPassError::Runner(conflict(seat, detail)));
        }
        None => {}
    }
    restore_wrapped(stores, (sid, state.completed_turns), slot)?;
    let unresolved = ConversationRequests::for_home(stores.1)
        .has_unresolved_send(seat)
        .map_err(SeatPassError::Runner)?;
    if let Some(rec) = rec.filter(|_| !unresolved) {
        recover_turn(stores, (sid, rec), state)?;
    }
    Ok(None)
}

fn recovery_gate(
    stores: (&SqliteTrailStore, &InstallationHome),
    seat: GateSeat<'_>,
    state: &mut SeatRunnerState,
) -> Result<Option<Held>, SeatPassError> {
    let found = open_gate(stores, seat, state);
    let blocked = match &found {
        Err(SeatPassError::Runner(e)) => Some(e.clone()),
        Ok(None) if seat.1.is_some() => None,
        Ok(_) | Err(_) => state.completion_conflict.clone(),
    };
    if blocked != state.completion_conflict {
        state.completion_conflict = blocked;
        write_seat_state(stores.1, seat.0.as_str(), state)?;
    }
    found
}

pub(super) enum Gate {
    Proceed,
    Unproven(ActiveLaunchGuard),
    Blocked,
}

pub(super) fn settle_gate(
    stores: (&SqliteTrailStore, &InstallationHome),
    (sid, rec): (&SeatId, &SeatRecord),
    (state, err): (&mut SeatRunnerState, &mut impl Write),
) -> Result<Gate, String> {
    match recovery_gate(stores, (sid, Some(rec), None), state) {
        Ok(None) => Ok(Gate::Proceed),
        Ok(Some(Held::Unproven(guard))) => Ok(Gate::Unproven(guard)),
        Err(SeatPassError::Runner(e)) => {
            report_seat_failure(err, sid.as_str(), &e).map(|()| Gate::Blocked)
        }
        Err(SeatPassError::Host(e)) => Err(e),
        Ok(Some(Held::Staged(_))) | Err(SeatPassError::StuckWake) => Ok(Gate::Blocked),
    }
}

pub(super) fn carried_prior(prev: Option<TurnRecord>) -> Option<Box<TurnRecord>> {
    let prev = prev?;
    if is_wrapper(&prev) {
        return prev.prior;
    }
    Some(Box::new(prev))
}

fn cleared_for_removal(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    home: &InstallationHome,
    (seat, all, err): (&str, bool, &mut impl Write),
) -> Result<bool, String> {
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let Some(rec) = engine.seats().get(&sid) else {
        return Ok(false);
    };
    let mut state = read_seat_state(home, seat)?;
    if !matches!(
        settle_gate((engine.store(), home), (&sid, rec), (&mut state, err))?,
        Gate::Proceed
    ) {
        return Ok(false);
    }
    if all {
        host_lease::release(home, seat, &mut state)?;
    }
    Ok(state.lease.is_none())
}

fn finish_seat_local(err: &mut impl Write, seat: &str, e: String) -> Result<(), String> {
    if is_seat_local(&e) {
        deferred(err, seat, &e);
        return Ok(());
    }
    Err(e)
}

pub(in super::super) fn sweep_ended_seats(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    home: &InstallationHome,
    (turns, all, err): (&TurnPool, bool, &mut impl Write),
) -> Result<(), String> {
    let mut seats = home.seat_root_ids()?;
    if all {
        seats.extend(home.tracked_seat_state_ids()?);
    }
    let ended = |s: &&String| !turns.contains(s) && is_seat_ended_in_trail(engine, s);
    let mut first_err = None;
    for seat in seats.iter().filter(ended) {
        let swept = guard_seat(home, seat).and_then(|_held| {
            match cleared_for_removal(engine, home, (seat, all, &mut *err)) {
                Ok(true) if all => match ConversationRequests::for_home(home).end(seat, err) {
                    Ok(()) => home.clean_seat_private_state(seat),
                    Err(e) => finish_seat_local(err, seat, e),
                },
                Ok(true) => match ConversationRequests::for_home(home).reserved(seat) {
                    Ok(false) => home.remove_seat_root(seat),
                    Ok(true) => Ok(()),
                    Err(e) => finish_seat_local(err, seat, e),
                },
                Ok(false) => Ok(()),
                Err(e) => finish_seat_local(err, seat, e),
            }
        });
        if let Err(e) = swept
            && !is_seat_busy(&e)
        {
            first_err.get_or_insert(e);
        }
    }
    first_err.map_or(Ok(()), Err)
}

pub(in super::super) fn attach_ok(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    home: &InstallationHome,
    sid: &SeatId,
) -> Result<(), String> {
    let refuse = |e: String| format!("ATTACH_BLOCKED: {e}");
    let mut state = read_seat_state(home, sid.as_str()).map_err(refuse)?;
    let stores = (engine.store(), home);
    let blocked = match recovery_gate(stores, (sid, engine.seats().get(sid), None), &mut state) {
        Ok(None) => return Ok(()),
        Err(SeatPassError::Runner(e) | SeatPassError::Host(e)) => e,
        Ok(Some(Held::Staged(_))) => format!("{sid} has a staged result to settle first"),
        Ok(Some(Held::Unproven(_))) | Err(SeatPassError::StuckWake) => {
            format!("{sid} has not proven its exit")
        }
    };
    Err(refuse(blocked))
}

pub(super) fn settle_dispatched(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    ready: &Ready,
) -> Result<(), SeatPassError> {
    let sid = &SeatId::new(ctx.seat.id.as_str()).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let (config, home) = (ctx.config, ctx.home);
    let mut cx = Settle {
        config,
        home,
        trail: &mut *ctx.trail,
        lines: Vec::new(),
    };
    let settled = settle_saving(&mut cx, sid, state, ready);
    let lines = String::from_utf8_lossy(&cx.lines).into_owned();
    ctx.notes.extend(lines.lines().map(str::to_owned));
    settled
}

fn same_grant(a: Option<&ActiveLease>, b: Option<&ActiveLease>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => (&a.machine, &a.case, &a.turn) == (&b.machine, &b.case, &b.turn),
        (Some(_), None) | (None, Some(_)) => false,
    }
}

fn deferred_slot_matches(
    home: &InstallationHome,
    seat: &str,
    ready: &Ready,
    slot: Option<&TurnRecord>,
) -> Result<bool, String> {
    let slot = slot.and_then(|rec| {
        if is_wrapper(rec) {
            rec.prior.as_deref()
        } else {
            Some(rec)
        }
    });
    match ready.launch.origin()? {
        LaunchOrigin::Wake(woken) => Ok(slot == Some(woken)),
        LaunchOrigin::Submit(_) => {
            Ok(slot == ready.launch.prior.as_ref() && submit_journal_ok(home, seat, ready)?)
        }
    }
}

fn block_deferred(
    home: &InstallationHome,
    seat: &str,
    durable: &mut SeatRunnerState,
    err: String,
) -> SeatPassError {
    if durable.completion_conflict.as_ref() != Some(&err) {
        durable.completion_conflict = Some(err.clone());
        if let Err(w) = write_seat_state(home, seat, durable) {
            return SeatPassError::Host(format!("HOST_ERROR: {err}; {w}"));
        }
    }
    SeatPassError::Runner(err)
}

pub(super) fn deferred_mismatch(
    home: &InstallationHome,
    seat: &str,
    (durable, ready, slot): (&SeatRunnerState, &Ready, Option<&TurnRecord>),
    expected_pgid: Option<u32>,
) -> Result<Option<String>, String> {
    let launch = &ready.launch;
    let slot_ok = deferred_slot_matches(home, seat, ready, slot)?;
    let saved_session = durable.profile_sessions.get(&launch.profile);
    let detail = if durable.last_state != RunnerState::Working {
        String::from("its seat state is not working for the deferred exit")
    } else if expected_pgid.is_some_and(|p| durable.active_pgid != Some(p)) {
        format!(
            "its active group {:?} does not match the deferred exit",
            durable.active_pgid
        )
    } else if durable.completed_turns.checked_add(1) != Some(launch.ordinal) {
        format!(
            "the seat counts {} but its deferred exit is turn {}",
            durable.completed_turns, launch.ordinal
        )
    } else if !slot_ok {
        String::from("its turn slot does not match the deferred exit launch")
    } else if saved_session.is_some_and(|s| launch.session.as_ref() != Some(s)) {
        format!("another session is saved for {}", launch.profile)
    } else if !same_grant(durable.lease.as_ref(), launch.grant.as_ref()) {
        String::from("its lease does not match the deferred exit launch")
    } else {
        return Ok(None);
    };
    Ok(Some(detail))
}

fn check_deferred_match(
    home: &InstallationHome,
    seat: &str,
    (durable, ready, slot): (&mut SeatRunnerState, &Ready, Option<&TurnRecord>),
    expected_pgid: u32,
) -> Result<(), SeatPassError> {
    if let Some(existing) = durable.completion_conflict.clone() {
        return Err(SeatPassError::Runner(existing));
    }
    let found = deferred_mismatch(home, seat, (durable, ready, slot), Some(expected_pgid))
        .map_err(|e| block_deferred(home, seat, durable, conflict(seat, &e)))?;
    found.map_or(Ok(()), |detail| {
        Err(block_deferred(home, seat, durable, conflict(seat, &detail)))
    })
}

enum DeferredExit {
    Cleared(SeatGuard),
    Deferred,
    Unproven(ActiveLaunchGuard),
}

fn finish_deferred_exit(
    ctx: &mut SeatPassCtx<'_>,
    (state, ready): (&mut SeatRunnerState, &Ready),
    (expected_pgid, owned): (u32, Option<u32>),
) -> Result<DeferredExit, SeatPassError> {
    let seat = ctx.seat.id.clone();
    let (held, mut durable) = match read_held(ctx.home, &seat) {
        Ok(pair) => pair,
        Err(e) if is_seat_busy(&e) => {
            ctx.turns.hold_recovery(&seat);
            return Ok(DeferredExit::Deferred);
        }
        Err(e) => return Err(SeatPassError::Host(e)),
    };
    let slot = match checked_slot(ctx.home, &seat) {
        Ok(slot) => slot,
        Err(err) => return Err(block_deferred(ctx.home, &seat, &mut durable, err)),
    };
    let unproven = exit_unproven(&durable, slot.as_ref(), owned).or_else(|| {
        (owned != Some(expected_pgid) && !is_pgid_gone(expected_pgid))
            .then_some(ActiveLaunchGuard::LivePgid(expected_pgid))
    });
    if let Some(guard) = unproven {
        *state = durable;
        return Ok(DeferredExit::Unproven(guard));
    }
    check_deferred_match(
        ctx.home,
        &seat,
        (&mut durable, ready, slot.as_ref()),
        expected_pgid,
    )?;
    if let (Some(d), Some(cur)) = (&mut durable.lease, &state.lease) {
        d.renew_at = d.renew_at.max(cur.renew_at);
    }
    if let Some(guard) = prove_exit(ctx.home, (&seat, owned), (&mut durable, slot.as_ref()))? {
        *state = durable;
        return Ok(DeferredExit::Unproven(guard));
    }
    *state = durable;
    Ok(DeferredExit::Cleared(held))
}

pub(super) fn settle_collected(
    ctx: &mut SeatPassCtx<'_>,
    (state, ready, outcome): (&mut SeatRunnerState, &Ready, AcpTurnOutcome),
    (deferred_exit, owned): (Option<u32>, Option<u32>),
) -> Result<Option<String>, SeatPassError> {
    let held = match deferred_exit {
        Some(pgid) => match finish_deferred_exit(ctx, (state, ready), (pgid, owned))? {
            DeferredExit::Cleared(guard) => Some(guard),
            DeferredExit::Deferred => return Ok(None),
            DeferredExit::Unproven(guard) => {
                return mark_turn_exit_unproven(ctx, state, guard).map(|()| None);
            }
        },
        None => None,
    };
    if let Some(guard) = current_unproven_launch(state, owned) {
        return mark_turn_exit_unproven(ctx, state, guard).map(|()| None);
    }
    let limited = match outcome {
        AcpTurnOutcome::Limited { reason, .. } => {
            ctx.turns.park(&ctx.seat.id)?;
            Some(reason)
        }
        AcpTurnOutcome::Done
        | AcpTurnOutcome::Asked
        | AcpTurnOutcome::Cancelled
        | AcpTurnOutcome::Failed { .. } => None,
    };
    settle_dispatched(ctx, state, ready)?;
    drop(held);
    Ok(limited)
}

pub(super) enum SeatRecovery {
    Free(Box<SeatRunnerState>),
    Deferred,
    Submit(Box<(SeatRunnerState, ApprovedSubmit)>),
}

fn reconcile_unowned(
    (home, store): (&InstallationHome, &SqliteTrailStore),
    seat: &str,
    state: &mut SeatRunnerState,
) -> Result<(), SeatPassError> {
    turn_settle::repair_committed(home, store, seat, state)?;
    let journal = ConversationRequests::for_home(home);
    journal.requeue_prepared(seat)?;
    for (binding, id, _) in journal.open_controls(seat)? {
        journal.refuse_control((&binding, &id))?;
    }
    if !journal.has_unresolved_send(seat)? {
        return Ok(());
    }
    journal.indeterminate_orphans(seat)?;
    let detail = "a prompt may have been sent but no result was recorded";
    let err = conflict(seat, detail);
    state.completion_conflict = Some(err.clone());
    write_seat_state(home, seat, state)?;
    Err(SeatPassError::Runner(err))
}

pub(super) fn recover_dispatched_turn(
    ctx: &mut SeatPassCtx<'_>,
) -> Result<SeatRecovery, SeatPassError> {
    let seat = &ctx.seat.id.clone();
    let (_held, mut state) = read_held(ctx.home, seat)?;
    let settled = state.last_state != RunnerState::Working && state.lease.is_none();
    let full =
        !settled || state.completion_conflict.is_some() || ctx.turns.is_recovery_pending(seat);
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let rec = ctx.trail.engine.seats().get(&sid).filter(|_| full);
    let owned = ctx.turns.idle_pgid(seat);
    let stores = (ctx.trail.engine.store(), ctx.home);
    match recovery_gate(stores, (&sid, rec, owned), &mut state)? {
        Some(Held::Unproven(guard)) => {
            return mark_turn_exit_unproven(ctx, &state, guard).map(|()| SeatRecovery::Deferred);
        }
        Some(Held::Staged(ready)) => settle_dispatched(ctx, &mut state, &ready)?,
        None => {}
    }
    if full {
        ctx.turns.settle_recovery(seat);
    }
    host_lease::release(ctx.home, seat, &mut state)?;
    if !ctx.turns.contains(seat) {
        reconcile_unowned((ctx.home, ctx.trail.engine.store()), seat, &mut state)?;
    }
    if ctx.profiles.is_empty() || ctx.conversation.1 == Dispatch::ReconcileOnly {
        return Ok(
            if ConversationRequests::for_home(ctx.home).reserved(seat)? {
                SeatRecovery::Deferred
            } else {
                SeatRecovery::Free(Box::new(state))
            },
        );
    }
    let host = (ctx.config, ctx.home, ctx.conversation.0);
    match inspect_for_dispatch(host, ctx.trail, seat)? {
        RequestDecision::Free => Ok(SeatRecovery::Free(Box::new(state))),
        RequestDecision::Deferred => Ok(SeatRecovery::Deferred),
        RequestDecision::Approved(approved) => {
            Ok(SeatRecovery::Submit(Box::new((state, *approved))))
        }
    }
}

pub(super) fn is_reserved(home: &InstallationHome, seat: &str) -> Result<bool, String> {
    let _held = guard_seat(home, seat)?;
    ConversationRequests::for_home(home).reserved(seat)
}

pub(in super::super) fn hold_seat_recovery(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    (config, turns): (&HostConfig, &mut TurnPool),
) {
    for (sid, rec) in engine.seats() {
        if !config
            .seating
            .effective_profiles(rec.role().as_str())
            .is_empty()
        {
            turns.hold_recovery(sid.as_str());
        }
    }
}

pub(super) fn withholds_hold_ready(home: &InstallationHome, seat: &str) -> Result<bool, String> {
    let state = match home.read_seat_state(seat) {
        Err(e) if is_seat_local(&e) => return Ok(false),
        state => state?,
    };
    let slot = checked_slot(home, seat).ok().flatten();
    let staged = matches!(load(home, seat), Ok(Some(Staged::Ready(_))));
    Ok(staged || exit_unproven(&state, slot.as_ref(), None).is_some())
}

#[path = "turn_settle.rs"]
mod turn_settle;

#[path = "turn_stage.rs"]
mod turn_stage;

#[cfg(test)]
#[path = "recovery_r2_barrier_test.rs"]
mod recovery_r2;

#[cfg(test)]
#[path = "deferred_exit_test.rs"]
pub(in crate::cli::lib) mod deferred_exit;

#[cfg(test)]
#[path = "deferred_grant_collect_test.rs"]
mod deferred_grant_collect;
