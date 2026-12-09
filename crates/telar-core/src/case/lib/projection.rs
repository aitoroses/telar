use super::adoption::AdoptedVersion;
use super::brief::{SeatBrief, compute_seat_brief};
use super::delivery::{AckStatus, MessageMeta, record_message_and_queue_deliveries};
use super::inbox::{SeatMessage, compute_seat_messages};
use super::moves::apply_move;
use super::optional_steps::{OptionalStep, compute_seat_optional_steps};
use super::progress::compute_case_progress;
use super::queries::{
    Listing, OpenDebt, compute_case_debts, compute_seat_debts, compute_table_seat_view,
};
use super::reducer::{blind_roles, insert_open, open_rules};
use super::replay::{ReplayedWorld, load_stored_spec_artifacts};
use super::steps::{mutate_case_data, record_state_entry};
use super::wait_withdraw::ActiveWait;
use super::{
    CasePhase, CaseRecord, CaseSnapshot, CaseTable, DeliveryRule, ExactCheckArgs, PendingBound,
    ReplayError, StepMove, TrackedRule, WorldReducer,
};
use crate::protocol::{
    AckDecl, CaseId, CasesHash, CasesSpec, FactId, JsonInteger, ProtocolName, ValidatorRegistry,
};
use crate::seat::{SeatId, SeatPhase, SeatRecord, SeatView};
use crate::trail::{
    BoundResolutionKind, CaseUpcast, Entry, Fact, MessageOrigin, MissActionKind, Seq, StoredEntry,
    StoredRulesArtifact, StoredSpecArtifact,
};
use crate::world::{CheckEvaluator, SendOrigin, TimestampMs};
use std::collections::BTreeMap;

