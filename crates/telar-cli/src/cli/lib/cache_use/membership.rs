use super::super::conversation_requests::ConversationRequests;
use super::super::disk::canonical_seat_id;
use super::super::home::SeatRunnerEntry;
use super::super::seat_hold::SeatHoldFile;
use super::super::seat_state::read_seat_state_opt;
use super::super::turn_pool::PoolSnapshot;
use super::capability::{CheckedInstallation, InstallationProvenance};
use super::coverage::{CoveragePlan, require_canonical_route_seat, seat_routes_provably_disjoint};
use super::writer::{completions_digest, runner_map_digest};
use super::{DeferReason, DenyReason, ObservedConsumers, PolicyOutcome, RouteOutputSet, Subject};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::seat::SeatId;
use telar_powers::files::Binding;
use telar_std::host::{SeatRunnerState, seat_held_surface};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EngineSeatSnapshot {
    pub role: String,
    pub active: bool,
    pub held_surface: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SeatLocalSnapshot {
    pub hold: Result<Option<SeatHoldFile>, String>,
    pub state: Result<Option<SeatRunnerState>, String>,
    pub reserved: Result<bool, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeatDisposition {
    Guarded,
    ExcludedInactive,
    ExcludedDisjoint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum PoolCategory {
    Turn,
    Idle,
    Detached,
    Recovery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeatMembershipRole {
    Other,
    Subject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExtraRouteKind {
    None,
    Listed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SeatEntry {
    pub engine: Option<EngineSeatSnapshot>,
    pub runner: Option<SeatRunnerEntry>,
    pub local: SeatLocalSnapshot,
    pub route: Option<RouteOutputSet>,
    pub pool_categories: BTreeSet<PoolCategory>,
    pub extra_route: ExtraRouteKind,
    pub role_flag: SeatMembershipRole,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Membership {
    pub provenance: InstallationProvenance,
    pub pool: PoolSnapshot,
    pub observer: ObservedConsumers,
    pub runners_digest: String,
    pub completions_digest: String,
    pub seats: BTreeMap<SeatId, SeatEntry>,
    pub dispositions: BTreeMap<SeatId, SeatDisposition>,
    pub guarded_seats: BTreeSet<SeatId>,
}

impl Membership {
    pub(super) fn capture(
        inst: &CheckedInstallation<'_>,
        observer: ObservedConsumers,
        subject: Option<&Subject>,
        tracked_seats: &BTreeSet<SeatId>,
        durable_uses: &[Binding],
    ) -> Result<Self, PolicyOutcome> {
        let provenance = inst.recheck_provenance()?;
        inst.verify_observer(&observer)?;
        let runners = inst
            .home()
            .read_seat_runners()
            .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))?;
        let runners_digest = runner_map_digest(&runners);
        let completions_digest =
            completions_digest(inst.home()).map_err(PolicyOutcome::Deferred)?;
        let pool = inst.pool().snapshot();
        let subject_seat = parse_subject_seat(subject)?;
        let candidates = collect_candidate_seats(
            inst,
            &runners,
            &pool,
            &observer,
            (subject_seat.as_ref(), tracked_seats, durable_uses),
        )?;
        let requests = ConversationRequests::for_home(inst.home());
        let mut seats = BTreeMap::new();
        for sid in candidates {
            let role_flag = if subject_seat.as_ref() == Some(&sid) {
                SeatMembershipRole::Subject
            } else {
                SeatMembershipRole::Other
            };
            let entry = build_seat_entry(
                inst,
                &requests,
                &sid,
                (&runners, &pool, &observer),
                role_flag,
            );
            seats.insert(sid, entry);
        }
        Ok(Self {
            provenance,
            pool,
            observer,
            runners_digest,
            completions_digest,
            seats,
            dispositions: BTreeMap::new(),
            guarded_seats: BTreeSet::new(),
        })
    }

    pub(super) fn resolve_dispositions(
        &mut self,
        inst: &CheckedInstallation<'_>,
        plan: &mut CoveragePlan,
    ) {
        self.dispositions.clear();
        self.guarded_seats.clear();
        for (sid, entry) in &self.seats {
            let disp = classify_seat(inst, sid, entry, plan);
            self.dispositions.insert(sid.clone(), disp);
            if disp == SeatDisposition::Guarded {
                self.guarded_seats.insert(sid.clone());
                plan.seat_ids.insert(sid.clone());
            }
        }
        for sid in &plan.seat_ids {
            self.guarded_seats.insert(sid.clone());
            self.dispositions
                .insert(sid.clone(), SeatDisposition::Guarded);
        }
    }

    pub(super) fn verify_matches(&self, current: &Self) -> Result<(), PolicyOutcome> {
        if current.provenance.trail_seq != self.provenance.trail_seq {
            return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                format!(
                    "trail sequence moved from {} to {} under policy protection",
                    self.provenance.trail_seq, current.provenance.trail_seq
                ),
            )));
        }
        if current.provenance != self.provenance {
            return Err(PolicyOutcome::Denied(DenyReason::StoreMismatch(
                String::from("installation provenance changed under policy protection"),
            )));
        }
        if current.pool != self.pool {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("turn pool state changed under policy protection"),
            )));
        }
        if current.observer != self.observer {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("observer snapshot changed under policy protection"),
            )));
        }
        if current.runners_digest != self.runners_digest {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("seat runner map changed under policy protection"),
            )));
        }
        if current.completions_digest != self.completions_digest {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("staged completions changed under policy protection"),
            )));
        }
        verify_seats_match_both_ways(&self.seats, &current.seats)
    }

    pub(super) fn verify_dispositions_subset(&self, current: &Self) -> Result<(), PolicyOutcome> {
        if !current.guarded_seats.is_subset(&self.guarded_seats)
            || current.dispositions != self.dispositions
        {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("seat coverage dispositions changed under policy protection"),
            )));
        }
        Ok(())
    }

    pub(super) fn extend_with_new_owners(&mut self, current: &Self) -> Result<(), PolicyOutcome> {
        if current.provenance != self.provenance
            || current.pool != self.pool
            || current.observer != self.observer
            || current.runners_digest != self.runners_digest
            || current.completions_digest != self.completions_digest
        {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("membership authority changed during owner discovery"),
            )));
        }
        for (sid, exp_entry) in &self.seats {
            match current.seats.get(sid) {
                Some(cur_entry) if cur_entry == exp_entry => {}
                Some(_) => {
                    return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                        format!("seat {sid} membership changed during owner discovery"),
                    )));
                }
                None => {
                    return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                        format!("seat {sid} disappeared during owner discovery"),
                    )));
                }
            }
        }
        for (sid, entry) in &current.seats {
            if !self.seats.contains_key(sid) {
                self.seats.insert(sid.clone(), entry.clone());
            }
        }
        Ok(())
    }
}

