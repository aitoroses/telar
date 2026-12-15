pub(in super::super) use self::turn_settle::displaced_after_settling;
use self::turn_settle::{Settle, settle_saving};
pub(super) use self::turn_stage::stage_collected;
use super::super::acp_client::turn_work_id;
use super::super::conversation_requests::ConversationRequests;
use super::super::seat_state::{deferred, guard_seat, is_seat_local, read_held};
use super::super::turn_completion::{Ready, Staged, completion_conflict as conflict, load};
use super::turn_pass::mark_turn_exit_unproven;
use super::{
    ActiveLaunchGuard, BTreeMap, BTreeSet, Engine, Fact, HostConfig, InstallationHome, ManualClock,
    NonEmptyString, RunnerOp, RunnerState, SeatId, SeatPassCtx, SeatPassError, SeatRecord,
    SeatRunnerState, SqliteTrailStore, StuckReason, TurnPhase, TurnPool, TurnRecord, WorkOutcome,
    Write, host_lease, is_pgid_gone, is_seat_busy, profile_session_ref, read_seat_state,
    report_seat_failure, seat_has_runtime_provenance, write_seat_state,
};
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

enum TurnCheck {
    Clean,
    Settled {
        ordinal: u64,
        launch: TurnRecord,
        work: Work,
    },
    NeedsRepair {
        ordinal: u64,
        launch: TurnRecord,
        work: Work,
    },
    WorkingUncommitted,
}

fn inspect_turn_recovery(
    store: &SqliteTrailStore,
    (sid, rec): (&SeatId, &SeatRecord),
    state: &SeatRunnerState,
    slot: Option<&TurnRecord>,
) -> Result<TurnCheck, SeatPassError> {
    let seat = sid.as_str();
    if !seat_has_runtime_provenance(rec, state) {
        return Ok(TurnCheck::Clean);
    }
    let working = state.last_state == RunnerState::Working;
    let Some(n) = state.completed_turns.checked_add(u64::from(working)) else {
        let detail = "the turn counter cannot advance";
        return Err(SeatPassError::Runner(conflict(seat, detail)));
    };
    if slot.is_none() && !working {
        return Ok(TurnCheck::Clean);
    }
    let launch = slot.filter(|p| is_launch_of(p, n, state.last_state));
    let history = SeatHistory::read(store, sid)?;
    history.later_than(seat, n)?;
    if (!working && launch.is_none()) || n == 0 {
        return Ok(TurnCheck::Clean);
    }
    let block = |detail: String| Err(SeatPassError::Runner(conflict(seat, &detail)));
    let Some(work) = history.turns.get(&n) else {
        let unproven = format!("turn {n} is counted but no work commits it");
        return if working {
            Ok(TurnCheck::WorkingUncommitted)
        } else {
            block(unproven)
        };
    };
    let Some(launch) = launch.filter(|l| explains(l, work, n)) else {
        return block(format!(
            "{} is committed without its launch record",
            work.id
        ));
    };
    check_match(seat, state, (launch, work))?;
    let clean = !working && project(launch, work, n) == *launch;
    if clean {
        Ok(TurnCheck::Settled {
            ordinal: n,
            launch: launch.clone(),
            work: work.clone(),
        })
    } else {
        Ok(TurnCheck::NeedsRepair {
            ordinal: n,
            launch: launch.clone(),
            work: work.clone(),
        })
    }
}

