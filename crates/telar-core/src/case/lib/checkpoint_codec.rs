use super::adoption::AdoptedVersion;
use super::delivery::{AckStatus, RecordedMessage};
use super::engine::NextCounters;
use super::rule_version::{OpenRules, RuleVersion};
use super::wait_withdraw::ActiveWait;
use super::{
    BoundRule, CasePhase, CaseRecord, CaseSnapshot, ComputedHolds, ExactCheckArgs, PendingAction,
    PendingBound, ReplayError, SourceRecord,
};
use crate::protocol::{
    ActionId, Attempt, BoundKey, BoundLimit, BoundName, CaseId, CasesHash, CheckId, DataMap,
    ExactJson, FactId, FieldName, JsonInteger, LabelKey, LabelValue, MessageKindName,
    NamespacedName, NonEmptyString, ProtocolName, RoleName, RosterHash, SlotName, StateName,
    StepName, parse_exact_json,
};
use crate::seat::{SeatHolder, SeatId, SeatIdentity, SeatKey, SeatLabels, SeatPhase, SeatRecord};
use crate::trail::{
    ExtensionObservation, ExtensionOutcome, ExtensionPoint, InputDigest, SourceEvent, StepIndex,
    WaitTarget,
};
use crate::world::{SendOrigin, TimestampMs};
use core::fmt::Display;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn invalid_checkpoint(msg: impl Into<String>) -> ReplayError {
    ReplayError::InvalidCheckpoint {
        message: msg.into(),
    }
}

pub(super) fn map_err<E: Display>(err: E) -> ReplayError {
    invalid_checkpoint(err.to_string())
}

pub(super) fn encode_data_map(map: &DataMap) -> String {
    ExactJson::Object(map.clone()).to_json_string()
}

