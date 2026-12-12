use super::super::acp_client::turn_work_id;
use super::{
    BTreeMap, BTreeSet, Engine, Fact, HostConfig, InstallationHome, ManualClock, NonEmptyString,
    ProfileConfig, RunnerOp, RunnerState, SeatId, SeatPassCtx, SeatPassError, SeatRecord,
    SeatRunnerState, SqliteTrailStore, StuckReason, TurnPhase, TurnPool, TurnRecord, WorkOutcome,
    Write, host_lease, prove_launch_exit, read_seat_state, report_seat_failure, write_seat_state,
};
#[cfg(test)]
use core::sync::atomic::{AtomicUsize, Ordering};
use std::io;
use telar_core::trail::Work;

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

fn conflict(seat: &str, detail: &str) -> String {
    format!("COMPLETION_CONFLICT: seat {seat}: {detail}; the seat stays blocked")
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

#[cfg(test)]
pub(in super::super) static SEAT_WORK_READS: AtomicUsize = AtomicUsize::new(0);

impl SeatHistory {
    fn read(store: &SqliteTrailStore, seat: &SeatId) -> Result<Self, SeatPassError> {
        #[cfg(test)]
        SEAT_WORK_READS.fetch_add(1, Ordering::SeqCst);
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
            .is_none_or(|l| l.limited_until.is_some())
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
    let prev = home.read_turn(seat)?;
    let launch = prev
        .clone()
        .filter(|p| is_launch_of(p, n, state.last_state));
    if (!working && launch.is_none()) || n == 0 {
        return Ok(());
    }
    let block = |detail: String| Err(SeatPassError::Runner(conflict(seat, &detail)));
    if let Some(other) = prev.filter(|p| p.seat != seat) {
        return block(format!("its turn record names seat {}", other.seat));
    }
    let history = SeatHistory::read(store, sid)?;
    history.later_than(seat, n)?;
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

fn recover_seat_turn(
    stores: (&SqliteTrailStore, &InstallationHome),
    seat: (&SeatId, &SeatRecord),
    state: &mut SeatRunnerState,
) -> Result<(), SeatPassError> {
    let found = recover_turn(stores, seat, state);
    let blocked = match &found {
        Err(SeatPassError::Runner(e) | SeatPassError::Host(e)) => Some(e.clone()),
        Err(SeatPassError::StuckWake) | Ok(()) => None,
    };
    if blocked != state.completion_conflict {
        state.completion_conflict = blocked;
        write_seat_state(stores.1, seat.0.as_str(), state)?;
    }
    found
}

pub(super) fn blocks_settlement(
    stores: (&SqliteTrailStore, &InstallationHome),
    seat: (&SeatId, &SeatRecord),
    (state, err): (&mut SeatRunnerState, &mut impl Write),
) -> Result<bool, String> {
    let Err(SeatPassError::Runner(e) | SeatPassError::Host(e)) =
        recover_seat_turn(stores, seat, state)
    else {
        return Ok(false);
    };
    report_seat_failure(err, seat.0.as_str(), &e).map(|()| true)
}

pub(super) fn carried_prior(prev: Option<TurnRecord>) -> Option<Box<TurnRecord>> {
    let prev = prev?;
    if matches!(prev.reason, Some(StuckReason::TurnExitUnproven { .. })) {
        return prev.prior;
    }
    Some(Box::new(prev))
}

pub(super) fn cleanup_safe(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    home: &InstallationHome,
    seat: &str,
) -> Result<bool, String> {
    let mut state = read_seat_state(home, seat)?;
    if prove_launch_exit(home, (seat, None), &mut state)?.is_some() {
        return Ok(false);
    }
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let stores = (engine.store(), home);
    let checked = engine
        .seats()
        .get(&sid)
        .map(|rec| recover_seat_turn(stores, (&sid, rec), &mut state));
    if matches!(checked, Some(Err(_))) {
        return Ok(false);
    }
    host_lease::release(home, seat, &mut state).map(|()| true)
}

pub(super) fn recover_dispatched_turn(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
) -> Result<(), SeatPassError> {
    let seat = ctx.seat.id.as_str();
    let settled = state.last_state != RunnerState::Working && state.lease.is_none();
    if settled && state.completion_conflict.is_none() && !ctx.turns.is_recovery_pending(seat) {
        return Ok(());
    }
    let sid = SeatId::new(seat).map_err(|e| format!("HOST_ERROR: {e}"))?;
    if let Some(rec) = ctx.trail.engine.seats().get(&sid) {
        recover_seat_turn((ctx.trail.engine.store(), ctx.home), (&sid, rec), state)?;
    }
    ctx.turns.settle_recovery(sid.as_str());
    Ok(())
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

pub(super) fn profile_session_ref(
    ctx: &SeatPassCtx<'_>,
    state: &SeatRunnerState,
    profile: &ProfileConfig,
) -> Option<String> {
    if let Some(found) = state.profile_sessions.get(&profile.key()) {
        return Some(found.clone());
    }
    if !state.profile_sessions.is_empty() {
        return None;
    }
    let seat_id = SeatId::new(ctx.seat.id.as_str()).ok()?;
    let holder = ctx.trail.engine.seats().get(&seat_id)?.holder();
    let get = |k: &str| NonEmptyString::new(k).ok().and_then(|key| holder.get(&key));
    let ref_val = get("ref")?.as_str();
    if get("runner").is_some() {
        return None;
    }
    let rt = get("runtime").map(NonEmptyString::as_str);
    let acct = get("account").map(NonEmptyString::as_str);
    let matches = (rt == Some(profile.runtime.as_str()) && acct == Some(profile.account.as_str()))
        || (rt.is_none() && acct.is_none() && ctx.profiles.len() == 1);
    matches.then(|| ref_val.to_owned())
}

pub(super) fn seat_has_runtime_provenance(rec: &SeatRecord, state: &SeatRunnerState) -> bool {
    let get = |k: &str| {
        NonEmptyString::new(k)
            .ok()
            .and_then(|key| rec.holder().get(&key))
            .map(NonEmptyString::as_str)
    };
    if get("runner").is_some() {
        return false;
    }
    if !state.profile_sessions.is_empty() {
        return true;
    }
    get("runtime").is_some_and(|rt| rt.contains("/runtime/")) && get("account").is_some()
}
