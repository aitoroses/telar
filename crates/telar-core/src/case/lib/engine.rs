use super::acks::open_batch;
use super::admission::{Admission, Candidate, admit_seated};
use super::adoption::{AdoptionPlan, plan};
use super::answer::AdmittedAnswer;
use super::brief::{SeatBrief, compute_seat_brief};
use super::checkpoint::{self, EngineCheckpoint};
use super::computed::{BatchEvaluator, LiveEvaluator, Memo, Selector};
use super::engine_commands;
use super::engine_commit::{run_record_notice, run_send_message};
use super::engine_errors::{
    BoundSeat, EngineError, OpenCaseRequest, OpenedCase, RecordNoticeRequest, RoleAvailability,
    SendMessageRequest,
};
use super::engine_ops::{run_admit_answer, run_submit_answer};
use super::engine_stager::{HookGate, StagedBatch, Stager, StagerEval, pair_send_gate};
use super::inbox::{SeatMessage, compute_seat_cases, compute_seat_messages};
use super::moves::{self, CaseMove, MovePlan};
use super::needs::{PeerEval, case_awaited_cases};
use super::next_steps::{NextStep, compute_next_steps};
use super::optional_steps::{OptionalStep, compute_seat_optional_steps};
use super::progress::{CaseProgress, compute_case_progress};
use super::queries::{
    AnswerNeed, DebtSubject, Listing, MessageMove, OpenDebt, OpenReceipt, compute_answer_needs,
    compute_case_debts, compute_message_moves, compute_open_receipts, compute_seat_debts,
    compute_spent_steps, compute_table_seat_view,
};
use super::queries::{case_debts, compute_case_open_receipts};
use super::replay::{ReplayedWorld, replay_entries_with, replay_from_store_with_specs};
use super::reply::{SeatQuestion, SeatReply, open_questions, seat_replies};
use super::rule_version::RuleVersion;
use super::table_apply::awaited_checks_for_record;
use super::wait_withdraw::{ActiveWait, run_record_wait, run_withdraw_case};
use super::{
    ActionOutcome, AwaitedCheck, CaseSnapshot, CheckOutcome, ExactCheckArgs, PendingAction,
    ReadScope, ReadSnapshot, ReplayError, WorldReducer,
};
use super::{CaseTiming, RecordedWork, SeatActs};
use crate::protocol::CasesHash;
use crate::protocol::{
    CaseId, CasesSpec, CheckId, DataMap, FactId, InstallationSpec, NamespacedName, NonEmptyString,
    ProtocolName, RoleBinding, RoleName, RulesSpec, SchemaName, StepName, ValidatorRegistry,
};
use crate::seat::{
    Principal, SeatHolder, SeatId, SeatIdentity, SeatKey, SeatLabels, SeatPhase, SeatRecord,
    SeatView,
};
use crate::trail::{
    BatchId, Entry, Evidence, ExtensionObservation, ExtensionPoint, Fact, MemoryTrailStore,
    OpenOrigin, Seq, SourceEvent, StepIndex, StoredEntry, TrailStore, WaitTarget, Work,
};
use crate::world::{
    CheckEvaluator, Clock, GateError, SendGate, SendInput, SendVerdict, TimestampMs,
};
use core::cell::RefCell;
use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

