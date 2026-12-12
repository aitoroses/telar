use super::super::acp_client::turn_work_id;
use super::{
    BTreeMap, BTreeSet, Engine, Fact, HostConfig, InstallationHome, ManualClock, NonEmptyString,
    ProfileConfig, RunnerState, SeatId, SeatPassCtx, SeatPassError, SeatRecord, SeatRunnerState,
    SqliteTrailStore, StuckReason, TurnPhase, TurnPool, TurnRecord, WorkOutcome, Write,
    read_seat_state, report_seat_failure, write_seat_state,
};
#[cfg(test)]
use core::sync::atomic::{AtomicUsize, Ordering};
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
            (rec.notified_episode, rec.started_at_ms) = (None, None);
        }
        Some(WorkOutcome::Done | WorkOutcome::Cancelled) | None => {}
    }
    rec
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

fn check_match(seat: &str, state: &SeatRunnerState, work: &Work) -> Result<(), SeatPassError> {
    let profile = work.profile.as_ref().map_or("", NonEmptyString::as_str);
    let session = work.session.as_ref().map(NonEmptyString::as_str);
    if let Some(saved) = state.profile_sessions.get(profile)
        && Some(saved.as_str()) != session
    {
        let detail = format!("{} ran on another session than {saved}", work.id);
        return Err(SeatPassError::Runner(conflict(seat, &detail)));
    }
    let limited = work.outcome == Some(WorkOutcome::Limited);
    if limited
        && state
            .lease
            .as_ref()
            .is_some_and(|l| l.limited_until.is_none())
    {
        let detail = format!(
            "{} was limited and its grant has no recorded deadline",
            work.id
        );
        return Err(SeatPassError::Runner(conflict(seat, &detail)));
    }
    Ok(())
}

fn apply_repair(
    home: &InstallationHome,
    (seat, n): (&str, u64),
    (state, launch, work): (&mut SeatRunnerState, &TurnRecord, &Work),
) -> Result<(), SeatPassError> {
    let projected = project(launch, work, n);
    let working = state.last_state == RunnerState::Working;
    if !working && projected == *launch {
        return Ok(());
    }
    if matches!(
        work.outcome,
        Some(WorkOutcome::Done | WorkOutcome::Asked | WorkOutcome::Cancelled)
    ) {
        home.clear_runner_failure(seat)?;
        home.clear_stuck_notice(seat)?;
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
    let working = state.last_state == RunnerState::Working;
    let Some(n) = state.completed_turns.checked_add(u64::from(working)) else {
        let detail = "the turn counter cannot advance";
        return Err(SeatPassError::Runner(conflict(seat, detail)));
    };
    let prev = home.read_turn(seat)?;
    let launch = prev.filter(|p| is_launch_of(p, n, state.last_state));
    if !seat_has_runtime_provenance(rec, state) || (!working && launch.is_none()) || n == 0 {
        return Ok(());
    }
    let history = SeatHistory::read(store, sid)?;
    history.later_than(seat, n)?;
    let Some(work) = history.turns.get(&n) else {
        return Ok(());
    };
    let Some(launch) = launch.filter(|l| l.phase == TurnPhase::Woken || project(l, work, n) == *l)
    else {
        let detail = format!("{} is committed without its launch record", work.id);
        return Err(SeatPassError::Runner(conflict(seat, &detail)));
    };
    check_match(seat, state, work)?;
    apply_repair(home, (seat, n), (state, &launch, work))
}

pub(super) fn recover_dispatched_turn(
    ctx: &SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
) -> Result<(), SeatPassError> {
    if state.last_state != RunnerState::Working && state.lease.is_none() {
        return Ok(());
    }
    let sid = SeatId::new(ctx.seat.id.as_str()).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let Some(rec) = ctx.trail.engine.seats().get(&sid) else {
        return Ok(());
    };
    recover_turn((ctx.trail.engine.store(), ctx.home), (&sid, rec), state)
}

pub(in super::super) fn recover_seat_turns(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    (config, home, turns): (&HostConfig, &InstallationHome, &TurnPool),
    err: &mut impl Write,
) -> Result<(), String> {
    for (sid, rec) in engine.seats() {
        let seat = sid.as_str();
        let acp = !config
            .seating
            .effective_profiles(rec.role().as_str())
            .is_empty();
        if rec.as_active().is_none() || !acp || turns.contains(seat) {
            continue;
        }
        let recovered = read_seat_state(home, seat)
            .map_err(SeatPassError::Host)
            .and_then(|mut state| {
                if state.launch_unresolved || state.active_pgid.is_some() {
                    return Ok(());
                }
                recover_turn((engine.store(), home), (sid, rec), &mut state)
            });
        if let Err(SeatPassError::Runner(e) | SeatPassError::Host(e)) = recovered {
            report_seat_failure(err, seat, &e)?;
        }
    }
    Ok(())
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
