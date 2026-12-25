mod acks;
mod admission;
mod adoption;
mod answer;
mod brief;
mod checkpoint;
mod computed;
mod delivery;
mod digest;
mod effects;
mod engine;
mod engine_commands;
mod engine_commit;
mod engine_errors;
mod engine_ops;
mod engine_stager;
mod inbox;
mod moves;
mod needs;
#[cfg(test)]
mod needs_test;
mod next_steps;
mod optional_steps;
mod ordering;
mod progress;
mod projection;
mod queries;
mod queue;
mod read;
mod reducer;
mod refusal;
mod replacement;
mod replay;
mod reply;
mod restage;
mod rule_version;
mod steps;
mod table_apply;
mod unseated;
mod wait_steps;
mod wait_withdraw;

pub use self::admission::{Admission, Candidate};
pub use self::adoption::AdoptionPlan;
pub use self::answer::{AdmittedAnswer, answer_instructions, answer_instructions_for_variant};
pub use self::brief::{
    BriefCaseGuide, BriefCaseSummary, BriefClassGuide, BriefCondition, BriefConditionGuide,
    BriefContractGuide, BriefDebt, BriefFileRef, BriefGuideSet, BriefParentOrder, BriefStep,
    BriefStepGuide, BriefYou, SeatBrief,
};
pub use self::checkpoint::{CHECKPOINT_FORMAT_VERSION, EngineCheckpoint};
pub use self::delivery::AckStatus;
pub use self::engine::Engine;
pub use self::engine_errors::{
    BoundSeat, EngineError, MissingEvidenceDetail, OpenCaseRequest, OpenedCase,
    RecordNoticeRequest, RoleAvailability, SendMessageRequest,
};
pub use self::inbox::{SeatDelivery, SeatMessage, seat_is_actionable};
pub use self::moves::{CaseMove, MovePlan, MoveProblem, PinnedCase, UpcastProblem};
pub use self::next_steps::{BoundUsage, NeedStatus, NextNeed, NextStep};
pub use self::optional_steps::OptionalStep;
pub use self::progress::{CaseProgress, MissingNeed, UnreadCaseMessage};
pub use self::projection::{
    ActiveProjectionHead, ActiveProjectionInputs, CaseGateContext, ProjectionHead, SeatProjection,
};
pub use self::queries::{
    AnswerNeed, DebtReason, DebtSubject, MessageMove, OpenDebt, OpenReceipt, ReceiptKind,
};
pub use self::queue::{SlotEntry, SlotReason};
pub use self::read::{AwaitedCase, CaseDoc, ReadScope, ReadSnapshot, SeatDoc, SeatFilter};
pub use self::refusal::Refusal;
pub use self::replay::{
    ReplayedWorld, replay_from_store, replay_from_store_with, replay_view_from_store_with,
};
pub use self::reply::{
    ASK_INPUT, REPLY_INPUT, REPLY_READ_INPUT, SeatInput, SeatQuestion, SeatReply,
};
pub use self::unseated::{UnseatedDebt, case_unseated_debts, unseated_debts};
pub use self::wait_withdraw::ActiveWait;

use self::delivery::{PendingDelivery, RecordedMessage};
use self::effects::{ChildOpenPolicy, PendingEffect};
use self::reply::UnreadReply;
use self::rule_version::{OpenRules, RuleVersion};
use crate::protocol::{
    ActionId, BoundKey, BoundLimit, CaseId, CasesHash, CasesSpec, CheckId, CheckObserveDecl,
    ClassName, DataMap, ExactJson, FactId, JsonInteger, MessageKindName, NonEmptyString,
    ProtocolName, RoleName, SlotLimit, SlotName, StateName, StepName, ValidatorRegistry,
    cmp_data_map,
};
use crate::seat::{SeatId, SeatLabels, SeatRecord, SeatingCase};
use crate::trail::{
    AnswerShape, ChildEndOutcome, Evidence, ExtensionObservation, Fact, SourceEvent, StepIndex,
    StoreError, TrailError, WaitClearCause,
};
use crate::world::{CheckEvaluator, TimestampMs};
use core::cmp::Ordering;
use core::ops::Deref;
use serde::{Deserialize, Serialize};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaseSnapshot {
    id: CaseId,
    protocol: ProtocolName,
    spec_version: CasesHash,
    parent: Option<CaseId>,
    for_role: Option<RoleName>,
    scope: Option<NonEmptyString>,
    state: StateName,
    phase: CasePhase,
    #[serde(deserialize_with = "checkpoint::positive_visit")]
    visit: JsonInteger,
    #[serde(with = "checkpoint::exact_data")]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAction {
    case_id: CaseId,
    request: FactId,
    step: StepName,
    action: ActionId,
    #[serde(with = "checkpoint::exact_data")]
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
    observe: Option<CheckObserveDecl>,
    advisory: bool,
    invalid_args: Option<String>,
}

