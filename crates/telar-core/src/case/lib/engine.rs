use super::acks::{open_batch, open_clock_batch, stage_record_read};
use super::admission::{Admission, Candidate, admit_seated};
use super::adoption::{AdoptedVersion, AdoptionPlan, plan};
use super::answer::AdmittedAnswer;
use super::brief::{SeatBrief, compute_seat_brief};
use super::computed::{BatchEvaluator, Decision, Memo, RecordedPlugins, Selector, select_step};
use super::delivery::{build_message_send_input, build_send_input};
use super::effects::{OpenDataProblem, PendingEffect, admit_external_open_data};
use super::engine_ops::{run_admit_answer, run_send_message, run_submit_answer};
use super::inbox::{SeatMessage, compute_seat_cases, compute_seat_messages};
use super::queries::{
    AnswerNeed, DebtSubject, MessageMove, OpenDebt, OpenReceipt, compute_answer_needs,
    compute_case_debts, compute_message_moves, compute_open_receipts, compute_seat_debts,
    compute_table_seat_view,
};
use super::reducer::has_open_children;
use super::refusal::{Refusal, error_fix};
use super::rule_version::{Marker, RuleVersion};
use super::{
    ActionOutcome, AwaitedCheck, CasePhase, CaseSnapshot, CaseTable, CheckArgProblem, CheckOutcome,
    PendingAction, ReadScope, ReadSnapshot, ReplayError, ReplayedWorld, WorldReducer,
    apply_entry_to_table, apply_replay_batches, case_listens_for_check,
    check_and_verify_batches_since, load_replay_artifacts_with, replay_entries_with,
    replay_from_store_with, validate_check_observation,
};
use crate::protocol::{
    BoundLimit, CaseId, CasesHash, CasesSpec, CheckId, CheckKind, DataMap, FactId, FieldProblems,
    InstallationSpec, JsonInteger, MessageKindName, NamespacedName, NonEmptyString, ProtocolName,
    ProtocolSpec, RoleBinding, RoleName, RulesSpec, SchemaName, StateName, ValidatorRegistry,
};
use crate::seat::{
    Principal, SeatError, SeatHolder, SeatId, SeatIdentity, SeatKey, SeatLabels, SeatPhase,
    SeatRecord, SeatView, ValidatedSeatKey,
};
use crate::trail::{
    BatchId, CheckMethod, ChildEndOutcome, Entry, Evidence, ExtensionObservation, ExtensionPoint,
    Fact, InputDigest, MessageDelivery, MessageOrigin, OpenOrigin, Provenance, Seq, SourceEvent,
    StepIndex, StoreError, TrailStore, Work, WorkEvidence,
};
use crate::world::{
    CheckEvaluator, Clock, GateError, SendGate, SendInput, SendSubject, SendVerdict, TimestampMs,
};
use core::cell::RefCell;
use core::fmt;
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleAvailability {
    Available,
    Away,
}