fn recover_turn(
    (store, home): (&SqliteTrailStore, &InstallationHome),
    (sid, rec): (&SeatId, &SeatRecord),
    state: &mut SeatRunnerState,
) -> Result<(), SeatPassError> {
    if !seat_has_runtime_provenance(rec, state) {
        return Ok(());
    }
    let working = state.last_state == RunnerState::Working;
    if state
        .completed_turns
        .checked_add(u64::from(working))
        .is_none()
    {
        let detail = "the turn counter cannot advance";
        return Err(SeatPassError::Runner(conflict(sid.as_str(), detail)));
    }
    let slot = checked_slot(home, sid.as_str()).map_err(SeatPassError::Runner)?;
    match inspect_turn_recovery(store, (sid, rec), state, slot.as_ref())? {
        TurnCheck::Clean | TurnCheck::WorkingUncommitted => Ok(()),
        TurnCheck::Settled {
            ordinal,
            launch,
            work,
        }
        | TurnCheck::NeedsRepair {
            ordinal,
            launch,
            work,
        } => apply_repair(home, (sid.as_str(), ordinal), (state, &launch, &work)),
    }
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

enum WrapCheck {
    None,
    Restore(Option<Box<TurnRecord>>),
}

fn check_wrapped(
    store: &SqliteTrailStore,
    (sid, completed): (&SeatId, u64),
    slot: Option<&TurnRecord>,
) -> Result<WrapCheck, SeatPassError> {
    let Some(wrapper) = slot.filter(|r| is_wrapper(r)) else {
        return Ok(WrapCheck::None);
    };
    let unlaunched = || SeatHistory::read(store, sid).map(|h| h.turns.is_empty());
    match &wrapper.prior {
        Some(prior) => Ok(WrapCheck::Restore(Some(prior.clone()))),
        None if completed == 0 && unlaunched()? => Ok(WrapCheck::Restore(None)),
        None => {
            let detail = "its unproven-exit record keeps no prior turn";
            Err(SeatPassError::Runner(conflict(sid.as_str(), detail)))
        }
    }
}

fn restore_wrapped(
    (store, home): (&SqliteTrailStore, &InstallationHome),
    (sid, completed): (&SeatId, u64),
    slot: Option<&TurnRecord>,
) -> Result<(), SeatPassError> {
    match check_wrapped(store, (sid, completed), slot)? {
        WrapCheck::None => Ok(()),
        WrapCheck::Restore(Some(prior)) => {
            home.write_turn(&prior)?;
            Ok(home.clear_stuck_notice(sid.as_str())?)
        }
        WrapCheck::Restore(None) => {
            home.remove_turn(sid.as_str())?;
            Ok(home.clear_stuck_notice(sid.as_str())?)
        }
    }
}

fn polled_slot(
    home: &InstallationHome,
    seat: &str,
    rec: Option<&SeatRecord>,
) -> Result<Option<TurnRecord>, SeatPassError> {
    let runner = NonEmptyString::new("runner").ok();
    let polled = rec.is_some_and(|r| runner.is_some_and(|k| r.holder().get(&k).is_some()));
    if polled {
        Ok(None)
    } else {
        checked_slot(home, seat).map_err(SeatPassError::Runner)
    }
}

fn load_staged(home: &InstallationHome, seat: &str) -> Result<Option<Box<Ready>>, SeatPassError> {
    match load(home, seat).map_err(SeatPassError::Runner)? {
        Some(Staged::Ready(ready)) => Ok(Some(ready)),
        Some(Staged::Resolving(_)) => {
            let detail = "its paid result is still resolving";
            Err(SeatPassError::Runner(conflict(seat, detail)))
        }
        None => Ok(None),
    }
}

#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "dormant U2 cache_use policy; U3 and U4 wire live consumers"
    )
)]
pub(in super::super) enum GateInspection {
    Settled,
    NeedsRepair,
    HasLease,
    Unproven,
    Staged,
    Conflict(String),
}

pub(in super::super) const fn lease_cleared(state: &SeatRunnerState) -> bool {
    state.lease.is_none()
}

pub(in super::super) fn is_seat_ended_in_trail(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    seat: &str,
) -> bool {
    SeatId::new(seat)
        .ok()
        .and_then(|sid| engine.seats().get(&sid))
        .is_some_and(|rec| rec.as_active().is_none())
}

