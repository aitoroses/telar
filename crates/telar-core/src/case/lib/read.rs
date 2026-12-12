use super::needs::listed_cases;
use super::queries::{Listing, compute_case_debts, compute_table_seat_view};
use super::{CasePhase, CaseRecord, CaseSnapshot, CaseTable, OpenDebt, Seams};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, DataMap, ProtocolName, RoleName, StateName, ViewKind, ViewPolicy,
};
use crate::seat::{
    ActiveSeat, Principal, SeatHolder, SeatId, SeatKey, SeatLabels, SeatPhase, SeatRecord,
    ViewCaseNode, compute_case_view, seat_eligible_for_case,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseDoc {
    pub id: CaseId,
    pub protocol: ProtocolName,
    pub parent: Option<CaseId>,
    pub scope: Option<String>,
    pub state: StateName,
    pub phase: CasePhase,
    pub data: DataMap,
}

impl From<&CaseSnapshot> for CaseDoc {
    fn from(snap: &CaseSnapshot) -> Self {
        Self {
            id: snap.id().clone(),
            protocol: snap.protocol().clone(),
            parent: snap.parent().cloned(),
            scope: snap.scope().map(str::to_owned),
            state: snap.state().clone(),
            phase: snap.phase(),
            data: snap.data().clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatDoc {
    pub id: SeatId,
    pub role: RoleName,
    pub binding: SeatKey,
    pub labels: SeatLabels,
    pub phase: SeatPhase,
    pub holder: SeatHolder,
}

impl From<&SeatRecord> for SeatDoc {
    fn from(seat: &SeatRecord) -> Self {
        Self {
            id: seat.id().clone(),
            role: seat.role().clone(),
            binding: seat.binding().clone(),
            labels: seat.labels().clone(),
            phase: seat.phase(),
            holder: seat.holder().clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitedCase {
    pub case: String,
    pub phase: Option<CasePhase>,
}

type Awaits = BTreeMap<CaseId, Vec<AwaitedCase>>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeatFilter {
    pub role: Option<RoleName>,
    pub eligible_for: Option<CaseId>,
}

#[derive(Debug, Clone)]
pub struct ReadSnapshot {
    table: CaseTable,
    visible: BTreeSet<CaseId>,
    awaits: Awaits,
    debts: BTreeMap<CaseId, Vec<OpenDebt>>,
    upto: u64,
    slot_queue: Vec<super::SlotEntry>,
}

impl ReadSnapshot {
    #[must_use]
    pub fn slot_queue(&self) -> &[super::SlotEntry] {
        &self.slot_queue
    }

    #[must_use]
    pub fn scope(&self) -> ReadScope<'_> {
        ReadScope {
            table: &self.table,
            visible: self.visible.clone(),
            awaits: self.awaits.clone(),
        }
    }

    #[must_use]
    pub fn debts(&self, case_id: &CaseId) -> &[OpenDebt] {
        self.debts.get(case_id).map_or(&[], Vec::as_slice)
    }

    #[must_use]
    pub const fn upto(&self) -> u64 {
        self.upto
    }
}

#[derive(Debug, Clone)]
pub struct ReadScope<'a> {
    table: &'a CaseTable,
    visible: BTreeSet<CaseId>,
    awaits: Awaits,
}

impl<'a> ReadScope<'a> {
    pub(super) fn new(
        table: &'a CaseTable,
        artifacts: &BTreeMap<CasesHash, CasesSpec>,
        principal: &Principal,
    ) -> Self {
        let visible = match principal {
            Principal::Seat(seat_id) => compute_table_seat_view(artifacts, table, seat_id)
                .map_or_default(|view| view.visible_cases().clone()),
            Principal::Case(case_id) => case_view(table, case_id),
            Principal::Installation => table.cases.keys().cloned().collect(),
        };
        let awaits = awaits_in_view(artifacts, table, &visible);
        Self {
            table,
            visible,
            awaits,
        }
    }

    pub(super) fn snapshot(
        &self,
        artifacts: &BTreeMap<CasesHash, CasesSpec>,
        upto: u64,
        (validators, evaluators): Seams<'_>,
    ) -> ReadSnapshot {
        let mut debts = BTreeMap::new();
        for id in &self.visible {
            let found = compute_case_debts(
                artifacts,
                self.table,
                (id, None, Listing::Owed),
                (validators, &mut *evaluators),
            );
            if !found.is_empty() {
                debts.insert(id.clone(), found);
            }
        }
        ReadSnapshot {
            table: self.table.clone(),
            visible: self.visible.clone(),
            awaits: self.awaits.clone(),
            debts,
            slot_queue: super::queue::compute(
                (artifacts, self.table),
                &self.visible,
                &mut super::needs::PeerEval::Check(validators, evaluators),
            ),
            upto,
        }
    }

    #[must_use]
    pub const fn visible(&self) -> &BTreeSet<CaseId> {
        &self.visible
    }

    #[must_use]
    pub fn case(&self, id: &CaseId) -> Option<CaseDoc> {
        let rec = self.record(id)?;
        Some(CaseDoc::from(&rec.snapshot))
    }

    #[must_use]
    pub fn awaits(&self, id: &CaseId) -> &[AwaitedCase] {
        self.awaits.get(id).map_or(&[], Vec::as_slice)
    }

    #[must_use]
    pub fn lineage(&self, id: &CaseId) -> Vec<CaseDoc> {
        let mut chain = Vec::new();
        let mut next = Some(id.clone());
        while let Some(doc) = next.as_ref().and_then(|cid| self.case(cid)) {
            next.clone_from(&doc.parent);
            chain.push(doc);
        }
        chain
    }

    #[must_use]
    pub fn seats(&self, filter: &SeatFilter) -> Vec<SeatDoc> {
        let cases = self.candidates(filter.eligible_for.as_ref());
        let eligible = |seat: ActiveSeat<'_>| {
            let wanted = filter.role.as_ref().is_none_or(|role| role == seat.role());
            wanted
                && cases
                    .iter()
                    .any(|rec| seat_eligible_for_case(seat, rec.seating()).is_some())
        };
        let active = self.table.seats.values().filter_map(SeatRecord::as_active);
        active
            .filter(|seat| eligible(*seat))
            .map(|seat| SeatDoc::from(seat.record()))
            .collect()
    }

    fn candidates(&self, eligible_for: Option<&CaseId>) -> Vec<&'a CaseRecord> {
        eligible_for.map_or_else(
            || {
                self.visible
                    .iter()
                    .filter_map(|id| self.record(id))
                    .collect()
            },
            |id| self.record(id).into_iter().collect(),
        )
    }

    fn record(&self, id: &CaseId) -> Option<&'a CaseRecord> {
        self.visible
            .contains(id)
            .then(|| self.table.cases.get(id))
            .flatten()
    }
}

fn awaits_in_view(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    visible: &BTreeSet<CaseId>,
) -> Awaits {
    let seen = |listed: &str| CaseId::new(listed).is_ok_and(|id| visible.contains(&id));
    let entry = |id: &CaseId| {
        let rec = table.cases.get(id)?;
        let listed = listed_cases(artifacts, table, rec);
        let awaited = listed.into_iter().filter_map(|awaited| {
            let ended = matches!(
                awaited.phase,
                Some(CasePhase::Closed | CasePhase::Cancelled)
            );
            if !seen(&awaited.case) {
                return Some(AwaitedCase {
                    phase: None,
                    ..awaited
                });
            }
            (!ended).then_some(awaited)
        });
        let awaited: Vec<AwaitedCase> = awaited.collect();
        (!awaited.is_empty()).then(|| (id.clone(), awaited))
    };
    visible.iter().filter_map(entry).collect()
}

fn case_view(table: &CaseTable, anchor: &CaseId) -> BTreeSet<CaseId> {
    let policy = ViewPolicy::new(ViewKind::Lineage);
    let nodes = table
        .cases
        .iter()
        .map(|(id, rec)| {
            let node = ViewCaseNode {
                seating: rec.seating(),
                protocol: &rec.snapshot.protocol,
                parent: rec.snapshot.parent.as_ref(),
                is_closed: rec.snapshot.phase == CasePhase::Closed,
                predecessor: None,
                policy,
            };
            (id.clone(), node)
        })
        .collect();
    compute_case_view(anchor, &nodes)
}