impl RoleAvailability {
    #[must_use]
    pub const fn is_available(self) -> bool {
        matches!(self, Self::Available)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCaseRequest {
    pub protocol: ProtocolName,
    pub parent: Option<CaseId>,
    pub for_role: Option<RoleName>,
    pub scope: Option<NonEmptyString>,
    pub data: DataMap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundSeat {
    pub seat_id: SeatId,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendMessageRequest {
    pub case_id: CaseId,
    pub seat_id: SeatId,
    pub to_role: RoleName,
    pub message_kind: MessageKindName,
    pub payload: DataMap,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EngineError {
    #[error("spec adoption refused: {reason}")]
    AdoptionRefused { reason: String },
    #[error("trail store error: {0}")]
    Store(#[from] StoreError),
    #[error("replay error: {0}")]
    Replay(#[from] ReplayError),
    #[error("unknown protocol: {protocol}")]
    UnknownProtocol { protocol: String },
    #[error("forbidden initial field: {field:?}")]
    ForbiddenInitialField { field: String },
    #[error("predecessor case is not closed: {case_id}")]
    PredecessorNotClosed { case_id: String },
    #[error("predecessor case {case_id} has protocol {actual}, expected {expected}")]
    PredecessorProtocolMismatch {
        case_id: String,
        expected: String,
        actual: String,
    },
    #[error("predecessor case {case_id} is missing field {field:?}")]
    PredecessorFieldMissing { case_id: String, field: String },
    #[error("invalid case data: {message}")]
    InvalidCaseData { message: String },
    #[error("unknown check: {check}")]
    UnknownCheck { check: String },
    #[error("invalid check args for {check}: {message}")]
    InvalidCheckArgs { check: String, message: String },
    #[error("unknown case: {case_id}")]
    UnknownCase { case_id: String },
    #[error("case is not open: {case_id}")]
    CaseNotOpen { case_id: String },
    #[error("unknown seat: {seat_id}")]
    UnknownSeat { seat_id: String },
    #[error("seat is closed: {seat_id}")]
    SeatClosed { seat_id: String },
    #[error("invalid seat binding: {reason}")]
    InvalidSeatBinding { reason: String },
    #[error("seat {seat_id} is not eligible for case {case_id}")]
    SeatNotEligible { seat_id: String, case_id: String },
    #[error("role {role} binds by {binding}, not by this key")]
    BindingKindMismatch { role: String, binding: String },
    #[error("role {role} binds by {binding}, and case {case_id} has no such key")]
    SeatKeyUnresolved {
        role: String,
        case_id: String,
        binding: RoleBinding,
    },
    #[error("unknown role: {role}")]
    UnknownRole { role: String },
    #[error("invalid answer shape: {problems}")]
    InvalidAnswerShape {
        problems: Box<FieldProblems>,
        guide: Option<String>,
    },
    #[error("wrong role: {role}")]
    WrongRole { role: String, guide: Option<String> },
    #[error("seat {seat_id} does not hold the seat label {key} this answer needs")]
    WrongSeatLabel {
        seat_id: String,
        key: String,
        guide: Option<String>,
    },
    #[error("bound reached on step {step} (limit {})", .limit.get())]
    BoundReached {
        step: String,
        limit: BoundLimit,
        entries: Vec<Entry>,
        guide: Option<String>,
    },
    #[error("role {role} is not authorized for class {class}")]
    UnauthorizedClass {
        class: String,
        role: String,
        guide: Option<String>,
    },
    #[error("open children remain on case {case_id}")]
    OpenChildrenRemain {
        case_id: String,
        guide: Option<String>,
    },
    #[error("unsatisfied need: {reason}")]
    UnsatisfiedNeed {
        reason: String,
        guide: Option<String>,
    },
    #[error("invalid message: {reason}")]
    InvalidMessage { reason: String },
    #[error("invalid cancel on {case_id}: {reason}")]
    InvalidCancel { case_id: String, reason: String },
    #[error("step loop limit exceeded on {case_id}")]
    StepLoopLimit { case_id: String },
    #[error("send gate error: {message}")]
    SendGate { message: String },
    #[error("send gate error: {0}")]
    Gate(GateError),
    #[error("hooks.send ({hook}) is declared but no send gate was given")]
    SendGateRequired { hook: String },
    #[error("a send gate was given but the spec declares no hooks.send")]
    SendGateUndeclared,
    #[error("computed check {check} cannot be observed from the world")]
    ComputedCheckNotObservable { check: String },
    #[error("evaluating {check} failed: {reason}")]
    EvaluatorFailed { check: String, reason: String },
    #[error("ambiguous step on {case_id}: {}", .steps.join(", "))]
    AmbiguousStep { case_id: String, steps: Vec<String> },
    #[error("no step holds in deciding state {state} of {case_id}")]
    NoDecision { case_id: String, state: String },
    #[error("message {message} is unknown or no longer open")]
    DebtNotOpen { message: String },
    #[error("seat {seat_id} has no recorded delivery of message {message}")]
    MessageNotDelivered { seat_id: String, message: String },
    #[error("action request {request} on case {case_id} is unknown or already completed")]
    UnknownPendingAction { case_id: String, request: String },
    #[error("invalid evidence: {message}")]
    InvalidEvidence { message: String },
}

impl EngineError {
    fn from_staged(err: ReplayError) -> Self {
        if let ReplayError::UnknownPredecessor { predecessor, .. } = err {
            return Self::UnknownCase {
                case_id: predecessor,
            };
        }
        if let ReplayError::PredecessorNotClosed { predecessor, .. } = err {
            return Self::PredecessorNotClosed {
                case_id: predecessor,
            };
        }
        if let ReplayError::PredecessorProtocolMismatch {
            predecessor,
            expected,
            actual,
            ..
        } = err
        {
            return Self::PredecessorProtocolMismatch {
                case_id: predecessor,
                expected,
                actual,
            };
        }
        if let ReplayError::PredecessorFieldMissing {
            predecessor, field, ..
        } = err
        {
            return Self::PredecessorFieldMissing {
                case_id: predecessor,
                field,
            };
        }
        Self::Replay(err)
    }

    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::AdoptionRefused { .. } => "ADOPTION_REFUSED",
            Self::Store(_) => "STORE_ERROR",
            Self::Replay(_) => "REPLAY_ERROR",
            Self::UnknownProtocol { .. } => "UNKNOWN_PROTOCOL",
            Self::ForbiddenInitialField { .. } => "FORBIDDEN_INITIAL_FIELD",
            Self::PredecessorNotClosed { .. } => "PREDECESSOR_NOT_CLOSED",
            Self::PredecessorProtocolMismatch { .. } => "PREDECESSOR_PROTOCOL_MISMATCH",
            Self::PredecessorFieldMissing { .. } => "PREDECESSOR_FIELD_MISSING",
            Self::InvalidCaseData { .. } => "INVALID_CASE_DATA",
            Self::UnknownCheck { .. } => "UNKNOWN_CHECK",
            Self::InvalidCheckArgs { .. } => "INVALID_CHECK_ARGS",
            Self::UnknownCase { .. } => "UNKNOWN_CASE",
            Self::CaseNotOpen { .. } => "CASE_NOT_OPEN",
            Self::UnknownSeat { .. } => "UNKNOWN_SEAT",
            Self::SeatClosed { .. } => "SEAT_CLOSED",
            Self::InvalidSeatBinding { .. } => "INVALID_SEAT_BINDING",
            Self::SeatNotEligible { .. } => "SEAT_NOT_ELIGIBLE",
            Self::BindingKindMismatch { .. } => "BINDING_KIND_MISMATCH",
            Self::SeatKeyUnresolved { .. } => "SEAT_KEY_UNRESOLVED",
            Self::UnknownRole { .. } => "UNKNOWN_ROLE",
            Self::InvalidAnswerShape { .. } => "INVALID_ANSWER_SHAPE",
            Self::WrongRole { .. } => "WRONG_ROLE",
            Self::WrongSeatLabel { .. } => "WRONG_SEAT_LABEL",
            Self::BoundReached { .. } => "BOUND_REACHED",
            Self::UnauthorizedClass { .. } => "UNAUTHORIZED_CLASS",
            Self::OpenChildrenRemain { .. } => "OPEN_CHILDREN_REMAIN",
            Self::UnsatisfiedNeed { .. } => "UNSATISFIED_NEED",
            Self::InvalidMessage { .. } => "INVALID_MESSAGE",
            Self::InvalidCancel { .. } => "INVALID_CANCEL",
            Self::StepLoopLimit { .. } => "STEP_LOOP_LIMIT",
            Self::SendGate { .. } | Self::Gate(_) => "SEND_GATE_ERROR",
            Self::SendGateRequired { .. } => "SEND_GATE_REQUIRED",
            Self::SendGateUndeclared => "SEND_GATE_UNDECLARED",
            Self::ComputedCheckNotObservable { .. } => "COMPUTED_CHECK_NOT_OBSERVABLE",
            Self::EvaluatorFailed { .. } => "EVALUATOR_FAILED",
            Self::AmbiguousStep { .. } => "AMBIGUOUS_STEP",
            Self::NoDecision { .. } => "NO_DECISION",
            Self::DebtNotOpen { .. } => "DEBT_NOT_OPEN",
            Self::MessageNotDelivered { .. } => "MESSAGE_NOT_DELIVERED",
            Self::UnknownPendingAction { .. } => "UNKNOWN_PENDING_ACTION",
            Self::InvalidEvidence { .. } => "INVALID_EVIDENCE",
        }
    }

    #[must_use]
    pub fn guide(&self) -> Option<&str> {
        match self {
            Self::InvalidAnswerShape { guide, .. }
            | Self::WrongRole { guide, .. }
            | Self::WrongSeatLabel { guide, .. }
            | Self::BoundReached { guide, .. }
            | Self::UnauthorizedClass { guide, .. }
            | Self::OpenChildrenRemain { guide, .. }
            | Self::UnsatisfiedNeed { guide, .. } => guide.as_deref(),
            Self::AdoptionRefused { .. }
            | Self::Store(_)
            | Self::Replay(_)
            | Self::UnknownProtocol { .. }
            | Self::ForbiddenInitialField { .. }
            | Self::PredecessorNotClosed { .. }
            | Self::PredecessorProtocolMismatch { .. }
            | Self::PredecessorFieldMissing { .. }
            | Self::InvalidCaseData { .. }
            | Self::UnknownCheck { .. }
            | Self::InvalidCheckArgs { .. }
            | Self::UnknownCase { .. }
            | Self::CaseNotOpen { .. }
            | Self::UnknownSeat { .. }
            | Self::SeatClosed { .. }
            | Self::InvalidSeatBinding { .. }
            | Self::SeatNotEligible { .. }
            | Self::BindingKindMismatch { .. }
            | Self::SeatKeyUnresolved { .. }
            | Self::UnknownRole { .. }
            | Self::InvalidMessage { .. }
            | Self::InvalidCancel { .. }
            | Self::StepLoopLimit { .. }
            | Self::SendGate { .. }
            | Self::Gate(_)
            | Self::SendGateRequired { .. }
            | Self::SendGateUndeclared
            | Self::ComputedCheckNotObservable { .. }
            | Self::EvaluatorFailed { .. }
            | Self::AmbiguousStep { .. }
            | Self::NoDecision { .. }
            | Self::DebtNotOpen { .. }
            | Self::MessageNotDelivered { .. }
            | Self::UnknownPendingAction { .. }
            | Self::InvalidEvidence { .. } => None,
        }
    }

    #[must_use]
    pub fn fix(&self) -> String {
        error_fix(self)
    }

    #[must_use]
    pub fn to_refusal(&self) -> Refusal {
        Refusal::new(
            self.code(),
            self.to_string(),
            self.fix(),
            self.guide().map(str::to_owned),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedCase {
    pub case_id: CaseId,
    pub entries: Vec<Entry>,
}

pub(super) struct StagedBatch {
    pub batch_id: BatchId,
    pub at: TimestampMs,
    pub next_case: u64,
    pub next_fact: u64,
    pub next_hook_step: u64,
    pub table: CaseTable,
    pub entries: Vec<Entry>,
    pub memo: Memo,
    pub rule_version: RuleVersion,
}

struct NextStep {
    case_id: CaseId,
    observed: Vec<Fact>,
    fact: Fact,
    close_state: Option<StateName>,
}

pub struct Engine<S: TrailStore, C: Clock> {
    cases: CasesSpec,
    bindings: BTreeMap<RoleName, RoleBinding>,
    store: S,
    clock: C,
    validators: ValidatorRegistry,
    evaluators: RefCell<Box<dyn CheckEvaluator>>,
    send_gate: Option<HookGate>,
    reducer: WorldReducer,
    next_case: u64,
    next_seat: u64,
    next_batch: u64,
    next_fact: u64,
    next_hook_step: u64,
    last_seq: u64,
    seen_batches: BTreeSet<BatchId>,
    rehearsing: bool,
}

impl<S: TrailStore + fmt::Debug, C: Clock + fmt::Debug> fmt::Debug for Engine<S, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine")
            .field("cases", &self.cases)
            .field("store", &self.store)
            .field("clock", &self.clock)
            .field("validators", &self.validators)
            .field("reducer", &self.reducer)
            .field("next_case", &self.next_case)
            .field("next_seat", &self.next_seat)
            .field("next_batch", &self.next_batch)
            .field("next_fact", &self.next_fact)
            .field("next_hook_step", &self.next_hook_step)
            .finish_non_exhaustive()
    }
}

type WorldSeams = (Box<dyn CheckEvaluator>, Option<Box<dyn SendGate>>);

impl<S: TrailStore, C: Clock> Engine<S, C> {
    pub fn new(
        spec: InstallationSpec,
        mut store: S,
        clock: C,
        validators: ValidatorRegistry,
        (evaluators, send_gate): WorldSeams,
    ) -> Result<Self, EngineError> {
        let send_gate = pair_send_gate(spec.cases(), send_gate)?;
        let now = clock.now_utc_ms();
        let rules = spec.rules().clone();
        let bindings = spec.roster().bindings.clone();
        let cases = spec.into_cases();
        store.put_spec_artifact(cases.cases_hash(), cases.canonical_cases_json(), now)?;
        let mut reducer = WorldReducer::new();
        reducer.register_artifact(cases.clone());
        let mut engine = Self {
            cases,
            bindings,
            store,
            clock,
            validators,
            evaluators: RefCell::new(evaluators),
            send_gate,
            reducer,
            next_case: 1,
            next_seat: 1,
            next_batch: 1,
            next_fact: 1,
            next_hook_step: 0,
            last_seq: 0,
            seen_batches: BTreeSet::new(),
            rehearsing: false,
        };
        if !rules.data().is_empty() {
            engine.store.put_rules_artifact(&rules, now)?;
            let fact = Fact::RulesAdopted {
                rules: rules.hash().clone(),
            };
            let version = engine.cases.cases_hash().clone();
            engine.append_adoption(vec![fact], &version, now)?;
            engine.reducer.rules.adopt(rules);
        }
        Ok(engine)
    }

    #[must_use]
    pub const fn rules(&self) -> &RulesSpec {
        self.reducer.rules.current()
    }

    pub fn open_existing(
        store: S,
        clock: C,
        validators: ValidatorRegistry,
        seams: (
            Box<dyn CheckEvaluator>,
            impl FnOnce(Option<&NamespacedName>) -> Result<Option<Box<dyn SendGate>>, GateError>,
        ),
    ) -> Result<Self, EngineError> {
        Self::open_existing_with_specs(store, clock, validators, &[], seams)
    }

    pub fn open_existing_with_specs(
        store: S,
        clock: C,
        validators: ValidatorRegistry,
        known_specs: &[CasesSpec],
        (evaluators, send_gate): (
            Box<dyn CheckEvaluator>,
            impl FnOnce(Option<&NamespacedName>) -> Result<Option<Box<dyn SendGate>>, GateError>,
        ),
    ) -> Result<Self, EngineError> {
        let evaluators = RefCell::new(evaluators);
        let (reducer, entries) = replay_entries_with(
            &store,
            &validators,
            &mut **evaluators.borrow_mut(),
            known_specs,
        )?;
        let cases = active_cases_spec(&reducer, &entries)?;
        let gate = send_gate(cases.hooks().send.as_ref()).map_err(EngineError::Gate)?;
        let send_gate = pair_send_gate(&cases, gate)?;
        let counters = compute_next_counters(&entries);
        let last_seq = entries.last().and_then(Entry::seq).map_or(0, Seq::as_u64);
        let seen_batches = entries.iter().map(|e| e.batch_id().clone()).collect();
        Ok(Self {
            cases,
            bindings: BTreeMap::new(),
            store,
            clock,
            validators,
            evaluators,
            send_gate,
            reducer,
            next_case: counters.case,
            next_seat: counters.seat,
            next_batch: counters.batch,
            next_fact: counters.fact,
            next_hook_step: counters.hook_step,
            last_seq,
            seen_batches,
            rehearsing: false,
        })
    }

    pub fn sync_from_store(
        &mut self,
        known_specs: &[CasesSpec],
        send_gate: impl FnOnce(Option<&NamespacedName>) -> Result<Option<Box<dyn SendGate>>, GateError>,
    ) -> Result<Option<TimestampMs>, EngineError> {
        let after =
            Seq::new(self.last_seq).ok_or(EngineError::Replay(ReplayError::InvalidSequence))?;
        let stored = self.store.read_since(after)?;
        if stored.is_empty() {
            return Ok(None);
        }
        let entries = check_and_verify_batches_since(
            stored,
            (self.last_seq > 0).then_some(self.last_seq),
            &self.seen_batches,
        )?;
        let mut next_reducer = self.reducer.clone();
        load_replay_artifacts_with(&self.store, &mut next_reducer, known_specs)?;
        let mut counters = NextCounters {
            case: self.next_case,
            seat: self.next_seat,
            batch: self.next_batch,
            fact: self.next_fact,
            hook_step: self.next_hook_step,
        };
        apply_replay_batches(
            &mut next_reducer,
            &mut counters,
            &entries,
            (&self.validators, &mut **self.evaluators.borrow_mut()),
            Some(self.cases.cases_hash().clone()),
        )?;
        let next_cases = active_cases_spec(&next_reducer, &entries)?;
        if next_cases.hooks().send != self.cases.hooks().send {
            let gate = send_gate(next_cases.hooks().send.as_ref()).map_err(EngineError::Gate)?;
            self.send_gate = pair_send_gate(&next_cases, gate)?;
        }
        self.apply_synced_state(next_reducer, next_cases, &counters, &entries);
        Ok(entries.last().map(Entry::at))
    }

    fn apply_synced_state(
        &mut self,
        reducer: WorldReducer,
        cases: CasesSpec,
        counters: &NextCounters,
        entries: &[Entry],
    ) {
        self.reducer = reducer;
        self.cases = cases;
        self.next_case = counters.case;
        self.next_seat = counters.seat;
        self.next_batch = counters.batch;
        self.next_fact = counters.fact;
        self.next_hook_step = counters.hook_step;
        for entry in entries {
            self.seen_batches.insert(entry.batch_id().clone());
        }
        if let Some(last) = entries.last().and_then(Entry::seq) {
            self.last_seq = self.last_seq.max(last.as_u64());
        }
    }

    pub fn plan_adoption(&self, spec: &InstallationSpec) -> Result<AdoptionPlan, EngineError> {
        let next = (
            spec.cases(),
            spec.version().roster_hash(),
            spec.rules().hash(),
        );
        plan(
            &self.reducer,
            &self.cases,
            next,
            Some(&spec.roster().bindings),
        )
    }

    pub fn adopt_spec(
        &mut self,
        spec: InstallationSpec,
        gate: Option<Box<dyn SendGate>>,
    ) -> Result<Vec<Entry>, EngineError> {
        let plan = self.plan_adoption(&spec)?;
        let facts = adoption_facts(&plan);
        if facts.is_empty() {
            return Ok(Vec::new());
        }
        let next_gate = if gate.is_none() && spec.cases().hooks().send == self.cases.hooks().send {
            None
        } else {
            Some(pair_send_gate(spec.cases(), gate)?)
        };
        let rules = spec.rules().clone();
        let bindings = spec.roster().bindings.clone();
        let cases = spec.into_cases();
        let at = self.clock.now_utc_ms();
        self.store
            .put_spec_artifact(cases.cases_hash(), cases.canonical_cases_json(), at)?;
        if plan.previous_rules != plan.rules {
            self.store.put_rules_artifact(&rules, at)?;
        }
        let entries = self.append_adoption(facts, &plan.next, at)?;
        self.reducer.register_artifact(cases.clone());
        self.reducer.record_adoption(AdoptedVersion {
            cases: plan.next,
            roster: plan.roster,
        });
        if plan.previous_rules != plan.rules {
            self.reducer.rules.adopt(rules);
        }
        self.cases = cases;
        self.bindings = bindings;
        if let Some(updated_gate) = next_gate {
            self.send_gate = updated_gate;
        }
        Ok(entries)
    }

    #[must_use]
    pub fn seat_matches_binding(&self, seat_id: &SeatId) -> bool {
        self.seats()
            .get(seat_id)
            .and_then(SeatRecord::as_active)
            .is_none_or(|active| self.check_key_kind(active.role(), active.binding()).is_ok())
    }

    #[must_use]
    pub fn mismatched_seat_ids(&self) -> Vec<SeatId> {
        self.seats()
            .iter()
            .filter_map(|(sid, rec)| {
                let active = rec.as_active()?;
                self.check_key_kind(active.role(), active.binding())
                    .is_err()
                    .then(|| sid.clone())
            })
            .collect()
    }

    fn append_adoption(
        &mut self,
        facts: Vec<Fact>,
        version: &CasesHash,
        at: TimestampMs,
    ) -> Result<Vec<Entry>, EngineError> {
        let provenance =
            Provenance::new("engine", None, "adopt").map_err(ReplayError::InvalidTrailEntry)?;
        let batch = BatchId::from_counter(self.next_batch);
        let entries: Vec<Entry> = (self.next_fact..)
            .zip(facts)
            .map(|(fact_id, fact)| {
                let ids = (batch.clone(), FactId::from_counter(fact_id));
                Entry::from_engine(ids, at, version.clone(), provenance.clone(), fact)
            })
            .collect();
        let seqs = self.store.append_batch(&entries)?;
        let last = seqs.last().ok_or_else(|| StoreError::Backend {
            message: String::from("adoption returned no sequence"),
        })?;
        self.next_batch = self.next_batch.saturating_add(1);
        for _ in &entries {
            self.next_fact = self.next_fact.saturating_add(1);
        }
        self.last_seq = self.last_seq.max(last.as_u64());
        self.seen_batches.insert(batch);
        Ok(entries
            .into_iter()
            .zip(seqs)
            .map(|(e, seq)| e.with_seq(seq))
            .collect())
    }

    pub fn replay_store(&self, store: &dyn TrailStore) -> Result<ReplayedWorld, ReplayError> {
        replay_from_store_with(store, &self.validators, &mut **self.evaluators.borrow_mut())
    }

    pub(super) fn with_selector<R>(
        &self,
        memo: &mut Memo,
        f: impl FnOnce(&mut Selector<'_>) -> R,
    ) -> R {
        let mut inner = self.evaluators.borrow_mut();
        let mut batch = BatchEvaluator::new(&mut **inner, memo);
        f(&mut Selector {
            validators: &self.validators,
            evaluators: &mut batch,
        })
    }

    #[must_use]
    pub const fn store(&self) -> &S {
        &self.store
    }

    #[must_use]
    pub const fn validators(&self) -> &ValidatorRegistry {
        &self.validators
    }

    #[must_use]
    pub fn into_validators(self) -> ValidatorRegistry {
        self.validators
    }

    #[must_use]
    pub const fn clock(&self) -> &C {
        &self.clock
    }

    #[must_use]
    pub const fn clock_mut(&mut self) -> &mut C {
        &mut self.clock
    }

    #[must_use]
    pub fn snapshot(&self, case_id: &CaseId) -> Option<&CaseSnapshot> {
        self.reducer.snapshot(case_id)
    }

    #[must_use]
    pub fn snapshots(&self) -> BTreeMap<CaseId, CaseSnapshot> {
        self.reducer.snapshots()
    }

    #[must_use]
    pub const fn seats(&self) -> &BTreeMap<SeatId, SeatRecord> {
        &self.reducer.table().seats
    }

    #[must_use]
    pub const fn role_availability(&self) -> &BTreeMap<RoleName, bool> {
        &self.reducer.table().role_availability
    }

    #[must_use]
    pub fn debts(&self, case_id: &CaseId) -> Vec<OpenDebt> {
        compute_case_debts(
            self.reducer.artifacts(),
            self.reducer.table(),
            (case_id, None),
        )
    }

    #[must_use]
    pub fn seat_debts(&self, seat_id: &SeatId) -> Vec<OpenDebt> {
        compute_seat_debts(self.reducer.artifacts(), self.reducer.table(), seat_id)
    }

    #[must_use]
    pub fn payable_answer_needs(&self, case_id: &CaseId) -> Vec<AnswerNeed> {
        compute_answer_needs(self.reducer.artifacts(), self.reducer.table(), case_id)
    }

    #[must_use]
    pub fn message_moves(&self, case_id: &CaseId) -> Vec<MessageMove> {
        compute_message_moves(self.reducer.artifacts(), self.reducer.table(), case_id)
    }

    pub fn admission(
        &self,
        (case_id, seat_id): (&CaseId, &SeatId),
        candidate: &Candidate,
    ) -> Result<Admission, EngineError> {
        let spec = self.spec_for_case(case_id).unwrap_or(&self.cases);
        admit_seated(spec, self.reducer.table(), (case_id, seat_id), candidate)
    }

    #[must_use]
    pub fn spec_for_case(&self, case_id: &CaseId) -> Option<&CasesSpec> {
        let rec = self.reducer.table().cases.get(case_id)?;
        self.reducer.artifacts().get(rec.snapshot.spec_version())
    }

    #[must_use]
    pub fn seat_view(&self, seat_id: &SeatId) -> Option<SeatView> {
        compute_table_seat_view(self.reducer.artifacts(), self.reducer.table(), seat_id)
    }

    #[must_use]
    pub fn read_scope(&self, principal: &Principal) -> ReadScope<'_> {
        ReadScope::new(self.reducer.table(), self.reducer.artifacts(), principal)
    }

    #[must_use]
    pub fn read_snapshot(&self, principal: &Principal) -> ReadSnapshot {
        (self.read_scope(principal)).snapshot(self.reducer.artifacts(), self.last_seq)
    }

    #[must_use]
    pub fn seat_brief(&self, seat_id: &SeatId) -> Option<SeatBrief> {
        compute_seat_brief(self.reducer.artifacts(), self.reducer.table(), seat_id)
    }

    #[must_use]
    pub fn seat_messages(&self, seat_id: &SeatId) -> Vec<SeatMessage> {
        compute_seat_messages(self.reducer.table(), seat_id)
    }

    #[must_use]
    pub fn seat_cases(&self, seat_id: &SeatId) -> Vec<CaseId> {
        compute_seat_cases(self.reducer.table(), seat_id)
    }

    #[must_use]
    pub fn awaited_checks(&self) -> Vec<AwaitedCheck> {
        self.reducer.awaited_checks()
    }

    #[must_use]
    pub fn case_awaited_checks(&self, case_id: &CaseId) -> Vec<AwaitedCheck> {
        self.reducer.case_awaited_checks(case_id)
    }

    #[must_use]
    pub fn pending_actions(&self) -> Vec<PendingAction> {
        self.reducer
            .table()
            .pending_actions
            .values()
            .cloned()
            .collect()
    }

    pub fn record_action_result(
        &mut self,
        case_id: &CaseId,
        request: &FactId,
        outcome: ActionOutcome,
    ) -> Result<Vec<Entry>, EngineError> {
        let Some(pending) = self.reducer.table().pending_actions.get(request) else {
            return Err(EngineError::UnknownPendingAction {
                case_id: case_id.as_str().to_owned(),
                request: request.as_str().to_owned(),
            });
        };
        if pending.case_id() != case_id {
            return Err(EngineError::UnknownPendingAction {
                case_id: case_id.as_str().to_owned(),
                request: request.as_str().to_owned(),
            });
        }
        let action = pending.action().clone();
        let (ok, code, output, evidence) = match outcome {
            ActionOutcome::Succeeded { output, evidence } => (true, None, output, evidence),
            ActionOutcome::Failed {
                code,
                output,
                evidence,
            } => (false, Some(code), output, evidence),
        };
        if evidence
            .as_ref()
            .is_some_and(Evidence::has_duration_ms_reading)
        {
            return Err(EngineError::InvalidEvidence {
                message: String::from(
                    "evidence.readings must not carry durationMs; use evidence.durationMs (observers)",
                ),
            });
        }
        let mut staged = self.begin_batch()?;
        let fact = Fact::ActionCompleted {
            case_id: case_id.clone(),
            request: request.clone(),
            action,
            ok,
            code,
            output,
            evidence: evidence.and_then(Evidence::into_non_empty),
        };
        self.stage(&mut staged, "action-completed", fact)?;
        self.commit_batch(staged)
    }

    #[must_use]
    pub fn open_receipts(&self) -> Vec<OpenReceipt> {
        compute_open_receipts(self.reducer.artifacts(), self.reducer.table())
    }

    #[must_use]
    pub fn next_deadline(&self) -> Option<TimestampMs> {
        let receipts = self.open_receipts();
        receipts.iter().filter_map(OpenReceipt::deadline_at).min()
    }

    #[must_use]
    pub const fn extension_observations(&self) -> &BTreeMap<StepIndex, ExtensionObservation> {
        self.reducer.extension_observations()
    }

    pub fn record_extension_observation(
        &mut self,
        observation: ExtensionObservation,
        provenance_ref: Option<String>,
    ) -> Result<Entry, EngineError> {
        let provenance = Provenance::new("engine", provenance_ref, "extension-observed")
            .map_err(ReplayError::InvalidTrailEntry)?;
        let spec_hash = self.cases.cases_hash().clone();
        self.reducer
            .check_extension_observation(&spec_hash, &observation)?;
        let mut staged = self.begin_batch()?;
        self.stager().stage_with(
            &mut staged,
            provenance,
            Fact::ExtensionObserved(observation.clone()),
        )?;
        let own = staged.entries.len().saturating_sub(1);
        let entry = self
            .commit_batch(staged)?
            .into_iter()
            .nth(own)
            .ok_or_else(|| {
                EngineError::Store(StoreError::Backend {
                    message: String::from("extension observation commit returned no entry"),
                })
            })?;
        self.reducer
            .apply_extension_observation(&spec_hash, observation)?;
        Ok(entry)
    }

    pub fn open_case(
        &mut self,
        protocol: &ProtocolName,
        data: DataMap,
    ) -> Result<OpenedCase, EngineError> {
        self.open_case_with(OpenCaseRequest {
            protocol: protocol.clone(),
            parent: None,
            for_role: None,
            scope: None,
            data,
        })
    }

    pub fn open_case_with(&mut self, req: OpenCaseRequest) -> Result<OpenedCase, EngineError> {
        self.open_external(req, OpenOrigin::External)
    }

    pub fn open_case_from_source(
        &mut self,
        req: OpenCaseRequest,
        event: SourceEvent,
    ) -> Result<Option<OpenedCase>, EngineError> {
        let known = self
            .reducer
            .table()
            .sources
            .get(&event.instance)
            .is_some_and(|record| record.keys.contains(&event.key));
        if known {
            return Ok(None);
        }
        self.open_external(req, OpenOrigin::Source(event)).map(Some)
    }

    #[must_use]
    pub fn source_last(&self, instance: &NonEmptyString) -> Option<&SourceEvent> {
        self.reducer
            .table()
            .sources
            .get(instance)
            .map(|record| &record.last)
    }

    fn open_external(
        &mut self,
        req: OpenCaseRequest,
        origin: OpenOrigin,
    ) -> Result<OpenedCase, EngineError> {
        let proto = self.validate_open_request(&req)?;
        let admitted = admit_external_open_data(
            proto,
            req.data,
            &self.reducer.table().cases,
            (&self.cases, &self.validators),
        )
        .map_err(|err| match err {
            OpenDataProblem::ForbiddenField(field) => EngineError::ForbiddenInitialField { field },
            OpenDataProblem::InvalidData(message) => EngineError::InvalidCaseData { message },
            OpenDataProblem::UnknownCase(case_id) => EngineError::UnknownCase { case_id },
            OpenDataProblem::PredecessorNotClosed(case_id) => {
                EngineError::PredecessorNotClosed { case_id }
            }
            OpenDataProblem::PredecessorProtocolMismatch {
                case_id,
                expected,
                actual,
            } => EngineError::PredecessorProtocolMismatch {
                case_id,
                expected,
                actual,
            },
            OpenDataProblem::PredecessorFieldMissing { case_id, field } => {
                EngineError::PredecessorFieldMissing { case_id, field }
            }
        })?
        .into_inner();
        let mut staged = self.begin_batch()?;
        let case_id = CaseId::from_counter(staged.next_case);
        let open = (req.protocol, req.for_role, origin, admitted);
        let fact = opened_fact(&mut staged, &self.cases, open, (req.parent, req.scope));
        self.stage(&mut staged, "open", fact)?;
        let entries = self.commit_batch(staged)?;
        Ok(OpenedCase { case_id, entries })
    }

    fn validate_open_request(&self, req: &OpenCaseRequest) -> Result<&ProtocolSpec, EngineError> {
        let Some(proto) = self.cases.protocols().get(&req.protocol) else {
            return Err(EngineError::UnknownProtocol {
                protocol: req.protocol.as_str().to_owned(),
            });
        };
        if let Some(pid) = &req.parent {
            let Some(prec) = self.reducer.table().cases.get(pid) else {
                return Err(EngineError::UnknownCase {
                    case_id: pid.as_str().to_owned(),
                });
            };
            if prec.snapshot.phase() != CasePhase::Open {
                return Err(EngineError::CaseNotOpen {
                    case_id: pid.as_str().to_owned(),
                });
            }
            let parent_spec = self.spec_for_case(pid).unwrap_or(&self.cases);
            let allowed = parent_spec
                .protocols()
                .get(&prec.snapshot.protocol)
                .is_some_and(|pp| pp.children.contains(&req.protocol));
            if !allowed {
                return Err(EngineError::InvalidCaseData {
                    message: format!(
                        "protocol {} is not a declared child of {}",
                        req.protocol, prec.snapshot.protocol
                    ),
                });
            }
        }
        if let Some(role) = &req.for_role
            && !self.cases.roles().contains_key(role)
        {
            return Err(EngineError::UnknownRole {
                role: role.as_str().to_owned(),
            });
        }
        Ok(proto)
    }

    #[must_use]
    pub fn with_role_bindings(mut self, bindings: BTreeMap<RoleName, RoleBinding>) -> Self {
        self.bindings = bindings;
        self
    }

    fn role_binding(&self, role: &RoleName) -> &RoleBinding {
        const BY_CASE: &RoleBinding = &RoleBinding::Case;
        self.bindings.get(role).unwrap_or(BY_CASE)
    }

    pub fn seat_key_for(&self, role: &RoleName, case_id: &CaseId) -> Result<SeatKey, EngineError> {
        let record =
            self.reducer
                .table()
                .cases
                .get(case_id)
                .ok_or_else(|| EngineError::UnknownCase {
                    case_id: case_id.as_str().to_owned(),
                })?;
        let binding = self.role_binding(role);
        record
            .seating()
            .key_for(role, binding)
            .ok_or_else(|| EngineError::SeatKeyUnresolved {
                role: role.as_str().to_owned(),
                case_id: case_id.as_str().to_owned(),
                binding: binding.clone(),
            })
    }

    fn check_key_kind(&self, role: &RoleName, key: &SeatKey) -> Result<(), EngineError> {
        let binding = self.role_binding(role);
        let blind_case = matches!(key, SeatKey::Case { case_id }
            if self.reducer.table().cases.get(case_id)
                .is_some_and(|r| r.seating().case_bound_roles.contains(role)));
        if key.is_of(binding) || blind_case {
            return Ok(());
        }
        Err(EngineError::BindingKindMismatch {
            role: role.as_str().to_owned(),
            binding: binding.to_string(),
        })
    }

    pub fn bind_seat(
        &mut self,
        role: RoleName,
        binding: SeatKey,
    ) -> Result<BoundSeat, EngineError> {
        self.bind_seat_with_labels(role, binding, SeatLabels::new())
    }

    pub fn bind_seat_with_labels(
        &mut self,
        role: RoleName,
        binding: SeatKey,
        labels: SeatLabels,
    ) -> Result<BoundSeat, EngineError> {
        if let SeatKey::Case { case_id } = &binding
            && !self.reducer.table().cases.contains_key(case_id)
        {
            return Err(EngineError::UnknownCase {
                case_id: case_id.as_str().to_owned(),
            });
        }
        self.check_key_kind(&role, &binding)?;
        let seat_spec = match &binding {
            SeatKey::Case { case_id } => self.spec_for_case(case_id).unwrap_or(&self.cases),
            SeatKey::All | SeatKey::Field { .. } | SeatKey::Ancestor { .. } => &self.cases,
        };
        let validated =
            ValidatedSeatKey::new(&role, binding, labels, seat_spec).map_err(|e| match e {
                SeatError::UnknownRole { role } => EngineError::UnknownRole { role },
                SeatError::InvalidId { .. }
                | SeatError::UnknownLabel { .. }
                | SeatError::LabelValueNotAdmitted { .. } => EngineError::InvalidSeatBinding {
                    reason: e.to_string(),
                },
            })?;
        let seat_id = SeatId::from_counter(self.next_seat);
        let mut staged = self.begin_batch()?;
        let (binding, labels) = validated.into_parts();
        let fact = Fact::SeatBound {
            seat_id: seat_id.clone(),
            role,
            binding,
            labels,
            holder: SeatHolder::new(),
            identity: None,
        };
        self.stage(&mut staged, "bind-seat", fact)?;
        let entries = self.commit_batch(staged)?;
        self.next_seat = self.next_seat.saturating_add(1);
        Ok(BoundSeat { seat_id, entries })
    }

    pub fn record_work(&mut self, seat_id: &SeatId, work: Work) -> Result<Vec<Entry>, EngineError> {
        match self.reducer.table().seats.get(seat_id) {
            None => {
                return Err(EngineError::UnknownSeat {
                    seat_id: seat_id.as_str().to_owned(),
                });
            }
            Some(seat) if seat.has_work(&work.id) => return Ok(Vec::new()),
            Some(_) => {}
        }
        if work
            .evidence
            .as_ref()
            .is_some_and(WorkEvidence::has_duration_ms_reading)
        {
            return Err(EngineError::InvalidEvidence {
                message: String::from(
                    "evidence.readings must not carry durationMs; use evidence.durationMs (observers)",
                ),
            });
        }
        let fact = Fact::WorkRecorded {
            seat_id: seat_id.clone(),
            work,
        };
        let mut staged = self.begin_batch()?;
        self.stage(&mut staged, "record-work", fact)?;
        self.commit_batch(staged)
    }

    pub fn hold_seat(
        &mut self,
        seat_id: &SeatId,
        holder: SeatHolder,
        identity: Option<SeatIdentity>,
    ) -> Result<Vec<Entry>, EngineError> {
        let seat = match self.reducer.table().seats.get(seat_id) {
            None => {
                return Err(EngineError::UnknownSeat {
                    seat_id: seat_id.as_str().to_owned(),
                });
            }
            Some(s) if s.phase() != SeatPhase::Active => {
                return Err(EngineError::SeatClosed {
                    seat_id: seat_id.as_str().to_owned(),
                });
            }
            Some(s) if s.holder() == &holder && s.identity() == identity.as_ref() => {
                return Ok(Vec::new());
            }
            Some(s) => s,
        };
        let fact = Fact::SeatBound {
            seat_id: seat_id.clone(),
            role: seat.role().clone(),
            binding: seat.binding().clone(),
            labels: seat.labels().clone(),
            holder,
            identity,
        };
        let mut staged = self.begin_batch()?;
        self.stage(&mut staged, "bind-seat", fact)?;
        self.commit_batch(staged)
    }

    #[must_use]
    pub fn seats_with_identity(&self, declared: impl Fn(&SeatIdentity) -> bool) -> Vec<SeatId> {
        self.reducer
            .table()
            .seats
            .values()
            .filter(|seat| seat.phase() == SeatPhase::Active)
            .filter(|seat| seat.identity().is_some_and(&declared))
            .map(|seat| seat.id().clone())
            .collect()
    }

    pub fn close_seat(&mut self, seat_id: &SeatId) -> Result<Vec<Entry>, EngineError> {
        match self.reducer.table().seats.get(seat_id) {
            None => {
                return Err(EngineError::UnknownSeat {
                    seat_id: seat_id.as_str().to_owned(),
                });
            }
            Some(s) if s.phase() != SeatPhase::Active => {
                return Err(EngineError::SeatClosed {
                    seat_id: seat_id.as_str().to_owned(),
                });
            }
            Some(_) => {}
        }
        let mut staged = self.begin_batch()?;
        self.stage(
            &mut staged,
            "close-seat",
            Fact::SeatClosed {
                seat_id: seat_id.clone(),
            },
        )?;
        self.commit_batch(staged)
    }

    pub fn set_role_availability(
        &mut self,
        role: RoleName,
        availability: RoleAvailability,
        reason: Option<NonEmptyString>,
    ) -> Result<Vec<Entry>, EngineError> {
        if !self.cases.roles().contains_key(&role) {
            return Err(EngineError::UnknownRole {
                role: role.as_str().to_owned(),
            });
        }
        let mut staged = self.begin_batch()?;
        let fact = Fact::RoleAvailabilityChanged {
            role,
            available: availability.is_available(),
            reason,
        };
        self.stage(&mut staged, "role-availability", fact)?;
        self.commit_batch(staged)
    }

    pub fn observe_check(
        &mut self,
        check: &CheckId,
        args: &DataMap,
        outcome: CheckOutcome,
        hint: Option<&str>,
    ) -> Result<Vec<Entry>, EngineError> {
        self.observe_check_inner((check, args), outcome, (hint, None))
    }

    pub fn observe_check_with_evidence(
        &mut self,
        check: &CheckId,
        args: &DataMap,
        outcome: CheckOutcome,
        evidence: Option<&Evidence>,
    ) -> Result<Vec<Entry>, EngineError> {
        self.observe_check_inner((check, args), outcome, (None, evidence))
    }

    fn observe_check_inner(
        &mut self,
        (check, args): (&CheckId, &DataMap),
        outcome: CheckOutcome,
        (hint, evidence): (Option<&str>, Option<&Evidence>),
    ) -> Result<Vec<Entry>, EngineError> {
        if evidence.is_some_and(Evidence::has_duration_ms_reading) {
            return Err(EngineError::InvalidEvidence {
                message: String::from(
                    "evidence.readings must not carry durationMs; use evidence.durationMs (observers)",
                ),
            });
        }
        let seams = (&self.cases, &self.validators);
        let world = (self.reducer.artifacts(), self.reducer.table());
        let recipients = check_recipients(seams, world, (check, args))?;
        if recipients.is_empty() {
            return Ok(Vec::new());
        }
        let mut staged = self.begin_batch()?;
        let observed = WorldCheck {
            check,
            args,
            ok: outcome.is_ok(),
            hint,
            evidence: evidence.filter(|ev| !ev.is_empty()),
        };
        self.stager()
            .stage_world_check(&mut staged, recipients, &observed)?;
        self.commit_batch(staged)
    }

    pub fn advance_clock(&mut self) -> Result<Vec<Entry>, EngineError> {
        let mut staged = self.new_batch();
        open_clock_batch(&mut self.stager(), &mut staged)?;
        self.commit_batch(staged)
    }

    pub fn record_read(
        &mut self,
        case_id: &CaseId,
        seat_id: &SeatId,
        message: &FactId,
    ) -> Result<Vec<Entry>, EngineError> {
        let mut staged = self.begin_batch()?;
        let read = Fact::MessageRead {
            case_id: case_id.clone(),
            message: message.clone(),
            seat_id: seat_id.clone(),
        };
        stage_record_read(&self.stager(), &mut staged, &read)?;
        self.commit_batch(staged)
    }

    pub fn cancel_case(
        &mut self,
        case_id: &CaseId,
        reason: String,
    ) -> Result<Vec<Entry>, EngineError> {
        let Ok(reason) = NonEmptyString::new(reason) else {
            return Err(EngineError::InvalidCancel {
                case_id: case_id.as_str().to_owned(),
                reason: String::from("cancel reason must not be empty"),
            });
        };
        let Some(rec) = self.reducer.table().cases.get(case_id) else {
            return Err(EngineError::UnknownCase {
                case_id: case_id.as_str().to_owned(),
            });
        };
        if !matches!(
            rec.snapshot.phase(),
            CasePhase::Open | CasePhase::FinalPendingEffects
        ) {
            return Err(EngineError::InvalidCancel {
                case_id: case_id.as_str().to_owned(),
                reason: format!(
                    "case is already in terminal phase {}",
                    rec.snapshot.phase().as_str()
                ),
            });
        }
        let mut staged = self.begin_batch()?;
        self.stager()
            .stage_cascading_cancel(&mut staged, case_id, &reason)?;
        self.commit_batch(staged)
    }

    pub fn draft_send_input(
        &self,
        case_id: &CaseId,
        seat_id: &SeatId,
        (shape, variant): (SchemaName, Option<String>),
        rendered: String,
    ) -> Result<SendInput, EngineError> {
        let table = self.reducer.table();
        let role = table
            .seats
            .get(seat_id)
            .map(|seat| seat.role().clone())
            .ok_or_else(|| EngineError::UnknownSeat {
                seat_id: seat_id.as_str().to_owned(),
            })?;
        let subject = SendSubject::Draft { shape, variant };
        build_send_input(table, case_id, (seat_id, &role), subject, rendered).ok_or_else(|| {
            EngineError::UnknownCase {
                case_id: case_id.as_str().to_owned(),
            }
        })
    }

    pub fn decide_draft(&mut self, input: &SendInput) -> Result<SendVerdict, EngineError> {
        match self.send_gate.as_mut() {
            Some(HookGate { gate, .. }) => {
                let principal = Principal::Seat(input.seat.id.clone());
                let read =
                    ReadScope::new(self.reducer.table(), self.reducer.artifacts(), &principal);
                gate.decide(input, &read).map_err(EngineError::Gate)
            }
            None => Ok(SendVerdict::Allow),
        }
    }

    pub fn admit_answer(
        &self,
        case_id: &CaseId,
        seat_id: &SeatId,
        subject: DebtSubject,
        payload: &DataMap,
    ) -> Result<AdmittedAnswer, EngineError> {
        run_admit_answer(self, (case_id, seat_id), subject, payload)
    }

    pub fn submit_answer(
        &mut self,
        seat_id: &SeatId,
        admitted: AdmittedAnswer,
    ) -> Result<Vec<Entry>, EngineError> {
        run_submit_answer(self, seat_id, admitted)
    }

    pub fn rehearse_answer(
        &mut self,
        seat_id: &SeatId,
        admitted: AdmittedAnswer,
    ) -> Result<Vec<Entry>, EngineError> {
        self.rehearsing = true;
        let staged = run_submit_answer(self, seat_id, admitted);
        self.rehearsing = false;
        staged
    }

    #[must_use]
    pub const fn cases_spec(&self) -> &CasesSpec {
        &self.cases
    }

    pub fn send_message(&mut self, req: SendMessageRequest) -> Result<Vec<Entry>, EngineError> {
        run_send_message(
            self,
            (&req.case_id, &req.seat_id),
            (&req.to_role, &req.message_kind, req.payload),
        )
    }

    pub(super) const fn spec_cases(&self) -> &CasesSpec {
        &self.cases
    }

    pub(super) const fn reducer(&self) -> &WorldReducer {
        &self.reducer
    }

    fn new_batch(&self) -> StagedBatch {
        StagedBatch {
            batch_id: BatchId::from_counter(self.next_batch),
            at: self.clock.now_utc_ms(),
            next_case: self.next_case,
            next_fact: self.next_fact,
            next_hook_step: self.next_hook_step,
            table: self.reducer.table().clone(),
            entries: Vec::new(),
            memo: Memo::new(),
            rule_version: RuleVersion::CURRENT,
        }
    }

    pub(super) fn begin_batch(&mut self) -> Result<StagedBatch, EngineError> {
        let mut staged = self.new_batch();
        open_batch(&mut self.stager(), &mut staged)?;
        Ok(staged)
    }

    pub(super) fn stager(&mut self) -> Stager<'_> {
        Stager {
            cases: &self.cases,
            artifacts: self.reducer.artifacts(),
            validators: &self.validators,
            evaluators: &mut **self.evaluators.get_mut(),
            gate: self.send_gate.as_mut(),
        }
    }

    pub(super) fn stage(
        &mut self,
        staged: &mut StagedBatch,
        method: &str,
        fact: Fact,
    ) -> Result<(), EngineError> {
        self.stager().stage(staged, method, fact)
    }

    pub(super) fn commit_batch(
        &mut self,
        mut staged: StagedBatch,
    ) -> Result<Vec<Entry>, EngineError> {
        self.stager().stage_cascade_and_deliveries(&mut staged)?;
        if self.rehearsing {
            return Ok(staged.entries);
        }
        let seqs = self.store.append_batch(&staged.entries)?;
        if let Some(last) = seqs.last() {
            self.last_seq = self.last_seq.max(last.as_u64());
        }
        self.seen_batches.insert(staged.batch_id);
        let committed = staged
            .entries
            .into_iter()
            .zip(seqs)
            .map(|(e, s)| e.with_seq(s))
            .collect();
        self.reducer.replace_table(staged.table);
        self.next_case = staged.next_case;
        self.next_batch = self.next_batch.saturating_add(1);
        self.next_fact = staged.next_fact;
        self.next_hook_step = staged.next_hook_step;
        Ok(committed)
    }
}

pub(super) struct WorldCheck<'a> {
    pub(super) check: &'a CheckId,
    pub(super) args: &'a DataMap,
    pub(super) ok: bool,
    pub(super) hint: Option<&'a str>,
    pub(super) evidence: Option<&'a Evidence>,
}

fn validate_observed_check(
    spec: &CasesSpec,
    check: &CheckId,
    args: &DataMap,
    validators: &ValidatorRegistry,
) -> Result<(), EngineError> {
    if matches!(
        spec.checks().get(check).map(|decl| &decl.kind),
        Some(CheckKind::Computed(_))
    ) {
        return Err(EngineError::ComputedCheckNotObservable {
            check: check.as_str().to_owned(),
        });
    }
    validate_check_observation(spec, check, args, validators).map_err(|err| match err {
        CheckArgProblem::UnknownCheck => EngineError::UnknownCheck {
            check: check.as_str().to_owned(),
        },
        CheckArgProblem::InvalidArgs(message) => EngineError::InvalidCheckArgs {
            check: check.as_str().to_owned(),
            message,
        },
    })
}

pub(super) fn check_recipients(
    (cases, validators): (&CasesSpec, &ValidatorRegistry),
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    (check, args): (&CheckId, &DataMap),
) -> Result<Vec<CaseId>, EngineError> {
    let mut recipients = Vec::new();
    for (id, rec) in &table.cases {
        if rec.snapshot.phase() != CasePhase::Open {
            continue;
        }
        let Some(spec) = artifacts.get(rec.snapshot.spec_version()) else {
            continue;
        };
        if spec
            .protocols()
            .get(rec.snapshot.protocol())
            .is_some_and(|proto| case_listens_for_check(proto, rec, check, args))
        {
            validate_observed_check(spec, check, args, validators)?;
            recipients.push(id.clone());
        }
    }
    if recipients.is_empty() {
        validate_observed_check(cases, check, args, validators)?;
    }
    Ok(recipients)
}

pub(super) struct Stager<'a> {
    pub(super) cases: &'a CasesSpec,
    pub(super) artifacts: &'a BTreeMap<CasesHash, CasesSpec>,
    pub(super) validators: &'a ValidatorRegistry,
    pub(super) evaluators: &'a mut dyn CheckEvaluator,
    pub(super) gate: Option<&'a mut HookGate>,
}

impl<'a> Stager<'a> {
    pub(super) fn stage_cascading_cancel(
        &mut self,
        staged: &mut StagedBatch,
        root: &CaseId,
        reason: &NonEmptyString,
    ) -> Result<(), EngineError> {
        let order = collect_cancel_order(&staged.table, root);
        for cid in order {
            let meta = staged
                .table
                .cases
                .get(&cid)
                .map(|r| (r.snapshot.parent().cloned(), r.snapshot.protocol().clone()));
            self.stage(
                staged,
                "cancel",
                Fact::CaseCancelled {
                    case_id: cid.clone(),
                    reason: reason.clone(),
                },
            )?;
            if let Some((Some(pid), protocol)) = meta {
                self.stage(
                    staged,
                    "child-ended",
                    Fact::ChildEnded {
                        parent_case_id: pid,
                        child_case_id: cid,
                        protocol,
                        outcome: ChildEndOutcome::Cancelled,
                    },
                )?;
            }
        }
        Ok(())
    }

    pub(super) fn drain_pending_effects(
        &mut self,
        staged: &mut StagedBatch,
    ) -> Result<(), EngineError> {
        while let Some(effect) = staged.table.pending_effects.front().cloned() {
            let effect_cases = staged
                .table
                .cases
                .get(effect.owner_case_id())
                .and_then(|rec| self.artifacts.get(rec.snapshot.spec_version()))
                .unwrap_or(self.cases);
            let (method, fact) = pending_effect_to_fact(effect, staged, effect_cases);
            self.stage(staged, method, fact)?;
        }
        Ok(())
    }

    pub(super) fn close_case_and_notify(
        &mut self,
        staged: &mut StagedBatch,
        case_id: &CaseId,
        state: StateName,
    ) -> Result<(), EngineError> {
        let meta = staged.table.cases.get(case_id).map(|r| {
            (
                r.snapshot.parent().cloned(),
                r.snapshot.protocol().clone(),
                has_open_children(&staged.table, r),
            )
        });
        if meta.as_ref().is_some_and(|m| m.2) {
            return Err(EngineError::OpenChildrenRemain {
                case_id: case_id.as_str().to_owned(),
                guide: None,
            });
        }
        self.stage(
            staged,
            "close",
            Fact::CaseClosed {
                case_id: case_id.clone(),
                state,
            },
        )?;
        if let Some((Some(pid), protocol, _)) = meta {
            self.stage(
                staged,
                "child-ended",
                Fact::ChildEnded {
                    parent_case_id: pid,
                    child_case_id: case_id.clone(),
                    protocol,
                    outcome: ChildEndOutcome::Closed,
                },
            )?;
        }
        Ok(())
    }

    fn advance_ready_steps(&mut self, staged: &mut StagedBatch) -> Result<(), EngineError> {
        let mut iterations = 0_usize;
        while let Some(next) = self.find_next_step(staged)? {
            iterations = iterations.saturating_add(1);
            if iterations > 1_024 {
                return Err(EngineError::StepLoopLimit {
                    case_id: next.case_id.as_str().to_owned(),
                });
            }
            for fact in next.observed {
                self.stage(staged, "computed-check", fact)?;
            }
            self.stage(staged, "step", next.fact)?;
            self.drain_pending_effects(staged)?;
            if let Some(state) = next.close_state {
                self.close_case_and_notify(staged, &next.case_id, state)?;
            }
        }
        Ok(())
    }

    fn find_next_step(
        &mut self,
        staged: &mut StagedBatch,
    ) -> Result<Option<NextStep>, EngineError> {
        let ids: Vec<CaseId> = staged.table.batch_touched.iter().cloned().collect();
        for case_id in &ids {
            if let Some(next) = self.next_step_for(staged, case_id)? {
                return Ok(Some(next));
            }
        }
        Ok(None)
    }

    fn decide(
        &mut self,
        staged: &mut StagedBatch,
        case_id: &CaseId,
    ) -> Result<Option<Decided<'a>>, EngineError> {
        let artifacts = self.artifacts;
        let Some(rec) = staged.table.cases.get(case_id) else {
            return Ok(None);
        };
        let snap = &rec.snapshot;
        let Some(spec) = artifacts.get(snap.spec_version()) else {
            return Ok(None);
        };
        let Some(proto) = spec.protocols().get(snap.protocol()) else {
            return Ok(None);
        };
        let table = &staged.table;
        let decision = self.with_selector(&mut staged.memo, |sel| {
            select_step(table, (spec, proto), case_id, sel)
        })?;
        Ok(Some((proto, snap.visit_int(), decision)))
    }

    fn next_step_for(
        &mut self,
        staged: &mut StagedBatch,
        case_id: &CaseId,
    ) -> Result<Option<NextStep>, EngineError> {
        let Some((proto, visit, decision)) = self.decide(staged, case_id)? else {
            return Ok(None);
        };
        Ok(decision.step.map(|step| NextStep {
            case_id: case_id.clone(),
            observed: decision.facts,
            close_state: proto.is_final(&step.to).then(|| step.to.clone()),
            fact: Fact::StepTaken {
                case_id: case_id.clone(),
                step: step.name.clone(),
                from: step.from.clone(),
                to: step.to.clone(),
                visit,
            },
        }))
    }

    fn stage_stays(&mut self, staged: &mut StagedBatch) -> Result<(), EngineError> {
        let ids: Vec<CaseId> = staged.table.batch_touched.iter().cloned().collect();
        for case_id in &ids {
            let stay = match self.decide(staged, case_id)? {
                Some((_, _, decision)) if decision.step.is_none() => decision.facts,
                _ => Vec::new(),
            };
            for fact in stay {
                self.stage(staged, "computed-check", fact)?;
            }
        }
        Ok(())
    }

    pub(super) fn with_selector<R>(
        &mut self,
        memo: &mut Memo,
        f: impl FnOnce(&mut Selector<'_>) -> R,
    ) -> R {
        let mut batch = BatchEvaluator::new(&mut *self.evaluators, memo);
        f(&mut Selector {
            validators: self.validators,
            evaluators: &mut batch,
        })
    }

    pub(super) fn stage_cascade_and_deliveries(
        &mut self,
        staged: &mut StagedBatch,
    ) -> Result<(), EngineError> {
        self.advance_ready_steps(staged)?;
        self.stage_stays(staged)?;
        self.drain_pending_deliveries(staged)?;
        let artifacts = self.artifacts;
        self.with_recorded(&mut staged.memo, |seams| {
            super::verify_table_batch_complete(
                artifacts,
                &mut staged.table,
                &staged.batch_id,
                seams,
            )
        })?;
        Ok(())
    }

    pub(super) fn with_recorded<R>(
        &mut self,
        memo: &mut Memo,
        f: impl FnOnce(super::Seams<'_>) -> R,
    ) -> R {
        let mut plugins = RecordedPlugins(&mut *self.evaluators);
        f((
            self.validators,
            &mut BatchEvaluator::new(&mut plugins, memo),
        ))
    }

    pub(super) fn stage(
        &mut self,
        staged: &mut StagedBatch,
        method: &str,
        fact: Fact,
    ) -> Result<(), EngineError> {
        self.stage_with(staged, Provenance::engine(method), fact)
    }

    pub(super) fn stage_world_check(
        &mut self,
        staged: &mut StagedBatch,
        recipients: Vec<CaseId>,
        observed: &WorldCheck<'_>,
    ) -> Result<(), EngineError> {
        recipients.into_iter().try_for_each(|case_id| {
            let fact = Fact::CheckObserved {
                case_id,
                check: observed.check.clone(),
                args: observed.args.clone(),
                ok: observed.ok,
                hint: observed.hint.map(ToOwned::to_owned),
                evidence: observed.evidence.cloned(),
                method: CheckMethod::Observed,
            };
            self.stage(staged, "world-event:check", fact)
        })
    }

    fn entry_spec_version(&self, staged: &StagedBatch, fact: &Fact) -> CasesHash {
        if let Fact::CaseOpened { origin, .. } = fact {
            return match origin {
                OpenOrigin::External | OpenOrigin::Source(_) => self.cases.cases_hash().clone(),
                OpenOrigin::ChildEffect { parent_case_id, .. } => {
                    staged.table.cases.get(parent_case_id).map_or_else(
                        || self.cases.cases_hash().clone(),
                        |rec| rec.snapshot.spec_version().clone(),
                    )
                }
                OpenOrigin::AckMissed { message, .. } => staged
                    .table
                    .cases
                    .values()
                    .find(|rec| rec.messages.iter().any(|m| &m.fact_id == message))
                    .map_or_else(
                        || self.cases.cases_hash().clone(),
                        |rec| rec.snapshot.spec_version().clone(),
                    ),
            };
        }
        if let Fact::SeatBound { binding, .. } = fact {
            return match binding {
                SeatKey::Case { case_id } => staged.table.cases.get(case_id).map_or_else(
                    || self.cases.cases_hash().clone(),
                    |rec| rec.snapshot.spec_version().clone(),
                ),
                SeatKey::All | SeatKey::Field { .. } | SeatKey::Ancestor { .. } => {
                    self.cases.cases_hash().clone()
                }
            };
        }
        fact.case_id()
            .and_then(|cid| staged.table.cases.get(cid))
            .map_or_else(
                || self.cases.cases_hash().clone(),
                |rec| rec.snapshot.spec_version().clone(),
            )
    }

    pub(super) fn entry_for(
        &self,
        staged: &mut StagedBatch,
        provenance: Provenance,
        fact: Fact,
    ) -> Entry {
        let id = FactId::from_counter(staged.next_fact);
        staged.next_fact = staged.next_fact.saturating_add(1);
        let spec_version = self.entry_spec_version(staged, &fact);
        Entry::from_engine(
            (staged.batch_id.clone(), id),
            staged.at,
            spec_version,
            provenance,
            fact,
        )
    }

    pub(super) fn stage_with(
        &mut self,
        staged: &mut StagedBatch,
        provenance: Provenance,
        fact: Fact,
    ) -> Result<(), EngineError> {
        let entry = self.entry_for(staged, provenance, fact);
        let artifacts = self.artifacts;
        self.with_recorded(&mut staged.memo, |seams| {
            apply_entry_to_table(artifacts, &mut staged.table, &entry, seams)
        })
        .map_err(EngineError::from_staged)?;
        staged.entries.push(entry);
        Ok(())
    }

    fn decide_and_stage_hook(
        &mut self,
        staged: &mut StagedBatch,
        input: &SendInput,
    ) -> Result<SendVerdict, EngineError> {
        let Some(HookGate { hook, gate }) = self.gate.as_deref_mut() else {
            return Ok(SendVerdict::Allow);
        };
        let send_hook = hook.clone();
        let principal = Principal::Seat(input.seat.id.clone());
        let read = ReadScope::new(&staged.table, self.artifacts, &principal);
        let verdict = gate.decide(input, &read).map_err(EngineError::Gate)?;
        let digest = InputDigest::from_hook_args(&input.to_hook_args()).map_err(|err| {
            EngineError::SendGate {
                message: err.to_string(),
            }
        })?;
        let step_index =
            StepIndex::new(staged.next_hook_step).ok_or_else(|| EngineError::SendGate {
                message: String::from("hook step index overflow"),
            })?;
        staged.next_hook_step = staged.next_hook_step.saturating_add(1);
        let obs = ExtensionObservation::new(
            step_index,
            ExtensionPoint::Hook(send_hook.clone()),
            digest,
            BTreeMap::from([(send_hook, verdict.to_wire_value())]),
        )
        .map_err(|err| EngineError::SendGate {
            message: err.to_string(),
        })?;
        self.stage(staged, "hook:send", Fact::ExtensionObserved(obs))?;
        Ok(verdict)
    }

    pub(super) fn drain_pending_deliveries(
        &mut self,
        staged: &mut StagedBatch,
    ) -> Result<(), EngineError> {
        while let Some(pending) = staged.table.pending_deliveries.front().cloned() {
            let input = build_message_send_input(&staged.table, &pending).ok_or_else(|| {
                EngineError::SendGate {
                    message: String::from("missing message or seat for pending delivery"),
                }
            })?;
            let verdict = self.decide_and_stage_hook(staged, &input)?;
            match MessageDelivery::from_verdict(
                pending.case_id.clone(),
                pending.message.clone(),
                pending.seat_id.clone(),
                pending.attempt,
                &verdict,
            ) {
                Ok(delivery) => {
                    self.stage(staged, "deliver", Fact::MessageDelivered(delivery))?;
                }
                Err(reason) => {
                    self.stage(
                        staged,
                        "withhold",
                        Fact::MessageWithheld {
                            case_id: pending.case_id,
                            message: pending.message,
                            seat_id: pending.seat_id,
                            attempt: pending.attempt,
                            reason,
                        },
                    )?;
                }
            }
        }
        Ok(())
    }
}

type Decided<'a> = (&'a ProtocolSpec, JsonInteger, Decision<'a>);

fn collect_cancel_order(table: &CaseTable, root: &CaseId) -> Vec<CaseId> {
    let mut out = Vec::new();
    collect_cancel_rec(table, root, &mut out);
    out
}

fn collect_cancel_rec(table: &CaseTable, case_id: &CaseId, out: &mut Vec<CaseId>) {
    let Some(rec) = table.cases.get(case_id) else {
        return;
    };
    if !matches!(
        rec.snapshot.phase(),
        CasePhase::Open | CasePhase::FinalPendingEffects
    ) {
        return;
    }
    for child_id in &rec.children {
        collect_cancel_rec(table, child_id, out);
    }
    out.push(case_id.clone());
}

fn pending_effect_to_fact(
    effect: PendingEffect,
    staged: &mut StagedBatch,
    cases: &CasesSpec,
) -> (&'static str, Fact) {
    match effect {
        PendingEffect::RecordData {
            case_id,
            field,
            mode,
            value,
        } => (
            "effect:record-data",
            Fact::CaseDataRecorded {
                case_id,
                field,
                mode,
                value,
            },
        ),
        PendingEffect::OpenChild { .. } => open_child_effect_to_fact(effect, staged, cases),
        PendingEffect::OpenForMiss { .. } | PendingEffect::MissOpenRefused { .. } => {
            miss_effect_to_fact(effect, staged, cases)
        }
        PendingEffect::EmitMessage { .. } | PendingEffect::CallAction { .. } => {
            message_or_action_effect_to_fact(effect, staged, cases)
        }
    }
}

fn message_or_action_effect_to_fact(
    effect: PendingEffect,
    staged: &mut StagedBatch,
    cases: &CasesSpec,
) -> (&'static str, Fact) {
    if let PendingEffect::CallAction {
        case_id,
        step,
        action,
        args,
    } = effect
    {
        return (
            "effect:call-action",
            Fact::ActionRequested {
                case_id,
                step,
                action,
                args,
            },
        );
    }
    if let PendingEffect::EmitMessage {
        case_id,
        step,
        from_role,
        to_role,
        message_kind,
        payload,
        rendered,
    } = effect
    {
        return (
            "effect:emit-message",
            Fact::MessageRecorded {
                case_id,
                origin: MessageOrigin::StepEffect { step },
                from_role,
                to_role,
                message_kind,
                payload,
                rendered,
            },
        );
    }
    pending_effect_to_fact(effect, staged, cases)
}

fn open_child_effect_to_fact(
    effect: PendingEffect,
    staged: &mut StagedBatch,
    cases: &CasesSpec,
) -> (&'static str, Fact) {
    if let PendingEffect::OpenChild {
        parent_case_id,
        parent_step,
        protocol,
        for_role,
        scope,
        data,
    } = effect
    {
        let origin = OpenOrigin::ChildEffect {
            parent_case_id: parent_case_id.clone(),
            parent_step,
        };
        let open = (protocol, Some(for_role), origin, data);
        let fact = opened_fact(staged, cases, open, (Some(parent_case_id), scope));
        return ("effect:open-child", fact);
    }
    pending_effect_to_fact(effect, staged, cases)
}

fn miss_effect_to_fact(
    effect: PendingEffect,
    staged: &mut StagedBatch,
    cases: &CasesSpec,
) -> (&'static str, Fact) {
    if let PendingEffect::MissOpenRefused {
        case_id,
        message,
        attempt,
        code,
        problems,
    } = effect
    {
        let refused = Fact::AckMissOpenRefused {
            case_id,
            message,
            attempt,
            code,
            problems,
        };
        return ("effect:miss-open-refused", refused);
    }
    if let PendingEffect::OpenForMiss {
        message,
        attempt,
        parent,
        protocol,
        for_role,
        data,
        ..
    } = effect
    {
        let origin = OpenOrigin::AckMissed { message, attempt };
        let open = (protocol, Some(for_role), origin, data);
        let parent = staged.rule_version.opens_miss_as_child().then_some(parent);
        let fact = opened_fact(staged, cases, open, (parent, None));
        return ("effect:open-for-miss", fact);
    }
    pending_effect_to_fact(effect, staged, cases)
}

pub(super) fn opened_fact(
    staged: &mut StagedBatch,
    cases: &CasesSpec,
    (protocol, for_role, origin, data): (ProtocolName, Option<RoleName>, OpenOrigin, DataMap),
    (parent, scope): (Option<CaseId>, Option<NonEmptyString>),
) -> Fact {
    let case_id = CaseId::from_counter(staged.next_case);
    staged.next_case = staged.next_case.saturating_add(1);
    let markers = (cases.protocols().get(&protocol))
        .map_or_else(BTreeSet::new, |proto| staged.rule_version.markers(proto));
    Fact::CaseOpened {
        case_id,
        protocol,
        parent,
        for_role,
        scope,
        links_bounds: markers.contains(&Marker::LinksBounds),
        tracks_delivery: markers.contains(&Marker::TracksDelivery),
        send_origin: markers.contains(&Marker::SendOrigin),
        blind_case_bound: markers.contains(&Marker::BlindCaseBound),
        origin,
        data,
    }
}

pub(super) struct NextCounters {
    pub(super) case: u64,
    pub(super) seat: u64,
    pub(super) batch: u64,
    pub(super) fact: u64,
    pub(super) hook_step: u64,
}

fn active_cases_spec(reducer: &WorldReducer, entries: &[Entry]) -> Result<CasesSpec, EngineError> {
    let active = reducer
        .adopted()
        .map(|version| &version.cases)
        .or_else(|| entries.last().map(Entry::spec_version));
    let chosen = active
        .and_then(|cases| reducer.artifacts().get(cases))
        .or_else(|| reducer.artifacts().values().next());
    chosen.cloned().ok_or_else(|| {
        EngineError::Replay(ReplayError::MissingSpecArtifact {
            cases_hash: String::from("<none>"),
        })
    })
}

pub(super) fn parse_prefixed_counter(raw: &str, prefix: &str) -> Option<u64> {
    raw.strip_prefix(prefix)?.parse::<u64>().ok()
}

fn compute_next_counters(entries: &[Entry]) -> NextCounters {
    let mut next = NextCounters::FIRST;
    for entry in entries {
        next.observe(entry);
    }
    next
}

impl NextCounters {
    pub(super) const FIRST: Self = Self {
        case: 1,
        seat: 1,
        batch: 1,
        fact: 1,
        hook_step: 0,
    };

    pub(super) fn observe(&mut self, entry: &Entry) {
        let after = |next: &mut u64, raw: &str, prefix: &str| {
            if let Some(n) = parse_prefixed_counter(raw, prefix) {
                *next = (*next).max(n.saturating_add(1));
            }
        };
        after(&mut self.batch, entry.batch_id().as_str(), "b-");
        after(&mut self.fact, entry.id().as_str(), "f-");
        if let Fact::CaseOpened { case_id, .. } = entry.fact() {
            after(&mut self.case, case_id.as_str(), "c-");
        }
        if let Fact::SeatBound { seat_id, .. } = entry.fact() {
            after(&mut self.seat, seat_id.as_str(), "s-");
        }
        if let Fact::ExtensionObserved(obs) = entry.fact()
            && matches!(obs.point(), ExtensionPoint::Hook(_))
        {
            let step = obs.step_index().as_u64().saturating_add(1);
            self.hook_step = self.hook_step.max(step);
        }
    }
}

pub(super) struct HookGate {
    pub(super) hook: NamespacedName,
    pub(super) gate: Box<dyn SendGate>,
}

fn pair_send_gate(
    cases: &CasesSpec,
    gate: Option<Box<dyn SendGate>>,
) -> Result<Option<HookGate>, EngineError> {
    match (cases.hooks().send.clone(), gate) {
        (Some(hook), Some(gate)) => Ok(Some(HookGate { hook, gate })),
        (None, None) => Ok(None),
        (Some(hook), None) => Err(EngineError::SendGateRequired {
            hook: hook.to_string(),
        }),
        (None, Some(_)) => Err(EngineError::SendGateUndeclared),
    }
}

fn adoption_facts(plan: &AdoptionPlan) -> Vec<Fact> {
    let version_changed =
        plan.previous != plan.next || plan.previous_roster.as_ref() != Some(&plan.roster);
    let spec = version_changed.then(|| Fact::SpecAdopted {
        previous: plan.previous.clone(),
        roster: plan.roster.clone(),
    });
    let rules = (plan.previous_rules != plan.rules).then(|| Fact::RulesAdopted {
        rules: plan.rules.clone(),
    });
    spec.into_iter().chain(rules).collect()
}
