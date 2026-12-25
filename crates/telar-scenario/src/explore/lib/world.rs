use super::bank::Bank;
use crate::plugin::{PluginHost, StdioSendGate};
use crate::runner::RunEvaluators;
use core::cmp::Ordering;
use core::fmt;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;
use telar_core::case::{
    ActiveWait, AnswerNeed, AwaitedCheck, CaseGateContext, CasePhase, CaseSnapshot, DebtSubject,
    Engine, EngineError, MessageMove, NeedStatus, OpenDebt, OpenReceipt, ReceiptKind,
    SeatProjection, case_unseated_debts,
};
use telar_core::protocol::{
    ArgValue, CaseField, CaseId, CasesSpec, CheckId, DataMap, ExactJson, NamespacedName, NeedSpec,
    ProtocolName, RoleBinding, RoleName, StateName, StepName, ValidatorRegistry, cmp_data_map,
};
use telar_core::seat::{SeatId, SeatKey, SeatLabels};
use telar_core::trail::{FactId, MemoryTrailStore, TrailStore, WaitTarget};
use telar_core::world::{
    CheckEvaluator, Clock, EvaluatorRegistry, GateError, ManualClock, SendGate, TimestampMs,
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
        self.refold(base, base.store(), now)
    }

    pub(super) fn refold(
        &self,
        base: &Eng,
        trail: &MemoryTrailStore,
        now: TimestampMs,
    ) -> Result<Eng, EngineError> {
        let seams = (self.evaluators(), self.gate());
        let clock = ManualClock::new(now);
        let validators = (self.validators)();
        let known = base.store().iter_entries().len();
        let suffix = trail.iter_entries().skip(known).cloned().collect();
        base.fork((suffix, &self.known), clock, validators, seams)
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

type CaseStrandedParts = (BTreeSet<CaseId>, Vec<(SeatId, OpenDebt)>, Vec<OpenReceipt>);

pub trait StrandedSource {
    fn shown_debts(&self) -> Vec<(SeatId, OpenDebt)>;
    fn snapshots(&self) -> BTreeMap<CaseId, CaseSnapshot>;
    fn snapshot(&self, cid: &CaseId) -> Option<CaseSnapshot> {
        self.snapshots().remove(cid)
    }
    fn case_stranded_parts(&self, cid: &CaseId) -> CaseStrandedParts {
        let (mut s, mut d, mut r) = (self.snapshots(), self.shown_debts(), self.open_receipts());
        s.retain(|_, v| v.parent() == Some(cid));
        d.retain(|(_, x)| x.case_id() == cid);
        r.retain(|x| x.case_id() == cid);
        (s.into_keys().collect(), d, r)
    }
    fn case_seatable_debts(&self, cid: &CaseId) -> Vec<OpenDebt>;
    fn debt_spent_steps(&self, debt: &OpenDebt) -> Option<Vec<StepName>>;
    fn open_receipts(&self) -> Vec<OpenReceipt>;
    fn message_moves(&self, cid: &CaseId) -> Vec<MessageMove>;
    fn case_awaited_checks(&self, cid: &CaseId) -> Vec<AwaitedCheck>;
    fn awaited_cases(&self, cid: &CaseId) -> BTreeSet<CaseId>;
    fn case_check_outcome(&self, cid: &CaseId, check: &CheckId, args: &DataMap) -> Option<bool>;
    fn case_gate_context(&self, cid: &CaseId) -> CaseGateContext<'_>;
}

impl<S: TrailStore, C: Clock> StrandedSource for Engine<S, C> {
    fn shown_debts(&self) -> Vec<(SeatId, OpenDebt)> {
        self.seats()
            .iter()
            .filter(|(_, r)| r.as_active().is_some())
            .flat_map(|(s, _)| self.seat_answerable(s).into_iter().map(|d| (s.clone(), d)))
            .collect()
    }
    fn snapshots(&self) -> BTreeMap<CaseId, CaseSnapshot> {
        Self::snapshots(self)
    }
    fn snapshot(&self, cid: &CaseId) -> Option<CaseSnapshot> {
        Self::snapshot(self, cid).cloned()
    }
    fn case_stranded_parts(&self, cid: &CaseId) -> CaseStrandedParts {
        let ch = self.case_children(cid).cloned().unwrap_or_default();
        let (ds, rs) = (self.case_seat_answerable(cid), self.case_open_receipts(cid));
        (ch, ds, rs)
    }
    fn case_seatable_debts(&self, cid: &CaseId) -> Vec<OpenDebt> {
        let unseated = case_unseated_debts(self, cid);
        unseated
            .into_iter()
            .filter_map(|(debt, key)| key.is_ok().then_some(debt))
            .collect()
    }
    fn debt_spent_steps(&self, debt: &OpenDebt) -> Option<Vec<StepName>> {
        Self::debt_spent_steps(self, debt)
    }
    fn open_receipts(&self) -> Vec<OpenReceipt> {
        Self::open_receipts(self)
    }
    fn message_moves(&self, cid: &CaseId) -> Vec<MessageMove> {
        Self::message_moves(self, cid)
    }
    fn case_awaited_checks(&self, cid: &CaseId) -> Vec<AwaitedCheck> {
        Self::case_awaited_checks(self, cid)
    }
    fn awaited_cases(&self, cid: &CaseId) -> BTreeSet<CaseId> {
        Self::awaited_cases(self, cid)
    }
    fn case_check_outcome(&self, cid: &CaseId, check: &CheckId, args: &DataMap) -> Option<bool> {
        Self::case_check_outcome(self, cid, check, args)
    }
    fn case_gate_context(&self, cid: &CaseId) -> CaseGateContext<'_> {
        (
            Self::active_wait(self, cid),
            Self::spec_for_case(self, cid),
            Self::next_steps(self, cid),
        )
    }
}

