use super::ReplayError;
use super::refusal::{Refusal, error_fix};
use crate::protocol::{
    BoundLimit, CaseId, DataMap, FieldProblems, MessageKindName, NonEmptyString, ProtocolName,
    RoleBinding, RoleName,
};
use crate::seat::SeatId;
use crate::trail::{Entry, StoreError};
use crate::world::GateError;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordNoticeRequest {
    pub case_id: CaseId,
    pub to_role: RoleName,
    pub message_kind: MessageKindName,
    pub payload: DataMap,
    pub rendered: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EngineError {
    #[error("spec adoption refused: {reason}")]
    AdoptionRefused { reason: String },
    #[error("case move refused for {case_id}: {reason}")]
    CaseMoveRefused { case_id: String, reason: String },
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
    #[error("wait on {case_id} would form a cycle: {cycle}")]
    WaitCycle { case_id: String, cycle: String },
    #[error("invalid wait on {case_id}: {reason}")]
    InvalidWait { case_id: String, reason: String },
    #[error("protocol {protocol} does not declare withdraw")]
    WithdrawNotAllowed { protocol: String },
    #[error("case {case_id} cannot be withdrawn in state {state}")]
    WithdrawNotAllowedInState {
        case_id: String,
        state: String,
        guide: Option<String>,
    },
    #[error("invalid engine checkpoint: {reason}")]
    CheckpointInvalid { reason: String },
}

impl EngineError {
    pub(super) fn from_staged(err: ReplayError) -> Self {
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
            Self::CaseMoveRefused { .. } => "CASE_MOVE_REFUSED",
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
            Self::WaitCycle { .. } => "WAIT_CYCLE",
            Self::InvalidWait { .. } => "INVALID_WAIT",
            Self::WithdrawNotAllowed { .. } => "WITHDRAW_NOT_ALLOWED",
            Self::WithdrawNotAllowedInState { .. } => "WITHDRAW_NOT_ALLOWED_IN_STATE",
            Self::CheckpointInvalid { .. } => "CHECKPOINT_INVALID",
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
            | Self::UnsatisfiedNeed { guide, .. }
            | Self::WithdrawNotAllowedInState { guide, .. } => guide.as_deref(),
            Self::AdoptionRefused { .. }
            | Self::CaseMoveRefused { .. }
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
            | Self::InvalidEvidence { .. }
            | Self::WaitCycle { .. }
            | Self::InvalidWait { .. }
            | Self::WithdrawNotAllowed { .. }
            | Self::CheckpointInvalid { .. } => None,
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
