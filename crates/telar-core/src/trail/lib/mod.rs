mod acks;
mod actions;
mod codec;
mod evidence;
mod extension;
mod memory;
mod method;
mod rules;
mod work;

pub use self::acks::MissActionKind;
pub use self::evidence::{CanonicalUtc, Evidence, EvidenceRef, WorkEvidence};
pub use self::extension::{
    ExtensionObservation, ExtensionOutcome, ExtensionOutput, ExtensionPoint, InputDigest, StepIndex,
};
pub use crate::protocol::{Attempt, FactId};

use self::acks::{parse_ack_fact, write_ack_fields};
use self::actions::{parse_action_fact, write_action_fields};
use self::codec::{
    encode_open_origin, parse_bound_resolution, parse_open_origin, parse_t5a_fact, write_t5a_fields,
};
use self::evidence::{parse_evidence_field, write_evidence};
use self::extension::{parse_extension_observed, write_extension_observed};
pub use self::memory::MemoryTrailStore;
pub use self::method::CheckMethod;
use self::method::{parse_method, write_method};
pub use self::rules::StoredRulesArtifact;
use self::rules::{parse_rules_adopted, write_rules_adopted};
pub use self::work::Work;
use self::work::{parse_work_recorded, write_work_recorded};
use crate::protocol::{
    AckDecl, ActionId, BoundKey, BoundLimit, CaseId, CasesHash, CheckId, ClassName, DataMap,
    ExactJson, JsonInteger, JsonNumber, MessageKindName, NonEmptyString, ProtocolName, RecordMode,
    RoleName, RosterHash, RulesHash, RulesSpec, SchemaName, StateName, StepName, sha256_hex,
};
use crate::seat::{SeatHolder, SeatId, SeatIdentity, SeatKey, SeatLabels};
use crate::world::{SendVerdict, TimestampMs};
use core::fmt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageDelivery {
    case_id: CaseId,
    message: FactId,
    seat_id: SeatId,
    attempt: Attempt,
}

impl MessageDelivery {
    pub(crate) fn from_verdict(
        case_id: CaseId,
        message: FactId,
        seat_id: SeatId,
        attempt: Attempt,
        verdict: &SendVerdict,
    ) -> Result<Self, NonEmptyString> {
        match verdict {
            SendVerdict::Allow => Ok(Self {
                case_id,
                message,
                seat_id,
                attempt,
            }),
            SendVerdict::Deny { reason } => Err(reason.clone()),
        }
    }

    pub(super) const fn from_stored(
        case_id: CaseId,
        message: FactId,
        seat_id: SeatId,
        attempt: Attempt,
    ) -> Self {
        Self {
            case_id,
            message,
            seat_id,
            attempt,
        }
    }

    #[must_use]
    pub const fn case_id(&self) -> &CaseId {
        &self.case_id
    }

    #[must_use]
    pub const fn message(&self) -> &FactId {
        &self.message
    }

    #[must_use]
    pub const fn seat_id(&self) -> &SeatId {
        &self.seat_id
    }