pub(in super::super) fn seat_ended_and_idle(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    turns: &TurnPool,
    seat: &str,
) -> bool {
    !turns.contains(seat) && is_seat_ended_in_trail(engine, seat)
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "dormant U2 cache_use policy; U3 and U4 wire live consumers"
    )
)]
pub(in super::super) fn is_paid_turn_settled(
    store: &SqliteTrailStore,
    seat: &SeatId,
    state: &SeatRunnerState,
    ordinal: u64,
) -> Result<bool, String> {
    if ordinal == 0 || state.completed_turns < ordinal {
        return Ok(false);
    }
    let history = SeatHistory::read(store, seat).map_err(|err| match err {
        SeatPassError::Host(msg) | SeatPassError::Runner(msg) => msg,
        SeatPassError::StuckWake => String::from("seat wake is stuck"),
    })?;
    Ok(history.turns.contains_key(&ordinal))
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "dormant U2 cache_use policy; U3 and U4 wire live consumers"
    )
)]
pub(in super::super) fn inspect_seat_gate(
    stores: (&SqliteTrailStore, &InstallationHome),
    (sid, rec, owned): GateSeat<'_>,
    state: &SeatRunnerState,
) -> Result<GateInspection, String> {
    match inspect_seat_gate_inner(stores, (sid, rec, owned), state) {
        Ok(status) => Ok(status),
        Err(SeatPassError::Runner(detail)) => Ok(GateInspection::Conflict(detail)),
        Err(SeatPassError::Host(err)) => Err(err),
        Err(SeatPassError::StuckWake) => Ok(GateInspection::NeedsRepair),
    }
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "dormant U2 cache_use policy; U3 and U4 wire live consumers"
    )
)]
fn inspect_seat_gate_inner(
    stores: (&SqliteTrailStore, &InstallationHome),
    (sid, rec, owned): GateSeat<'_>,
    state: &SeatRunnerState,
) -> Result<GateInspection, SeatPassError> {
    let slot = polled_slot(stores.1, sid.as_str(), rec)?;
    if exit_unproven(state, slot.as_ref(), owned).is_some() {
        return Ok(GateInspection::Unproven);
    }
    if load_staged(stores.1, sid.as_str())?.is_some() {
        return Ok(GateInspection::Staged);
    }
    let wrapped = check_wrapped(stores.0, (sid, state.completed_turns), slot.as_ref())?;
    let repair_pending = matches!(wrapped, WrapCheck::Restore(_))
        || state.active_pgid.is_some_and(|pgid| owned != Some(pgid))
        || state.completion_conflict.is_some()
        || state.last_state == RunnerState::Working
        || !state.in_flight_cases.is_empty();
    let effective = match &wrapped {
        WrapCheck::None => slot.as_ref(),
        WrapCheck::Restore(prior) => prior.as_deref(),
    };
    let turn_repair = if let Some(rec) = rec {
        matches!(
            inspect_turn_recovery(stores.0, (sid, rec), state, effective)?,
            TurnCheck::NeedsRepair { .. } | TurnCheck::WorkingUncommitted
        )
    } else {
        false
    };
    if repair_pending || turn_repair {
        return Ok(GateInspection::NeedsRepair);
    }
    if !lease_cleared(state) {
        return Ok(GateInspection::HasLease);
    }
    Ok(GateInspection::Settled)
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
    let slot = polled_slot(stores.1, seat, rec)?;
    if let Some(guard) = prove_exit(stores.1, (seat, owned), (state, slot.as_ref()))? {
        return Ok(Some(Held::Unproven(guard)));
    }
    if let Some(ready) = load_staged(stores.1, seat)? {
        return Ok(Some(Held::Staged(ready)));
    }
    restore_wrapped(stores, (sid, state.completed_turns), slot.as_ref())?;
    if let Some(rec) = rec {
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
    Ok(lease_cleared(&state))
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
    let ended = |s: &&String| seat_ended_and_idle(engine, turns, s);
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

pub(super) fn recover_dispatched_turn(
    ctx: &mut SeatPassCtx<'_>,
) -> Result<Option<SeatRunnerState>, SeatPassError> {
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
            return mark_turn_exit_unproven(ctx, &state, guard).map(|()| None);
        }
        Some(Held::Staged(ready)) => settle_dispatched(ctx, &mut state, &ready)?,
        None => {}
    }
    if full {
        ctx.turns.settle_recovery(seat);
    }
    host_lease::release(ctx.home, seat, &mut state)?;
    if ConversationRequests::for_home(ctx.home).reserved(seat)? {
        return Ok(None);
    }
    Ok(Some(state))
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
