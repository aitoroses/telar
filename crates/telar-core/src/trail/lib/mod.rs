mod codec;

use self::codec::{
    encode_data_or_bound, encode_message, encode_seat_or_decision, parse_bound_resolution,
    parse_open_origin, parse_t5a_fact,
};
use crate::protocol::{
    BoundKey, BoundLimit, CaseId, CasesHash, CheckId, ClassName, DataMap, JsonInteger,
    MessageKindName, NonEmptyString, ProtocolName, RecordMode, RoleName, SchemaName, StateName,
    StepName, data_map_to_value, sha256_hex,
};
use crate::seat::{SeatBinding, SeatId};
use crate::world::TimestampMs;
use core::fmt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FactId(String);

impl FactId {
    pub fn new(value: impl Into<String>) -> Result<Self, TrailError> {
        let raw = value.into();
        if !CaseId::is_valid_non_empty(&raw) {
            return Err(TrailError::EmptyId);
        }
        Ok(Self(raw))
    }

    #[must_use]
    pub fn from_counter(counter: u64) -> Self {
        Self(format!("f-{counter:06}"))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FactId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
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
pub struct Seq(u64);

impl Seq {
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TrailError {
    #[error("trail entry id must not be empty")]
    EmptyId,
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
    pub fn from_value(value: &Value) -> Result<Self, TrailError> {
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerShape(AnswerShapeKind);

impl AnswerShape {
    pub const BOUND_RESOLUTION_STR: &'static str = "bound-resolution";
    #[must_use]
    pub const fn bound_resolution() -> Self {
        Self(AnswerShapeKind::BoundResolution)
    }
    pub fn schema(name: SchemaName) -> Result<Self, TrailError> {
        if name.as_str() == Self::BOUND_RESOLUTION_STR {
            return Err(malformed(
                "answer-recorded",
                "schema name \"bound-resolution\" is reserved",
            ));
        }
        Ok(Self(AnswerShapeKind::Schema(name)))
    }
    pub fn parse(raw: &str) -> Result<Self, TrailError> {
        if raw == Self::BOUND_RESOLUTION_STR {
            return Ok(Self::bound_resolution());
        }
        Self::schema(SchemaName::new(raw).map_err(|e| malformed("answer-recorded", e.to_string()))?)
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        match &self.0 {
            AnswerShapeKind::Schema(name) => name.as_str(),
            AnswerShapeKind::BoundResolution => Self::BOUND_RESOLUTION_STR,
        }
    }
    #[must_use]
    pub const fn as_schema(&self) -> Option<&SchemaName> {
        match &self.0 {
            AnswerShapeKind::Schema(name) => Some(name),
            AnswerShapeKind::BoundResolution => None,
        }
    }
    #[must_use]
    pub const fn is_bound_resolution(&self) -> bool {
        matches!(self.0, AnswerShapeKind::BoundResolution)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fact {
    CaseOpened {
        case_id: CaseId,
        protocol: ProtocolName,
        parent: Option<CaseId>,
        for_role: Option<RoleName>,
        scope: Option<NonEmptyString>,
        origin: OpenOrigin,
        data: DataMap,
    },
    SeatBound {
        seat_id: SeatId,
        role: RoleName,
        binding: SeatBinding,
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
    CaseDataRecorded {
        case_id: CaseId,
        field: String,
        mode: RecordMode,
        value: Value,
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
    },
    StepTaken {
        case_id: CaseId,
        step: StepName,
        from: StateName,
        to: StateName,
        visit: u64,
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
}

impl Fact {
    #[must_use]
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::CaseOpened { .. } => "case-opened",
            Self::SeatBound { .. } => "seat-bound",
            Self::SeatClosed { .. } => "seat-closed",
            Self::RoleAvailabilityChanged { .. } => "role-availability-changed",
            Self::AnswerRecorded { .. } => "answer-recorded",
            Self::AuthorizationRecorded { .. } => "authorization-recorded",
            Self::MessageRecorded { .. } => "message-recorded",
            Self::CaseDataRecorded { .. } => "case-data-recorded",
            Self::BoundLimitReached { .. } => "bound-limit-reached",
            Self::BoundResolved { .. } => "bound-resolved",
            Self::CheckObserved { .. } => "check-observed",
            Self::StepTaken { .. } => "step-taken",
            Self::CaseClosed { .. } => "case-closed",
            Self::CaseCancelled { .. } => "case-cancelled",
            Self::ChildEnded { .. } => "child-ended",
        }
    }

    #[must_use]
    pub const fn case_id(&self) -> Option<&CaseId> {
        match self {
            Self::CaseOpened { case_id, .. }
            | Self::AnswerRecorded { case_id, .. }
            | Self::AuthorizationRecorded { case_id, .. }
            | Self::MessageRecorded { case_id, .. }
            | Self::CaseDataRecorded { case_id, .. }
            | Self::BoundLimitReached { case_id, .. }
            | Self::BoundResolved { case_id, .. }
            | Self::CheckObserved { case_id, .. }
            | Self::StepTaken { case_id, .. }
            | Self::CaseClosed { case_id, .. }
            | Self::CaseCancelled { case_id, .. } => Some(case_id),
            Self::ChildEnded { parent_case_id, .. } => Some(parent_case_id),
            Self::SeatBound { binding, .. } => match binding {
                SeatBinding::Case { case_id } => Some(case_id),
                SeatBinding::Scope { .. } | SeatBinding::All => None,
            },
            Self::SeatClosed { .. } | Self::RoleAvailabilityChanged { .. } => None,
        }
    }

    #[must_use]
    pub fn to_payload_value(&self) -> Value {
        match self {
            Self::CaseOpened {
                case_id,
                protocol,
                parent,
                for_role,
                scope,
                origin,
                data,
            } => payload_case_opened(
                case_id,
                protocol,
                (parent.as_ref(), for_role.as_ref(), scope.as_ref(), origin),
                data,
            ),
            Self::CheckObserved {
                case_id,
                check,
                args,
                ok,
                hint,
            } => payload_check_observed(case_id, check, args, Value::Bool(*ok), hint.as_deref()),
            Self::StepTaken {
                case_id,
                step,
                from,
                to,
                visit,
            } => payload_step_taken(case_id, step, from, to, *visit),
            Self::CaseClosed { case_id, state } => {
                payload_pair("case_id", case_id.as_str(), "state", state.as_str())
            }
            Self::CaseCancelled { case_id, reason } => {
                payload_pair("case_id", case_id.as_str(), "reason", reason.as_str())
            }
            Self::SeatBound { .. }
            | Self::SeatClosed { .. }
            | Self::RoleAvailabilityChanged { .. }
            | Self::AnswerRecorded { .. }
            | Self::AuthorizationRecorded { .. } => encode_seat_or_decision(self),
            Self::MessageRecorded { .. } => encode_message(self),
            Self::CaseDataRecorded { .. }
            | Self::BoundLimitReached { .. }
            | Self::BoundResolved { .. }
            | Self::ChildEnded { .. } => encode_data_or_bound(self),
        }
    }
}

fn payload_pair(k1: &str, v1: &str, k2: &str, v2: &str) -> Value {
    let mut map = Map::new();
    map.insert(k1.to_owned(), Value::String(v1.to_owned()));
    map.insert(k2.to_owned(), Value::String(v2.to_owned()));
    Value::Object(map)
}

fn payload_step_taken(
    case_id: &CaseId,
    step: &StepName,
    from: &StateName,
    to: &StateName,
    visit: u64,
) -> Value {
    let mut map = Map::new();
    map.insert(
        "case_id".to_owned(),
        Value::String(case_id.as_str().to_owned()),
    );
    map.insert("step".to_owned(), Value::String(step.as_str().to_owned()));
    map.insert("from".to_owned(), Value::String(from.as_str().to_owned()));
    map.insert("to".to_owned(), Value::String(to.as_str().to_owned()));
    map.insert("visit".to_owned(), Value::Number(visit.into()));
    Value::Object(map)
}

type OpenMeta<'a> = (
    Option<&'a CaseId>,
    Option<&'a RoleName>,
    Option<&'a NonEmptyString>,
    &'a OpenOrigin,
);

fn payload_case_opened(
    case_id: &CaseId,
    protocol: &ProtocolName,
    (parent, for_role, scope, origin): OpenMeta<'_>,
    data: &DataMap,
) -> Value {
    let mut map = Map::new();
    map.insert(
        "case_id".to_owned(),
        Value::String(case_id.as_str().to_owned()),
    );
    map.insert(
        "protocol".to_owned(),
        Value::String(protocol.as_str().to_owned()),
    );
    if let Some(p) = parent {
        map.insert("parent".to_owned(), Value::String(p.as_str().to_owned()));
    }
    if let Some(r) = for_role {
        map.insert("for_role".to_owned(), Value::String(r.as_str().to_owned()));
    }
    if let Some(s) = scope {
        map.insert("scope".to_owned(), Value::String(s.as_str().to_owned()));
    }
    let origin_val = match origin {
        OpenOrigin::External => json!({ "kind": "external" }),
        OpenOrigin::ChildEffect {
            parent_case_id,
            parent_step,
        } => json!({
            "kind": "child-effect",
            "parent_case_id": parent_case_id.as_str(),
            "parent_step": parent_step.as_str(),
        }),
    };
    map.insert("origin".to_owned(), origin_val);
    map.insert("data".to_owned(), data_map_to_value(data));
    Value::Object(map)
}

fn payload_check_observed(
    case_id: &CaseId,
    check: &CheckId,
    args: &DataMap,
    ok: Value,
    hint: Option<&str>,
) -> Value {
    let mut map = Map::new();
    map.insert(
        "case_id".to_owned(),
        Value::String(case_id.as_str().to_owned()),
    );
    map.insert("check".to_owned(), Value::String(check.as_str().to_owned()));
    map.insert("args".to_owned(), data_map_to_value(args));
    map.insert("ok".to_owned(), ok);
    if let Some(h) = hint {
        map.insert("hint".to_owned(), Value::String(h.to_owned()));
    }
    Value::Object(map)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEntry {
    pub seq: Option<u64>,
    pub batch_id: String,
    pub id: String,
    pub at_ms: i64,
    pub spec_version: String,
    pub case_id: Option<String>,
    pub provenance: StoredProvenance,
    pub kind: String,
    pub payload: Value,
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
        let id = FactId::new(self.id)?;
        let batch_id = BatchId::new(self.batch_id)?;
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
            seq: self.seq.map(Seq::new),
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
        method: &str,
        fact: Fact,
    ) -> Self {
        Self {
            seq: None,
            batch_id: ids.0,
            id: ids.1,
            at,
            spec_version,
            provenance: Provenance::engine(method),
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
            payload: self.fact.to_payload_value(),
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
    obj: &Map<String, Value>,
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
    obj: &'a Map<String, Value>,
    key: &str,
    kind: &str,
) -> Result<&'a str, TrailError> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| malformed(kind, format!("missing string field {key}")))
}

pub(super) fn opt_str<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
    kind: &str,
) -> Result<Option<&'a str>, TrailError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(malformed(kind, format!("{key} must be string or null"))),
    }
}

pub(super) fn req_data_map(
    obj: &Map<String, Value>,
    key: &str,
    kind: &str,
) -> Result<DataMap, TrailError> {
    let map = obj
        .get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| malformed(kind, format!("missing object field {key}")))?;
    Ok(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

fn parse_fact(kind: &str, payload: &Value) -> Result<Fact, TrailError> {
    let obj = payload
        .as_object()
        .ok_or_else(|| malformed(kind, "payload must be a JSON object"))?;
    match kind {
        "case-opened" => parse_case_opened(obj),
        "check-observed" => parse_check_observed(obj),
        "step-taken" => parse_step_taken(obj),
        "case-closed" => parse_case_closed(obj),
        "case-cancelled" => parse_case_cancelled(obj),
        other => parse_t5a_fact(other, obj),
    }
}

fn parse_case_opened(obj: &Map<String, Value>) -> Result<Fact, TrailError> {
    const KIND: &str = "case-opened";
    check_allowed_fields(
        obj,
        &[
            "case_id", "protocol", "parent", "for_role", "scope", "origin", "data",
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
    Ok(Fact::CaseOpened {
        case_id,
        protocol,
        parent,
        for_role,
        scope,
        origin,
        data,
    })
}

fn parse_check_observed(obj: &Map<String, Value>) -> Result<Fact, TrailError> {
    const KIND: &str = "check-observed";
    check_allowed_fields(obj, &["case_id", "check", "args", "ok", "hint"], KIND)?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let check = CheckId::new(req_str(obj, "check", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let args = req_data_map(obj, "args", KIND)?;
    let ok = obj
        .get("ok")
        .and_then(Value::as_bool)
        .ok_or_else(|| malformed(KIND, "missing boolean field ok"))?;
    let hint = match obj.get("hint") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(malformed(KIND, "hint must be string or null")),
    };
    Ok(Fact::CheckObserved {
        case_id,
        check,
        args,
        ok,
        hint,
    })
}

fn parse_step_taken(obj: &Map<String, Value>) -> Result<Fact, TrailError> {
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
        .and_then(Value::as_u64)
        .filter(|&v| v <= JsonInteger::MAX)
        .ok_or_else(|| malformed(KIND, "missing integer field visit"))?;
    Ok(Fact::StepTaken {
        case_id,
        step,
        from,
        to,
        visit,
    })
}

fn parse_case_closed(obj: &Map<String, Value>) -> Result<Fact, TrailError> {
    const KIND: &str = "case-closed";
    check_allowed_fields(obj, &["case_id", "state"], KIND)?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let state = StateName::new(req_str(obj, "state", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    Ok(Fact::CaseClosed { case_id, state })
}

fn parse_case_cancelled(obj: &Map<String, Value>) -> Result<Fact, TrailError> {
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
    fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError>;
    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError>;
    fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError>;
}

#[cfg(test)]
mod tests {
    use super::{StoredEntry, StoredProvenance, TrailError};
    use crate::protocol::CaseId;
    use serde_json::json;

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
            payload: json!({ "case_id": "c-000001", "state": "released" }),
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
        empty_cancel.payload = json!({ "case_id": "c-000001", "reason": "" });
        assert!(matches!(
            empty_cancel.check().unwrap_err(),
            TrailError::MalformedPayload { .. }
        ));
    }

    #[test]
    fn answer_shape_is_injective_and_reserves_bound_resolution() {
        use super::AnswerShape;
        use crate::protocol::SchemaName;
        assert!(AnswerShape::schema(SchemaName::new("bound-resolution").unwrap()).is_err());
        let br = AnswerShape::bound_resolution();
        assert!(br.is_bound_resolution() && br.as_schema().is_none());
        assert_eq!(AnswerShape::parse(br.as_str()).unwrap(), br);
        let s = AnswerShape::schema(SchemaName::new("talk-answer").unwrap()).unwrap();
        assert!(
            !s.is_bound_resolution()
                && s.as_schema().map(SchemaName::as_str) == Some("talk-answer")
        );
        assert_eq!(AnswerShape::parse(s.as_str()).unwrap(), s);
    }
}
