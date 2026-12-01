mod acks;
mod admission;
mod adoption;
mod answer;
mod brief;
mod computed;
mod delivery;
mod digest;
mod effects;
mod engine;
mod engine_commands;
mod engine_errors;
mod engine_ops;
mod engine_stager;
mod inbox;
mod queries;
mod read;
mod reducer;
mod refusal;
mod rule_version;
mod steps;

pub use self::admission::{Admission, Candidate};
pub use self::adoption::AdoptionPlan;
pub use self::answer::{AdmittedAnswer, answer_instructions, answer_instructions_for_variant};
pub use self::brief::{
    BriefCaseGuide, BriefCaseSummary, BriefClassGuide, BriefCondition, BriefConditionGuide,
    BriefContractGuide, BriefDebt, BriefFileRef, BriefGuideSet, BriefParentOrder, BriefStep,
    BriefStepGuide, BriefYou, SeatBrief,
};
pub use self::delivery::AckStatus;
pub use self::engine::Engine;
pub use self::engine_errors::{
    BoundSeat, EngineError, OpenCaseRequest, OpenedCase, RoleAvailability, SendMessageRequest,
};
pub use self::inbox::{SeatDelivery, SeatMessage};
pub use self::queries::{
    AnswerNeed, DebtReason, DebtSubject, MessageMove, OpenDebt, OpenReceipt, ReceiptKind,
};
pub use self::read::{AwaitedCase, CaseDoc, ReadScope, ReadSnapshot, SeatDoc, SeatFilter};
pub use self::refusal::Refusal;

use self::acks::{apply_ack_missed, apply_miss_open_refused, restage_batch};
use self::brief::compute_seat_brief;
use self::computed::{
    BatchEvaluator, RecordedPlugins, Selector, recorded_answers, select_step, verify_check_method,
};
use self::delivery::{PendingDelivery, RecordedMessage, apply_delivery_fact, apply_hook_observed};
use self::effects::PendingEffect;
use self::engine::NextCounters;
use self::queries::{compute_case_debts, compute_seat_debts, compute_table_seat_view};
use self::reducer::{apply_open_t5a, apply_t5a_fact, has_open_children};
use self::rule_version::{OpenRules, batch_version};
use self::steps::{apply_step_taken_t5a, cases_awaiting};
use crate::protocol::{
    ActionId, ArgValue, BoundKey, BoundLimit, CaseId, CasesHash, CasesSpec, CheckId, CheckKind,
    ClassName, DataMap, ExactJson, FactId, JsonInteger, MessageKindName, NeedSpec, NonEmptyString,
    ProtocolName, ProtocolSpec, RoleName, StateName, StepName, ValidatorRegistry, cmp_data_map,
    validate_data_map,
};
use crate::seat::{Principal, SeatId, SeatLabels, SeatRecord, SeatView, SeatingCase};
use crate::trail::{
    AnswerShape, BatchId, CheckMethod, ChildEndOutcome, Entry, Evidence, ExtensionObservation,
    ExtensionPoint, Fact, Seq, SourceEvent, StepIndex, StoreError, StoredEntry, TrailError,
    TrailStore,
};
use crate::world::{CheckEvaluator, NoEvaluators, TimestampMs};
use core::cmp::Ordering;
use core::fmt::Display;
use core::ops::Deref;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckOutcome {
    Passed,
    Failed,
}