pub struct ProjectedStranded<'a> {
    projection: &'a SeatProjection,
    bindings: BTreeMap<RoleName, RoleBinding>,
    validators: &'a ValidatorRegistry,
    evaluators: RefCell<&'a mut dyn CheckEvaluator>,
}

impl fmt::Debug for ProjectedStranded<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectedStranded").finish_non_exhaustive()
    }
}

impl<'a> ProjectedStranded<'a> {
    #[must_use]
    pub fn new(
        projection: &'a SeatProjection,
        validators: &'a ValidatorRegistry,
        evaluators: &'a mut dyn CheckEvaluator,
    ) -> Self {
        Self {
            projection,
            bindings: BTreeMap::new(),
            validators,
            evaluators: RefCell::new(evaluators),
        }
    }

    #[must_use]
    pub fn with_role_bindings(mut self, bindings: BTreeMap<RoleName, RoleBinding>) -> Self {
        self.bindings = bindings;
        self
    }
}

impl StrandedSource for ProjectedStranded<'_> {
    fn shown_debts(&self) -> Vec<(SeatId, OpenDebt)> {
        let mut e = self.evaluators.borrow_mut();
        self.projection.shown_debts((self.validators, &mut **e))
    }
    fn snapshots(&self) -> BTreeMap<CaseId, CaseSnapshot> {
        self.projection.snapshots()
    }
    fn case_seatable_debts(&self, cid: &CaseId) -> Vec<OpenDebt> {
        let mut e = self.evaluators.borrow_mut();
        let (proj, bindings) = (self.projection, &self.bindings);
        let unseated = proj.case_unseated_debts(cid, bindings, (self.validators, &mut **e));
        unseated
            .into_iter()
            .filter_map(|(debt, key)| key.is_ok().then_some(debt))
            .collect()
    }
    fn debt_spent_steps(&self, debt: &OpenDebt) -> Option<Vec<StepName>> {
        self.projection.debt_spent_steps(debt)
    }
    fn open_receipts(&self) -> Vec<OpenReceipt> {
        self.projection.open_receipts()
    }
    fn message_moves(&self, cid: &CaseId) -> Vec<MessageMove> {
        let mut e = self.evaluators.borrow_mut();
        self.projection
            .message_moves(cid, (self.validators, &mut **e))
    }
    fn case_awaited_checks(&self, cid: &CaseId) -> Vec<AwaitedCheck> {
        let mut e = self.evaluators.borrow_mut();
        self.projection
            .case_awaited_checks(cid, (self.validators, &mut **e))
    }
    fn awaited_cases(&self, cid: &CaseId) -> BTreeSet<CaseId> {
        let mut e = self.evaluators.borrow_mut();
        self.projection
            .awaited_cases(cid, (self.validators, &mut **e))
    }
    fn case_check_outcome(&self, cid: &CaseId, check: &CheckId, args: &DataMap) -> Option<bool> {
        self.projection.case_check_outcome(cid, check, args)
    }
    fn case_gate_context(&self, cid: &CaseId) -> CaseGateContext<'_> {
        let mut e = self.evaluators.borrow_mut();
        self.projection
            .case_gate_context(cid, (self.validators, &mut **e))
    }
}