type ParentMap = BTreeMap<CaseId, (ProtocolName, Option<CaseId>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatTarget<'a> {
    Single(&'a SeatId),
    ActiveSeats,
}

#[derive(Debug, Clone)]
pub struct ActiveProjectionInputs {
    pub entries: Vec<StoredEntry>,
    pub spec_artifacts: Vec<StoredSpecArtifact>,
    pub rules_artifacts: Vec<StoredRulesArtifact>,
}

#[derive(Debug, Clone)]
pub struct SeatProjection {
    reducer: WorldReducer,
}

#[derive(Default)]
pub(super) struct TargetedSeatData {
    pub(super) debts: BTreeMap<SeatId, Vec<OpenDebt>>,
    pub(super) optional_steps: BTreeMap<SeatId, Vec<OptionalStep>>,
    pub(super) messages: BTreeMap<SeatId, Vec<SeatMessage>>,
    pub(super) views: BTreeMap<SeatId, SeatView>,
    pub(super) briefs: BTreeMap<SeatId, SeatBrief>,
}

impl SeatProjection {
    pub fn from_active_inputs(
        inputs: ActiveProjectionInputs,
        cached: Option<&BTreeMap<CasesHash, CasesSpec>>,
    ) -> Result<Self, ReplayError> {
        let mut red = WorldReducer::new();
        red.rules.load_stored(inputs.rules_artifacts)?;
        let mut parse = Vec::new();
        for art in inputs.spec_artifacts {
            if let Some(map) = cached
                && let Ok(h) = CasesHash::new(&art.cases_hash)
                && let Some(sp) = map.get(&h)
            {
                red.artifacts.insert(h, sp.clone());
            } else {
                parse.push(art);
            }
        }
        load_stored_spec_artifacts(&mut red, parse, &[])?;
        Ok(Self {
            reducer: run_entries(red, inputs.entries)?,
        })
    }

    #[must_use]
    pub fn build_world(
        &self,
        target: SeatTarget<'_>,
        (vals, eval): (&ValidatorRegistry, &mut dyn CheckEvaluator),
    ) -> ReplayedWorld {
        let (arts, tbl) = (&self.reducer.artifacts, &self.reducer.table);
        let (mut debts, mut prog) = (BTreeMap::new(), BTreeMap::new());
        for (cid, rec) in &tbl.cases {
            let open = rec.snapshot.phase == CasePhase::Open;
            if open || rec.messages.iter().any(|m| m.ack_status == AckStatus::Open) {
                let owed =
                    compute_case_debts(arts, tbl, (cid, None, Listing::Owed), (vals, &mut *eval));
                debts.insert(cid.clone(), owed);
            }
            if open && let Some(pr) = compute_case_progress(arts, tbl, cid, (vals, &mut *eval)) {
                prog.insert(cid.clone(), pr);
            }
        }
        let seats: Vec<SeatId> = match target {
            SeatTarget::Single(s) => tbl
                .seats
                .contains_key(s)
                .then(|| s.clone())
                .into_iter()
                .collect(),
            SeatTarget::ActiveSeats => tbl
                .seats
                .iter()
                .filter_map(|(i, r)| r.as_active().map(|_| i.clone()))
                .collect(),
        };
        let mut out = TargetedSeatData::default();
        for s in &seats {
            let sd = compute_seat_debts(arts, tbl, (s, Listing::Owed), (vals, &mut *eval));
            let so = compute_seat_optional_steps(arts, tbl, s, (vals, &mut *eval));
            out.debts.insert(s.clone(), sd);
            out.optional_steps.insert(s.clone(), so);
            out.messages
                .insert(s.clone(), compute_seat_messages(tbl, s));
            if let Some(v) = compute_table_seat_view(arts, tbl, s) {
                out.views.insert(s.clone(), v);
            }
            if let Some(b) = compute_seat_brief(arts, tbl, s, (vals, &mut *eval)) {
                out.briefs.insert(s.clone(), b);
            }
        }
        ReplayedWorld::from_seat_parts(&self.reducer, debts, prog, out)
    }
}

fn run_entries(mut red: WorldReducer, raw: Vec<StoredEntry>) -> Result<WorldReducer, ReplayError> {
    let (mut entries, mut finals) = (Vec::with_capacity(raw.len()), BTreeMap::new());
    for r in raw {
        let e = r.check()?;
        if let Fact::SpecAdopted { roster, slots, .. } = e.fact() {
            let cases = e.spec_version().clone();
            red.record_adoption(AdoptedVersion {
                cases,
                roster: roster.clone(),
            });
            red.set_slot_limits(slots.clone());
        } else if let Fact::RulesAdopted { rules } = e.fact() {
            red.rules.set_current_hash(rules)?;
        } else if let Fact::RoleAvailabilityChanged {
            role, available, ..
        } = e.fact()
        {
            red.table.role_availability.insert(role.clone(), *available);
        } else if let Fact::SeatBound {
            seat_id: s,
            role,
            binding,
            labels,
            holder,
            identity,
        } = e.fact()
        {
            let rec = SeatRecord::from_restored(
                (s.clone(), role.clone(), binding.clone(), labels.clone()),
                (holder.clone(), identity.clone(), SeatPhase::Active),
            );
            red.table.seats.insert(s.clone(), rec);
        } else if let Fact::SeatClosed { seat_id } = e.fact() {
            if let Some(s) = red.table.seats.get_mut(seat_id) {
                s.close();
            }
        } else {
            if let Fact::CaseOpened { case_id, .. } = e.fact() {
                finals.insert(case_id.clone(), e.spec_version().clone());
            } else if let Fact::CaseMoved { case_id, to, .. } = e.fact() {
                finals.insert(case_id.clone(), to.clone());
            }
            entries.push(e);
        }
    }
    let mut bld = Builder { red, finals };
    for e in &entries {
        bld.apply(e)?;
    }
    rebuild_lineages(&mut bld.red.table);
    Ok(bld.red)
}

struct Builder {
    red: WorldReducer,
    finals: BTreeMap<CaseId, CasesHash>,
}

impl Builder {
    fn spec(&self, h: &CasesHash, c: Option<&CaseId>) -> Option<&CasesSpec> {
        let a = &self.red.artifacts;
        a.get(h)
            .or_else(|| c.and_then(|id| a.get(self.finals.get(id)?)))
            .or_else(|| a.get(&self.red.adopted()?.cases))
    }

    fn apply(&mut self, e: &Entry) -> Result<(), ReplayError> {
        let (f, seq) = (e.fact(), e.seq().map_or(0, Seq::as_u64));
        if matches!(f, Fact::CaseOpened { .. }) {
            return self.open(e, seq);
        }
        if matches!(f, Fact::StepTaken { .. }) {
            return self.step(e, seq);
        }
        if let Fact::CaseDataRecorded {
            case_id: c,
            field: k,
            mode: m,
            value: v,
        } = f
        {
            if let Some(rec) = self.red.table.cases.get_mut(c) {
                mutate_case_data(c, &mut rec.snapshot.data, k, *m, v)?;
            }
        } else if matches!(f, Fact::MessageRecorded { .. }) {
            self.msg_recorded(e);
        } else if let Fact::CaseMoved {
            case_id: c,
            to,
            upcast,
            ..
        } = f
        {
            let sp = self.spec(to, Some(c)).cloned();
            if let Some(r) = self.red.table.cases.get_mut(c) {
                proj_move(r, to, upcast.as_ref(), sp.as_ref());
            }
            self.red.table.sync_open_acks(c);
        } else if let Fact::CaseCancelled {
            case_id: c, reason, ..
        } = f
        {
            if let Some(r) = self.red.table.cases.get_mut(c) {
                (r.snapshot.phase, r.snapshot.cancel_reason, r.active_wait) =
                    (CasePhase::Cancelled, Some(reason.as_str().to_owned()), None);
            }
        } else if let Some(c) = f.case_id() {
            let sp = self.spec(e.spec_version(), Some(c)).cloned();
            if let Some(r) = self.red.table.cases.get_mut(c)
                && !proj_rec_state(r, f)
            {
                proj_rec_msg(r, f, e.at(), sp.as_ref());
            }
            self.red.table.sync_open_acks(c);
        }
        Ok(())
    }

    fn open(&mut self, e: &Entry, seq: u64) -> Result<(), ReplayError> {
        let Fact::CaseOpened {
            case_id: c,
            protocol: p,
            parent: pa,
            for_role: fr,
            scope: sc,
            data: d,
            ..
        } = e.fact()
        else {
            return Ok(());
        };
        let sp = self.spec(e.spec_version(), Some(c)).ok_or_else(|| {
            ReplayError::MissingSpecArtifact {
                cases_hash: e.spec_version().as_str().to_owned(),
            }
        })?;
        let pr = sp
            .protocols()
            .get(p)
            .cloned()
            .ok_or_else(|| ReplayError::UnknownProtocol {
                protocol: p.as_str().to_owned(),
                cases_hash: sp.cases_hash().as_str().to_owned(),
            })?;
        let rules = open_rules(sp, &pr, e.fact())?;
        self.red.table.state_seq = seq.saturating_sub(1);
        let snap = CaseSnapshot {
            id: c.clone(),
            protocol: p.clone(),
            spec_version: e.spec_version().clone(),
            parent: pa.clone(),
            for_role: fr.clone(),
            scope: sc.clone(),
            state: pr.start.clone(),
            phase: CasePhase::Open,
            visit: JsonInteger::ONE,
            data: d.clone(),
            cancel_reason: None,
        };
        insert_open(&mut self.red.table, snap, &pr, rules, e.at());
        Ok(())
    }

    fn step(&mut self, e: &Entry, seq: u64) -> Result<(), ReplayError> {
        let Fact::StepTaken {
            case_id: c,
            step: s,
            from: fr,
            to,
            visit: v,
        } = e.fact()
        else {
            return Ok(());
        };
        let pr = self
            .red
            .table
            .cases
            .get(c)
            .and_then(|r| {
                self.spec(e.spec_version(), Some(c))?
                    .protocols()
                    .get(&r.snapshot.protocol)
            })
            .cloned();
        let st = pr.as_ref().and_then(|p| {
            (p.steps
                .iter()
                .find(|x| &x.name == s && &x.from == fr && &x.to == to))
            .or_else(|| p.steps.iter().find(|x| &x.name == s))
        });
        if let (Some(p), Some(st)) = (pr.as_ref(), st) {
            let mv = StepMove {
                step: s,
                from: fr,
                to,
                visit: *v,
            };
            self.red.table.state_seq = seq.saturating_sub(1);
            record_state_entry(&mut self.red.table, c, (p, st, &mv), e.at())?;
            self.red.table.pending_wait_clears.clear();
        } else if let Some(r) = self.red.table.cases.get_mut(c) {
            (r.snapshot.state, r.snapshot.visit, r.state_entered_at) = (to.clone(), *v, e.at());
            r.observations.clear();
            if fr != to {
                (r.state_entered_order, r.state_since) = (seq, e.at());
                r.spent_loops.clear();
            }
        }
        Ok(())
    }

    fn msg_recorded(&mut self, e: &Entry) {
        let Fact::MessageRecorded {
            case_id: c,
            origin,
            from_role: fr,
            to_role: tr,
            message_kind: mk,
            rendered: rd,
            ..
        } = e.fact()
        else {
            return;
        };
        let Some(sp) = self.spec(e.spec_version(), Some(c)).cloned() else {
            return;
        };
        let orig = match origin {
            MessageOrigin::StepEffect { step } => SendOrigin::Step { step: step.clone() },
            MessageOrigin::DirectSeat { from_seat } => SendOrigin::Seat {
                seat: from_seat.clone(),
                role: fr.clone().unwrap_or_else(|| tr.clone()),
            },
            MessageOrigin::System => SendOrigin::System,
        };
        let meta = MessageMeta {
            fact_id: e.id(),
            case_id: c,
            to_role: tr,
            message_kind: mk,
            rendered: rd,
            origin: &orig,
            at: e.at(),
        };
        record_message_and_queue_deliveries(&mut self.red.table, &sp, meta);
        self.red.table.pending_deliveries.clear();
    }
}

fn proj_move(r: &mut CaseRecord, to: &CasesHash, up: Option<&CaseUpcast>, sp: Option<&CasesSpec>) {
    if let Some(u) = up {
        r.snapshot.data = u.data.clone();
    }
    let Some((s, pr)) = sp.and_then(|s| Some((s, s.protocols().get(&r.snapshot.protocol)?))) else {
        r.snapshot.spec_version = to.clone();
        return;
    };
    apply_move(r, (s, pr));
    if r.rules.version.binds_blind_cases() {
        r.rules.case_bound_roles = blind_roles(s, &r.snapshot.protocol);
    }
    for (slot, sts) in &pr.slots {
        if sts.contains(&r.snapshot.state) {
            r.slot_visits.entry(slot.clone()).or_insert(1);
        }
    }
}

fn proj_rec_state(r: &mut CaseRecord, f: &Fact) -> bool {
    if let Fact::CheckObserved {
        check, args, ok, ..
    } = f
    {
        r.observations
            .insert((check.clone(), ExactCheckArgs(args.clone())), *ok);
    } else if let Fact::CaseWaitRecorded {
        by_seat: s,
        by_role: b,
        targets: t,
        reason: rs,
        ..
    } = f
    {
        r.active_wait = Some(ActiveWait {
            by_seat: s.clone(),
            by_role: b.clone(),
            targets: t.clone(),
            reason: rs.clone(),
        });
    } else if matches!(f, Fact::CaseWaitCleared { .. }) {
        r.active_wait = None;
    } else if let Fact::CaseClosed { state, .. } = f {
        (r.snapshot.phase, r.snapshot.state, r.active_wait) =
            (CasePhase::Closed, state.clone(), None);
    } else if let Fact::BoundLimitReached {
        bound: b,
        step: s,
        limit: l,
        owner_role: o,
        ..
    } = f
    {
        r.reached_bounds.insert(b.clone());
        r.pending_bound = Some(PendingBound {
            bound: b.clone(),
            step: s.clone(),
            limit: *l,
            owner_role: o.clone(),
        });
    } else if let Fact::BoundResolved { resolution, .. } = f {
        if let Some(pb) = r.pending_bound.take()
            && *resolution == BoundResolutionKind::Hold
        {
            r.locked_bounds.insert(pb.bound);
        }
    } else {
        return false;
    }
    true
}

const fn msg_id(f: &Fact) -> Option<&FactId> {
    if let Fact::MessageDelivered(d) = f {
        return Some(d.message());
    }
    if let Fact::MessageWithheld { message: m, .. }
    | Fact::MessageRead { message: m, .. }
    | Fact::MessageAcked { message: m, .. }
    | Fact::AckMissed { message: m, .. } = f
    {
        return Some(m);
    }
    None
}

fn proj_rec_msg(r: &mut CaseRecord, f: &Fact, at: TimestampMs, sp: Option<&CasesSpec>) {
    let Some(m) = msg_id(f).and_then(|id| r.messages.iter_mut().find(|x| &x.fact_id == id)) else {
        return;
    };
    if let Fact::MessageDelivered(d) = f {
        m.withheld_seats.remove(d.seat_id());
        m.delivered_seats.insert(d.seat_id().clone());
        if m.ack_status == AckStatus::Withheld {
            (m.ack_status, m.deadline_base_at) = (AckStatus::Open, at);
        }
    } else if let Fact::MessageWithheld { seat_id: s, .. } = f {
        m.withheld_from.insert(s.clone());
        m.withheld_seats.insert(s.clone());
        let set = matches!(
            r.rules.version.delivery_rule(),
            DeliveryRule::Tracked(TrackedRule {
                withheld_owes_no_receipt: true,
                ..
            })
        );
        if set && m.ack_status == AckStatus::Open && m.delivered_seats.is_empty() {
            m.ack_status = AckStatus::Withheld;
        }
    } else if let Fact::MessageRead { seat_id: s, .. } = f {
        m.read_seats.insert(s.clone());
        let ack = sp.map(|x| x.effective_ack(&r.snapshot.protocol, &m.message_kind));
        if matches!(ack, Some(AckDecl::Read { .. })) && m.ack_status == AckStatus::Open {
            m.ack_status = AckStatus::Met;
        }
    } else if matches!(f, Fact::MessageAcked { .. }) {
        m.ack_status = AckStatus::Met;
    } else if let Fact::AckMissed {
        attempt, action, ..
    } = f
    {
        m.deadline_base_at = at;
        if *action == MissActionKind::Redeliver
            && let Some(n) = attempt.next()
        {
            m.current_attempt = n;
        } else {
            m.ack_status = AckStatus::Exhausted;
        }
    }
}

fn rebuild_lineages(tbl: &mut CaseTable) {
    let meta: ParentMap = tbl
        .cases
        .iter()
        .map(|(c, r)| {
            (
                c.clone(),
                (r.snapshot.protocol.clone(), r.snapshot.parent.clone()),
            )
        })
        .collect();
    for (c, (_, p)) in &meta {
        if let Some(pr) = p.as_ref().and_then(|pid| tbl.cases.get_mut(pid)) {
            pr.children.insert(c.clone());
        }
    }
    for (c, r) in &mut tbl.cases {
        let mut cur = Some(c);
        r.lineage.clear();
        for _ in 0..=meta.len() {
            let Some((id, (prt, par))) = cur.and_then(|i| Some((i, meta.get(i)?))) else {
                break;
            };
            r.lineage.push((prt.clone(), id.clone()));
            cur = par.as_ref();
        }
    }
}
