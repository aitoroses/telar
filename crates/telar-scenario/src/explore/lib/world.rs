use super::bank::Bank;
use crate::plugin::{PluginHost, StdioSendGate};
use crate::runner::RunEvaluators;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use telar_core::case::{
    CasePhase, CaseSnapshot, DebtSubject, Engine, EngineError, OpenDebt, ReceiptKind,
};
use telar_core::protocol::{
    CaseId, CasesSpec, DataMap, NamespacedName, RoleName, ValidatorRegistry,
};
use telar_core::seat::{SeatBinding, SeatId, SeatLabels};
use telar_core::trail::{FactId, MemoryTrailStore};
use telar_core::world::{EvaluatorRegistry, GateError, ManualClock, SendGate, TimestampMs};

type GateResult = Result<Option<Box<dyn SendGate>>, GateError>;

pub(super) type Eng = Engine<MemoryTrailStore, ManualClock>;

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
    pub protocol: String,
    pub state: String,
    pub role: String,
    pub shape: String,
}

pub(super) struct Seams {
    pub validators: fn() -> ValidatorRegistry,
    pub evaluators: fn() -> EvaluatorRegistry,
    pub host: Rc<RefCell<PluginHost>>,
}

impl Seams {
    pub(super) fn open(
        &self,
        trail: &MemoryTrailStore,
        now: TimestampMs,
    ) -> Result<Eng, EngineError> {
        let host = Rc::clone(&self.host);
        let gate = move |hook: Option<&NamespacedName>| -> GateResult {
            let Some(hook) = hook else {
                return Ok(None);
            };
            let gate: Box<dyn SendGate> = Box::new(StdioSendGate::from_host(hook.clone(), host)?);
            Ok(Some(gate))
        };
        let evaluators = RunEvaluators::new((self.evaluators)(), Rc::clone(&self.host));
        Engine::open_existing(
            trail.clone(),
            ManualClock::new(now),
            (self.validators)(),
            (Box::new(evaluators), gate),
        )
    }
}

impl Action {
    fn answers_alike(&self, other: &Self) -> bool {
        let (
            Self::Answer {
                case,
                message,
                payload,
                ..
            },
            Self::Answer {
                case: c,
                message: m,
                payload: p,
                ..
            },
        ) = (self, other)
        else {
            return false;
        };
        (case, message, payload) == (c, m, p)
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
            .bind_seat_with_labels(role, SeatBinding::Case { case_id: case }, labels)
            .map(drop),
    }
}

pub(super) const fn is_open(snapshot: &CaseSnapshot) -> bool {
    matches!(
        snapshot.phase(),
        CasePhase::Open | CasePhase::FinalPendingEffects
    )
}

fn active_seats(eng: &Eng) -> Vec<SeatId> {
    let seats = eng.seats().iter();
    seats
        .filter(|(_, rec)| rec.as_active().is_some())
        .map(|(id, _)| id.clone())
        .collect()
}

fn shown_debts(eng: &Eng) -> Vec<(SeatId, OpenDebt)> {
    let seats = active_seats(eng).into_iter();
    seats
        .flat_map(|s| eng.seat_debts(&s).into_iter().map(move |d| (s.clone(), d)))
        .collect()
}

pub(super) fn actions(eng: &Eng, bank: &Bank, now: TimestampMs) -> (Vec<Action>, BTreeSet<Gap>) {
    let (mut out, gaps) = answers(eng, bank);
    if let Some(due) = eng.next_deadline() {
        let to = due.checked_add_ms(1).map_or(due, |next| next.max(now));
        out.push(Action::Clock { to });
    }
    for receipt in eng.open_receipts() {
        if let (ReceiptKind::Read, Some(seat)) = (receipt.kind(), receipt.delivered_seats().first())
        {
            out.push(Action::Read {
                case: receipt.case_id().clone(),
                seat: seat.clone(),
                message: receipt.message().clone(),
            });
        }
    }
    (out, gaps)
}

fn answers(eng: &Eng, bank: &Bank) -> (Vec<Action>, BTreeSet<Gap>) {
    let (mut out, mut gaps) = (Vec::<Action>::new(), BTreeSet::new());
    for (seat, debt) in shown_debts(eng) {
        let Some(snapshot) = eng.snapshot(debt.case_id()) else {
            continue;
        };
        let payloads = bank.payloads(snapshot, &debt);
        if payloads.is_empty() {
            gaps.insert(Gap {
                protocol: snapshot.protocol().to_string(),
                state: snapshot.state().to_string(),
                role: debt.role().to_string(),
                shape: debt.shape().as_str().to_owned(),
            });
        }
        let message = match debt.subject() {
            DebtSubject::State => None,
            DebtSubject::Message(id) => Some(id.clone()),
        };
        for payload in payloads {
            let answer = Action::Answer {
                case: debt.case_id().clone(),
                seat: seat.clone(),
                message: message.clone(),
                payload,
            };
            if !out.iter().any(|known| known.answers_alike(&answer)) {
                out.push(answer);
            }
        }
    }
    (out, gaps)
}

pub(super) fn seatings(eng: &Eng, spec: &CasesSpec) -> Vec<Action> {
    let covered: Vec<OpenDebt> = shown_debts(eng).into_iter().map(|(_, d)| d).collect();
    let mut out = Vec::new();
    for (case, snapshot) in eng.snapshots().iter().filter(|(_, s)| is_open(s)) {
        for debt in eng.debts(case) {
            let same = |d: &OpenDebt| {
                d.case_id() == debt.case_id()
                    && d.role() == debt.role()
                    && d.subject() == debt.subject()
            };
            if debt.subject() != &DebtSubject::State || covered.iter().any(same) {
                continue;
            }
            let seat = Action::Seat {
                case: case.clone(),
                role: debt.role().clone(),
                labels: step_labels(spec, snapshot, debt.role()),
            };
            if !out.contains(&seat) {
                out.push(seat);
            }
        }
    }
    out
}

fn step_labels(spec: &CasesSpec, snapshot: &CaseSnapshot, role: &RoleName) -> SeatLabels {
    let Some(proto) = spec.protocols().get(snapshot.protocol()) else {
        return SeatLabels::new();
    };
    let steps = proto.steps.iter().filter(|s| s.from == *snapshot.state());
    let needs: Vec<_> = steps
        .flat_map(|s| s.answer_needs())
        .filter(|(roles, _, _)| roles.contains(role))
        .collect();
    if needs.iter().any(|(_, _, label)| label.is_none()) {
        return SeatLabels::new();
    }
    let label = needs.into_iter().find_map(|(_, _, label)| label);
    let pair = label.and_then(|l| l.values().first().map(|v| (l.key().clone(), v.clone())));
    pair.into_iter().collect()
}

pub(super) fn stranded(eng: &Eng) -> Vec<CaseSnapshot> {
    let snapshots = eng.snapshots();
    let receipts = eng.open_receipts();
    let paid: BTreeSet<CaseId> = shown_debts(eng)
        .into_iter()
        .map(|(_, d)| d.case_id().clone())
        .collect();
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
        !(paid.contains(id) || child || receipt || !eng.case_awaited_checks(id).is_empty())
    };
    open.filter(stuck).cloned().collect()
}