pub(super) fn shown_debts<T: StrandedSource>(eng: &T) -> Vec<(SeatId, OpenDebt)> {
    eng.shown_debts()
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
    for (case, _) in eng.iter_snapshots().filter(|(_, s)| is_open(s)) {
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

type Awaiting<'a> = BTreeMap<&'a CaseId, BTreeSet<CaseId>>;

pub type SpentSteps = BTreeSet<(StepName, RoleName)>;

pub fn stranded_case<T: StrandedSource>(
    eng: &T,
    cid: &CaseId,
    unobs: impl Fn(&AwaitedCheck) -> bool,
) -> Option<SpentSteps> {
    if !eng.snapshot(cid).is_some_and(|s| is_open(&s)) {
        return None;
    }
    let (mut deps, mut live, mut sp) = (BTreeMap::new(), BTreeSet::new(), SpentSteps::new());
    let (mut seen, mut q) = (BTreeSet::new(), VecDeque::from([cid.clone()]));
    while let Some(id) = q.pop_front() {
        let Some(snap) = seen.insert(id.clone()).then(|| eng.snapshot(&id)).flatten() else {
            continue;
        };
        let open = is_open(&snap);
        let br = open && case_has_broken_gate(eng, &snap, &unobs);
        let (children, debts, receipts) = eng.case_stranded_parts(&id);
        if open && !br {
            let aw = eng.awaited_cases(&id);
            let mut ch: Vec<_> = children.into_iter().collect();
            ch.retain(|c| eng.snapshot(c).is_some_and(|s| is_open(&s)));
            q.extend(aw.iter().chain(&ch).cloned());
            deps.insert(id.clone(), (aw, ch));
        }
        let rd = |r: &OpenReceipt| r.kind() == ReceiptKind::Read && !r.delivered_seats().is_empty();
        let rec = receipts.iter().any(|r| r.deadline_at().is_some() || rd(r));
        let cs = eng.case_awaited_checks(&id);
        let chk = !br && cs.iter().any(|c| !c.advisory() && !unobs(c));
        let mut ok = rec || (open && (!eng.message_moves(&id).is_empty() || chk));
        let seated = debts.into_iter().map(|(_, d)| d);
        let held = seated.chain(eng.case_seatable_debts(&id));
        for d in held.filter(|d| !(d.is_optional() && br)) {
            match eng.debt_spent_steps(&d) {
                None => ok = true,
                Some(xs) if &id == cid => sp.extend(xs.into_iter().map(|s| (s, d.role().clone()))),
                Some(_) => {}
            }
        }
        if ok {
            live.insert(id);
        }
    }
    while let Some((id, _)) = deps.iter().find(|(id, (aw, ch))| {
        let ok = |c: &CaseId| deps.get(c).is_none_or(|(a, _)| a.is_empty()) || live.contains(c);
        !live.contains(*id) && (ch.iter().any(ok) || aw.iter().any(|c| live.contains(c)))
    }) {
        live.insert(id.clone());
    }
    (!live.contains(cid)).then_some(sp)
}

pub fn stranded_cases<T: StrandedSource>(
    engine: &T,
    unobservable: impl Fn(&AwaitedCheck) -> bool,
) -> Vec<(CaseSnapshot, SpentSteps)> {
    let snaps = engine.snapshots();
    let broken: BTreeSet<CaseId> = snaps
        .values()
        .filter(|s| is_open(s) && case_has_broken_gate(engine, s, &unobservable))
        .map(|s| s.id().clone())
        .collect();
    let mut held: Vec<CaseId> = Vec::new();
    let mut spent: BTreeMap<CaseId, SpentSteps> = BTreeMap::new();
    let seatable = snaps.keys().flat_map(|cid| engine.case_seatable_debts(cid));
    let debts = shown_debts(engine).into_iter().map(|(_, debt)| debt);
    for debt in debts.chain(seatable) {
        if debt.is_optional() && broken.contains(debt.case_id()) {
            continue;
        }
        let Some(steps) = engine.debt_spent_steps(&debt) else {
            held.push(debt.case_id().clone());
            continue;
        };
        let role = debt.role();
        let by_case = spent.entry(debt.case_id().clone()).or_default();
        by_case.extend(steps.into_iter().map(|step| (step, role.clone())));
    }
    let stuck = stranded((engine, held.iter().collect()), unobservable).into_iter();
    stuck
        .map(|case| {
            let steps = spent.remove(case.id()).unwrap_or_default();
            (case, steps)
        })
        .collect()
}

pub(super) fn stranded<T: StrandedSource>(
    (eng, shown): (&T, Vec<&CaseId>),
    unobservable: impl Fn(&AwaitedCheck) -> bool,
) -> Vec<CaseSnapshot> {
    let snapshots = eng.snapshots();
    let receipts = eng.open_receipts();
    let open: Vec<&CaseSnapshot> = snapshots.values().filter(|s| is_open(s)).collect();
    let ids = || open.iter().map(|s| s.id());
    let broken: BTreeSet<&CaseId> = open
        .iter()
        .filter(|s| case_has_broken_gate(eng, s, &unobservable))
        .map(|s| s.id())
        .collect();
    let held = receipts.iter().filter(|r| {
        r.deadline_at().is_some()
            || (r.kind() == ReceiptKind::Read && !r.delivered_seats().is_empty())
    });
    let held = held.map(OpenReceipt::case_id).chain(shown);
    let alone = |id: &&CaseId| {
        !eng.message_moves(id).is_empty()
            || (!broken.contains(*id)
                && eng
                    .case_awaited_checks(id)
                    .iter()
                    .any(|c| !c.advisory() && !unobservable(c)))
    };
    let mut live: BTreeSet<&CaseId> = held.chain(ids().filter(alone)).collect();
    let awaiting: Awaiting<'_> = open
        .iter()
        .filter(|s| !broken.contains(s.id()))
        .map(|s| (s, eng.awaited_cases(s.id())))
        .filter(|(_, cases)| !cases.is_empty())
        .map(|(s, cases)| (s.id(), cases))
        .collect();
    while let Some(case) = open.iter().find(|s| {
        !live.contains(s.id())
            && !broken.contains(s.id())
            && lent_a_move(s, &open, (&awaiting, &live))
    }) {
        live.insert(case.id());
    }
    open.into_iter()
        .filter(|s| !live.contains(s.id()))
        .cloned()
        .collect()
}

fn resolve_check_args(
    args: &BTreeMap<String, ArgValue>,
    case_id: &CaseId,
    data: &DataMap,
) -> Option<DataMap> {
    args.iter()
        .map(|(k, v)| {
            let val = match v {
                ArgValue::Field(f) => data.get(f)?.clone(),
                ArgValue::Literal(v) => v.clone(),
                ArgValue::Case(CaseField::Id) => ExactJson::String(case_id.as_str().to_owned()),
                ArgValue::Answer(_) | ArgValue::Seat(_) | ArgValue::Cause(_) => return None,
            };
            Some((k.clone(), val))
        })
        .collect()
}

fn find_awaited<'a>(
    awaited: &'a [AwaitedCheck],
    check: &CheckId,
    args: &DataMap,
) -> Option<&'a AwaitedCheck> {
    awaited
        .iter()
        .find(|item| item.check() == check && cmp_data_map(item.args(), args) == Ordering::Equal)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BranchState {
    Broken,
    Dead,
    Viable,
}

type CheckRef<'a> = (&'a CheckId, &'a BTreeMap<String, ArgValue>, bool);

fn check_branch_state<T: StrandedSource>(
    (eng, spec): (&T, Option<&CasesSpec>),
    (case_id, data): (&CaseId, &DataMap),
    (check, args, expect): CheckRef<'_>,
    awaited: &[AwaitedCheck],
    fault: &impl Fn(&AwaitedCheck) -> bool,
) -> BranchState {
    if spec.is_some_and(|s| s.checks().get(check).is_some_and(|d| d.advisory)) {
        return BranchState::Viable;
    }
    let Some(resolved) = resolve_check_args(args, case_id, data) else {
        let waits_on_event = args.values().any(|v| {
            matches!(
                v,
                ArgValue::Answer(_) | ArgValue::Seat(_) | ArgValue::Cause(_)
            )
        });
        return if waits_on_event {
            BranchState::Viable
        } else {
            BranchState::Dead
        };
    };
    if eng.case_check_outcome(case_id, check, &resolved) == Some(!expect) {
        return BranchState::Dead;
    }
    match find_awaited(awaited, check, &resolved) {
        Some(item) if item.advisory() => BranchState::Viable,
        Some(item) if fault(item) => BranchState::Broken,
        Some(_) => BranchState::Viable,
        None => BranchState::Dead,
    }
}

fn need_branch_state<T: StrandedSource>(
    world @ (eng, spec): (&T, Option<&CasesSpec>),
    need: &NeedSpec,
    case_data @ (case_id, data): (&CaseId, &DataMap),
    awaited: &[AwaitedCheck],
    fault: &impl Fn(&AwaitedCheck) -> bool,
) -> BranchState {
    match need {
        NeedSpec::Check {
            check,
            args,
            expect,
        } => check_branch_state(
            (eng, spec),
            (case_id, data),
            (check, args, *expect),
            awaited,
            fault,
        ),
        NeedSpec::Any { of } => {
            let states: Vec<BranchState> = of
                .iter()
                .map(|sub| need_branch_state(world, sub, case_data, awaited, fault))
                .collect();
            if states.contains(&BranchState::Viable) {
                BranchState::Viable
            } else if states.contains(&BranchState::Broken) {
                BranchState::Broken
            } else {
                BranchState::Dead
            }
        }
        NeedSpec::Authorization(target) => {
            if target.resolve_class(data).is_err() {
                BranchState::Dead
            } else {
                BranchState::Viable
            }
        }
        NeedSpec::Answer { .. }
        | NeedSpec::Children { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. } => BranchState::Viable,
    }
}

fn active_wait_broken(
    wait: Option<&ActiveWait>,
    awaited: &[AwaitedCheck],
    fault: &impl Fn(&AwaitedCheck) -> bool,
) -> bool {
    let Some(wait) = wait else {
        return false;
    };
    wait.targets.iter().any(|target| match target {
        WaitTarget::Check { check, args } => {
            find_awaited(awaited, check, args).is_some_and(|c| !c.advisory() && fault(c))
        }
        WaitTarget::Case { .. } => false,
    })
}

fn case_has_broken_gate<T: StrandedSource>(
    eng: &T,
    snap: &CaseSnapshot,
    fault: &impl Fn(&AwaitedCheck) -> bool,
) -> bool {
    let case_id = snap.id();
    let awaited = eng.case_awaited_checks(case_id);
    if !awaited.iter().any(|c| !c.advisory() && fault(c)) {
        return false;
    }
    let (wait, spec, next_steps) = eng.case_gate_context(case_id);
    if active_wait_broken(wait, &awaited, fault) {
        return true;
    }
    let Some(proto) = spec.and_then(|s| s.protocols().get(snap.protocol())) else {
        return false;
    };
    next_steps.iter().any(|ns| {
        let ruled_out = ns.blocked_by_bound
            || ns.needs.iter().any(|n| {
                !n.advisory && matches!(n.status, NeedStatus::Failed | NeedStatus::Blocked)
            });
        if ruled_out {
            return false;
        }
        let Some(step) = proto
            .steps
            .iter()
            .find(|s| s.name == ns.step && s.from == *snap.state())
        else {
            return false;
        };
        !step.optional
            && step.needs.iter().zip(ns.needs.iter()).any(|(need, next)| {
                !next.advisory
                    && next.status != NeedStatus::Met
                    && need_branch_state((eng, spec), need, (case_id, snap.data()), &awaited, fault)
                        == BranchState::Broken
            })
    })
}

fn lent_a_move(
    case: &CaseSnapshot,
    open: &[&CaseSnapshot],
    (awaiting, live): (&Awaiting<'_>, &BTreeSet<&CaseId>),
) -> bool {
    let id = case.id();
    let child = open.iter().any(|c| {
        c.parent() == Some(id) && (!awaiting.contains_key(c.id()) || live.contains(c.id()))
    });
    let awaited = awaiting
        .get(id)
        .is_some_and(|cases| cases.iter().any(|c| live.contains(c)));
    child || awaited
}