pub struct Engine<S: TrailStore, C: Clock> {
    pub(super) cases: CasesSpec,
    pub(super) bindings: BTreeMap<RoleName, RoleBinding>,
    pub(super) store: S,
    pub(super) clock: C,
    pub(super) validators: ValidatorRegistry,
    pub(super) evaluators: RefCell<Box<dyn CheckEvaluator>>,
    pub(super) send_gate: Option<HookGate>,
    pub(super) reducer: WorldReducer,
    pub(super) next_case: u64,
    pub(super) next_seat: u64,
    pub(super) next_batch: u64,
    pub(super) next_fact: u64,
    pub(super) next_hook_step: u64,
    pub(super) last_seq: u64,
    pub(super) last_at: Option<TimestampMs>,
    pub(super) facts_replayed: u64,
    pub(super) seen_batches: BTreeSet<BatchId>,
    pub(super) rehearsing: bool,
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
        let roster_hash = spec.version().roster_hash().clone();
        let slots = spec.roster().slots.clone();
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
            last_at: None,
            facts_replayed: 0,
            seen_batches: BTreeSet::new(),
            rehearsing: false,
        };
        engine_commands::adopt_initial(&mut engine, (roster_hash, slots, rules), now)?;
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
        let cases = engine_commands::active_cases_spec(&reducer, &entries)?;
        let gate = send_gate(cases.hooks().send.as_ref()).map_err(EngineError::Gate)?;
        let send_gate = pair_send_gate(&cases, gate)?;
        let counters = compute_next_counters(&entries);
        let last_seq = entries.last().and_then(Entry::seq).map_or(0, Seq::as_u64);
        let last_at = entries.last().map(Entry::at);
        let facts_replayed = u64::try_from(entries.len()).unwrap_or(u64::MAX);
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
            last_at,
            facts_replayed,
            seen_batches,
            rehearsing: false,
        })
    }

    #[must_use]
    pub const fn last_seq(&self) -> u64 {
        self.last_seq
    }

    #[must_use]
    pub const fn last_at(&self) -> Option<TimestampMs> {
        self.last_at
    }

    #[must_use]
    pub const fn facts_replayed(&self) -> u64 {
        self.facts_replayed
    }

    pub fn export_checkpoint(&self) -> Result<Option<EngineCheckpoint>, EngineError> {
        checkpoint::export_checkpoint(self)
    }

    pub fn open_from_checkpoint(
        store: S,
        clock: C,
        validators: ValidatorRegistry,
        (known_specs, checkpoint): (&[CasesSpec], &EngineCheckpoint),
        seams: (
            Box<dyn CheckEvaluator>,
            impl FnOnce(Option<&NamespacedName>) -> Result<Option<Box<dyn SendGate>>, GateError>,
        ),
    ) -> checkpoint::TryOpen<S, C> {
        checkpoint::open_from_checkpoint(store, clock, validators, (known_specs, checkpoint), seams)
    }

    pub fn sync_from_store(
        &mut self,
        known_specs: &[CasesSpec],
        send_gate: impl FnOnce(Option<&NamespacedName>) -> Result<Option<Box<dyn SendGate>>, GateError>,
    ) -> Result<Option<TimestampMs>, EngineError> {
        engine_commands::sync_from_store(self, known_specs, send_gate)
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
            &spec.roster().slots,
        )
    }

    pub fn adopt_spec(
        &mut self,
        spec: InstallationSpec,
        gate: Option<Box<dyn SendGate>>,
    ) -> Result<Vec<Entry>, EngineError> {
        engine_commands::adopt_spec(self, spec, gate)
    }

    pub fn advance_slot_waiters(&mut self) -> Result<Vec<Entry>, EngineError> {
        engine_commands::advance_slot_waiters(self)
    }

    #[must_use]
    pub fn seat_matches_binding(&self, seat_id: &SeatId) -> bool {
        self.seats()
            .get(seat_id)
            .and_then(SeatRecord::as_active)
            .is_none_or(|active| {
                engine_commands::check_key_kind(self, active.role(), active.binding()).is_ok()
            })
    }

    #[must_use]
    pub fn mismatched_seat_ids(&self) -> Vec<SeatId> {
        self.seats()
            .iter()
            .filter_map(|(sid, rec)| {
                let active = rec.as_active()?;
                engine_commands::check_key_kind(self, active.role(), active.binding())
                    .is_err()
                    .then(|| sid.clone())
            })
            .collect()
    }

    pub fn replay_store(&self, store: &dyn TrailStore) -> Result<ReplayedWorld, ReplayError> {
        let known: Vec<CasesSpec> = self.reducer.artifacts().values().cloned().collect();
        replay_from_store_with_specs(
            store,
            &self.validators,
            &mut **self.evaluators.borrow_mut(),
            &known,
        )
    }

    pub(super) fn with_selector<R>(
        &self,
        memo: &mut Memo,
        f: impl FnOnce(&mut Selector<'_>) -> R,
    ) -> R {
        let mut inner = self.evaluators.borrow_mut();
        let mut live = LiveEvaluator(&mut **inner);
        let mut batch = BatchEvaluator::new(&mut live, memo);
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
    pub fn active_wait(&self, case_id: &CaseId) -> Option<&ActiveWait> {
        self.reducer
            .table()
            .cases
            .get(case_id)
            .and_then(|rec| rec.active_wait.as_ref())
    }

    #[must_use]
    pub fn case_last_step_at(&self, case_id: &CaseId) -> Option<TimestampMs> {
        Some(self.reducer.table().cases.get(case_id)?.state_entered_at)
    }

    #[must_use]
    pub fn spec(&self, version: &CasesHash) -> Option<&CasesSpec> {
        self.reducer.artifacts().get(version)
    }
    #[must_use]
    pub const fn loaded_specs(&self) -> &BTreeMap<CasesHash, CasesSpec> {
        self.reducer.artifacts()
    }
    #[must_use]
    pub fn case_timing(&self, cid: &CaseId) -> Option<CaseTiming> {
        let r = self.reducer.table().cases.get(cid)?;
        Some((r.opened_at, r.ended_at, r.last_activity_at))
    }
    #[must_use]
    pub fn case_children(&self, cid: &CaseId) -> Option<&BTreeSet<CaseId>> {
        self.reducer.table().cases.get(cid).map(|r| &r.children)
    }
    pub fn case_snapshots(&self) -> impl Iterator<Item = &CaseSnapshot> {
        self.reducer.table().cases.values().map(|r| &r.snapshot)
    }
    #[must_use]
    pub fn seat_replies(&self, seat: &SeatId) -> Vec<SeatReply> {
        let r = &self.reducer;
        seat_replies(r.table(), r.extension_observations(), seat)
    }
    #[must_use]
    pub fn open_questions(&self) -> Vec<SeatQuestion> {
        let r = &self.reducer;
        open_questions(r.table(), r.extension_observations())
    }
    #[must_use]
    pub fn cost_index(&self) -> (&SeatActs, &[RecordedWork]) {
        let t = self.reducer.table();
        (&t.seat_acts, &t.recorded_work)
    }
    #[must_use]
    pub fn case_seat_answerable(&self, cid: &CaseId) -> Vec<(SeatId, OpenDebt)> {
        let mut ev = self.evaluators.borrow_mut();
        let (arts, tbl) = (self.reducer.artifacts(), self.reducer.table());
        case_debts(arts, tbl, cid, (&self.validators, &mut **ev))
    }
    #[must_use]
    pub fn case_open_receipts(&self, cid: &CaseId) -> Vec<OpenReceipt> {
        compute_case_open_receipts(self.reducer.artifacts(), self.reducer.table(), cid)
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
        self.listed_case_debts(case_id, Listing::Owed)
    }

    #[must_use]
    pub fn answerable(&self, case_id: &CaseId) -> Vec<OpenDebt> {
        self.listed_case_debts(case_id, Listing::Answerable)
    }

    fn listed_case_debts(&self, case_id: &CaseId, listing: Listing) -> Vec<OpenDebt> {
        let mut evals = self.evaluators.borrow_mut();
        compute_case_debts(
            self.reducer.artifacts(),
            self.reducer.table(),
            (case_id, None, listing),
            (&self.validators, &mut **evals),
        )
    }

    #[must_use]
    pub fn seat_debts(&self, seat_id: &SeatId) -> Vec<OpenDebt> {
        self.listed_seat_debts(seat_id, Listing::Owed)
    }

    #[must_use]
    pub fn seat_answerable(&self, seat_id: &SeatId) -> Vec<OpenDebt> {
        self.listed_seat_debts(seat_id, Listing::Answerable)
    }

    #[must_use]
    pub fn seat_optional_steps(&self, seat_id: &SeatId) -> Vec<OptionalStep> {
        let mut evals = self.evaluators.borrow_mut();
        compute_seat_optional_steps(
            self.reducer.artifacts(),
            self.reducer.table(),
            seat_id,
            (&self.validators, &mut **evals),
        )
    }

    fn listed_seat_debts(&self, seat_id: &SeatId, listing: Listing) -> Vec<OpenDebt> {
        let mut evals = self.evaluators.borrow_mut();
        compute_seat_debts(
            self.reducer.artifacts(),
            self.reducer.table(),
            (seat_id, listing),
            (&self.validators, &mut **evals),
        )
    }

    #[must_use]
    pub fn payable_answer_needs(&self, case_id: &CaseId) -> Vec<AnswerNeed> {
        let mut evals = self.evaluators.borrow_mut();
        compute_answer_needs(
            self.reducer.artifacts(),
            self.reducer.table(),
            case_id,
            (&self.validators, &mut **evals),
        )
    }

    #[must_use]
    pub fn awaited_cases(&self, case_id: &CaseId) -> BTreeSet<CaseId> {
        self.with_peer_eval(|eval| {
            case_awaited_cases(
                (self.reducer.artifacts(), self.reducer.table()),
                case_id,
                eval,
            )
        })
    }

    pub(super) fn with_peer_eval<R>(&self, f: impl FnOnce(&mut PeerEval<'_>) -> R) -> R {
        let mut evals = self.evaluators.borrow_mut();
        let mut eval = PeerEval::Check(&self.validators, &mut **evals);
        f(&mut eval)
    }

    #[must_use]
    pub fn message_moves(&self, case_id: &CaseId) -> Vec<MessageMove> {
        let mut evals = self.evaluators.borrow_mut();
        compute_message_moves(
            self.reducer.artifacts(),
            self.reducer.table(),
            case_id,
            (&self.validators, &mut **evals),
        )
    }

    #[must_use]
    pub fn debt_spent_steps(&self, debt: &OpenDebt) -> Option<Vec<StepName>> {
        compute_spent_steps(self.reducer.artifacts(), self.reducer.table(), debt)
    }

    #[must_use]
    pub fn next_steps(&self, case_id: &CaseId) -> Vec<NextStep> {
        let mut evals = self.evaluators.borrow_mut();
        compute_next_steps(
            self.reducer.artifacts(),
            self.reducer.table(),
            case_id,
            (&self.validators, &mut **evals),
        )
    }

    #[must_use]
    pub fn case_progress(&self, case_id: &CaseId) -> Option<CaseProgress> {
        let mut evals = self.evaluators.borrow_mut();
        compute_case_progress(
            self.reducer.artifacts(),
            self.reducer.table(),
            case_id,
            (&self.validators, &mut **evals),
        )
    }

    pub fn admission(
        &self,
        (case_id, seat_id): (&CaseId, &SeatId),
        candidate: &Candidate,
    ) -> Result<Admission, EngineError> {
        let spec = self.spec_for_case(case_id).unwrap_or(&self.cases);
        let mut evals = self.evaluators.borrow_mut();
        admit_seated(
            (self.reducer.artifacts(), spec, self.reducer.table()),
            (case_id, seat_id),
            candidate,
            (&self.validators, &mut **evals),
        )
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
        let mut evals = self.evaluators.borrow_mut();
        (self.read_scope(principal)).snapshot(
            self.reducer.artifacts(),
            self.last_seq,
            (&self.validators, &mut **evals),
        )
    }

    #[must_use]
    pub fn seat_brief(&self, seat_id: &SeatId) -> Option<SeatBrief> {
        let mut evals = self.evaluators.borrow_mut();
        compute_seat_brief(
            self.reducer.artifacts(),
            self.reducer.table(),
            seat_id,
            (&self.validators, &mut **evals),
        )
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
        let mut evals = self.evaluators.borrow_mut();
        self.reducer
            .awaited_checks((&self.validators, &mut **evals))
    }

    #[must_use]
    pub fn case_awaited_checks(&self, case_id: &CaseId) -> Vec<AwaitedCheck> {
        let mut evals = self.evaluators.borrow_mut();
        self.reducer
            .case_awaited_checks(case_id, (&self.validators, &mut **evals))
    }

    #[must_use]
    pub fn case_check_outcome(
        &self,
        case_id: &CaseId,
        check: &CheckId,
        args: &DataMap,
    ) -> Option<bool> {
        let rec = self.reducer.table().cases.get(case_id)?;
        rec.observations
            .get(&(check.clone(), ExactCheckArgs(args.clone())))
            .copied()
    }

    #[must_use]
    pub fn plan_moves(&self, next: &CasesSpec) -> MovePlan {
        let world = (self.reducer.artifacts(), self.reducer.table());
        moves::plan_moves(world, next, &self.validators)
    }

    #[must_use]
    pub fn moved_awaited_checks(&self, mv: &CaseMove, next: &CasesSpec) -> Vec<AwaitedCheck> {
        let world = (self.reducer.artifacts(), self.reducer.table());
        let Ok(moved) = moves::move_case(world, mv, (next, &self.validators)) else {
            return Vec::new();
        };
        let Some(proto) = next.protocols().get(moved.snapshot.protocol()) else {
            return Vec::new();
        };
        let mut evals = self.evaluators.borrow_mut();
        awaited_checks_for_record(
            self.reducer.artifacts(),
            (next, proto),
            self.reducer.table(),
            &moved,
            (&self.validators, &mut **evals),
        )
    }

    pub fn check_move(&self, mv: &CaseMove, next: &CasesSpec) -> Result<(), String> {
        let world = (self.reducer.artifacts(), self.reducer.table());
        moves::move_case(world, mv, (next, &self.validators)).map(drop)
    }

    pub fn move_cases(&mut self, cases: &[CaseMove]) -> Result<Vec<Entry>, EngineError> {
        engine_commands::move_cases(self, cases)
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
        engine_commands::record_action_result(self, case_id, request, outcome)
    }

    #[must_use]
    pub fn open_receipts(&self) -> Vec<OpenReceipt> {
        compute_open_receipts(self.reducer.artifacts(), self.reducer.table())
    }

    #[must_use]
    pub fn next_deadline(&self) -> Option<TimestampMs> {
        let receipts = self.open_receipts();
        receipts
            .iter()
            .filter_map(OpenReceipt::deadline_at)
            .chain(super::ordering::next_expiry(self.reducer.table()))
            .min()
    }

    #[must_use]
    pub fn clock_due(&self, at: TimestampMs) -> bool {
        super::ordering::next_expiry(self.reducer.table()).is_some_and(|expires| expires <= at)
            || self
                .open_receipts()
                .iter()
                .filter_map(OpenReceipt::deadline_at)
                .any(|due| due < at)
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
        engine_commands::record_extension_observation(self, observation, provenance_ref)
    }

    pub fn open_case(
        &mut self,
        protocol: &ProtocolName,
        data: DataMap,
    ) -> Result<OpenedCase, EngineError> {
        engine_commands::open_case(self, protocol, data)
    }

    pub fn open_case_with(&mut self, req: OpenCaseRequest) -> Result<OpenedCase, EngineError> {
        engine_commands::open_external(self, req, OpenOrigin::External)
    }

    pub fn open_case_from_source(
        &mut self,
        req: OpenCaseRequest,
        event: SourceEvent,
    ) -> Result<Option<OpenedCase>, EngineError> {
        engine_commands::open_case_from_source(self, req, event)
    }

    #[must_use]
    pub fn source_last(&self, instance: &NonEmptyString) -> Option<&SourceEvent> {
        Some(&self.reducer.table().sources.get(instance)?.last)
    }

    #[must_use]
    pub fn with_role_bindings(mut self, bindings: BTreeMap<RoleName, RoleBinding>) -> Self {
        self.bindings = bindings;
        self
    }

    pub fn seat_key_for(&self, role: &RoleName, case_id: &CaseId) -> Result<SeatKey, EngineError> {
        engine_commands::seat_key_for(self, role, case_id)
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
        engine_commands::bind_seat_with_labels(self, role, binding, labels)
    }

    pub fn record_work(&mut self, seat_id: &SeatId, work: Work) -> Result<Vec<Entry>, EngineError> {
        engine_commands::record_work(self, seat_id, work)
    }

    pub fn hold_seat(
        &mut self,
        seat_id: &SeatId,
        holder: SeatHolder,
        identity: Option<SeatIdentity>,
    ) -> Result<Vec<Entry>, EngineError> {
        engine_commands::hold_seat(self, seat_id, holder, identity)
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
        engine_commands::close_seat(self, seat_id)
    }

    pub fn set_role_availability(
        &mut self,
        role: RoleName,
        availability: RoleAvailability,
        reason: Option<NonEmptyString>,
    ) -> Result<Vec<Entry>, EngineError> {
        engine_commands::set_role_availability(self, role, availability, reason)
    }

    pub fn observe_check(
        &mut self,
        check: &CheckId,
        args: &DataMap,
        outcome: CheckOutcome,
        hint: Option<&str>,
    ) -> Result<Vec<Entry>, EngineError> {
        engine_commands::observe_check_inner(self, (check, args), outcome, (hint, None))
    }

    pub fn observe_check_with_evidence(
        &mut self,
        check: &CheckId,
        args: &DataMap,
        outcome: CheckOutcome,
        evidence: Option<&Evidence>,
    ) -> Result<Vec<Entry>, EngineError> {
        engine_commands::observe_check_inner(self, (check, args), outcome, (None, evidence))
    }

    pub fn observe_invalid_advisory_check(
        &mut self,
        check: &CheckId,
        args: &DataMap,
        reason: &str,
    ) -> Result<Vec<Entry>, EngineError> {
        engine_commands::observe_invalid_advisory_check(self, (check, args), reason)
    }

    pub fn advance_clock(&mut self) -> Result<Vec<Entry>, EngineError> {
        engine_commands::advance_clock(self)
    }

    pub fn record_read(
        &mut self,
        case_id: &CaseId,
        seat_id: &SeatId,
        message: &FactId,
    ) -> Result<Vec<Entry>, EngineError> {
        engine_commands::record_read(self, case_id, seat_id, message)
    }

    pub fn cancel_case(
        &mut self,
        case_id: &CaseId,
        reason: String,
    ) -> Result<Vec<Entry>, EngineError> {
        engine_commands::cancel_case(self, case_id, reason)
    }

    pub fn record_wait(
        &mut self,
        case_id: &CaseId,
        seat_id: &SeatId,
        targets: Vec<WaitTarget>,
        reason: Option<NonEmptyString>,
    ) -> Result<Vec<Entry>, EngineError> {
        run_record_wait(self, (case_id, seat_id), targets, reason)
    }

    pub fn rehearse_wait(
        &mut self,
        case_id: &CaseId,
        seat_id: &SeatId,
        targets: Vec<WaitTarget>,
        reason: Option<NonEmptyString>,
    ) -> Result<Vec<Entry>, EngineError> {
        self.rehearsing = true;
        let staged = run_record_wait(self, (case_id, seat_id), targets, reason);
        self.rehearsing = false;
        staged
    }

    pub fn withdraw_case(
        &mut self,
        case_id: &CaseId,
        seat_id: &SeatId,
        reason: Option<NonEmptyString>,
    ) -> Result<Vec<Entry>, EngineError> {
        run_withdraw_case(self, (case_id, seat_id), reason)
    }

    pub fn rehearse_withdraw(
        &mut self,
        case_id: &CaseId,
        seat_id: &SeatId,
        reason: Option<NonEmptyString>,
    ) -> Result<Vec<Entry>, EngineError> {
        self.rehearsing = true;
        let staged = run_withdraw_case(self, (case_id, seat_id), reason);
        self.rehearsing = false;
        staged
    }

    pub fn draft_send_input(
        &self,
        case_id: &CaseId,
        seat_id: &SeatId,
        (shape, variant): (SchemaName, Option<String>),
        rendered: String,
    ) -> Result<SendInput, EngineError> {
        engine_commands::draft_send_input(self, case_id, seat_id, (shape, variant), rendered)
    }

    pub fn decide_draft(&mut self, input: &SendInput) -> Result<SendVerdict, EngineError> {
        engine_commands::decide_draft(self, input)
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

    pub fn record_notice(&mut self, req: RecordNoticeRequest) -> Result<Vec<Entry>, EngineError> {
        run_record_notice(
            self,
            (&req.case_id, &req.to_role, &req.message_kind),
            (req.payload, req.rendered),
        )
    }

    pub(super) const fn spec_cases(&self) -> &CasesSpec {
        &self.cases
    }

    pub(super) const fn reducer(&self) -> &WorldReducer {
        &self.reducer
    }

    pub(super) fn new_batch(&self) -> StagedBatch {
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
            evaluators: StagerEval::Live(&mut **self.evaluators.get_mut()),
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
        self.finalize_staged_batch(staged)
    }

    pub(super) fn finalize_staged_batch(
        &mut self,
        staged: StagedBatch,
    ) -> Result<Vec<Entry>, EngineError> {
        if self.rehearsing {
            return Ok(staged.entries);
        }
        let seqs = self.store.append_batch(&staged.entries)?;
        if let Some(last) = seqs.last() {
            self.last_seq = self.last_seq.max(last.as_u64());
            self.last_at = Some(staged.at);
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

impl<C: Clock> Engine<MemoryTrailStore, C> {
    pub fn fork(
        &self,
        (suffix, known_specs): (Vec<StoredEntry>, &[CasesSpec]),
        clock: C,
        validators: ValidatorRegistry,
        (evaluators, send_gate): (
            Box<dyn CheckEvaluator>,
            impl FnOnce(Option<&NamespacedName>) -> Result<Option<Box<dyn SendGate>>, GateError>,
        ),
    ) -> Result<Self, EngineError> {
        let mut engine = Self {
            cases: self.cases.clone(),
            bindings: BTreeMap::new(),
            store: self.store.clone(),
            clock,
            validators,
            evaluators: RefCell::new(evaluators),
            send_gate: None,
            reducer: self.reducer.clone(),
            next_case: self.next_case,
            next_seat: self.next_seat,
            next_batch: self.next_batch,
            next_fact: self.next_fact,
            next_hook_step: self.next_hook_step,
            last_seq: self.last_seq,
            last_at: self.last_at,
            facts_replayed: 0,
            seen_batches: self.seen_batches.clone(),
            rehearsing: false,
        };
        if !suffix.is_empty() {
            engine_commands::fold_onto_store(&mut engine, suffix, known_specs)?;
        }
        let gate = send_gate(engine.cases.hooks().send.as_ref()).map_err(EngineError::Gate)?;
        engine.send_gate = pair_send_gate(&engine.cases, gate)?;
        Ok(engine)
    }
}

#[derive(Clone, Copy)]
pub(super) struct NextCounters {
    pub(super) case: u64,
    pub(super) seat: u64,
    pub(super) batch: u64,
    pub(super) fact: u64,
    pub(super) hook_step: u64,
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
