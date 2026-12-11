use super::acks::{MissActionKind, write_ack_fields};
use super::actions::write_action_fields;
use super::codec::{encode_open_origin, parse_bound_resolution, write_t5a_fields};
use super::evidence::{Evidence, EvidenceRef, write_evidence};
use super::extension::{ExtensionObservation, write_extension_observed};
use super::method::{CheckMethod, write_method};
use super::rules::write_rules_adopted;
use super::wait::{WaitClearCause, WaitTarget, write_wait_fields};
use super::work::{Work, write_work_recorded};
use super::{TrailError, malformed};
use crate::protocol::{
    AckDecl, ActionId, Attempt, BoundKey, BoundLimit, CaseId, CasesHash, CheckId, ClassName,
    DataMap, ExactJson, FactId, JsonInteger, JsonNumber, MessageKindName, NonEmptyString,
    ProtocolName, RecordMode, RoleName, RosterHash, RulesHash, SchemaName, SlotLimit, SlotName,
    StateName, StepName, UpcasterId,
};
use crate::seat::{SeatHolder, SeatId, SeatIdentity, SeatKey, SeatLabels};
use crate::world::SendVerdict;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseUpcast {
    pub upcaster: UpcasterId,
    pub data: DataMap,
}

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
    System,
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
        slots: BTreeMap<SlotName, SlotLimit>,
    },
    RulesAdopted {
        rules: RulesHash,
    },
    CaseMoved {
        case_id: CaseId,
        from: CasesHash,
        to: CasesHash,
        upcast: Option<CaseUpcast>,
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
        evidence: Vec<EvidenceRef>,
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
    CaseWaitRecorded {
        case_id: CaseId,
        by_seat: SeatId,
        by_role: RoleName,
        targets: Vec<WaitTarget>,
        reason: Option<NonEmptyString>,
    },
    CaseWaitCleared {
        case_id: CaseId,
        cause: WaitClearCause,
    },
    CaseWithdrawn {
        case_id: CaseId,
        by_seat: SeatId,
        by_role: RoleName,
        reason: NonEmptyString,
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
    CaseMoved => "case-moved",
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
    CaseWaitRecorded => "case-wait-recorded",
    CaseWaitCleared => "case-wait-cleared",
    CaseWithdrawn => "case-withdrawn",
}

impl Fact {
    #[must_use]
    pub const fn case_id(&self) -> Option<&CaseId> {
        match self {
            Self::CaseOpened { case_id, .. }
            | Self::CaseMoved { case_id, .. }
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
            | Self::ActionCompleted { case_id, .. }
            | Self::CaseWaitRecorded { case_id, .. }
            | Self::CaseWaitCleared { case_id, .. }
            | Self::CaseWithdrawn { case_id, .. } => Some(case_id),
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
            Self::CaseWaitRecorded { .. }
            | Self::CaseWaitCleared { .. }
            | Self::CaseWithdrawn { .. } => write_wait_fields(self, map),
            Self::RulesAdopted { rules } => {
                write_rules_adopted(rules, map);
            }
            Self::SpecAdopted { .. }
            | Self::CaseMoved { .. }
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