fn verify_seats_match_both_ways(
    expected: &BTreeMap<SeatId, SeatEntry>,
    current: &BTreeMap<SeatId, SeatEntry>,
) -> Result<(), PolicyOutcome> {
    for (sid, exp_entry) in expected {
        match current.get(sid) {
            Some(cur_entry) if cur_entry == exp_entry => {}
            Some(_) => {
                return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                    format!("seat {sid} membership changed under policy protection"),
                )));
            }
            None => {
                return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                    format!("seat {sid} disappeared under policy protection"),
                )));
            }
        }
    }
    for sid in current.keys() {
        if !expected.contains_key(sid) {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                format!("seat {sid} appeared under policy protection"),
            )));
        }
    }
    Ok(())
}

fn parse_subject_seat(subject: Option<&Subject>) -> Result<Option<SeatId>, PolicyOutcome> {
    match subject {
        Some(Subject::Seat(raw)) => {
            let sid = canonical_seat_id(raw).ok_or_else(|| {
                PolicyOutcome::Denied(DenyReason::InvalidSeatSpelling(format!(
                    "noncanonical subject seat {raw:?}"
                )))
            })?;
            Ok(Some(sid))
        }
        Some(Subject::Publisher(_)) | None => Ok(None),
    }
}

type SeatSources<'a> = (Option<&'a SeatId>, &'a BTreeSet<SeatId>, &'a [Binding]);

fn collect_candidate_seats(
    inst: &CheckedInstallation<'_>,
    runners: &BTreeMap<String, SeatRunnerEntry>,
    pool: &PoolSnapshot,
    observer: &ObservedConsumers,
    (subject_seat, owner_seats, durable_uses): SeatSources<'_>,
) -> Result<BTreeSet<SeatId>, PolicyOutcome> {
    let mut seats = BTreeSet::new();
    for sid in inst.engine().seats().keys() {
        seats.insert(sid.clone());
    }
    for seat in runners.keys() {
        seats.insert(require_canonical_route_seat(seat, "seat runner")?);
    }
    for seat in pool
        .turns
        .iter()
        .chain(&pool.idle)
        .chain(&pool.detached)
        .chain(&pool.recovery_pending)
    {
        seats.insert(require_canonical_route_seat(seat, "turn pool")?);
    }
    collect_observer_and_durable_seats(
        observer,
        subject_seat,
        owner_seats,
        durable_uses,
        &mut seats,
    )?;
    Ok(seats)
}