pub(super) fn decode_data_map(raw: &str) -> Result<DataMap, ReplayError> {
    match parse_exact_json(raw).map_err(map_err)? {
        ExactJson::Object(map) => Ok(map),
        ExactJson::Null
        | ExactJson::Bool(_)
        | ExactJson::Number(_)
        | ExactJson::String(_)
        | ExactJson::Array(_) => Err(invalid_checkpoint("expected JSON object data map")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAdoption {
    pub cases: String,
    pub roster: String,
}

impl StoredAdoption {
    pub(super) fn from_live(v: &AdoptedVersion) -> Self {
        Self {
            cases: v.cases.as_str().to_owned(),
            roster: v.roster.as_str().to_owned(),
        }
    }

    pub(super) fn check(&self) -> Result<AdoptedVersion, ReplayError> {
        Ok(AdoptedVersion {
            cases: CasesHash::new(&self.cases).map_err(map_err)?,
            roster: RosterHash::new(&self.roster).map_err(map_err)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredNextCounters {
    pub case: u64,
    pub seat: u64,
    pub batch: u64,
    pub fact: u64,
    pub hook_step: u64,
}

impl StoredNextCounters {
    pub(super) const fn from_live(c: NextCounters) -> Self {
        Self {
            case: c.case,
            seat: c.seat,
            batch: c.batch,
            fact: c.fact,
            hook_step: c.hook_step,
        }
    }

    pub(super) const fn to_live(&self) -> NextCounters {
        NextCounters {
            case: self.case,
            seat: self.seat,
            batch: self.batch,
            fact: self.fact,
            hook_step: self.hook_step,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredPendingAction {
    pub case_id: String,
    pub request: String,
    pub step: String,
    pub action: String,
    pub args_json: String,
}

impl StoredPendingAction {
    pub(super) fn from_live(a: &PendingAction) -> Self {
        Self {
            case_id: a.case_id().as_str().to_owned(),
            request: a.request().as_str().to_owned(),
            step: a.step().as_str().to_owned(),
            action: a.action().as_str().to_owned(),
            args_json: encode_data_map(a.args()),
        }
    }

    pub(super) fn check(&self) -> Result<PendingAction, ReplayError> {
        Ok(PendingAction::new(
            CaseId::new(&self.case_id).map_err(map_err)?,
            FactId::new(&self.request).map_err(map_err)?,
            StepName::new(&self.step).map_err(map_err)?,
            ActionId::new(&self.action).map_err(map_err)?,
            decode_data_map(&self.args_json)?,
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSourceEvent {
    pub instance: String,
    pub source: String,
    pub key: String,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSourceRecord {
    pub keys: Vec<String>,
    pub last: StoredSourceEvent,
}

impl StoredSourceRecord {
    pub(super) fn from_live(s: &SourceRecord) -> Self {
        Self {
            keys: s.keys.iter().map(|k| k.as_str().to_owned()).collect(),
            last: StoredSourceEvent {
                instance: s.last.instance.as_str().to_owned(),
                source: s.last.source.as_str().to_owned(),
                key: s.last.key.as_str().to_owned(),
                at: s.last.at.as_str().to_owned(),
            },
        }
    }

    pub(super) fn check(&self) -> Result<SourceRecord, ReplayError> {
        let mut keys = BTreeSet::new();
        for key in &self.keys {
            keys.insert(NonEmptyString::new(key).map_err(map_err)?);
        }
        let last = SourceEvent {
            instance: NonEmptyString::new(&self.last.instance).map_err(map_err)?,
            source: NonEmptyString::new(&self.last.source).map_err(map_err)?,
            key: NonEmptyString::new(&self.last.key).map_err(map_err)?,
            at: NonEmptyString::new(&self.last.at).map_err(map_err)?,
        };
        Ok(SourceRecord { keys, last })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum StoredExtensionOutcome {
    Answer { entries_json: String },
    Error { code: String, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredExtensionObservation {
    pub step_index: u64,
    pub point: String,
    pub input_digest: String,
    pub outcome: StoredExtensionOutcome,
}

impl StoredExtensionObservation {
    pub(super) fn from_live(obs: &ExtensionObservation) -> Self {
        let outcome = match obs.outcome() {
            ExtensionOutcome::Answer(ext) => {
                let map: DataMap = ext
                    .exact_entries()
                    .iter()
                    .map(|(k, v)| (k.as_str().to_owned(), v.clone()))
                    .collect();
                StoredExtensionOutcome::Answer {
                    entries_json: encode_data_map(&map),
                }
            }
            ExtensionOutcome::Error { code, message } => StoredExtensionOutcome::Error {
                code: code.clone(),
                message: message.clone(),
            },
        };
        Self {
            step_index: obs.step_index().as_u64(),
            point: obs.point().to_string(),
            input_digest: obs.input_digest().as_str().to_owned(),
            outcome,
        }
    }

    pub(super) fn check(&self) -> Result<ExtensionObservation, ReplayError> {
        let step_index = StepIndex::new(self.step_index)
            .ok_or_else(|| invalid_checkpoint("invalid extension step_index"))?;
        let point = ExtensionPoint::parse(&self.point).map_err(map_err)?;
        let digest = InputDigest::parse(&self.input_digest).map_err(map_err)?;
        match &self.outcome {
            StoredExtensionOutcome::Answer { entries_json } => {
                let raw = decode_data_map(entries_json)?;
                let mut entries = BTreeMap::new();
                for (k, v) in raw {
                    entries.insert(NamespacedName::new(k).map_err(map_err)?, v);
                }
                ExtensionObservation::from_exact(step_index, point, digest, entries)
                    .map_err(map_err)
            }
            StoredExtensionOutcome::Error { code, message } => ExtensionObservation::new_error(
                step_index,
                point,
                digest,
                code.clone(),
                message.clone(),
            )
            .map_err(map_err),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum StoredBoundKey {
    Inline { step: String },
    Shared { bound: String },
}

impl StoredBoundKey {
    fn from_live(k: &BoundKey) -> Self {
        match k {
            BoundKey::Inline(s) => Self::Inline {
                step: s.as_str().to_owned(),
            },
            BoundKey::Shared(b) => Self::Shared {
                bound: b.as_str().to_owned(),
            },
        }
    }

    fn check(&self) -> Result<BoundKey, ReplayError> {
        match self {
            Self::Inline { step } => Ok(BoundKey::Inline(StepName::new(step).map_err(map_err)?)),
            Self::Shared { bound } => Ok(BoundKey::Shared(BoundName::new(bound).map_err(map_err)?)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredPendingBound {
    pub bound: StoredBoundKey,
    pub step: String,
    pub limit: u64,
    pub owner_role: String,
}

impl StoredPendingBound {
    fn from_live(pb: &PendingBound) -> Self {
        Self {
            bound: StoredBoundKey::from_live(&pb.bound),
            step: pb.step.as_str().to_owned(),
            limit: pb.limit.get(),
            owner_role: pb.owner_role.as_str().to_owned(),
        }
    }

    fn check(&self) -> Result<PendingBound, ReplayError> {
        Ok(PendingBound {
            bound: self.bound.check()?,
            step: StepName::new(&self.step).map_err(map_err)?,
            limit: BoundLimit::new(self.limit)
                .ok_or_else(|| invalid_checkpoint("invalid bound limit"))?,
            owner_role: RoleName::new(&self.owner_role).map_err(map_err)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredObservation {
    pub check: String,
    pub args_json: String,
    pub holds: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum StoredSendOrigin {
    Step { step: String },
    Seat { seat: String, role: String },
    System,
}

impl StoredSendOrigin {
    fn from_live(origin: &SendOrigin) -> Self {
        match origin {
            SendOrigin::Step { step } => Self::Step {
                step: step.as_str().to_owned(),
            },
            SendOrigin::Seat { seat, role } => Self::Seat {
                seat: seat.as_str().to_owned(),
                role: role.as_str().to_owned(),
            },
            SendOrigin::System => Self::System,
        }
    }

    fn check(&self) -> Result<SendOrigin, ReplayError> {
        match self {
            Self::Step { step } => Ok(SendOrigin::Step {
                step: StepName::new(step).map_err(map_err)?,
            }),
            Self::Seat { seat, role } => Ok(SendOrigin::Seat {
                seat: SeatId::new(seat).map_err(map_err)?,
                role: RoleName::new(role).map_err(map_err)?,
            }),
            Self::System => Ok(SendOrigin::System),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRecordedMessage {
    pub fact_id: String,
    pub to_role: String,
    pub message_kind: String,
    pub rendered: String,
    pub origin: StoredSendOrigin,
    pub delivered_seats: Vec<String>,
    pub withheld_seats: Vec<String>,
    pub read_seats: Vec<String>,
    pub withheld_from: Vec<String>,
    pub current_attempt: u32,
    pub deadline_base_at: i64,
    pub ack_status: String,
}

impl StoredRecordedMessage {
    fn from_live(m: &RecordedMessage) -> Self {
        let ids = |set: &BTreeSet<SeatId>| set.iter().map(|s| s.as_str().to_owned()).collect();
        Self {
            fact_id: m.fact_id.as_str().to_owned(),
            to_role: m.to_role.as_str().to_owned(),
            message_kind: m.message_kind.as_str().to_owned(),
            rendered: m.rendered.clone(),
            origin: StoredSendOrigin::from_live(&m.origin),
            delivered_seats: ids(&m.delivered_seats),
            withheld_seats: ids(&m.withheld_seats),
            read_seats: ids(&m.read_seats),
            withheld_from: ids(&m.withheld_from),
            current_attempt: m.current_attempt.get(),
            deadline_base_at: m.deadline_base_at.as_i64(),
            ack_status: m.ack_status.as_str().to_owned(),
        }
    }

    fn check(&self) -> Result<RecordedMessage, ReplayError> {
        Ok(RecordedMessage {
            fact_id: FactId::new(&self.fact_id).map_err(map_err)?,
            to_role: RoleName::new(&self.to_role).map_err(map_err)?,
            message_kind: MessageKindName::new(&self.message_kind).map_err(map_err)?,
            rendered: self.rendered.clone(),
            origin: self.origin.check()?,
            delivered_seats: check_seat_set(&self.delivered_seats)?,
            withheld_seats: check_seat_set(&self.withheld_seats)?,
            read_seats: check_seat_set(&self.read_seats)?,
            withheld_from: check_seat_set(&self.withheld_from)?,
            current_attempt: Attempt::new(self.current_attempt)
                .ok_or_else(|| invalid_checkpoint("invalid attempt"))?,
            deadline_base_at: TimestampMs::new(self.deadline_base_at),
            ack_status: parse_ack_status(&self.ack_status)?,
        })
    }

    pub(super) fn is_pending(&self) -> bool {
        self.ack_status == "open"
            || self
                .delivered_seats
                .iter()
                .any(|s| !self.read_seats.contains(s))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum StoredWaitTarget {
    Case { case_id: String },
    Check { check: String, args_json: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredActiveWait {
    pub by_seat: String,
    pub by_role: String,
    pub targets: Vec<StoredWaitTarget>,
    pub reason: Option<String>,
}

impl StoredActiveWait {
    fn from_live(w: &ActiveWait) -> Self {
        let targets = w
            .targets
            .iter()
            .map(|t| match t {
                WaitTarget::Case { case_id } => StoredWaitTarget::Case {
                    case_id: case_id.as_str().to_owned(),
                },
                WaitTarget::Check { check, args } => StoredWaitTarget::Check {
                    check: check.as_str().to_owned(),
                    args_json: encode_data_map(args),
                },
            })
            .collect();
        Self {
            by_seat: w.by_seat.as_str().to_owned(),
            by_role: w.by_role.as_str().to_owned(),
            targets,
            reason: w.reason.as_ref().map(|r| r.as_str().to_owned()),
        }
    }

    fn check(&self) -> Result<ActiveWait, ReplayError> {
        let mut targets = Vec::with_capacity(self.targets.len());
        for t in &self.targets {
            targets.push(match t {
                StoredWaitTarget::Case { case_id } => WaitTarget::Case {
                    case_id: CaseId::new(case_id).map_err(map_err)?,
                },
                StoredWaitTarget::Check { check, args_json } => WaitTarget::Check {
                    check: CheckId::new(check).map_err(map_err)?,
                    args: decode_data_map(args_json)?,
                },
            });
        }
        let reason = self
            .reason
            .as_deref()
            .map(|r| NonEmptyString::new(r).map_err(map_err))
            .transpose()?;
        Ok(ActiveWait {
            by_seat: SeatId::new(&self.by_seat).map_err(map_err)?,
            by_role: RoleName::new(&self.by_role).map_err(map_err)?,
            targets,
            reason,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredOpenRules {
    pub version: String,
    pub bound_rule: String,
    pub case_bound_roles: Vec<String>,
}

impl StoredOpenRules {
    fn from_live(r: &OpenRules) -> Self {
        Self {
            version: rule_version_str(r.version).to_owned(),
            bound_rule: bound_rule_str(r.bound_rule).to_owned(),
            case_bound_roles: r
                .case_bound_roles
                .iter()
                .map(|role| role.as_str().to_owned())
                .collect(),
        }
    }

    fn check(&self) -> Result<OpenRules, ReplayError> {
        let mut roles = BTreeSet::new();
        for role in &self.case_bound_roles {
            roles.insert(RoleName::new(role).map_err(map_err)?);
        }
        Ok(OpenRules {
            version: parse_rule_version(&self.version)?,
            bound_rule: parse_bound_rule(&self.bound_rule)?,
            case_bound_roles: roles,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCaseRecord {
    pub id: String,
    pub protocol: String,
    pub spec_version: String,
    pub parent: Option<String>,
    pub for_role: Option<String>,
    pub scope: Option<String>,
    pub state: String,
    pub phase: String,
    pub visit: u64,
    pub data_json: String,
    pub cancel_reason: Option<String>,
    pub observations: Vec<StoredObservation>,
    pub effective_bounds: Vec<(StoredBoundKey, u64)>,
    pub bound_counts: Vec<(StoredBoundKey, u64)>,
    pub pending_bound: Option<StoredPendingBound>,
    pub locked_bounds: Vec<StoredBoundKey>,
    pub reached_bounds: Vec<StoredBoundKey>,
    pub spent_loops: Vec<String>,
    pub rules: StoredOpenRules,
    pub children: Vec<String>,
    pub messages: Vec<StoredRecordedMessage>,
    pub lineage: Vec<(String, String)>,
    pub active_wait: Option<StoredActiveWait>,
    pub state_entered_order: u64,
    pub state_entered_at: i64,
    pub state_since: i64,
    pub slot_visits: BTreeMap<String, u64>,
}

impl StoredCaseRecord {
    #[must_use]
    pub fn case_id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn phase(&self) -> &str {
        &self.phase
    }

    #[must_use]
    pub fn has_pending(&self) -> bool {
        self.messages.iter().any(StoredRecordedMessage::is_pending)
    }

    #[must_use]
    pub fn spec_version(&self) -> &str {
        &self.spec_version
    }

    #[must_use]
    pub fn children(&self) -> &[String] {
        &self.children
    }

    pub fn lineage_case_ids(&self) -> impl Iterator<Item = &str> {
        self.lineage.iter().map(|(_, cid)| cid.as_str())
    }

    pub fn wait_target_case_ids(&self) -> impl Iterator<Item = &str> {
        self.active_wait
            .iter()
            .flat_map(|w| w.targets.iter())
            .filter_map(|t| match t {
                StoredWaitTarget::Case { case_id } => Some(case_id.as_str()),
                StoredWaitTarget::Check { .. } => None,
            })
    }

    pub(super) fn from_live(rec: &CaseRecord) -> Self {
        let snap = &rec.snapshot;
        let (observations, effective_bounds, bound_counts) = encode_case_maps(rec);
        let (locked_bounds, reached_bounds, spent_loops) = encode_case_bounds(rec);
        let (messages, lineage, slot_visits) = encode_case_extras(rec);
        Self {
            id: snap.id.as_str().to_owned(),
            protocol: snap.protocol.as_str().to_owned(),
            spec_version: snap.spec_version.as_str().to_owned(),
            parent: snap.parent.as_ref().map(|p| p.as_str().to_owned()),
            for_role: snap.for_role.as_ref().map(|r| r.as_str().to_owned()),
            scope: snap.scope.as_ref().map(|s| s.as_str().to_owned()),
            state: snap.state.as_str().to_owned(),
            phase: snap.phase.as_str().to_owned(),
            visit: snap.visit(),
            data_json: encode_data_map(&snap.data),
            cancel_reason: snap.cancel_reason.clone(),
            observations,
            effective_bounds,
            bound_counts,
            pending_bound: rec
                .pending_bound
                .as_ref()
                .map(StoredPendingBound::from_live),
            locked_bounds,
            reached_bounds,
            spent_loops,
            rules: StoredOpenRules::from_live(&rec.rules),
            children: rec.children.iter().map(|c| c.as_str().to_owned()).collect(),
            messages,
            lineage,
            active_wait: rec.active_wait.as_ref().map(StoredActiveWait::from_live),
            state_entered_order: rec.state_entered_order,
            state_entered_at: rec.state_entered_at.as_i64(),
            state_since: rec.state_since.as_i64(),
            slot_visits,
        }
    }

    pub(super) fn check(&self) -> Result<CaseRecord, ReplayError> {
        let (effective_bounds, bound_counts) =
            check_bounds(&self.effective_bounds, &self.bound_counts)?;
        let (locked_bounds, reached_bounds) =
            check_bound_sets(&self.locked_bounds, &self.reached_bounds)?;
        let (spent_loops, children, slot_visits) = self.check_sets()?;
        Ok(CaseRecord {
            snapshot: self.check_snapshot()?,
            observations: check_observations(&self.observations)?,
            effective_bounds,
            bound_counts,
            pending_bound: self
                .pending_bound
                .as_ref()
                .map(StoredPendingBound::check)
                .transpose()?,
            locked_bounds,
            reached_bounds,
            spent_loops,
            rules: self.rules.check()?,
            children,
            messages: self
                .messages
                .iter()
                .map(StoredRecordedMessage::check)
                .collect::<Result<Vec<_>, _>>()?,
            lineage: check_lineage(&self.lineage)?,
            active_wait: self
                .active_wait
                .as_ref()
                .map(StoredActiveWait::check)
                .transpose()?,
            state_entered_order: self.state_entered_order,
            state_entered_at: TimestampMs::new(self.state_entered_at),
            state_since: TimestampMs::new(self.state_since),
            slot_visits,
        })
    }

    fn check_sets(&self) -> Result<CheckedCaseSets, ReplayError> {
        let spent_loops = self
            .spent_loops
            .iter()
            .map(|s| StepName::new(s).map_err(map_err))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let children = self
            .children
            .iter()
            .map(|c| CaseId::new(c).map_err(map_err))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let slot_visits = self
            .slot_visits
            .iter()
            .map(|(k, &v)| Ok((SlotName::new(k).map_err(map_err)?, v)))
            .collect::<Result<BTreeMap<_, _>, ReplayError>>()?;
        Ok((spent_loops, children, slot_visits))
    }

    fn check_snapshot(&self) -> Result<CaseSnapshot, ReplayError> {
        Ok(CaseSnapshot {
            id: CaseId::new(&self.id).map_err(map_err)?,
            protocol: ProtocolName::new(&self.protocol).map_err(map_err)?,
            spec_version: CasesHash::new(&self.spec_version).map_err(map_err)?,
            parent: self
                .parent
                .as_deref()
                .map(|p| CaseId::new(p).map_err(map_err))
                .transpose()?,
            for_role: self
                .for_role
                .as_deref()
                .map(|r| RoleName::new(r).map_err(map_err))
                .transpose()?,
            scope: self
                .scope
                .as_deref()
                .map(|s| NonEmptyString::new(s).map_err(map_err))
                .transpose()?,
            state: StateName::new(&self.state).map_err(map_err)?,
            phase: parse_case_phase(&self.phase)?,
            visit: JsonInteger::from_u64(self.visit)
                .ok_or_else(|| invalid_checkpoint("invalid visit counter"))?,
            data: decode_data_map(&self.data_json)?,
            cancel_reason: self.cancel_reason.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum StoredSeatKey {
    Case { case_id: String },
    All,
    Field { field: String, value: String },
    Ancestor { protocol: String, case_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSeatIdentity {
    pub env: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSeatRecord {
    pub id: String,
    pub role: String,
    pub binding: StoredSeatKey,
    pub labels: BTreeMap<String, String>,
    pub holder: BTreeMap<String, String>,
    pub identity: Option<StoredSeatIdentity>,
    pub work: Vec<String>,
    pub phase: String,
}

impl StoredSeatRecord {
    #[must_use]
    pub fn seat_id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn phase(&self) -> &str {
        &self.phase
    }

    #[must_use]
    pub const fn bound_case_id(&self) -> Option<&str> {
        match &self.binding {
            StoredSeatKey::Case { case_id } | StoredSeatKey::Ancestor { case_id, .. } => {
                Some(case_id.as_str())
            }
            StoredSeatKey::All | StoredSeatKey::Field { .. } => None,
        }
    }

    pub(super) fn from_live(rec: &SeatRecord) -> Self {
        let binding = match rec.binding() {
            SeatKey::Case { case_id } => StoredSeatKey::Case {
                case_id: case_id.as_str().to_owned(),
            },
            SeatKey::All => StoredSeatKey::All,
            SeatKey::Field { field, value } => StoredSeatKey::Field {
                field: field.as_str().to_owned(),
                value: value.as_str().to_owned(),
            },
            SeatKey::Ancestor { protocol, case_id } => StoredSeatKey::Ancestor {
                protocol: protocol.as_str().to_owned(),
                case_id: case_id.as_str().to_owned(),
            },
        };
        let phase = match rec.phase() {
            SeatPhase::Active => "active",
            SeatPhase::Closed => "closed",
        };
        Self {
            id: rec.id().as_str().to_owned(),
            role: rec.role().as_str().to_owned(),
            binding,
            labels: rec
                .labels()
                .iter()
                .map(|(k, v)| (k.as_str().to_owned(), v.as_str().to_owned()))
                .collect(),
            holder: rec
                .holder()
                .iter()
                .map(|(k, v)| (k.as_str().to_owned(), v.as_str().to_owned()))
                .collect(),
            identity: rec.identity().map(|id| StoredSeatIdentity {
                env: id.env.as_str().to_owned(),
                value: id.value.as_str().to_owned(),
            }),
            work: rec
                .work_ids()
                .iter()
                .map(|w| w.as_str().to_owned())
                .collect(),
            phase: phase.to_owned(),
        }
    }

    pub(super) fn check(&self) -> Result<SeatRecord, ReplayError> {
        let id = SeatId::new(&self.id).map_err(map_err)?;
        let role = RoleName::new(&self.role).map_err(map_err)?;
        let binding = check_seat_key(&self.binding)?;
        let labels = check_seat_labels(&self.labels)?;
        let holder = check_seat_holder(&self.holder)?;
        let identity = self
            .identity
            .as_ref()
            .map(|item| {
                Ok::<SeatIdentity, ReplayError>(SeatIdentity {
                    env: NonEmptyString::new(&item.env).map_err(map_err)?,
                    value: NonEmptyString::new(&item.value).map_err(map_err)?,
                })
            })
            .transpose()?;
        let work = self
            .work
            .iter()
            .map(|w| NonEmptyString::new(w).map_err(map_err))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let phase = parse_seat_phase(&self.phase)?;
        Ok(SeatRecord::from_restored(
            (id, role, binding, labels),
            (holder, identity, work, phase),
        ))
    }
}

fn check_seat_set(items: &[String]) -> Result<BTreeSet<SeatId>, ReplayError> {
    items
        .iter()
        .map(|s| SeatId::new(s).map_err(map_err))
        .collect()
}

fn check_observations(items: &[StoredObservation]) -> Result<ComputedHolds, ReplayError> {
    let mut out = BTreeMap::new();
    for item in items {
        let check = CheckId::new(&item.check).map_err(map_err)?;
        let args = ExactCheckArgs(decode_data_map(&item.args_json)?);
        out.insert((check, args), item.holds);
    }
    Ok(out)
}

type CheckedBounds = (BTreeMap<BoundKey, BoundLimit>, BTreeMap<BoundKey, u64>);

fn check_bounds(
    effective: &[(StoredBoundKey, u64)],
    counts: &[(StoredBoundKey, u64)],
) -> Result<CheckedBounds, ReplayError> {
    let mut eff = BTreeMap::new();
    for (k, v) in effective {
        let limit = BoundLimit::new(*v).ok_or_else(|| invalid_checkpoint("invalid bound limit"))?;
        eff.insert(k.check()?, limit);
    }
    let mut cnt = BTreeMap::new();
    for (k, v) in counts {
        cnt.insert(k.check()?, *v);
    }
    Ok((eff, cnt))
}

type CheckedBoundSets = (BTreeSet<BoundKey>, BTreeSet<BoundKey>);

fn check_bound_sets(
    locked: &[StoredBoundKey],
    reached: &[StoredBoundKey],
) -> Result<CheckedBoundSets, ReplayError> {
    let l = locked
        .iter()
        .map(StoredBoundKey::check)
        .collect::<Result<BTreeSet<_>, _>>()?;
    let r = reached
        .iter()
        .map(StoredBoundKey::check)
        .collect::<Result<BTreeSet<_>, _>>()?;
    Ok((l, r))
}

type EncodedCaseMaps = (
    Vec<StoredObservation>,
    Vec<(StoredBoundKey, u64)>,
    Vec<(StoredBoundKey, u64)>,
);

type CheckedCaseSets = (
    BTreeSet<StepName>,
    BTreeSet<CaseId>,
    BTreeMap<SlotName, u64>,
);
type CheckedLineage = Vec<(ProtocolName, CaseId)>;

type EncodedCaseBounds = (Vec<StoredBoundKey>, Vec<StoredBoundKey>, Vec<String>);
type EncodedCaseExtras = (
    Vec<StoredRecordedMessage>,
    Vec<(String, String)>,
    BTreeMap<String, u64>,
);

fn encode_case_bounds(rec: &CaseRecord) -> EncodedCaseBounds {
    let locked = rec
        .locked_bounds
        .iter()
        .map(StoredBoundKey::from_live)
        .collect();
    let reached = rec
        .reached_bounds
        .iter()
        .map(StoredBoundKey::from_live)
        .collect();
    let loops = rec
        .spent_loops
        .iter()
        .map(|s| s.as_str().to_owned())
        .collect();
    (locked, reached, loops)
}

fn encode_case_extras(rec: &CaseRecord) -> EncodedCaseExtras {
    let messages = rec
        .messages
        .iter()
        .map(StoredRecordedMessage::from_live)
        .collect();
    let lineage = rec
        .lineage
        .iter()
        .map(|(p, c)| (p.as_str().to_owned(), c.as_str().to_owned()))
        .collect();
    let slot_visits = rec
        .slot_visits
        .iter()
        .map(|(k, &v)| (k.as_str().to_owned(), v))
        .collect();
    (messages, lineage, slot_visits)
}

fn encode_case_maps(rec: &CaseRecord) -> EncodedCaseMaps {
    let observations = rec
        .observations
        .iter()
        .map(|((check, args), &holds)| StoredObservation {
            check: check.as_str().to_owned(),
            args_json: encode_data_map(&args.0),
            holds,
        })
        .collect();
    let effective_bounds = rec
        .effective_bounds
        .iter()
        .map(|(k, v)| (StoredBoundKey::from_live(k), v.get()))
        .collect();
    let bound_counts = rec
        .bound_counts
        .iter()
        .map(|(k, &v)| (StoredBoundKey::from_live(k), v))
        .collect();
    (observations, effective_bounds, bound_counts)
}

fn check_lineage(items: &[(String, String)]) -> Result<CheckedLineage, ReplayError> {
    items
        .iter()
        .map(|(p, c)| {
            Ok((
                ProtocolName::new(p).map_err(map_err)?,
                CaseId::new(c).map_err(map_err)?,
            ))
        })
        .collect()
}

fn check_seat_key(raw: &StoredSeatKey) -> Result<SeatKey, ReplayError> {
    match raw {
        StoredSeatKey::Case { case_id } => Ok(SeatKey::Case {
            case_id: CaseId::new(case_id).map_err(map_err)?,
        }),
        StoredSeatKey::All => Ok(SeatKey::All),
        StoredSeatKey::Field { field, value } => Ok(SeatKey::Field {
            field: FieldName::new(field).map_err(map_err)?,
            value: NonEmptyString::new(value).map_err(map_err)?,
        }),
        StoredSeatKey::Ancestor { protocol, case_id } => Ok(SeatKey::Ancestor {
            protocol: ProtocolName::new(protocol).map_err(map_err)?,
            case_id: CaseId::new(case_id).map_err(map_err)?,
        }),
    }
}

fn check_seat_labels(raw: &BTreeMap<String, String>) -> Result<SeatLabels, ReplayError> {
    raw.iter()
        .map(|(k, v)| {
            Ok((
                LabelKey::new(k).map_err(map_err)?,
                LabelValue::new(v).map_err(map_err)?,
            ))
        })
        .collect()
}

fn check_seat_holder(raw: &BTreeMap<String, String>) -> Result<SeatHolder, ReplayError> {
    raw.iter()
        .map(|(k, v)| {
            Ok((
                NonEmptyString::new(k).map_err(map_err)?,
                NonEmptyString::new(v).map_err(map_err)?,
            ))
        })
        .collect()
}

fn parse_case_phase(raw: &str) -> Result<CasePhase, ReplayError> {
    match raw {
        "open" => Ok(CasePhase::Open),
        "final-pending-effects" => Ok(CasePhase::FinalPendingEffects),
        "closed" => Ok(CasePhase::Closed),
        "cancelled" => Ok(CasePhase::Cancelled),
        other => Err(invalid_checkpoint(format!("unknown case phase {other:?}"))),
    }
}

fn parse_seat_phase(raw: &str) -> Result<SeatPhase, ReplayError> {
    match raw {
        "active" => Ok(SeatPhase::Active),
        "closed" => Ok(SeatPhase::Closed),
        other => Err(invalid_checkpoint(format!("unknown seat phase {other:?}"))),
    }
}

fn parse_ack_status(raw: &str) -> Result<AckStatus, ReplayError> {
    match raw {
        "none" => Ok(AckStatus::None),
        "open" => Ok(AckStatus::Open),
        "withheld" => Ok(AckStatus::Withheld),
        "met" => Ok(AckStatus::Met),
        "exhausted" => Ok(AckStatus::Exhausted),
        other => Err(invalid_checkpoint(format!("unknown ack status {other:?}"))),
    }
}

const fn rule_version_str(v: RuleVersion) -> &'static str {
    match v {
        RuleVersion::Unmarked => "unmarked",
        RuleVersion::LinkedBounds => "linked-bounds",
        RuleVersion::TrackedDelivery => "tracked-delivery",
        RuleVersion::SendOrigin => "send-origin",
        RuleVersion::BlindCaseBound => "blind-case-bound",
        RuleVersion::MissChild => "miss-child",
        RuleVersion::AdoptedChild => "adopted-child",
    }
}

fn parse_rule_version(raw: &str) -> Result<RuleVersion, ReplayError> {
    match raw {
        "unmarked" => Ok(RuleVersion::Unmarked),
        "linked-bounds" => Ok(RuleVersion::LinkedBounds),
        "tracked-delivery" => Ok(RuleVersion::TrackedDelivery),
        "send-origin" => Ok(RuleVersion::SendOrigin),
        "blind-case-bound" => Ok(RuleVersion::BlindCaseBound),
        "miss-child" => Ok(RuleVersion::MissChild),
        "adopted-child" => Ok(RuleVersion::AdoptedChild),
        other => Err(invalid_checkpoint(format!(
            "unknown rule version {other:?}"
        ))),
    }
}

const fn bound_rule_str(b: BoundRule) -> &'static str {
    match b {
        BoundRule::Linked => "linked",
        BoundRule::PreT8a => "pre-t8a",
    }
}

fn parse_bound_rule(raw: &str) -> Result<BoundRule, ReplayError> {
    match raw {
        "linked" => Ok(BoundRule::Linked),
        "pre-t8a" => Ok(BoundRule::PreT8a),
        other => Err(invalid_checkpoint(format!("unknown bound rule {other:?}"))),
    }
}