impl AwaitedCheck {
    #[must_use]
    pub const fn new(check: CheckId, args: DataMap, observe: Option<CheckObserveDecl>) -> Self {
        Self {
            check,
            args,
            observe,
            advisory: false,
            invalid_args: None,
        }
    }

    #[must_use]
    pub const fn with_advisory(mut self) -> Self {
        self.advisory = true;
        self
    }

    #[must_use]
    pub fn with_invalid_args(mut self, reason: String) -> Self {
        self.invalid_args = Some(reason);
        self
    }

    #[must_use]
    pub const fn check(&self) -> &CheckId {
        &self.check
    }

    #[must_use]
    pub const fn args(&self) -> &DataMap {
        &self.args
    }

    #[must_use]
    pub const fn observe(&self) -> Option<&CheckObserveDecl> {
        self.observe.as_ref()
    }

    #[must_use]
    pub const fn advisory(&self) -> bool {
        self.advisory
    }

    #[must_use]
    pub fn invalid_args(&self) -> Option<&str> {
        self.invalid_args.as_deref()
    }

    pub(super) const fn clear_advisory(&mut self) {
        self.advisory = false;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReplayError {
    #[error("invalid spec adoption: {reason}")]
    InvalidAdoption { reason: String },
    #[error("invalid case move of {case_id}: {reason}")]
    InvalidCaseMove { case_id: String, reason: String },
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
    #[error("invalid reply: {reason}")]
    InvalidReply { reason: String },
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
    #[error("invalid wait on {case_id}: {reason}")]
    InvalidWait { case_id: String, reason: String },
    #[error("invalid withdraw on {case_id}: {reason}")]
    InvalidWithdraw { case_id: String, reason: String },
}

pub(super) enum CheckArgProblem {
    UnknownCheck,
    InvalidArgs(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ExactCheckArgs(#[serde(with = "checkpoint::exact_data")] pub DataMap);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum LateAdvisory {
    Pending,
    Observed,
}

pub type CaseTiming = (TimestampMs, Option<TimestampMs>, TimestampMs);
pub type SeatActs = BTreeMap<SeatId, Vec<(TimestampMs, CaseId)>>;
pub type RecordedWork = (SeatId, [NonEmptyString; 2], Vec<CaseId>, Option<String>);
pub type OpenAsk = (String, i64, u64);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct CaseRecord {
    pub snapshot: CaseSnapshot,
    #[serde(with = "checkpoint::entries_serde")]
    pub observations: ComputedHolds,
    #[serde(default, with = "checkpoint::entries_serde")]
    pub late_advisory_checks: BTreeMap<(CheckId, ExactCheckArgs), LateAdvisory>,
    #[serde(with = "checkpoint::entries_serde")]
    pub effective_bounds: BTreeMap<BoundKey, BoundLimit>,
    #[serde(with = "checkpoint::entries_serde")]
    pub bound_counts: BTreeMap<BoundKey, u64>,
    pub pending_bound: Option<PendingBound>,
    pub locked_bounds: BTreeSet<BoundKey>,
    pub reached_bounds: BTreeSet<BoundKey>,
    pub spent_loops: BTreeSet<StepName>,
    pub rules: OpenRules,
    pub children: BTreeSet<CaseId>,
    pub messages: Vec<RecordedMessage>,
    pub lineage: Vec<(ProtocolName, CaseId)>,
    pub active_wait: Option<ActiveWait>,
    pub state_entered_order: u64,
    pub state_entered_at: TimestampMs,
    pub state_since: TimestampMs,
    pub opened_at: TimestampMs,
    pub ended_at: Option<TimestampMs>,
    pub last_activity_at: TimestampMs,
    pub slot_visits: BTreeMap<SlotName, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
            late_advisory_checks: BTreeMap::new(),
            effective_bounds,
            bound_counts: BTreeMap::new(),
            pending_bound: None,
            locked_bounds: BTreeSet::new(),
            reached_bounds: BTreeSet::new(),
            spent_loops: BTreeSet::new(),
            rules,
            children: BTreeSet::new(),
            messages: Vec::new(),
            lineage,
            active_wait: None,
            state_entered_order: 0,
            state_entered_at: TimestampMs::new(0),
            state_since: TimestampMs::new(0),
            opened_at: TimestampMs::new(0),
            ended_at: None,
            last_activity_at: TimestampMs::new(0),
            slot_visits: BTreeMap::new(),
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum WaitClearMode {
    #[default]
    Current,
    LegacyStepTaken,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct CaseTable {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub order: Vec<ordering::Position>,
    pub cases: BTreeMap<CaseId, CaseRecord>,
    pub seats: BTreeMap<SeatId, SeatRecord>,
    pub role_availability: BTreeMap<RoleName, bool>,
    #[serde(skip)]
    pub batch_answers: BTreeMap<CaseId, BatchAnswer>,
    #[serde(skip)]
    pub batch_authorizations: BTreeMap<CaseId, BatchAuthorization>,
    #[serde(skip)]
    pub batch_messages: BTreeMap<CaseId, BatchMessage>,
    #[serde(skip)]
    pub pending_effects: VecDeque<PendingEffect>,
    pub pending_actions: BTreeMap<FactId, PendingAction>,
    #[serde(skip)]
    pub pending_aborts: BTreeMap<CaseId, NonEmptyString>,
    #[serde(skip)]
    pub pending_withdraws: BTreeMap<CaseId, NonEmptyString>,
    #[serde(skip)]
    pub pending_wait_clears: BTreeMap<CaseId, WaitClearCause>,
    #[serde(skip)]
    pub pending_wait_replace: BTreeMap<CaseId, SeatId>,
    #[serde(skip)]
    pub batch_moved_with_wait: BTreeSet<CaseId>,
    #[serde(skip)]
    pub batch_bound_with_wait: BTreeSet<CaseId>,
    #[serde(skip)]
    pub wait_clear_mode: WaitClearMode,
    #[serde(skip)]
    pub pending_child_ended: BTreeMap<CaseId, PendingChildEnd>,
    #[serde(skip)]
    pub pending_deliveries: VecDeque<PendingDelivery>,
    #[serde(skip)]
    pub pending_hook_observation: Option<ExtensionObservation>,
    #[serde(skip)]
    pub batch_entered: BTreeSet<CaseId>,
    #[serde(skip)]
    pub batch_touched: BTreeSet<CaseId>,
    #[serde(skip)]
    pub batch_checks: BTreeMap<CaseId, Vec<Fact>>,
    pub open_acks: BTreeSet<CaseId>,
    pub sources: BTreeMap<NonEmptyString, SourceRecord>,
    pub slot_limits: BTreeMap<SlotName, SlotLimit>,
    pub slot_cases: BTreeMap<SlotName, BTreeSet<CaseId>>,
    pub state_seq: u64,
    pub adopted_spec: Option<CasesHash>,
    pub seat_acts: SeatActs,
    pub recorded_work: Vec<RecordedWork>,
    pub open_asks: BTreeMap<String, Vec<OpenAsk>>,
    pub unread_replies: BTreeMap<SeatId, Vec<UnreadReply>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SourceRecord {
    pub keys: BTreeSet<NonEmptyString>,
    #[serde(with = "checkpoint::source_event_serde")]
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

    fn adopted_cases<'a>(
        &self,
        artifacts: &'a BTreeMap<CasesHash, CasesSpec>,
    ) -> Option<&'a CasesSpec> {
        self.adopted_spec
            .as_ref()
            .and_then(|hash| artifacts.get(hash))
    }

    fn child_open_policy<'a>(
        &self,
        artifacts: &'a BTreeMap<CasesHash, CasesSpec>,
    ) -> ChildOpenPolicy<'a> {
        ChildOpenPolicy {
            adopted: self.adopted_cases(artifacts),
            rule_version: RuleVersion::CURRENT,
        }
    }

    pub(super) fn clear_batch_state(&mut self) {
        self.batch_answers.clear();
        self.batch_authorizations.clear();
        self.batch_messages.clear();
        self.pending_effects.clear();
        self.pending_aborts.clear();
        self.pending_withdraws.clear();
        self.pending_wait_clears.clear();
        self.pending_wait_replace.clear();
        self.batch_moved_with_wait.clear();
        self.batch_bound_with_wait.clear();
        self.wait_clear_mode = WaitClearMode::Current;
        self.pending_child_ended.clear();
        self.pending_deliveries.clear();
        self.pending_hook_observation = None;
        self.batch_entered.clear();
        self.batch_touched.clear();
        self.batch_checks.clear();
    }
}

#[derive(Debug, Clone, Default)]
pub struct WorldReducer {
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