    #[must_use]
    pub const fn attempt(&self) -> Attempt {
        self.attempt
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BatchId(String);

impl BatchId {
    pub fn new(value: impl Into<String>) -> Result<Self, TrailError> {
        let raw = value.into();
        if !CaseId::is_valid_non_empty(&raw) {
            return Err(TrailError::InvalidBatchId { value: raw });
        }
        Ok(Self(raw))
    }

    #[must_use]
    pub fn from_counter(counter: u64) -> Self {
        Self(format!("b-{counter:06}"))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BatchId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Seq(JsonInteger);

impl Seq {
    #[must_use]
    pub fn new(value: u64) -> Option<Self> {
        JsonInteger::from_u64(value).map(Self)
    }

    #[must_use]
    pub fn from_json_integer(value: JsonInteger) -> Option<Self> {
        value.is_non_negative().then_some(Self(value))
    }

    #[must_use]
    pub const fn as_json_integer(self) -> JsonInteger {
        self.0
    }

    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0.as_i64().unsigned_abs()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TrailError {
    #[error("trail entry id must not be empty")]
    EmptyId,
    #[error("invalid trail sequence: {value}")]
    InvalidSeq { value: u64 },
    #[error("invalid batch id: {value:?}")]
    InvalidBatchId { value: String },
    #[error("invalid spec version hash: {value:?}")]
    InvalidSpecVersion { value: String },
    #[error("invalid provenance field {field}: {message}")]
    InvalidProvenance {
        field: &'static str,
        message: &'static str,
    },
    #[error("unknown fact kind: {kind:?}")]
    UnknownFactKind { kind: String },
    #[error("malformed payload for {kind}: {message}")]
    MalformedPayload { kind: String, message: String },
    #[error("entry case_id column does not match fact case_id")]
    CaseIdMismatch,
    #[error("spec artifact hash mismatch: expected {expected}, computed {actual}")]
    ArtifactHashMismatch { expected: String, actual: String },
    #[error("invalid rules artifact {rules_hash}: {message}")]
    InvalidRulesArtifact { rules_hash: String, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StoreError {
    #[error("storage I/O failure: {message}")]
    Backend { message: String },
    #[error("append-only violation: {message}")]
    AppendOnlyViolation { message: String },
    #[error("constraint violation: {message}")]
    Constraint { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSpecArtifact {
    pub cases_hash: String,
    pub canonical_json: String,
    pub stored_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecArtifact {
    cases_hash: CasesHash,
    canonical_json: String,
    stored_at: TimestampMs,
}

impl StoredSpecArtifact {
    pub fn check(self) -> Result<SpecArtifact, TrailError> {
        let cases_hash = CasesHash::new(self.cases_hash.clone()).map_err(|_err| {
            TrailError::InvalidSpecVersion {
                value: self.cases_hash.clone(),
            }
        })?;
        let computed = sha256_hex(&self.canonical_json);
        if computed != cases_hash.as_str() {
            return Err(TrailError::ArtifactHashMismatch {
                expected: cases_hash.as_str().to_owned(),
                actual: computed,
            });
        }
        Ok(SpecArtifact {
            cases_hash,
            canonical_json: self.canonical_json,
            stored_at: TimestampMs::new(self.stored_at_ms),
        })
    }
}

impl SpecArtifact {
    #[must_use]
    pub const fn cases_hash(&self) -> &CasesHash {
        &self.cases_hash
    }

    #[must_use]
    pub fn canonical_json(&self) -> &str {
        &self.canonical_json
    }

    #[must_use]
    pub const fn stored_at(&self) -> TimestampMs {
        self.stored_at
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredProvenance {
    pub source: String,
    pub r#ref: Option<String>,
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    source: String,
    reference: Option<String>,
    method: String,
}

impl StoredProvenance {
    pub fn check(self) -> Result<Provenance, TrailError> {
        if !CaseId::is_valid_non_empty(&self.source) {
            return Err(TrailError::InvalidProvenance {
                field: "source",
                message: "must be non-empty trimmed text",
            });
        }
        if !CaseId::is_valid_non_empty(&self.method) {
            return Err(TrailError::InvalidProvenance {
                field: "method",
                message: "must be non-empty trimmed text",
            });
        }
        if let Some(ref reference) = self.r#ref
            && !CaseId::is_valid_non_empty(reference)
        {
            return Err(TrailError::InvalidProvenance {
                field: "ref",
                message: "must be non-empty trimmed text when present",
            });
        }
        Ok(Provenance {
            source: self.source,
            reference: self.r#ref,
            method: self.method,
        })
    }
}

impl Provenance {
    #[must_use]
    pub fn engine(method: &str) -> Self {
        Self {
            source: String::from("engine"),
            reference: None,
            method: method.to_owned(),
        }
    }

    pub fn new(
        source: impl Into<String>,
        reference: Option<String>,
        method: impl Into<String>,
    ) -> Result<Self, TrailError> {
        StoredProvenance {
            source: source.into(),
            r#ref: reference,
            method: method.into(),
        }
        .check()
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    #[must_use]
    pub fn reference(&self) -> Option<&str> {
        self.reference.as_deref()
    }

    #[must_use]
    pub fn method(&self) -> &str {
        &self.method
    }

    #[must_use]
    pub fn to_stored(&self) -> StoredProvenance {
        StoredProvenance {
            source: self.source.clone(),
            r#ref: self.reference.clone(),
            method: self.method.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenOrigin {
    External,
    ChildEffect {
        parent_case_id: CaseId,
        parent_step: StepName,
    },
    AckMissed {
        message: FactId,
        attempt: Attempt,
    },
    Source(SourceEvent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEvent {
    pub instance: NonEmptyString,
    pub source: NonEmptyString,
    pub key: NonEmptyString,
    pub at: NonEmptyString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageOrigin {
    DirectSeat { from_seat: SeatId },
    StepEffect { step: StepName },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundResolutionKind {
    Hold,
    Abort,
}

impl BoundResolutionKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Abort => "abort",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundResolution {
    Hold { rationale: NonEmptyString },
    Abort { reason: NonEmptyString },
}

impl BoundResolution {
    pub fn from_exact(value: &ExactJson) -> Result<Self, TrailError> {
        parse_bound_resolution(value)
    }
    #[must_use]
    pub const fn kind(&self) -> BoundResolutionKind {
        match self {
            Self::Hold { .. } => BoundResolutionKind::Hold,
            Self::Abort { .. } => BoundResolutionKind::Abort,
        }
    }
    #[must_use]
    pub const fn note(&self) -> &NonEmptyString {
        match self {
            Self::Hold { rationale } => rationale,
            Self::Abort { reason } => reason,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildEndOutcome {
    Closed,
    Cancelled,
}

impl ChildEndOutcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AnswerShapeKind {
    Schema(SchemaName),
    BoundResolution,
    Ack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerShape(AnswerShapeKind);

impl AnswerShape {
    pub const BOUND_RESOLUTION_STR: &'static str = "bound-resolution";
    pub const ACK_STR: &'static str = AckDecl::BUILTIN_SHAPE;
    #[must_use]
    pub const fn bound_resolution() -> Self {
        Self(AnswerShapeKind::BoundResolution)
    }
    #[must_use]
    pub const fn ack() -> Self {
        Self(AnswerShapeKind::Ack)
    }
    #[must_use]
    pub fn from_ack_schema(name: &SchemaName) -> Self {
        if name.as_str() == Self::ACK_STR {
            Self::ack()
        } else {
            Self(AnswerShapeKind::Schema(name.clone()))
        }
    }
    pub fn schema(name: SchemaName) -> Result<Self, TrailError> {
        if name.as_str() == Self::BOUND_RESOLUTION_STR {
            return Err(malformed(
                "answer-recorded",
                "schema name \"bound-resolution\" is reserved",
            ));
        }
        if name.as_str() == Self::ACK_STR {
            return Err(malformed(
                "answer-recorded",
                "schema name \"ack\" is reserved",
            ));
        }
        Ok(Self(AnswerShapeKind::Schema(name)))
    }
    pub fn parse(raw: &str) -> Result<Self, TrailError> {
        if raw == Self::BOUND_RESOLUTION_STR {
            return Ok(Self::bound_resolution());
        }
        if raw == Self::ACK_STR {
            return Ok(Self::ack());
        }
        Self::schema(SchemaName::new(raw).map_err(|e| malformed("answer-recorded", e.to_string()))?)
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        match &self.0 {
            AnswerShapeKind::Schema(name) => name.as_str(),
            AnswerShapeKind::BoundResolution => Self::BOUND_RESOLUTION_STR,
            AnswerShapeKind::Ack => Self::ACK_STR,
        }
    }
    #[must_use]
    pub const fn as_schema(&self) -> Option<&SchemaName> {
        match &self.0 {
            AnswerShapeKind::Schema(name) => Some(name),
            AnswerShapeKind::BoundResolution | AnswerShapeKind::Ack => None,
        }
    }
    #[must_use]
    pub const fn is_bound_resolution(&self) -> bool {
        matches!(self.0, AnswerShapeKind::BoundResolution)
    }
    #[must_use]
    pub const fn is_ack(&self) -> bool {
        matches!(self.0, AnswerShapeKind::Ack)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fact {
    SpecAdopted {
        previous: CasesHash,
        roster: RosterHash,
    },
    RulesAdopted {
        rules: RulesHash,
    },
    CaseOpened {
        case_id: CaseId,
        protocol: ProtocolName,
        parent: Option<CaseId>,
        for_role: Option<RoleName>,
        scope: Option<NonEmptyString>,
        origin: OpenOrigin,
        data: DataMap,
        links_bounds: bool,
        tracks_delivery: bool,
        send_origin: bool,
        blind_case_bound: bool,
    },
    SeatBound {
        seat_id: SeatId,
        role: RoleName,
        binding: SeatKey,
        labels: SeatLabels,
        holder: SeatHolder,
        identity: Option<SeatIdentity>,
    },
    SeatClosed {
        seat_id: SeatId,
    },
    RoleAvailabilityChanged {
        role: RoleName,
        available: bool,
        reason: Option<NonEmptyString>,
    },
    AnswerRecorded {
        case_id: CaseId,
        seat_id: SeatId,
        role: RoleName,
        shape: AnswerShape,
        payload: DataMap,
    },
    AuthorizationRecorded {
        case_id: CaseId,
        class: ClassName,
        by_seat: SeatId,
        by_role: RoleName,
        on_behalf_of: Option<RoleName>,
    },
    MessageRecorded {
        case_id: CaseId,
        origin: MessageOrigin,
        from_role: Option<RoleName>,
        to_role: RoleName,
        message_kind: MessageKindName,
        payload: DataMap,
        rendered: String,
    },
    MessageDelivered(MessageDelivery),
    MessageWithheld {
        case_id: CaseId,
        message: FactId,
        seat_id: SeatId,
        attempt: Attempt,
        reason: NonEmptyString,
    },
    CaseDataRecorded {
        case_id: CaseId,
        field: String,
        mode: RecordMode,
        value: ExactJson,
    },
    BoundLimitReached {
        case_id: CaseId,
        bound: BoundKey,
        step: StepName,
        limit: BoundLimit,
        owner_role: RoleName,
    },
    BoundResolved {
        case_id: CaseId,
        bound: BoundKey,
        step: StepName,
        resolution: BoundResolutionKind,
        note: NonEmptyString,
    },
    CheckObserved {
        case_id: CaseId,
        check: CheckId,
        args: DataMap,
        ok: bool,
        hint: Option<String>,
        evidence: Option<Evidence>,
        method: CheckMethod,
    },
    StepTaken {
        case_id: CaseId,
        step: StepName,
        from: StateName,
        to: StateName,
        visit: JsonInteger,
    },
    CaseClosed {
        case_id: CaseId,
        state: StateName,
    },
    CaseCancelled {
        case_id: CaseId,
        reason: NonEmptyString,
    },
    ChildEnded {
        parent_case_id: CaseId,
        child_case_id: CaseId,
        protocol: ProtocolName,
        outcome: ChildEndOutcome,
    },
    ExtensionObserved(ExtensionObservation),
    ClockAdvanced {
        at_ms: JsonInteger,
    },
    MessageRead {
        case_id: CaseId,
        message: FactId,
        seat_id: SeatId,
    },
    MessageAcked {
        case_id: CaseId,
        message: FactId,
        seat_id: SeatId,
        role: RoleName,
        payload: DataMap,
    },
    AckMissed {
        case_id: CaseId,
        message: FactId,
        attempt: Attempt,
        action: MissActionKind,
    },
    AckMissOpenRefused {
        case_id: CaseId,
        message: FactId,
        attempt: Attempt,
        code: NonEmptyString,
        problems: Vec<NonEmptyString>,
    },
    ActionRequested {
        case_id: CaseId,
        step: StepName,
        action: ActionId,
        args: DataMap,
    },
    ActionCompleted {
        case_id: CaseId,
        request: FactId,
        action: ActionId,
        ok: bool,
        code: Option<NonEmptyString>,
        output: ExactJson,
        evidence: Option<Evidence>,
    },
    WorkRecorded {
        seat_id: SeatId,
        work: Work,
    },
}

macro_rules! fact_kinds {
    ($($variant:ident => $kind:literal),* $(,)?) => {
        impl Fact {
            pub const KINDS: &'static [&'static str] = &[$($kind),*];

            #[must_use]
            pub const fn kind_str(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => $kind,)*
                }
            }
        }
    };
}

fact_kinds! {
    SpecAdopted => "spec-adopted",
    RulesAdopted => "rules-adopted",
    CaseOpened => "case-opened",
    SeatBound => "seat-bound",
    SeatClosed => "seat-closed",
    RoleAvailabilityChanged => "role-availability-changed",
    AnswerRecorded => "answer-recorded",
    AuthorizationRecorded => "authorization-recorded",
    MessageRecorded => "message-recorded",
    MessageDelivered => "message-delivered",
    MessageWithheld => "message-withheld",
    CaseDataRecorded => "case-data-recorded",
    BoundLimitReached => "bound-limit-reached",
    BoundResolved => "bound-resolved",
    CheckObserved => "check-observed",
    StepTaken => "step-taken",
    CaseClosed => "case-closed",
    CaseCancelled => "case-cancelled",
    ChildEnded => "child-ended",
    ExtensionObserved => "extension-observed",
    ClockAdvanced => "clock-advanced",
    MessageRead => "message-read",
    MessageAcked => "message-acked",
    AckMissed => "ack-missed",
    AckMissOpenRefused => "ack-miss-open-refused",
    ActionRequested => "action-requested",
    ActionCompleted => "action-completed",
    WorkRecorded => "work-recorded",
}

impl Fact {
    #[must_use]
    pub const fn case_id(&self) -> Option<&CaseId> {
        match self {
            Self::CaseOpened { case_id, .. }
            | Self::AnswerRecorded { case_id, .. }
            | Self::AuthorizationRecorded { case_id, .. }
            | Self::MessageRecorded { case_id, .. }
            | Self::MessageWithheld { case_id, .. }
            | Self::CaseDataRecorded { case_id, .. }
            | Self::BoundLimitReached { case_id, .. }
            | Self::BoundResolved { case_id, .. }
            | Self::CheckObserved { case_id, .. }
            | Self::StepTaken { case_id, .. }
            | Self::CaseClosed { case_id, .. }
            | Self::CaseCancelled { case_id, .. }
            | Self::MessageRead { case_id, .. }
            | Self::MessageAcked { case_id, .. }
            | Self::AckMissed { case_id, .. }
            | Self::AckMissOpenRefused { case_id, .. }
            | Self::ActionRequested { case_id, .. }
            | Self::ActionCompleted { case_id, .. } => Some(case_id),
            Self::MessageDelivered(delivery) => Some(delivery.case_id()),
            Self::ChildEnded { parent_case_id, .. } => Some(parent_case_id),
            Self::SeatBound { binding, .. } => match binding {
                SeatKey::Case { case_id } => Some(case_id),
                SeatKey::All | SeatKey::Field { .. } | SeatKey::Ancestor { .. } => None,
            },
            Self::SpecAdopted { .. }
            | Self::RulesAdopted { .. }
            | Self::SeatClosed { .. }
            | Self::RoleAvailabilityChanged { .. }
            | Self::ExtensionObserved(_)
            | Self::ClockAdvanced { .. }
            | Self::WorkRecorded { .. } => None,
        }
    }

    #[must_use]
    pub fn to_payload_exact(&self) -> ExactJson {
        let mut map = BTreeMap::new();
        self.write_payload_fields(&mut map);
        if let Self::CheckObserved {
            method, evidence, ..
        } = self
        {
            write_evidence(&mut map, evidence.as_ref());
            write_method(&mut map, method);
        }
        ExactJson::Object(map)
    }

    fn write_payload_fields(&self, map: &mut BTreeMap<String, ExactJson>) {
        match self {
            Self::CaseOpened { .. } => write_case_opened(self, map),
            Self::CheckObserved {
                case_id,
                check,
                args,
                ok,
                hint,
                ..
            } => write_check_observed(map, (case_id, check, args), (*ok, hint.as_deref())),
            Self::StepTaken {
                case_id,
                step,
                from,
                to,
                visit,
            } => write_step_taken(map, (case_id, step, from, to), *visit),
            Self::CaseClosed { .. } | Self::CaseCancelled { .. } => write_case_end(self, map),
            Self::ExtensionObserved(obs) => write_extension_observed(obs, map),
            Self::ClockAdvanced { .. }
            | Self::MessageRead { .. }
            | Self::MessageAcked { .. }
            | Self::AckMissed { .. }
            | Self::AckMissOpenRefused { .. } => write_ack_fields(self, map),
            Self::ActionRequested { .. } | Self::ActionCompleted { .. } => {
                write_action_fields(self, map);
            }
            Self::WorkRecorded { seat_id, work } => write_work_recorded(seat_id, work, map),
            Self::RulesAdopted { rules } => {
                write_rules_adopted(rules, map);
            }
            Self::SpecAdopted { .. }
            | Self::SeatBound { .. }
            | Self::SeatClosed { .. }
            | Self::RoleAvailabilityChanged { .. }
            | Self::AnswerRecorded { .. }
            | Self::AuthorizationRecorded { .. }
            | Self::MessageRecorded { .. }
            | Self::MessageDelivered(_)
            | Self::MessageWithheld { .. }
            | Self::CaseDataRecorded { .. }
            | Self::BoundLimitReached { .. }
            | Self::BoundResolved { .. }
            | Self::ChildEnded { .. } => write_t5a_fields(self, map),
        }
    }

    #[must_use]
    pub fn to_payload_value(&self) -> Value {
        self.to_payload_exact().to_value()
    }
}

fn write_case_end(fact: &Fact, map: &mut BTreeMap<String, ExactJson>) {
    if let Fact::CaseClosed { case_id, state } = fact {
        write_pair(
            map,
            ("case_id", case_id.as_str()),
            ("state", state.as_str()),
        );
    }
    if let Fact::CaseCancelled { case_id, reason } = fact {
        write_pair(
            map,
            ("case_id", case_id.as_str()),
            ("reason", reason.as_str()),
        );
    }
}

fn write_pair(
    map: &mut BTreeMap<String, ExactJson>,
    (k1, v1): (&str, &str),
    (k2, v2): (&str, &str),
) {
    map.insert(k1.to_owned(), ExactJson::String(v1.to_owned()));
    map.insert(k2.to_owned(), ExactJson::String(v2.to_owned()));
}

fn write_step_taken(
    map: &mut BTreeMap<String, ExactJson>,
    (case_id, step, from, to): (&CaseId, &StepName, &StateName, &StateName),
    visit: JsonInteger,
) {
    map.insert(
        "case_id".to_owned(),
        ExactJson::String(case_id.as_str().to_owned()),
    );
    map.insert(
        "step".to_owned(),
        ExactJson::String(step.as_str().to_owned()),
    );
    map.insert(
        "from".to_owned(),
        ExactJson::String(from.as_str().to_owned()),
    );
    map.insert("to".to_owned(), ExactJson::String(to.as_str().to_owned()));
    map.insert(
        "visit".to_owned(),
        ExactJson::Number(JsonNumber::from_json_integer(visit)),
    );
}

fn write_case_opened(fact: &Fact, map: &mut BTreeMap<String, ExactJson>) {
    let Fact::CaseOpened {
        case_id,
        protocol,
        parent,
        for_role,
        scope,
        origin,
        data,
        links_bounds,
        tracks_delivery,
        send_origin,
        blind_case_bound,
    } = fact
    else {
        return;
    };
    let markers = [
        ("links_bounds", links_bounds),
        ("tracks_delivery", tracks_delivery),
        ("send_origin", send_origin),
        ("blind_case_bound", blind_case_bound),
    ];
    for (name, _) in markers.into_iter().filter(|(_, on)| **on) {
        map.insert(name.to_owned(), ExactJson::Bool(true));
    }
    map.insert(
        "case_id".to_owned(),
        ExactJson::String(case_id.as_str().to_owned()),
    );
    map.insert(
        "protocol".to_owned(),
        ExactJson::String(protocol.as_str().to_owned()),
    );
    if let Some(p) = parent {
        map.insert(
            "parent".to_owned(),
            ExactJson::String(p.as_str().to_owned()),
        );
    }
    if let Some(role) = for_role {
        map.insert(
            "for_role".to_owned(),
            ExactJson::String(role.as_str().to_owned()),
        );
    }
    if let Some(s) = scope {
        map.insert("scope".to_owned(), ExactJson::String(s.as_str().to_owned()));
    }
    map.insert("origin".to_owned(), encode_open_origin(origin));
    map.insert("data".to_owned(), ExactJson::Object(data.clone()));
}

fn write_check_observed(
    map: &mut BTreeMap<String, ExactJson>,
    (case_id, check, args): (&CaseId, &CheckId, &DataMap),
    (ok, hint): (bool, Option<&str>),
) {
    map.insert(
        "case_id".to_owned(),
        ExactJson::String(case_id.as_str().to_owned()),
    );
    map.insert(
        "check".to_owned(),
        ExactJson::String(check.as_str().to_owned()),
    );
    map.insert("args".to_owned(), ExactJson::Object(args.clone()));
    map.insert("ok".to_owned(), ExactJson::Bool(ok));
    if let Some(h) = hint {
        map.insert("hint".to_owned(), ExactJson::String(h.to_owned()));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEntry {
    pub seq: Option<u64>,
    pub batch_id: String,
    pub id: String,
    pub at_ms: i64,
    pub spec_version: String,
    pub case_id: Option<String>,
    pub provenance: StoredProvenance,
    pub kind: String,
    pub payload: ExactJson,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    seq: Option<Seq>,
    batch_id: BatchId,
    id: FactId,
    at: TimestampMs,
    spec_version: CasesHash,
    provenance: Provenance,
    fact: Fact,
}

impl StoredEntry {
    pub fn check(self) -> Result<Entry, TrailError> {
        let id = FactId::new(self.id).map_err(|_err| TrailError::EmptyId)?;
        let batch_id = BatchId::new(self.batch_id)?;
        let seq = self
            .seq
            .map(|value| Seq::new(value).ok_or(TrailError::InvalidSeq { value }))
            .transpose()?;
        let spec_version = CasesHash::new(self.spec_version.clone()).map_err(|_err| {
            TrailError::InvalidSpecVersion {
                value: self.spec_version,
            }
        })?;
        let provenance = self.provenance.check()?;
        let fact = parse_fact(&self.kind, &self.payload)?;
        if self.case_id.as_deref() != fact.case_id().map(CaseId::as_str) {
            return Err(TrailError::CaseIdMismatch);
        }
        Ok(Entry {
            seq,
            batch_id,
            id,
            at: TimestampMs::new(self.at_ms),
            spec_version,
            provenance,
            fact,
        })
    }
}

impl Entry {
    #[must_use]
    pub(crate) fn from_engine(
        ids: (BatchId, FactId),
        at: TimestampMs,
        spec_version: CasesHash,
        provenance: Provenance,
        fact: Fact,
    ) -> Self {
        Self {
            seq: None,
            batch_id: ids.0,
            id: ids.1,
            at,
            spec_version,
            provenance,
            fact,
        }
    }

    #[must_use]
    pub const fn with_seq(mut self, seq: Seq) -> Self {
        self.seq = Some(seq);
        self
    }

    #[must_use]
    pub const fn seq(&self) -> Option<Seq> {
        self.seq
    }

    #[must_use]
    pub const fn batch_id(&self) -> &BatchId {
        &self.batch_id
    }

    #[must_use]
    pub const fn id(&self) -> &FactId {
        &self.id
    }

    #[must_use]
    pub const fn at(&self) -> TimestampMs {
        self.at
    }

    #[must_use]
    pub const fn spec_version(&self) -> &CasesHash {
        &self.spec_version
    }

    #[must_use]
    pub const fn provenance(&self) -> &Provenance {
        &self.provenance
    }

    #[must_use]
    pub const fn fact(&self) -> &Fact {
        &self.fact
    }

    #[must_use]
    pub fn to_stored(&self) -> StoredEntry {
        StoredEntry {
            seq: self.seq.map(Seq::as_u64),
            batch_id: self.batch_id.as_str().to_owned(),
            id: self.id.as_str().to_owned(),
            at_ms: self.at.as_i64(),
            spec_version: self.spec_version.as_str().to_owned(),
            case_id: self.fact.case_id().map(|id| id.as_str().to_owned()),
            provenance: self.provenance.to_stored(),
            kind: self.fact.kind_str().to_owned(),
            payload: self.fact.to_payload_exact(),
        }
    }
}

pub(super) fn malformed(kind: &str, message: impl Into<String>) -> TrailError {
    TrailError::MalformedPayload {
        kind: kind.to_owned(),
        message: message.into(),
    }
}

pub(super) fn check_allowed_fields(
    obj: &BTreeMap<String, ExactJson>,
    allowed: &[&str],
    kind: &str,
) -> Result<(), TrailError> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(malformed(kind, format!("unknown payload field {key:?}")));
        }
    }
    Ok(())
}

pub(super) fn req_str<'a>(
    obj: &'a BTreeMap<String, ExactJson>,
    key: &str,
    kind: &str,
) -> Result<&'a str, TrailError> {
    obj.get(key)
        .and_then(ExactJson::as_str)
        .ok_or_else(|| malformed(kind, format!("missing string field {key}")))
}

pub(super) fn opt_str<'a>(
    obj: &'a BTreeMap<String, ExactJson>,
    key: &str,
    kind: &str,
) -> Result<Option<&'a str>, TrailError> {
    match obj.get(key) {
        None | Some(ExactJson::Null) => Ok(None),
        Some(ExactJson::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(malformed(kind, format!("{key} must be string or null"))),
    }
}

pub(super) fn req_data_map(
    obj: &BTreeMap<String, ExactJson>,
    key: &str,
    kind: &str,
) -> Result<DataMap, TrailError> {
    obj.get(key)
        .and_then(ExactJson::as_object)
        .cloned()
        .ok_or_else(|| malformed(kind, format!("missing object field {key}")))
}

fn parse_fact(kind: &str, payload: &ExactJson) -> Result<Fact, TrailError> {
    let obj = payload
        .as_object()
        .ok_or_else(|| malformed(kind, "payload must be a JSON object"))?;
    match kind {
        "spec-adopted" => parse_adoption(obj),
        "rules-adopted" => parse_rules_adopted(obj),
        "case-opened" => parse_case_opened(obj),
        "check-observed" => parse_check_observed(obj),
        "step-taken" => parse_step_taken(obj),
        "case-closed" => parse_case_closed(obj),
        "case-cancelled" => parse_case_cancelled(obj),
        "extension-observed" => parse_extension_observed(obj),
        "work-recorded" => parse_work_recorded(obj),
        other => parse_action_fact(other, obj)
            .or_else(|| parse_ack_fact(other, obj))
            .unwrap_or_else(|| parse_t5a_fact(other, obj)),
    }
}

fn parse_adoption(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "spec-adopted";
    check_allowed_fields(obj, &["previous", "roster", "class", "by_seat"], KIND)?;
    if let Some(raw) = obj.get("class") {
        let class = raw
            .as_str()
            .ok_or_else(|| malformed(KIND, "class must be a string"))?;
        ClassName::new(class).map_err(|err| malformed(KIND, err.to_string()))?;
    }
    if let Some(raw) = obj.get("by_seat") {
        let by_seat = raw
            .as_str()
            .ok_or_else(|| malformed(KIND, "by_seat must be a string"))?;
        SeatId::new(by_seat).map_err(|err| malformed(KIND, err.to_string()))?;
    }
    Ok(Fact::SpecAdopted {
        previous: CasesHash::new(req_str(obj, "previous", KIND)?)
            .map_err(|err| malformed(KIND, err.to_string()))?,
        roster: RosterHash::new(req_str(obj, "roster", KIND)?)
            .map_err(|err| malformed(KIND, err.to_string()))?,
    })
}

fn flag_true_when_present(
    obj: &BTreeMap<String, ExactJson>,
    key: &str,
    kind: &str,
) -> Result<bool, TrailError> {
    match obj.get(key) {
        None => Ok(false),
        Some(ExactJson::Bool(true)) => Ok(true),
        Some(_) => Err(malformed(kind, format!("{key} must be true when present"))),
    }
}

fn parse_case_opened(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "case-opened";
    check_allowed_fields(
        obj,
        &[
            "case_id",
            "protocol",
            "parent",
            "for_role",
            "scope",
            "origin",
            "data",
            "links_bounds",
            "tracks_delivery",
            "send_origin",
            "blind_case_bound",
        ],
        KIND,
    )?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let protocol = ProtocolName::new(req_str(obj, "protocol", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let parent = opt_str(obj, "parent", KIND)?
        .map(|s| CaseId::new(s).map_err(|err| malformed(KIND, err.to_string())))
        .transpose()?;
    let for_role = opt_str(obj, "for_role", KIND)?
        .map(|s| RoleName::new(s).map_err(|err| malformed(KIND, err.to_string())))
        .transpose()?;
    let scope = opt_str(obj, "scope", KIND)?
        .map(|s| NonEmptyString::new(s).map_err(|err| malformed(KIND, err.to_string())))
        .transpose()?;
    let origin = parse_open_origin(obj.get("origin"), parent.as_ref())?;
    let data = req_data_map(obj, "data", KIND)?;
    let links_bounds = flag_true_when_present(obj, "links_bounds", KIND)?;
    let tracks_delivery = flag_true_when_present(obj, "tracks_delivery", KIND)?;
    let send_origin = flag_true_when_present(obj, "send_origin", KIND)?;
    let blind_case_bound = flag_true_when_present(obj, "blind_case_bound", KIND)?;
    Ok(Fact::CaseOpened {
        case_id,
        protocol,
        parent,
        for_role,
        scope,
        origin,
        data,
        links_bounds,
        tracks_delivery,
        send_origin,
        blind_case_bound,
    })
}

fn parse_check_observed(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "check-observed";
    check_allowed_fields(
        obj,
        &[
            "case_id", "check", "args", "ok", "hint", "evidence", "method",
        ],
        KIND,
    )?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let check = CheckId::new(req_str(obj, "check", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let args = req_data_map(obj, "args", KIND)?;
    let ok = obj
        .get("ok")
        .and_then(ExactJson::as_bool)
        .ok_or_else(|| malformed(KIND, "missing boolean field ok"))?;
    let hint = match obj.get("hint") {
        None | Some(ExactJson::Null) => None,
        Some(ExactJson::String(s)) => Some(s.clone()),
        Some(_) => return Err(malformed(KIND, "hint must be string or null")),
    };
    let evidence = parse_evidence_field(obj)?;
    Ok(Fact::CheckObserved {
        case_id,
        check,
        args,
        ok,
        hint,
        evidence,
        method: parse_method(obj)?,
    })
}

fn parse_step_taken(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "step-taken";
    check_allowed_fields(obj, &["case_id", "step", "from", "to", "visit"], KIND)?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let step = StepName::new(req_str(obj, "step", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let from = StateName::new(req_str(obj, "from", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let to = StateName::new(req_str(obj, "to", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let visit = obj
        .get("visit")
        .and_then(JsonInteger::from_exact)
        .filter(|v| v.is_positive())
        .ok_or_else(|| malformed(KIND, "visit must be a positive safe integer"))?;
    Ok(Fact::StepTaken {
        case_id,
        step,
        from,
        to,
        visit,
    })
}

fn parse_case_closed(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "case-closed";
    check_allowed_fields(obj, &["case_id", "state"], KIND)?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let state = StateName::new(req_str(obj, "state", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    Ok(Fact::CaseClosed { case_id, state })
}

fn parse_case_cancelled(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "case-cancelled";
    check_allowed_fields(obj, &["case_id", "reason"], KIND)?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let reason = NonEmptyString::new(req_str(obj, "reason", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    Ok(Fact::CaseCancelled { case_id, reason })
}

pub trait TrailStore {
    fn put_spec_artifact(
        &mut self,
        cases_hash: &CasesHash,
        canonical_cases_json: &str,
        stored_at: TimestampMs,
    ) -> Result<(), StoreError>;

    fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError>;
    fn put_rules_artifact(&mut self, rules: &RulesSpec, at: TimestampMs) -> Result<(), StoreError>;
    fn read_rules_artifacts(&self) -> Result<Vec<StoredRulesArtifact>, StoreError>;
    fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError>;
    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError>;
    fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError>;
}

#[cfg(test)]
mod tests {
    use super::{StoredEntry, StoredProvenance, TrailError};
    use crate::protocol::{CaseId, parse_exact_json};

    #[test]
    fn stored_entry_yields_trusted_entry_only_through_checked_constructor() {
        let valid = StoredEntry {
            seq: Some(1),
            batch_id: String::from("b-000001"),
            id: String::from("f-000001"),
            at_ms: 100,
            spec_version: "a".repeat(64),
            case_id: Some(String::from("c-000001")),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("open"),
            },
            kind: String::from("case-closed"),
            payload: parse_exact_json(r#"{"case_id":"c-000001","state":"released"}"#).unwrap(),
        };
        let entry = valid.check().unwrap();
        assert_eq!(entry.id().as_str(), "f-000001");
        assert_eq!(entry.fact().case_id().map(CaseId::as_str), Some("c-000001"));

        let mut empty = entry.to_stored();
        empty.id = String::from("   ");
        assert_eq!(empty.check().unwrap_err(), TrailError::EmptyId);

        let mut mismatched = entry.to_stored();
        mismatched.case_id = Some(String::from("c-999999"));
        assert_eq!(mismatched.check().unwrap_err(), TrailError::CaseIdMismatch);

        let mut missing_case = entry.to_stored();
        missing_case.case_id = None;
        assert_eq!(
            missing_case.check().unwrap_err(),
            TrailError::CaseIdMismatch
        );

        let mut empty_cancel = entry.to_stored();
        empty_cancel.kind = String::from("case-cancelled");
        empty_cancel.payload = parse_exact_json(r#"{"case_id":"c-000001","reason":""}"#).unwrap();
        assert!(matches!(
            empty_cancel.check().unwrap_err(),
            TrailError::MalformedPayload { .. }
        ));
    }

    #[test]
    fn answer_shape_is_injective_and_reserves_builtins() {
        use super::AnswerShape;
        use crate::protocol::SchemaName;
        assert!(AnswerShape::schema(SchemaName::new("bound-resolution").unwrap()).is_err());
        assert!(AnswerShape::schema(SchemaName::new("ack").unwrap()).is_err());
        let br = AnswerShape::bound_resolution();
        assert!(
            br.is_bound_resolution()
                && !br.is_ack()
                && br.as_schema().is_none()
                && AnswerShape::parse(br.as_str()).unwrap() == br
        );
        let ack = AnswerShape::ack();
        assert!(
            ack.is_ack()
                && !ack.is_bound_resolution()
                && ack.as_schema().is_none()
                && ack.as_str() == "ack"
                && AnswerShape::parse(ack.as_str()).unwrap() == ack
        );
        let s = AnswerShape::schema(SchemaName::new("talk-answer").unwrap()).unwrap();
        assert!(
            !s.is_bound_resolution()
                && !s.is_ack()
                && s.as_schema().map(SchemaName::as_str) == Some("talk-answer")
                && AnswerShape::parse(s.as_str()).unwrap() == s
        );
    }

    #[test]
    fn delivery_facts_and_send_verdict_round_trip() {
        use super::{Attempt, ExtensionPoint, Fact, FactId, MessageDelivery};
        use crate::protocol::NonEmptyString;
        use crate::seat::SeatId;
        use crate::world::SendVerdict;
        assert!(Attempt::new(0).is_none());
        let (c, m, s) = (
            CaseId::from_counter(1),
            FactId::from_counter(2),
            SeatId::from_counter(3),
        );
        let deliv = MessageDelivery::from_stored(c, m, s, Attempt::FIRST);
        let deny = SendVerdict::Deny {
            reason: NonEmptyString::new("blocked").unwrap(),
        };
        let fact = Fact::MessageDelivered(deliv);
        let stored = StoredEntry {
            seq: Some(1),
            batch_id: String::from("b-000001"),
            id: String::from("f-000003"),
            at_ms: 100,
            spec_version: "a".repeat(64),
            case_id: Some(String::from("c-000001")),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("deliver"),
            },
            kind: fact.kind_str().to_owned(),
            payload: fact.to_payload_exact(),
        };
        assert_eq!(stored.check().unwrap().fact(), &fact);
        assert_eq!(
            ExtensionPoint::parse("hook:guild.send")
                .unwrap()
                .to_string(),
            "hook:guild.send"
        );
        assert_eq!(
            SendVerdict::from_wire_value(&deny.to_wire_value()).unwrap(),
            deny
        );
    }
}
