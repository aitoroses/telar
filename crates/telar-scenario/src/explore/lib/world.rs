use super::bank::Bank;
use crate::plugin::{PluginHost, StdioSendGate};
use crate::runner::RunEvaluators;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use telar_core::case::{
    AnswerNeed, CasePhase, CaseSnapshot, DebtSubject, Engine, EngineError, OpenDebt, ReceiptKind,
};
use telar_core::protocol::{
    CaseId, CasesSpec, DataMap, NamespacedName, ProtocolName, RoleName, StateName,
    ValidatorRegistry,
};
use telar_core::seat::{SeatId, SeatKey, SeatLabels};
use telar_core::trail::{FactId, MemoryTrailStore};
use telar_core::world::{
    CheckEvaluator, EvaluatorRegistry, GateError, ManualClock, SendGate, TimestampMs,
};

type GateResult = Result<Option<Box<dyn SendGate>>, GateError>;

pub(super) type Eng = Engine<MemoryTrailStore, ManualClock>;
pub(super) type Shown = [(SeatId, OpenDebt)];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Action {
    Answer {
        case: CaseId,
        seat: SeatId,
        message: Option<FactId>,
        payload: DataMap,
    },
    Clock {
        to: TimestampMs,
    },
    Read {
        case: CaseId,
        seat: SeatId,
        message: FactId,
    },
    Seat {
        case: CaseId,
        role: RoleName,
        labels: SeatLabels,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Gap {
    pub protocol: ProtocolName,
    pub state: StateName,
    pub role: RoleName,
    pub shape: String,
    pub variant: Option<String>,
}

impl Gap {
    fn new(snapshot: &CaseSnapshot, debt: &OpenDebt, variant: Option<String>) -> Self {
        Self {
            protocol: snapshot.protocol().clone(),
            state: snapshot.state().clone(),
            role: debt.role().clone(),
            shape: debt.shape().as_str().to_owned(),
            variant,
        }
    }
}

pub(super) struct Seams {
    pub validators: fn() -> ValidatorRegistry,
    pub evaluators: fn() -> EvaluatorRegistry,
    pub host: Rc<RefCell<PluginHost>>,
    pub known: Vec<CasesSpec>,
}

impl Seams {
    fn gate(&self) -> impl FnOnce(Option<&NamespacedName>) -> GateResult {
        let host = Rc::clone(&self.host);
        move |hook: Option<&NamespacedName>| -> GateResult {
            let Some(hook) = hook else {
                return Ok(None);
            };
            let gate: Box<dyn SendGate> = Box::new(StdioSendGate::from_host(hook.clone(), host)?);
            Ok(Some(gate))
        }
    }

    fn evaluators(&self) -> Box<dyn CheckEvaluator> {
        Box::new(RunEvaluators::new(
            (self.evaluators)(),
            Rc::clone(&self.host),
        ))
    }

    pub(super) fn open(
        &self,
        trail: &MemoryTrailStore,
        now: TimestampMs,
    ) -> Result<Eng, EngineError> {
        Engine::open_existing_with_specs(
            trail.clone(),
            ManualClock::new(now),
            (self.validators)(),
            &self.known,
            (self.evaluators(), self.gate()),
        )
    }

    pub(super) fn fork(&self, base: &Eng, now: TimestampMs) -> Result<Eng, EngineError> {
        self.fork_onto(base, base.store(), now)
    }

    fn fork_onto(
        &self,
        base: &Eng,
        trail: &MemoryTrailStore,
        now: TimestampMs,
    ) -> Result<Eng, EngineError> {
        let seams = (self.evaluators(), self.gate());
        let clock = ManualClock::new(now);
        base.fork_with_store(trail.clone(), clock, (self.validators)(), seams)
    }

    pub(super) fn refold(
        &self,
        base: &Eng,
        trail: &MemoryTrailStore,
        now: TimestampMs,
    ) -> Result<Eng, EngineError> {
        let mut eng = self.fork_onto(base, trail, now)?;
        eng.sync_from_store(&self.known, self.gate())?;
        Ok(eng)
    }
}

pub(super) fn apply(eng: &mut Eng, action: &Action) -> Result<(), EngineError> {
    match action.clone() {
        Action::Answer {
            case,
            seat,
            message,
            payload,
        } => {
            let subject = message.map_or(DebtSubject::State, DebtSubject::Message);
            let admitted = eng.admit_answer(&case, &seat, subject, &payload)?;
            eng.submit_answer(&seat, admitted).map(drop)
        }
        Action::Clock { to } => {
            eng.clock_mut().set(to);
            eng.advance_clock().map(drop)
        }
        Action::Read {
            case,
            seat,
            message,
        } => eng.record_read(&case, &seat, &message).map(drop),
        Action::Seat { case, role, labels } => eng
            .bind_seat_with_labels(role, SeatKey::Case { case_id: case }, labels)
            .map(drop),
    }
}

pub(super) const fn is_open(snapshot: &CaseSnapshot) -> bool {
    matches!(
        snapshot.phase(),
        CasePhase::Open | CasePhase::FinalPendingEffects
    )
}

pub(super) fn shown_debts(eng: &Eng) -> Vec<(SeatId, OpenDebt)> {
    let active = eng
        .seats()
        .iter()
        .filter(|(_, rec)| rec.as_active().is_some());
    let debts = active.flat_map(|(s, _)| eng.seat_debts(s).into_iter().map(|d| (s.clone(), d)));
    debts.collect()
}

pub(super) fn actions(
    (eng, shown): (&Eng, &Shown),
    bank: &Bank,
    now: TimestampMs,
) -> (Vec<Action>, BTreeSet<Gap>) {
    let (mut out, gaps) = answers((eng, shown), bank);
    if let Some(due) = eng.next_deadline() {
        let to = due.checked_add_ms(1).map_or(due, |next| next.max(now));
        out.push(Action::Clock { to });
    }
    for receipt in eng.open_receipts() {
        if receipt.kind() != ReceiptKind::Read {
            continue;
        }
        out.extend(receipt.delivered_seats().iter().map(|seat| Action::Read {
            case: receipt.case_id().clone(),
            seat: seat.clone(),
            message: receipt.message().clone(),
        }));
    }
    (out, gaps)
}

fn answers((eng, shown): (&Eng, &Shown), bank: &Bank) -> (Vec<Action>, BTreeSet<Gap>) {
    let (mut out, mut gaps) = (Vec::new(), BTreeSet::new());
    for (seat, debt) in shown {
        let Some(snapshot) = eng.snapshot(debt.case_id()) else {
            continue;
        };
        let message = match debt.subject() {
            DebtSubject::State => None,
            DebtSubject::Message(id) => Some(id.clone()),
        };
        for (variant, payloads) in bank.variants(eng.cases_spec(), snapshot, debt) {
            if payloads.is_empty() {
                gaps.insert(Gap::new(snapshot, debt, variant));
            }
            out.extend(payloads.into_iter().map(|payload| Action::Answer {
                case: debt.case_id().clone(),
                seat: seat.clone(),
                message: message.clone(),
                payload,
            }));
        }
    }
    out.dedup();
    (out, gaps)
}

fn covers(
    seat_debt: &OpenDebt,
    case: &CaseId,
    need: &AnswerNeed,
    variant: Option<&String>,
) -> bool {
    let same = seat_debt.case_id() == case
        && seat_debt.role() == need.role()
        && seat_debt.subject() == &DebtSubject::State;
    let pays = match (seat_debt.variants(), variant) {
        (None, _) => true,
        (Some(paid), Some(v)) => paid.contains(v),
        (Some(_), None) => false,
    };
    same && pays
}

pub(super) fn seatings(eng: &Eng) -> Vec<Action> {
    let shown: Vec<OpenDebt> = shown_debts(eng).into_iter().map(|(_, d)| d).collect();
    let mut out = Vec::new();
    for (case, _) in eng.snapshots().iter().filter(|(_, s)| is_open(s)) {
        for need in eng.payable_answer_needs(case) {
            let variants: Vec<Option<&String>> = need
                .variants()
                .map_or_else(|| vec![None], |vs| vs.iter().map(Some).collect());
            let uncovered = variants
                .into_iter()
                .any(|v| !shown.iter().any(|d| covers(d, case, &need, v)));
            let seat = Action::Seat {
                case: case.clone(),
                role: need.role().clone(),
                labels: need.labels().clone(),
            };
            if uncovered && !out.contains(&seat) {
                out.push(seat);
            }
        }
    }
    out
}

pub(super) fn stranded((eng, shown): (&Eng, &Shown)) -> Vec<CaseSnapshot> {
    let snapshots = eng.snapshots();
    let receipts = eng.open_receipts();
    let paid: BTreeSet<&CaseId> = shown.iter().map(|(_, d)| d.case_id()).collect();
    let open = snapshots.values().filter(|s| is_open(s));
    let stuck = |s: &&CaseSnapshot| {
        let id = s.id();
        let child = snapshots
            .values()
            .any(|c| c.parent() == Some(id) && is_open(c));
        let receipt = receipts.iter().filter(|r| r.case_id() == id).any(|r| {
            r.deadline_at().is_some()
                || (r.kind() == ReceiptKind::Read && !r.delivered_seats().is_empty())
        });
        let sends = !eng.message_moves(id).is_empty();
        let awaits = !eng.case_awaited_checks(id).is_empty();
        !(paid.contains(id) || child || receipt || sends || awaits)
    };
    open.filter(stuck).cloned().collect()
}
