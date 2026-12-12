use super::CaseRecord;
use super::needs::{
    NeedWorld, PeerEval, case_occupies_slot, ordinary_occupancy, peer_ready_for_slot, slot_met,
    slot_occupancy, slot_priority_key,
};
use crate::protocol::{CaseId, SlotLimit, SlotName};
use crate::world::TimestampMs;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotReason {
    Holding,
    Wait,
    Bound,
    Prerequisite,
    Eligible,
    Full,
    Reserved,
    Preceded,
    Waiting,
}

impl SlotReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Holding => "holding",
            Self::Wait => "wait",
            Self::Bound => "bound",
            Self::Prerequisite => "prerequisite",
            Self::Eligible => "eligible",
            Self::Full => "full",
            Self::Reserved => "reserved",
            Self::Preceded => "preceded",
            Self::Waiting => "waiting",
        }
    }

    const fn waiting(self) -> bool {
        matches!(
            self,
            Self::Eligible | Self::Full | Self::Reserved | Self::Preceded | Self::Waiting
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotEntry {
    pub slot: SlotName,
    pub case_id: CaseId,
    pub reason: SlotReason,
    pub position: Option<u64>,
    pub ranked: bool,
    pub expires_at: Option<TimestampMs>,
    pub since: TimestampMs,
    pub limit: Option<SlotLimit>,
    pub used: Option<u64>,
    pub idle_reserved: Option<u64>,
}

struct Occupancy<'a> {
    slot: &'a SlotName,
    limit: Option<SlotLimit>,
    used: u64,
    idle_reserved: u64,
    complete: bool,
}

impl<'a> Occupancy<'a> {
    fn new(
        world @ (artifacts, table): NeedWorld<'_>,
        slot: &'a SlotName,
        visible: &BTreeSet<CaseId>,
    ) -> Self {
        let limit = table.slot_limits.get(slot).copied();
        let used = slot_occupancy(artifacts, table, slot);
        let idle_reserved = limit.map_or(0, |cap| {
            let ranked = used.saturating_sub(ordinary_occupancy(world, slot));
            cap.reserved()
                .saturating_sub(ranked)
                .min(cap.get().saturating_sub(used))
        });
        Self {
            slot,
            limit,
            used,
            idle_reserved,
            complete: visible.len() == table.cases.len(),
        }
    }

    fn reason(
        &self,
        world: NeedWorld<'_>,
        rec: &CaseRecord,
        priority: Option<&super::ordering::Position>,
        eval: &mut PeerEval<'_>,
    ) -> SlotReason {
        let slot = self.slot;
        if case_occupies_slot(world.0, rec, slot) {
            return SlotReason::Holding;
        }
        if rec.active_wait.is_some() {
            return SlotReason::Wait;
        }
        if rec.pending_bound.is_some() {
            return SlotReason::Bound;
        }
        if !peer_ready_for_slot(world, rec, slot, eval) {
            return SlotReason::Prerequisite;
        }
        if slot_met(world, rec, slot, eval) {
            return SlotReason::Eligible;
        }
        if !self.complete {
            return SlotReason::Waiting;
        }
        if let Some(cap) = self.limit {
            if self.used >= cap.get() {
                return SlotReason::Full;
            }
            if priority.is_none() && cap.get().saturating_sub(self.used) == self.idle_reserved {
                return SlotReason::Reserved;
            }
        }
        SlotReason::Preceded
    }
}

pub(super) fn compute(
    world @ (artifacts, table): NeedWorld<'_>,
    visible: &BTreeSet<CaseId>,
    eval: &mut PeerEval<'_>,
) -> Vec<SlotEntry> {
    let mut rows = Vec::new();
    for (slot, ids) in &table.slot_cases {
        let occupancy = Occupancy::new(world, slot, visible);
        let mut candidates: Vec<_> = ids
            .intersection(visible)
            .filter_map(|id| table.cases.get(id))
            .collect();
        candidates.sort_by_key(|rec| {
            (
                !case_occupies_slot(artifacts, rec, slot),
                slot_priority_key(world, rec, slot),
            )
        });
        let mut next = 0u64;
        for rec in candidates {
            let priority = table.order.get(super::ordering::rank(world, rec));
            let ranked = priority.is_some();
            let reason = occupancy.reason(world, rec, priority, eval);
            let position = reason.waiting().then(|| {
                next = next.saturating_add(1);
                next
            });
            rows.push(SlotEntry {
                slot: slot.clone(),
                case_id: rec.snapshot.id.clone(),
                reason,
                position,
                ranked,
                expires_at: priority.and_then(super::ordering::Position::expiry),
                since: rec.state_since,
                limit: occupancy.limit,
                used: occupancy.complete.then_some(occupancy.used),
                idle_reserved: occupancy.complete.then_some(occupancy.idle_reserved),
            });
        }
    }
    rows
}