impl CheckOutcome {
    #[must_use]
    pub const fn is_ok(self) -> bool {
        matches!(self, Self::Passed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CasePhase {
    Open,
    FinalPendingEffects,
    Closed,
    Cancelled,
}

impl CasePhase {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::FinalPendingEffects => "final-pending-effects",
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseSnapshot {
    id: CaseId,
    protocol: ProtocolName,
    spec_version: CasesHash,
    parent: Option<CaseId>,
    for_role: Option<RoleName>,
    scope: Option<NonEmptyString>,
    state: StateName,
    phase: CasePhase,
    visit: JsonInteger,
    data: DataMap,
    cancel_reason: Option<String>,
}

impl CaseSnapshot {
    #[must_use]
    pub const fn id(&self) -> &CaseId {
        &self.id
    }

    #[must_use]
    pub const fn protocol(&self) -> &ProtocolName {
        &self.protocol
    }

    #[must_use]
    pub const fn spec_version(&self) -> &CasesHash {
        &self.spec_version
    }

    #[must_use]
    pub const fn parent(&self) -> Option<&CaseId> {
        self.parent.as_ref()
    }

    #[must_use]
    pub const fn for_role(&self) -> Option<&RoleName> {
        self.for_role.as_ref()
    }

    #[must_use]
    pub fn scope(&self) -> Option<&str> {
        self.scope.as_ref().map(NonEmptyString::as_str)
    }

    #[must_use]
    pub const fn state(&self) -> &StateName {
        &self.state
    }

    #[must_use]
    pub const fn phase(&self) -> CasePhase {
        self.phase
    }

    #[must_use]
    pub const fn visit(&self) -> u64 {
        self.visit.as_i64().unsigned_abs()
    }

    pub(super) const fn visit_int(&self) -> JsonInteger {
        self.visit
    }

    #[must_use]
    pub const fn data(&self) -> &DataMap {
        &self.data
    }

    #[must_use]
    pub fn cancel_reason(&self) -> Option<&str> {
        self.cancel_reason.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionOutcome {
    Succeeded {
        output: ExactJson,
        evidence: Option<Evidence>,
    },
    Failed {
        code: NonEmptyString,
        output: ExactJson,
        evidence: Option<Evidence>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAction {
    case_id: CaseId,
    request: FactId,
    step: StepName,
    action: ActionId,
    args: DataMap,
}

impl PendingAction {
    #[must_use]
    pub const fn new(
        case_id: CaseId,
        request: FactId,
        step: StepName,
        action: ActionId,
        args: DataMap,
    ) -> Self {
        Self {
            case_id,
            request,
            step,
            action,
            args,
        }
    }

    #[must_use]
    pub const fn case_id(&self) -> &CaseId {
        &self.case_id
    }

    #[must_use]
    pub const fn request(&self) -> &FactId {
        &self.request
    }

    #[must_use]
    pub const fn step(&self) -> &StepName {
        &self.step
    }

    #[must_use]
    pub const fn action(&self) -> &ActionId {
        &self.action
    }

    #[must_use]
    pub const fn args(&self) -> &DataMap {
        &self.args
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitedCheck {
    check: CheckId,
    args: DataMap,
}

impl AwaitedCheck {
    #[must_use]
    pub const fn new(check: CheckId, args: DataMap) -> Self {
        Self { check, args }
    }

    #[must_use]
    pub const fn check(&self) -> &CheckId {
        &self.check
    }

    #[must_use]
    pub const fn args(&self) -> &DataMap {
        &self.args
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReplayError {
    #[error("invalid spec adoption: {reason}")]
    InvalidAdoption { reason: String },
    #[error("trail store error: {0}")]
    Store(#[from] StoreError),
    #[error("invalid trail entry: {0}")]
    InvalidTrailEntry(#[from] TrailError),
    #[error("spec artifact hash mismatch: expected {expected}, actual {actual}")]
    ArtifactHashMismatch { expected: String, actual: String },
    #[error("invalid spec artifact {cases_hash}: {message}")]
    InvalidSpecArtifact { cases_hash: String, message: String },
    #[error("missing spec artifact {cases_hash}")]
    MissingSpecArtifact { cases_hash: String },
    #[error("missing rules artifact {rules_hash}")]
    MissingRulesArtifact { rules_hash: String },
    #[error("invalid or non-monotonic trail sequence")]
    InvalidSequence,
    #[error("batch {batch_id} split across non-contiguous trail entries")]
    SplitBatch { batch_id: String },
    #[error("batch {batch_id} ended with unclosed final case {case_id}")]
    IncompleteBatch { batch_id: String, case_id: String },
    #[error("batch {batch_id} ended with enabled step {step} not taken on case {case_id}")]
    IncompleteBatchPendingStep {
        batch_id: String,
        case_id: String,
        step: String,
    },
    #[error("batch {batch_id} left case {case_id} undecided: {reason}")]
    UndecidedBatch {
        batch_id: String,
        case_id: String,
        reason: String,
    },
    #[error("step {step} on {case_id} is not the step live chooses: {reason}")]
    UndecidedStep {
        case_id: String,
        step: String,
        reason: String,
    },
    #[error(
        "check {check} on case {case_id} answers an evaluation its batch already answered differently"
    )]
    ConflictingCheckAnswer { case_id: String, check: String },
    #[error("duplicate case open for {case_id}")]
    DuplicateCaseOpen { case_id: String },
    #[error("unknown case {case_id}")]
    UnknownCase { case_id: String },
    #[error("unknown protocol {protocol} in spec {cases_hash}")]
    UnknownProtocol {
        protocol: String,
        cases_hash: String,
    },
    #[error("invalid case data on {case_id}: {message}")]
    InvalidCaseData { case_id: String, message: String },
    #[error("pinned version mismatch on {case_id}: expected {expected}, got {actual}")]
    PinnedVersionMismatch {
        case_id: String,
        expected: String,
        actual: String,
    },
    #[error("impossible transition on {case_id}: step {step} ({from} -> {to}, visit {visit})")]
    ImpossibleTransition {
        case_id: String,
        step: String,
        from: String,
        to: String,
        visit: u64,
    },
    #[error("unjustified transition on {case_id}: step {step} lacks visit-scoped evidence")]
    UnjustifiedTransition { case_id: String, step: String },
    #[error("invalid close on {case_id}: {reason}")]
    InvalidClose { case_id: String, reason: String },
    #[error("invalid cancel on {case_id}: {reason}")]
    InvalidCancel { case_id: String, reason: String },
    #[error("observation on non-open case {case_id}")]
    ObservationOnClosedCase { case_id: String },
    #[error("unknown check {check} observed on case {case_id}")]
    UnknownCheck { case_id: String, check: String },
    #[error("invalid check args for {check} on case {case_id}: {message}")]
    InvalidCheckArgs {
        case_id: String,
        check: String,
        message: String,
    },
    #[error("forbidden initial field {field:?} on case {case_id}")]
    ForbiddenInitialField { case_id: String, field: String },
    #[error("unknown predecessor {predecessor} for case {case_id}")]
    UnknownPredecessor {
        case_id: String,
        predecessor: String,
    },
    #[error("predecessor {predecessor} for case {case_id} is not closed")]
    PredecessorNotClosed {
        case_id: String,
        predecessor: String,
    },
    #[error(
        "predecessor {predecessor} for case {case_id} has protocol {actual}, expected {expected}"
    )]
    PredecessorProtocolMismatch {
        case_id: String,
        predecessor: String,
        expected: String,
        actual: String,
    },
    #[error("predecessor {predecessor} for case {case_id} is missing field {field:?}")]
    PredecessorFieldMissing {
        case_id: String,
        predecessor: String,
        field: String,
    },
    #[error("unjustified child open on {case_id}: {reason}")]
    UnjustifiedChildOpen { case_id: String, reason: String },
    #[error(
        "seat {seat_id} is already bound; a later seat-bound may only change an active seat's holder"
    )]
    DuplicateSeat { seat_id: String },
    #[error("invalid seat {seat_id}: {reason}")]
    InvalidSeat { seat_id: String, reason: String },
    #[error("work {work_id} of seat {seat_id} is already recorded")]
    DuplicateWork { seat_id: String, work_id: String },
    #[error("source {instance} already opened a case for key {key}")]
    DuplicateSourceEvent { instance: String, key: String },
    #[error("unknown role {role}")]
    UnknownRole { role: String },
    #[error("invalid answer on {case_id}: {reason}")]
    InvalidAnswer { case_id: String, reason: String },
    #[error("unjustified authorization on {case_id}: {reason}")]
    UnjustifiedAuthorization { case_id: String, reason: String },
    #[error("invalid message on {case_id}: {reason}")]
    InvalidMessage { case_id: String, reason: String },
    #[error("unjustified effect on {case_id}: {reason}")]
    UnjustifiedEffect { case_id: String, reason: String },
    #[error("invalid bound on {case_id}: {reason}")]
    InvalidBound { case_id: String, reason: String },
    #[error("invalid child-ended on {case_id}: {reason}")]
    InvalidChildEnded { case_id: String, reason: String },
    #[error("batch {batch_id} ended with pending step effects")]
    IncompleteBatchPendingEffects { batch_id: String },
    #[error("batch {batch_id} ended with unconsumed evidence on {case_id}")]
    OrphanBatchEvidence { batch_id: String, case_id: String },
    #[error("invalid check method for {check} on case {case_id}: {reason}")]
    InvalidCheckMethod {
        case_id: String,
        check: String,
        reason: String,
    },
    #[error("duplicate extension observation for step {step_index}")]
    DuplicateExtensionObservation { step_index: u64 },
    #[error("unjustified {kind}: {reason}")]
    UnjustifiedAckFact { kind: String, reason: String },
    #[error("invalid delivery on {case_id}: {reason}")]
    InvalidDelivery { case_id: String, reason: String },
    #[error("batch {batch_id} ended with pending message delivery on {case_id}")]
    IncompleteBatchPendingDelivery { batch_id: String, case_id: String },
    #[error("batch {batch_id} has entries recorded at different times")]
    InconsistentBatchTimestamp { batch_id: String },
    #[error("case-opened {case_id} records markers {markers}, which no rule version writes")]
    UnwrittenOpenMarkers { case_id: String, markers: String },
    #[error("batch {batch_id} opens cases under more than one rule version")]
    MixedOpenMarkers { batch_id: String },
    #[error("batch {batch_id} omits a due ack-missed")]
    MissingDueMiss { batch_id: String },
    #[error("batch {batch_id} omits or alters the effect of a miss")]
    MissingMissEffect { batch_id: String },
    #[error("batch {batch_id} differs from what live staging writes at entry {index}")]
    RestageMismatch { batch_id: String, index: usize },
}

pub(super) enum CheckArgProblem {
    UnknownCheck,
    InvalidArgs(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PendingBound {
    pub bound: BoundKey,
    pub step: StepName,
    pub limit: BoundLimit,
    pub owner_role: RoleName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AnswerEvidence {
    pub seat_id: SeatId,
    pub role: RoleName,
    pub labels: SeatLabels,
    pub shape: AnswerShape,
    pub payload: DataMap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BatchAnswer {
    pub fact: FactId,
    pub evidence: AnswerEvidence,
}

impl Deref for BatchAnswer {
    type Target = AnswerEvidence;
    fn deref(&self) -> &AnswerEvidence {
        &self.evidence
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BatchAuthorization {
    pub class: ClassName,
    pub by_seat: SeatId,
    pub by_role: RoleName,
    pub on_behalf_of: Option<RoleName>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BatchMessage {
    pub from_role: Option<RoleName>,
    pub message_kind: MessageKindName,
}

#[derive(Debug, Clone)]
pub(super) struct ExactCheckArgs(pub DataMap);

pub(super) type Seams<'a> = (&'a ValidatorRegistry, &'a mut dyn CheckEvaluator);

pub(super) type ComputedHolds = BTreeMap<(CheckId, ExactCheckArgs), bool>;

impl Ord for ExactCheckArgs {
    fn cmp(&self, other: &Self) -> Ordering {
        cmp_data_map(&self.0, &other.0)
    }
}

impl PartialOrd for ExactCheckArgs {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for ExactCheckArgs {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for ExactCheckArgs {}

#[derive(Debug, Clone)]
pub(super) struct CaseRecord {
    pub snapshot: CaseSnapshot,
    pub observations: ComputedHolds,
    pub effective_bounds: BTreeMap<BoundKey, BoundLimit>,
    pub bound_counts: BTreeMap<BoundKey, u64>,
    pub pending_bound: Option<PendingBound>,
    pub locked_bounds: BTreeSet<BoundKey>,
    pub reached_bounds: BTreeSet<BoundKey>,
    pub rules: OpenRules,
    pub children: BTreeSet<CaseId>,
    pub messages: Vec<RecordedMessage>,
    pub lineage: Vec<(ProtocolName, CaseId)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BoundRule {
    Linked,
    PreT8a,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeliveryRule {
    Tracked(TrackedRule),
    PreT6a,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TrackedRule {
    pub hook_args: HookArgs,
    pub withheld_owes_no_receipt: bool,
}

impl TrackedRule {
    pub(super) const PRE_ORIGIN: Self = Self {
        hook_args: HookArgs::NoOrigin,
        withheld_owes_no_receipt: false,
    };
    pub(super) const SEND_ORIGIN: Self = Self {
        hook_args: HookArgs::WithOrigin,
        withheld_owes_no_receipt: true,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HookArgs {
    NoOrigin,
    WithOrigin,
}

impl CaseRecord {
    pub(super) const fn new_open(
        snapshot: CaseSnapshot,
        effective_bounds: BTreeMap<BoundKey, BoundLimit>,
        rules: OpenRules,
        lineage: Vec<(ProtocolName, CaseId)>,
    ) -> Self {
        Self {
            snapshot,
            observations: BTreeMap::new(),
            effective_bounds,
            bound_counts: BTreeMap::new(),
            pending_bound: None,
            locked_bounds: BTreeSet::new(),
            reached_bounds: BTreeSet::new(),
            rules,
            children: BTreeSet::new(),
            messages: Vec::new(),
            lineage,
        }
    }

    pub(super) fn seating(&self) -> SeatingCase<'_> {
        SeatingCase {
            id: &self.snapshot.id,
            data: &self.snapshot.data,
            lineage: &self.lineage,
            legacy_scope: self.snapshot.scope(),
            case_bound_roles: &self.rules.case_bound_roles,
        }
    }
}

pub(super) type PendingChildEnd = (CaseId, ProtocolName, ChildEndOutcome);

#[derive(Debug, Clone, Default)]
pub(super) struct CaseTable {
    pub cases: BTreeMap<CaseId, CaseRecord>,
    pub seats: BTreeMap<SeatId, SeatRecord>,
    pub role_availability: BTreeMap<RoleName, bool>,
    pub batch_answers: BTreeMap<CaseId, BatchAnswer>,
    pub batch_authorizations: BTreeMap<CaseId, BatchAuthorization>,
    pub batch_messages: BTreeMap<CaseId, BatchMessage>,
    pub pending_effects: VecDeque<PendingEffect>,
    pub pending_actions: BTreeMap<FactId, PendingAction>,
    pub pending_aborts: BTreeMap<CaseId, NonEmptyString>,
    pub pending_child_ended: BTreeMap<CaseId, PendingChildEnd>,
    pub pending_deliveries: VecDeque<PendingDelivery>,
    pub pending_hook_observation: Option<ExtensionObservation>,
    pub batch_entered: BTreeSet<CaseId>,
    pub batch_touched: BTreeSet<CaseId>,
    pub batch_checks: BTreeMap<CaseId, Vec<Fact>>,
    pub open_acks: BTreeSet<CaseId>,
    pub sources: BTreeMap<NonEmptyString, SourceRecord>,
}

#[derive(Debug, Clone)]
pub(super) struct SourceRecord {
    pub keys: BTreeSet<NonEmptyString>,
    pub last: SourceEvent,
}

impl CaseTable {
    pub(super) fn sync_open_acks(&mut self, case_id: &CaseId) {
        let open = self
            .cases
            .get(case_id)
            .is_some_and(|rec| rec.messages.iter().any(|m| m.ack_status == AckStatus::Open));
        if open {
            self.open_acks.insert(case_id.clone());
        } else {
            self.open_acks.remove(case_id);
        }
    }

    pub(super) fn role_available(&self, role: &RoleName) -> bool {
        self.role_availability.get(role).copied().unwrap_or(true)
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct WorldReducer {
    artifacts: BTreeMap<CasesHash, CasesSpec>,
    table: CaseTable,
    extension_observations: BTreeMap<StepIndex, ExtensionObservation>,
    adoption: Option<adoption::AdoptedVersion>,
    rules: adoption::RulesState,
}

pub(super) struct StepMove<'a> {
    pub step: &'a StepName,
    pub from: &'a StateName,
    pub to: &'a StateName,
    pub visit: JsonInteger,
}

impl WorldReducer {
    pub(super) fn new() -> Self {
        Self {
            artifacts: BTreeMap::new(),
            table: CaseTable::default(),
            extension_observations: BTreeMap::new(),
            adoption: None,
            rules: adoption::RulesState::default(),
        }
    }

    pub(super) fn register_artifact(&mut self, spec: CasesSpec) {
        self.artifacts.insert(spec.cases_hash().clone(), spec);
    }

    pub(super) fn snapshots(&self) -> BTreeMap<CaseId, CaseSnapshot> {
        self.table
            .cases
            .iter()
            .map(|(id, rec)| (id.clone(), rec.snapshot.clone()))
            .collect()
    }

    pub(super) fn snapshot(&self, id: &CaseId) -> Option<&CaseSnapshot> {
        self.table.cases.get(id).map(|rec| &rec.snapshot)
    }

    pub(super) const fn artifacts(&self) -> &BTreeMap<CasesHash, CasesSpec> {
        &self.artifacts
    }

    pub(super) const fn table(&self) -> &CaseTable {
        &self.table
    }

    pub(super) const fn extension_observations(
        &self,
    ) -> &BTreeMap<StepIndex, ExtensionObservation> {
        &self.extension_observations
    }

    const fn adopted(&self) -> Option<&adoption::AdoptedVersion> {
        self.adoption.as_ref()
    }

    fn record_adoption(&mut self, version: adoption::AdoptedVersion) {
        self.adoption = Some(version);
    }

    pub(super) fn check_extension_observation(
        &self,
        spec_hash: &CasesHash,
        obs: &ExtensionObservation,
    ) -> Result<(), ReplayError> {
        if !self.artifacts.contains_key(spec_hash) {
            return Err(ReplayError::MissingSpecArtifact {
                cases_hash: spec_hash.as_str().to_owned(),
            });
        }
        if self.extension_observations.contains_key(&obs.step_index()) {
            return Err(ReplayError::DuplicateExtensionObservation {
                step_index: obs.step_index().as_u64(),
            });
        }
        Ok(())
    }

    pub(super) fn apply_extension_observation(
        &mut self,
        spec_hash: &CasesHash,
        obs: ExtensionObservation,
    ) -> Result<(), ReplayError> {
        self.check_extension_observation(spec_hash, &obs)?;
        self.extension_observations.insert(obs.step_index(), obs);
        Ok(())
    }

    pub(super) fn apply_entry(
        &mut self,
        entry: &Entry,
        validators: &ValidatorRegistry,
        evaluators: &mut dyn CheckEvaluator,
    ) -> Result<(), ReplayError> {
        if let Fact::ExtensionObserved(obs) = entry.fact()
            && matches!(obs.point(), ExtensionPoint::Input(_))
        {
            return self.apply_extension_observation(entry.spec_version(), obs.clone());
        }
        apply_entry_to_table(
            &self.artifacts,
            &mut self.table,
            entry,
            (validators, evaluators),
        )
    }

    pub(super) fn replace_table(&mut self, table: CaseTable) {
        self.table = table;
    }

    pub(super) fn apply_input_observations(&mut self, batch: &[Entry]) -> Result<(), ReplayError> {
        for entry in batch {
            if let Fact::ExtensionObserved(obs) = entry.fact()
                && matches!(obs.point(), ExtensionPoint::Input(_))
            {
                self.apply_extension_observation(entry.spec_version(), obs.clone())?;
            }
        }
        Ok(())
    }

    pub(super) fn awaited_checks(&self) -> Vec<AwaitedCheck> {
        let mut seen = BTreeSet::new();
        let all = self
            .table
            .cases
            .values()
            .flat_map(|rec| self.awaited_by(rec));
        let fresh = all.filter(|c| seen.insert((c.check.clone(), ExactCheckArgs(c.args.clone()))));
        fresh.collect()
    }

    pub(super) fn case_awaited_checks(&self, case_id: &CaseId) -> Vec<AwaitedCheck> {
        (self.table.cases.get(case_id)).map_or_else(Vec::new, |rec| self.awaited_by(rec))
    }

    fn awaited_by(&self, rec: &CaseRecord) -> Vec<AwaitedCheck> {
        if rec.snapshot.phase != CasePhase::Open {
            return Vec::new();
        }
        let Some(spec) = self.artifacts.get(&rec.snapshot.spec_version) else {
            return Vec::new();
        };
        let Some(proto) = spec.protocols().get(&rec.snapshot.protocol) else {
            return Vec::new();
        };
        let mut seen: BTreeSet<(CheckId, ExactCheckArgs)> = BTreeSet::new();
        let checks = resolved_step_checks(proto, rec).into_iter().filter(|rc| {
            let key = (rc.check.clone(), ExactCheckArgs(rc.args.clone()));
            spec.checks()
                .get(&rc.check)
                .is_some_and(|decl| decl.kind == CheckKind::Observed)
                && rec.observations.get(&key) != Some(&true)
                && seen.insert(key)
        });
        checks
            .map(|rc| AwaitedCheck::new(rc.check, rc.args))
            .collect()
    }

    pub(super) fn verify_batch_complete(
        &mut self,
        batch_id: &BatchId,
        seams: Seams<'_>,
    ) -> Result<(), ReplayError> {
        verify_table_batch_complete(&self.artifacts, &mut self.table, batch_id, seams)
    }
}

pub(super) fn verify_table_batch_complete(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    batch_id: &BatchId,
    (validators, evaluators): Seams<'_>,
) -> Result<(), ReplayError> {
    if !table.pending_effects.is_empty() {
        return Err(ReplayError::IncompleteBatchPendingEffects {
            batch_id: batch_id.as_str().to_owned(),
        });
    }
    if let Some(cid) = table
        .batch_answers
        .keys()
        .chain(table.batch_authorizations.keys())
        .next()
    {
        return Err(ReplayError::OrphanBatchEvidence {
            batch_id: batch_id.as_str().to_owned(),
            case_id: cid.as_str().to_owned(),
        });
    }
    let final_pending = table.batch_touched.iter().filter(|id| {
        (table.cases.get(*id))
            .is_some_and(|rec| rec.snapshot.phase == CasePhase::FinalPendingEffects)
    });
    if let Some(cid) = table
        .pending_aborts
        .keys()
        .chain(table.pending_child_ended.keys())
        .chain(final_pending)
        .next()
    {
        return Err(ReplayError::IncompleteBatch {
            batch_id: batch_id.as_str().to_owned(),
            case_id: cid.as_str().to_owned(),
        });
    }
    let mut sel = Selector {
        validators,
        evaluators,
    };
    for id in &table.batch_touched {
        verify_no_step_left(artifacts, table, (batch_id, id), &mut sel)?;
    }
    verify_batch_deliveries_settled(table, batch_id)?;
    table.batch_messages.clear();
    table.batch_entered.clear();
    table.batch_touched.clear();
    table.batch_checks.clear();
    Ok(())
}

fn verify_batch_deliveries_settled(
    table: &CaseTable,
    batch_id: &BatchId,
) -> Result<(), ReplayError> {
    if let Some(pending) = table.pending_deliveries.front() {
        return Err(ReplayError::IncompleteBatchPendingDelivery {
            batch_id: batch_id.as_str().to_owned(),
            case_id: pending.case_id.as_str().to_owned(),
        });
    }
    if table.pending_hook_observation.is_some() {
        return Err(ReplayError::InvalidDelivery {
            case_id: String::new(),
            reason: String::from("orphan send hook observation at end of batch"),
        });
    }
    Ok(())
}
fn verify_no_step_left(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (batch_id, id): (&BatchId, &CaseId),
    sel: &mut Selector<'_>,
) -> Result<(), ReplayError> {
    let undecided = |reason: String| ReplayError::UndecidedBatch {
        batch_id: batch_id.as_str().to_owned(),
        case_id: id.as_str().to_owned(),
        reason,
    };
    let Some(rec) = table.cases.get(id) else {
        return Ok(());
    };
    let recorded = table.batch_checks.get(id).map_or(&[][..], Vec::as_slice);
    let Some(spec) = artifacts.get(&rec.snapshot.spec_version) else {
        return Ok(());
    };
    let Some(proto) = spec.protocols().get(&rec.snapshot.protocol) else {
        return Ok(());
    };
    let decision =
        select_step(table, (spec, proto), id, sel).map_err(|e| undecided(e.to_string()))?;
    if let Some(step) = decision.step {
        return Err(ReplayError::IncompleteBatchPendingStep {
            batch_id: batch_id.as_str().to_owned(),
            case_id: id.as_str().to_owned(),
            step: step.name.as_str().to_owned(),
        });
    }
    if decision.facts != recorded {
        return Err(undecided(String::from(UNDECIDED_CHECKS)));
    }
    Ok(())
}

pub(super) const UNDECIDED_CHECKS: &str = "recorded checks are not the ones its decision rests on";

pub(super) fn apply_entry_to_table(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    entry: &Entry,
    seams: Seams<'_>,
) -> Result<(), ReplayError> {
    let spec_hash = entry.spec_version();
    let spec = artifacts
        .get(spec_hash)
        .ok_or_else(|| ReplayError::MissingSpecArtifact {
            cases_hash: spec_hash.as_str().to_owned(),
        })?;
    let target = (entry.fact(), entry.id());
    apply_fact_to_table(artifacts, table, (spec, entry.at()), target, seams)?;
    if let Fact::CaseOpened { case_id, .. } | Fact::StepTaken { case_id, .. } = entry.fact() {
        table.batch_entered.insert(case_id.clone());
    }
    let touched = touched_cases(table, entry.fact());
    table.batch_touched.extend(touched);
    let waiters = cases_awaiting(artifacts, table, entry.fact());
    table.batch_touched.extend(waiters);
    Ok(())
}

fn touched_cases(table: &CaseTable, fact: &Fact) -> Vec<CaseId> {
    let parent_of = |case_id: &CaseId| {
        table
            .cases
            .get(case_id)
            .and_then(|rec| rec.snapshot.parent.clone())
    };
    match fact {
        Fact::CaseOpened {
            case_id, parent, ..
        } => [Some(case_id.clone()), parent.clone()]
            .into_iter()
            .flatten()
            .collect(),
        Fact::StepTaken { case_id, .. } | Fact::CaseDataRecorded { case_id, .. } => {
            [Some(case_id.clone()), parent_of(case_id)]
                .into_iter()
                .flatten()
                .collect()
        }
        Fact::ChildEnded { parent_case_id, .. } => vec![parent_case_id.clone()],
        Fact::CheckObserved { case_id, .. }
        | Fact::AnswerRecorded { case_id, .. }
        | Fact::AuthorizationRecorded { case_id, .. }
        | Fact::MessageRecorded { case_id, .. }
        | Fact::BoundLimitReached { case_id, .. }
        | Fact::BoundResolved { case_id, .. } => vec![case_id.clone()],
        Fact::SpecAdopted { .. }
        | Fact::RulesAdopted { .. }
        | Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. }
        | Fact::ClockAdvanced { .. }
        | Fact::MessageDelivered(_)
        | Fact::MessageWithheld { .. }
        | Fact::MessageRead { .. }
        | Fact::MessageAcked { .. }
        | Fact::AckMissed { .. }
        | Fact::AckMissOpenRefused { .. }
        | Fact::SeatBound { .. }
        | Fact::SeatClosed { .. }
        | Fact::RoleAvailabilityChanged { .. }
        | Fact::ExtensionObserved(_)
        | Fact::ActionRequested { .. }
        | Fact::ActionCompleted { .. }
        | Fact::WorkRecorded { .. } => Vec::new(),
    }
}

pub(super) fn unjustified_ack_fact(fact: &Fact) -> ReplayError {
    ReplayError::UnjustifiedAckFact {
        kind: fact.kind_str().to_owned(),
        reason: String::from("this engine does not record acks or deadlines"),
    }
}

fn apply_fact_to_table(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    (spec, at): (&CasesSpec, TimestampMs),
    (fact, fact_id): (&Fact, &FactId),
    seams: Seams<'_>,
) -> Result<(), ReplayError> {
    match fact {
        Fact::SpecAdopted { .. } => Ok(()),
        Fact::RulesAdopted { .. } => Err(ReplayError::InvalidAdoption {
            reason: String::from("rules-adopted shares its batch with other facts"),
        }),
        Fact::CaseOpened { .. } => apply_open_t5a(artifacts, table, spec, fact, seams.0),
        Fact::CheckObserved {
            case_id: id,
            check,
            args,
            ok,
            method,
            ..
        } => apply_check_observed(table, spec, (fact, (id, check, args, *ok)), method, seams),
        Fact::StepTaken { .. } => apply_step_fact(table, spec, fact, seams),
        Fact::CaseClosed { case_id, state } => apply_case_closed(table, spec, case_id, state),
        Fact::CaseCancelled { case_id, reason } => {
            apply_case_cancelled(table, spec, case_id, reason.as_str())
        }
        Fact::ExtensionObserved(obs) => apply_hook_observed(table, spec, obs),
        Fact::MessageDelivered(_) | Fact::MessageWithheld { .. } => {
            apply_delivery_fact(table, spec, at, fact)
        }
        Fact::AckMissed { .. } => apply_ack_missed(table, artifacts, (spec, seams.0), at, fact),
        Fact::AckMissOpenRefused { .. } => apply_miss_open_refused(table, fact),
        Fact::ClockAdvanced { .. } | Fact::MessageRead { .. } | Fact::MessageAcked { .. } => {
            Err(unjustified_ack_fact(fact))
        }
        Fact::SeatBound { .. }
        | Fact::SeatClosed { .. }
        | Fact::RoleAvailabilityChanged { .. }
        | Fact::AnswerRecorded { .. }
        | Fact::AuthorizationRecorded { .. }
        | Fact::MessageRecorded { .. }
        | Fact::CaseDataRecorded { .. }
        | Fact::BoundLimitReached { .. }
        | Fact::BoundResolved { .. }
        | Fact::ChildEnded { .. }
        | Fact::ActionRequested { .. }
        | Fact::ActionCompleted { .. }
        | Fact::WorkRecorded { .. } => apply_t5a_fact(table, (spec, at), (fact, fact_id), seams.0),
    }
}

fn apply_step_fact(
    table: &mut CaseTable,
    spec: &CasesSpec,
    fact: &Fact,
    seams: Seams<'_>,
) -> Result<(), ReplayError> {
    let Fact::StepTaken {
        case_id,
        step,
        from,
        to,
        visit,
    } = fact
    else {
        return Ok(());
    };
    let mv = StepMove {
        step,
        from,
        to,
        visit: *visit,
    };
    apply_step_taken_t5a(table, spec, case_id, &mv, seams)
}

pub(super) fn join_display<T: Display>(items: Vec<T>) -> String {
    items
        .into_iter()
        .map(|e| e.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

type CheckFields<'a> = (&'a CaseId, &'a CheckId, &'a DataMap, bool);

pub(super) fn validate_check_observation(
    spec: &CasesSpec,
    check: &CheckId,
    args: &DataMap,
    validators: &ValidatorRegistry,
) -> Result<(), CheckArgProblem> {
    let Some(decl) = spec.checks().get(check) else {
        return Err(CheckArgProblem::UnknownCheck);
    };
    let errs = validate_data_map(&decl.input_schema, args, spec.schemas(), validators);
    if errs.is_empty() {
        Ok(())
    } else {
        Err(CheckArgProblem::InvalidArgs(join_display(errs)))
    }
}

fn apply_check_observed(
    table: &mut CaseTable,
    spec: &CasesSpec,
    (fact, (case_id, check, args, ok)): (&Fact, CheckFields<'_>),
    method: &CheckMethod,
    (validators, evaluators): Seams<'_>,
) -> Result<(), ReplayError> {
    let record = require_pinned_case(table, case_id, spec.cases_hash())?;
    if record.snapshot.phase != CasePhase::Open {
        return Err(ReplayError::ObservationOnClosedCase {
            case_id: case_id.as_str().to_owned(),
        });
    }
    validate_check_observation(spec, check, args, validators).map_err(|err| match err {
        CheckArgProblem::UnknownCheck => ReplayError::UnknownCheck {
            case_id: case_id.as_str().to_owned(),
            check: check.as_str().to_owned(),
        },
        CheckArgProblem::InvalidArgs(message) => ReplayError::InvalidCheckArgs {
            case_id: case_id.as_str().to_owned(),
            check: check.as_str().to_owned(),
            message,
        },
    })?;
    verify_check_method(spec, (case_id, check, args, ok), method, evaluators)?;
    if let CheckMethod::Computed { .. } = method {
        table
            .batch_checks
            .entry(case_id.clone())
            .or_default()
            .push(fact.clone());
        return Ok(());
    }
    let proto = proto_for(spec, &record.snapshot.protocol)?;
    if case_listens_for_check(proto, record, check, args) {
        record
            .observations
            .insert((check.clone(), ExactCheckArgs(args.clone())), ok);
    }
    Ok(())
}

fn apply_case_closed(
    table: &mut CaseTable,
    spec: &CasesSpec,
    case_id: &CaseId,
    state: &StateName,
) -> Result<(), ReplayError> {
    if table
        .pending_effects
        .iter()
        .any(|eff| eff.owner_case_id() == case_id)
    {
        return Err(ReplayError::InvalidClose {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("pending step effects remain"),
        });
    }
    let has_open = table
        .cases
        .get(case_id)
        .is_some_and(|rec| has_open_children(table, rec));
    let record = require_pinned_case(table, case_id, spec.cases_hash())?;
    let proto = proto_for(spec, &record.snapshot.protocol)?;
    if record.snapshot.phase != CasePhase::FinalPendingEffects
        || &record.snapshot.state != state
        || !proto.is_final(state)
    {
        let reason = format!(
            "cannot close case in phase {} state {}",
            record.snapshot.phase.as_str(),
            record.snapshot.state
        );
        return Err(ReplayError::InvalidClose {
            case_id: case_id.as_str().to_owned(),
            reason,
        });
    }
    if has_open {
        return Err(ReplayError::InvalidClose {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("open children remain"),
        });
    }
    record.snapshot.phase = CasePhase::Closed;
    let parent_meta = record
        .snapshot
        .parent
        .clone()
        .map(|pid| (pid, record.snapshot.protocol.clone()));
    if let Some((pid, proto_name)) = parent_meta {
        table
            .pending_child_ended
            .insert(case_id.clone(), (pid, proto_name, ChildEndOutcome::Closed));
    }
    Ok(())
}

fn apply_case_cancelled(
    table: &mut CaseTable,
    spec: &CasesSpec,
    case_id: &CaseId,
    reason: &str,
) -> Result<(), ReplayError> {
    let inv = |msg: String| ReplayError::InvalidCancel {
        case_id: case_id.as_str().to_owned(),
        reason: msg,
    };
    let has_open = table
        .cases
        .get(case_id)
        .is_some_and(|r| has_open_children(table, r));
    let record = require_pinned_case(table, case_id, spec.cases_hash())?;
    if !matches!(
        record.snapshot.phase,
        CasePhase::Open | CasePhase::FinalPendingEffects
    ) {
        return Err(inv(format!(
            "case is already in terminal phase {}",
            record.snapshot.phase.as_str()
        )));
    }
    if has_open {
        return Err(inv(String::from("open children remain")));
    }
    if let Some(expected) = table.pending_aborts.remove(case_id)
        && expected.as_str() != reason
    {
        return Err(inv(format!(
            "cancel reason {reason:?} disagrees with abort note {:?}",
            expected.as_str()
        )));
    }
    let Some(record) = table.cases.get_mut(case_id) else {
        return Ok(());
    };
    record.snapshot.phase = CasePhase::Cancelled;
    record.snapshot.cancel_reason = Some(reason.to_owned());
    record.observations.clear();
    record.pending_bound = None;
    if let Some(pid) = record.snapshot.parent.clone() {
        let proto = record.snapshot.protocol.clone();
        table
            .pending_child_ended
            .insert(case_id.clone(), (pid, proto, ChildEndOutcome::Cancelled));
    }
    Ok(())
}

pub(super) fn require_pinned_case<'a>(
    table: &'a mut CaseTable,
    case_id: &CaseId,
    spec_version: &CasesHash,
) -> Result<&'a mut CaseRecord, ReplayError> {
    let record = table
        .cases
        .get_mut(case_id)
        .ok_or_else(|| ReplayError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        })?;
    if &record.snapshot.spec_version != spec_version {
        return Err(ReplayError::PinnedVersionMismatch {
            case_id: case_id.as_str().to_owned(),
            expected: record.snapshot.spec_version.as_str().to_owned(),
            actual: spec_version.as_str().to_owned(),
        });
    }
    Ok(record)
}

pub(super) fn impossible_step(case_id: &CaseId, mv: &StepMove<'_>) -> ReplayError {
    ReplayError::ImpossibleTransition {
        case_id: case_id.as_str().to_owned(),
        step: mv.step.as_str().to_owned(),
        from: mv.from.as_str().to_owned(),
        to: mv.to.as_str().to_owned(),
        visit: mv.visit.as_i64().unsigned_abs(),
    }
}

pub(super) fn proto_for<'a>(
    spec: &'a CasesSpec,
    p: &ProtocolName,
) -> Result<&'a ProtocolSpec, ReplayError> {
    spec.protocols()
        .get(p)
        .ok_or_else(|| ReplayError::UnknownProtocol {
            protocol: p.as_str().to_owned(),
            cases_hash: spec.cases_hash().as_str().to_owned(),
        })
}

pub(super) fn resolve_args(args: &BTreeMap<String, ArgValue>, data: &DataMap) -> Option<DataMap> {
    args.iter()
        .map(|(k, v)| {
            let val = match v {
                ArgValue::Field(f) => data.get(f)?.clone(),
                ArgValue::Literal(v) => v.clone(),
                ArgValue::Answer(_) | ArgValue::Seat(_) | ArgValue::Cause(_) => return None,
            };
            Some((k.clone(), val))
        })
        .collect()
}

pub(super) struct ResolvedCheck {
    pub check: CheckId,
    pub args: DataMap,
}

pub(super) fn resolved_step_checks(
    proto: &ProtocolSpec,
    record: &CaseRecord,
) -> Vec<ResolvedCheck> {
    let mut out = Vec::new();
    for step in proto
        .steps
        .iter()
        .filter(|s| s.from == record.snapshot.state)
    {
        collect_resolved_checks(&step.needs, &record.snapshot.data, &mut out);
    }
    out
}

pub(super) fn collect_resolved_checks(
    needs: &[NeedSpec],
    data: &DataMap,
    out: &mut Vec<ResolvedCheck>,
) {
    for need in needs {
        match need {
            NeedSpec::Check { check, args } => {
                if let Some(args) = resolve_args(args, data) {
                    out.push(ResolvedCheck {
                        check: check.clone(),
                        args,
                    });
                }
            }
            NeedSpec::Any { of } => collect_resolved_checks(of, data, out),
            NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

pub(super) fn case_listens_for_check(
    proto: &ProtocolSpec,
    record: &CaseRecord,
    check: &CheckId,
    args: &DataMap,
) -> bool {
    resolved_step_checks(proto, record)
        .iter()
        .any(|rc| &rc.check == check && cmp_data_map(&rc.args, args) == Ordering::Equal)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedWorld {
    cases: BTreeMap<CaseId, CaseSnapshot>,
    seats: BTreeMap<SeatId, SeatRecord>,
    role_availability: BTreeMap<RoleName, bool>,
    debts: BTreeMap<CaseId, Vec<OpenDebt>>,
    seat_debts: BTreeMap<SeatId, Vec<OpenDebt>>,
    seat_views: BTreeMap<SeatId, SeatView>,
    seat_briefs: BTreeMap<SeatId, SeatBrief>,
    extension_observations: BTreeMap<StepIndex, ExtensionObservation>,
    entries: Vec<Entry>,
    awaited_checks: Vec<AwaitedCheck>,
    pending_actions: Vec<PendingAction>,
}

impl ReplayedWorld {
    #[must_use]
    pub const fn cases(&self) -> &BTreeMap<CaseId, CaseSnapshot> {
        &self.cases
    }
    #[must_use]
    pub const fn seats(&self) -> &BTreeMap<SeatId, SeatRecord> {
        &self.seats
    }
    #[must_use]
    pub const fn role_availability(&self) -> &BTreeMap<RoleName, bool> {
        &self.role_availability
    }
    #[must_use]
    pub fn debts(&self, case_id: &CaseId) -> &[OpenDebt] {
        self.debts.get(case_id).map_or(&[], Vec::as_slice)
    }
    #[must_use]
    pub fn seat_debts(&self, seat_id: &SeatId) -> &[OpenDebt] {
        self.seat_debts.get(seat_id).map_or(&[], Vec::as_slice)
    }
    #[must_use]
    pub fn seat_view(&self, seat_id: &SeatId) -> Option<&SeatView> {
        self.seat_views.get(seat_id)
    }
    #[must_use]
    pub fn seat_brief(&self, seat_id: &SeatId) -> Option<&SeatBrief> {
        self.seat_briefs.get(seat_id)
    }
    #[must_use]
    pub const fn extension_observations(&self) -> &BTreeMap<StepIndex, ExtensionObservation> {
        &self.extension_observations
    }
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    #[must_use]
    pub fn awaited_checks(&self) -> &[AwaitedCheck] {
        &self.awaited_checks
    }
    #[must_use]
    pub fn pending_actions(&self) -> &[PendingAction] {
        &self.pending_actions
    }
}

pub fn replay_from_store(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
) -> Result<ReplayedWorld, ReplayError> {
    replay_from_store_with(store, validators, &mut NoEvaluators)
}

pub fn replay_from_store_with(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
    evaluators: &mut dyn CheckEvaluator,
) -> Result<ReplayedWorld, ReplayError> {
    let (reducer, entries) = replay_entries(store, validators, evaluators)?;
    Ok(build_replayed_world(&reducer, entries))
}

pub fn replay_view_from_store_with(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
    evaluators: &mut dyn CheckEvaluator,
    principal: &Principal,
) -> Result<(ReplayedWorld, ReadSnapshot), ReplayError> {
    let (reducer, entries) = replay_entries(store, validators, evaluators)?;
    let upto = entries.last().and_then(Entry::seq).map_or(0, Seq::as_u64);
    let scope = ReadScope::new(reducer.table(), reducer.artifacts(), principal);
    let snapshot = scope.snapshot(reducer.artifacts(), upto);
    Ok((build_replayed_world(&reducer, entries), snapshot))
}

pub(super) type ReplayedTrail = (WorldReducer, Vec<Entry>);

pub(super) fn replay_entries(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
    evaluators: &mut dyn CheckEvaluator,
) -> Result<ReplayedTrail, ReplayError> {
    replay_entries_with(store, validators, evaluators, &[])
}

pub(super) fn replay_entries_with(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
    evaluators: &mut dyn CheckEvaluator,
    known_specs: &[CasesSpec],
) -> Result<ReplayedTrail, ReplayError> {
    let mut reducer = WorldReducer::new();
    load_replay_artifacts_with(store, &mut reducer, known_specs)?;
    let entries = check_and_verify_batches(store.read_all()?)?;
    let mut counters = NextCounters::FIRST;
    apply_replay_batches(
        &mut reducer,
        &mut counters,
        &entries,
        (validators, evaluators),
        None,
    )?;
    Ok((reducer, entries))
}

fn apply_replay_batches(
    reducer: &mut WorldReducer,
    counters: &mut NextCounters,
    entries: &[Entry],
    (validators, evaluators): (&ValidatorRegistry, &mut dyn CheckEvaluator),
    mut legacy_active: Option<CasesHash>,
) -> Result<(), ReplayError> {
    let mut plugins = RecordedPlugins(evaluators);
    for batch in entries.chunk_by(|a, b| a.batch_id() == b.batch_id()) {
        verify_batch_timestamp(batch)?;
        if adoption::replay_adoption(reducer, batch, legacy_active.as_ref())? {
            for entry in batch {
                counters.observe(entry);
            }
            continue;
        }
        legacy_active = batch
            .last()
            .map(|entry| entry.spec_version().clone())
            .or(legacy_active);
        let version = batch_version(reducer.artifacts(), batch)?;
        let restaged = restage_batch(
            (reducer, counters, version),
            batch,
            (validators, &mut plugins),
        )?;
        for entry in batch {
            counters.observe(entry);
        }
        if let Some(table) = restaged {
            reducer.replace_table(table);
            reducer.apply_input_observations(batch)?;
            continue;
        }
        let mut memo = recorded_answers(batch)?;
        let mut answers = BatchEvaluator::new(&mut plugins, &mut memo);
        for entry in batch {
            reducer.apply_entry(entry, validators, &mut answers)?;
        }
        if let Some(last) = batch.last() {
            reducer.verify_batch_complete(last.batch_id(), (validators, &mut answers))?;
        }
    }
    Ok(())
}

fn verify_batch_timestamp(batch: &[Entry]) -> Result<(), ReplayError> {
    let Some(first) = batch.first() else {
        return Ok(());
    };
    if batch.iter().any(|entry| entry.at() != first.at()) {
        return Err(ReplayError::InconsistentBatchTimestamp {
            batch_id: first.batch_id().as_str().to_owned(),
        });
    }
    Ok(())
}

fn build_replayed_world(reducer: &WorldReducer, entries: Vec<Entry>) -> ReplayedWorld {
    let debts = reducer
        .table
        .cases
        .keys()
        .map(|cid| {
            (
                cid.clone(),
                compute_case_debts(&reducer.artifacts, &reducer.table, (cid, None)),
            )
        })
        .collect();
    let seat_debts = reducer
        .table
        .seats
        .keys()
        .map(|sid| {
            (
                sid.clone(),
                compute_seat_debts(&reducer.artifacts, &reducer.table, sid),
            )
        })
        .collect();
    let seat_views = collect_seat_views(reducer);
    let seat_briefs = collect_seat_briefs(reducer);
    ReplayedWorld {
        cases: reducer.snapshots(),
        seats: reducer.table.seats.clone(),
        role_availability: reducer.table.role_availability.clone(),
        debts,
        seat_debts,
        seat_views,
        seat_briefs,
        awaited_checks: reducer.awaited_checks(),
        pending_actions: reducer.table.pending_actions.values().cloned().collect(),
        extension_observations: reducer.extension_observations.clone(),
        entries,
    }
}

fn collect_seat_views(reducer: &WorldReducer) -> BTreeMap<SeatId, SeatView> {
    reducer
        .table
        .seats
        .keys()
        .filter_map(|sid| {
            compute_table_seat_view(&reducer.artifacts, &reducer.table, sid)
                .map(|v| (sid.clone(), v))
        })
        .collect()
}

fn collect_seat_briefs(reducer: &WorldReducer) -> BTreeMap<SeatId, SeatBrief> {
    reducer
        .table
        .seats
        .keys()
        .filter_map(|sid| {
            compute_seat_brief(&reducer.artifacts, &reducer.table, sid).map(|b| (sid.clone(), b))
        })
        .collect()
}

fn load_replay_artifacts_with(
    store: &dyn TrailStore,
    reducer: &mut WorldReducer,
    known_specs: &[CasesSpec],
) -> Result<(), ReplayError> {
    reducer.rules.load(store)?;
    for raw_artifact in store.read_spec_artifacts()? {
        let checked = raw_artifact.check().map_err(|err| {
            if let TrailError::ArtifactHashMismatch { expected, actual } = err {
                ReplayError::ArtifactHashMismatch { expected, actual }
            } else {
                ReplayError::InvalidTrailEntry(err)
            }
        })?;
        let canonical = checked.canonical_json();
        if reducer
            .artifacts()
            .get(checked.cases_hash())
            .is_some_and(|existing| existing.canonical_cases_json() == canonical)
        {
            continue;
        }
        if let Some(known) = known_specs.iter().find(|spec| {
            spec.cases_hash() == checked.cases_hash() && spec.canonical_cases_json() == canonical
        }) {
            reducer.register_artifact(known.clone());
            continue;
        }
        let hash = checked.cases_hash().as_str().to_owned();
        let cases_spec = CasesSpec::from_canonical_json(checked.canonical_json()).map_err(|e| {
            ReplayError::InvalidSpecArtifact {
                cases_hash: hash.clone(),
                message: join_display(e),
            }
        })?;
        if cases_spec.cases_hash() != checked.cases_hash() {
            return Err(ReplayError::ArtifactHashMismatch {
                expected: hash,
                actual: cases_spec.cases_hash().as_str().to_owned(),
            });
        }
        reducer.register_artifact(cases_spec);
    }
    Ok(())
}

pub(super) fn check_and_verify_batches(
    stored: Vec<StoredEntry>,
) -> Result<Vec<Entry>, ReplayError> {
    check_and_verify_batches_since(stored, None, &BTreeSet::new())
}

pub(super) fn check_and_verify_batches_since(
    stored: Vec<StoredEntry>,
    mut last_seq: Option<u64>,
    prior_batches: &BTreeSet<BatchId>,
) -> Result<Vec<Entry>, ReplayError> {
    let mut entries = Vec::with_capacity(stored.len());
    let mut closed_batches = prior_batches.clone();
    let mut current = None;
    for raw in stored {
        let entry = raw.check()?;
        let seq = entry.seq().ok_or(ReplayError::InvalidSequence)?.as_u64();
        if last_seq.is_some_and(|prev| seq <= prev) {
            return Err(ReplayError::InvalidSequence);
        }
        last_seq = Some(seq);
        let batch_id = entry.batch_id().clone();
        if current.as_ref() != Some(&batch_id) {
            if let Some(prev) = current.replace(batch_id.clone()) {
                closed_batches.insert(prev);
            }
            if closed_batches.contains(&batch_id) {
                return Err(ReplayError::SplitBatch {
                    batch_id: batch_id.as_str().to_owned(),
                });
            }
        }
        entries.push(entry);
    }
    Ok(entries)
}