fn collect_observer_and_durable_seats(
    observer: &ObservedConsumers,
    subject_seat: Option<&SeatId>,
    owner_seats: &BTreeSet<SeatId>,
    durable_uses: &[Binding],
    seats: &mut BTreeSet<SeatId>,
) -> Result<(), PolicyOutcome> {
    for raw in &observer.extra_route_seats {
        seats.insert(require_canonical_route_seat(raw, "extra route")?);
    }
    for raw in observer.seat_routes.keys() {
        seats.insert(require_canonical_route_seat(raw, "seat route")?);
    }
    for start in &observer.pending_starts {
        if let Subject::Seat(raw) = &start.subject {
            seats.insert(require_canonical_route_seat(raw, "pending start")?);
        }
    }
    for hold in &observer.terminal_holds {
        seats.insert(require_canonical_route_seat(&hold.seat, "terminal hold")?);
    }
    for child in &observer.surviving_children {
        if let Some(raw) = &child.seat {
            seats.insert(require_canonical_route_seat(raw, "surviving child")?);
        }
    }
    for binding in durable_uses {
        if let Some(sid) = canonical_seat_id(&binding.seat) {
            seats.insert(sid);
        }
    }
    if let Some(sid) = subject_seat {
        seats.insert(sid.clone());
    }
    seats.extend(owner_seats.iter().cloned());
    Ok(())
}

type SeatEntryCtx<'a> = (
    &'a BTreeMap<String, SeatRunnerEntry>,
    &'a PoolSnapshot,
    &'a ObservedConsumers,
);

fn build_seat_entry(
    inst: &CheckedInstallation<'_>,
    requests: &ConversationRequests,
    sid: &SeatId,
    (runners, pool, observer): SeatEntryCtx<'_>,
    role_flag: SeatMembershipRole,
) -> SeatEntry {
    let key = sid.as_str();
    let engine = inst
        .engine()
        .seats()
        .get(sid)
        .map(|rec| EngineSeatSnapshot {
            role: rec.role().as_str().to_owned(),
            active: rec.as_active().is_some(),
            held_surface: seat_held_surface(rec).map(str::to_owned),
        });
    let local = SeatLocalSnapshot {
        hold: inst.home().read_seat_hold(key),
        state: read_seat_state_opt(inst.home(), key),
        reserved: requests.reserved(key),
    };
    let mut pool_categories = BTreeSet::new();
    if pool.turns.contains(key) {
        pool_categories.insert(PoolCategory::Turn);
    }
    if pool.idle.contains(key) {
        pool_categories.insert(PoolCategory::Idle);
    }
    if pool.detached.contains(key) {
        pool_categories.insert(PoolCategory::Detached);
    }
    if pool.recovery_pending.contains(key) {
        pool_categories.insert(PoolCategory::Recovery);
    }
    let extra_route = if observer.extra_route_seats.contains(key) {
        ExtraRouteKind::Listed
    } else {
        ExtraRouteKind::None
    };
    SeatEntry {
        engine,
        runner: runners.get(key).cloned(),
        local,
        route: observer.seat_routes.get(key).cloned(),
        pool_categories,
        extra_route,
        role_flag,
    }
}

fn classify_seat(
    inst: &CheckedInstallation<'_>,
    sid: &SeatId,
    entry: &SeatEntry,
    plan: &CoveragePlan,
) -> SeatDisposition {
    if entry.role_flag == SeatMembershipRole::Subject
        || plan.seat_ids.contains(sid)
        || plan
            .targets
            .iter()
            .any(|t| t.owner_seat.as_ref() == Some(sid))
    {
        return SeatDisposition::Guarded;
    }
    let Some(eng) = &entry.engine else {
        return SeatDisposition::Guarded;
    };
    let (Ok(hold_opt), Ok(state_opt), Ok(reserved)) =
        (&entry.local.hold, &entry.local.state, &entry.local.reserved)
    else {
        return SeatDisposition::Guarded;
    };
    let has_local_state = hold_opt.is_some() || state_opt.is_some() || *reserved;
    let in_pool = !entry.pool_categories.is_empty();
    let is_active_or_tracked = entry.runner.is_some() || in_pool || eng.active || has_local_state;
    if !is_active_or_tracked {
        return SeatDisposition::ExcludedInactive;
    }
    if seat_routes_provably_disjoint(
        inst.seating(),
        &eng.role,
        entry.runner.as_ref(),
        entry.route.as_ref(),
        &plan.protected_witnesses,
    ) {
        SeatDisposition::ExcludedDisjoint
    } else {
        SeatDisposition::Guarded
    }
}
