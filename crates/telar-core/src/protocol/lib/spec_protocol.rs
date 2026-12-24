use super::computed::{CaseField, CauseField, SeatField, SeatLabel};
use super::ids::{
    ActionId, Attempt, BoundName, CheckId, ClassName, FieldName, MessageKindName, ProtocolName,
    RoleName, SchemaName, SlotName, StateName, StepName, UpcasterId,
};
use super::jcs::{ExactJson, JsonInteger};
use super::problems::NonEmptyVec;
use super::schema::DataMap;
use super::template::{GuideTemplate, ParsedTemplate};
use core::fmt;
use core::num::NonZeroU64;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BriefPiece {
    You,
    Owes,
    Guide,
    Asked,
    ParentOrder,
    File,
    Summary,
}

impl BriefPiece {
    pub const DEFAULT: [Self; 4] = [Self::You, Self::Owes, Self::Guide, Self::File];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::You => "you",
            Self::Owes => "owes",
            Self::Guide => "guide",
            Self::Asked => "asked",
            Self::ParentOrder => "parentOrder",
            Self::File => "file",
            Self::Summary => "summary",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewKind {
    Lineage,
    Blind,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewPolicy {
    kind: ViewKind,
    include_predecessor: bool,
}

impl ViewPolicy {
    #[must_use]
    pub const fn new(kind: ViewKind) -> Self {
        Self {
            kind,
            include_predecessor: false,
        }
    }

    #[must_use]
    pub const fn with_predecessor(mut self) -> Self {
        self.include_predecessor = true;
        self
    }

    #[must_use]
    pub const fn kind(self) -> ViewKind {
        self.kind
    }

    #[must_use]
    pub const fn include_predecessor(self) -> bool {
        self.include_predecessor
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurationMs(NonZeroU64);

impl DurationMs {
    #[must_use]
    pub fn from_json_integer(value: JsonInteger) -> Option<Self> {
        value.to_u64().and_then(NonZeroU64::new).map(Self)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MessageField {
    Id,
    Kind,
    ToRole,
    Case,
}

impl MessageField {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "id" => Some(Self::Id),
            "kind" => Some(Self::Kind),
            "toRole" => Some(Self::ToRole),
            "case" => Some(Self::Case),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MissArg {
    Message(MessageField),
    Literal(ExactJson),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MissAction {
    Redeliver,
    Open {
        protocol: ProtocolName,
        for_role: RoleName,
        data_map: BTreeMap<String, MissArg>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissPolicy(NonEmptyVec<MissAction>);

impl MissPolicy {
    #[must_use]
    pub fn new(actions: Vec<MissAction>) -> Option<Self> {
        NonEmptyVec::from_vec(actions).map(Self)
    }

    pub fn iter(&self) -> impl Iterator<Item = &MissAction> {
        self.0.iter()
    }

    #[must_use]
    pub fn action_for(&self, attempt: Attempt) -> Option<&MissAction> {
        let index = usize::try_from(attempt.get().saturating_sub(1)).ok()?;
        self.0.get(index)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AckDecl {
    None,
    Read {
        within: DurationMs,
        on_miss: MissPolicy,
    },
    Answer {
        shape: SchemaName,
        within: DurationMs,
        on_miss: MissPolicy,
    },
}

impl AckDecl {
    pub const BUILTIN_SHAPE: &'static str = "ack";
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageDecl {
    pub payload_schema: SchemaName,
    pub template: String,
    pub parsed_template: ParsedTemplate,
    pub ack: AckDecl,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgValue {
    Field(String),
    Answer(String),
    Literal(ExactJson),
    Seat(SeatField),
    Cause(CauseField),
    Case(CaseField),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizationTarget {
    Fixed(ClassName),
    FromCaseField {
        field: String,
        allowed_classes: Vec<ClassName>,
    },
}

impl AuthorizationTarget {
    pub fn resolve_class(&self, data: &DataMap) -> Result<ClassName, String> {
        match self {
            Self::Fixed(class) => Ok(class.clone()),
            Self::FromCaseField {
                field,
                allowed_classes,
            } => {
                let raw = data
                    .get(field)
                    .and_then(ExactJson::as_str)
                    .ok_or_else(|| format!("missing string class field {field:?}"))?;
                let class = ClassName::new(raw).map_err(|e| e.to_string())?;
                if !allowed_classes.contains(&class) {
                    return Err(format!("class {class} is not in allowedClasses"));
                }
                Ok(class)
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FinalStateName(StateName);

impl FinalStateName {
    pub(super) const fn new_admitted(state: StateName) -> Self {
        Self(state)
    }

    #[must_use]
    pub const fn as_state(&self) -> &StateName {
        &self.0
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for FinalStateName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildFilter {
    child_field: FieldName,
    parent_field: FieldName,
}

impl ChildFilter {
    pub(super) const fn new_admitted(child_field: FieldName, parent_field: FieldName) -> Self {
        Self {
            child_field,
            parent_field,
        }
    }

    #[must_use]
    pub const fn child_field(&self) -> &FieldName {
        &self.child_field
    }

    #[must_use]
    pub const fn parent_field(&self) -> &FieldName {
        &self.parent_field
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildrenCondition {
    Ended,
    State(StateName),
    EndedIn(Vec<FinalStateName>, Option<FieldName>),
    AnyEndedIn(Vec<FinalStateName>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeedSpec {
    Check {
        check: CheckId,
        args: BTreeMap<String, ArgValue>,
        expect: bool,
    },
    Any {
        of: Vec<Self>,
    },
    Answer {
        roles: Vec<RoleName>,
        shape: SchemaName,
        variants: Option<Vec<String>>,
        seat_label: Option<SeatLabel>,
    },
    Authorization(AuthorizationTarget),
    Children {
        protocol: Option<ProtocolName>,
        condition: ChildrenCondition,
        filter: Option<ChildFilter>,
        allow_empty: bool,
    },
    Message {
        message_kind: MessageKindName,
        from_roles: Vec<RoleName>,
    },
    BoundReached {
        step: StepName,
    },
    CasesEnded {
        field: FieldName,
    },
    Parent(ParentNeed),
    Slot {
        slot: SlotName,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentNeed {
    parent_field: FieldName,
    op: ParentOp,
    child_field: FieldName,
}

impl ParentNeed {
    pub(super) const fn new_admitted(
        parent_field: FieldName,
        op: ParentOp,
        child_field: FieldName,
    ) -> Self {
        Self {
            parent_field,
            op,
            child_field,
        }
    }

    #[must_use]
    pub const fn parent_field(&self) -> &FieldName {
        &self.parent_field
    }

    #[must_use]
    pub const fn op(&self) -> ParentOp {
        self.op
    }

    #[must_use]
    pub const fn child_field(&self) -> &FieldName {
        &self.child_field
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParentOp {
    Eq,
    Ne,
}

impl ParentOp {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Eq => "eq",
            Self::Ne => "ne",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordMode {
    Set,
    Append,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordDataSource {
    FromAnswerField(String),
    Value(ArgValue),
    ValueMap(BTreeMap<String, ArgValue>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectSpec {
    RecordData {
        mode: RecordMode,
        target_field: String,
        source: RecordDataSource,
    },
    OpenChild {
        protocol: ProtocolName,
        under: Option<ProtocolName>,
        for_role: RoleName,
        seat_scope_from_field: Option<String>,
        data_map: BTreeMap<String, ArgValue>,
    },
    EmitMessage {
        message_kind: MessageKindName,
        to_role: RoleName,
        payload_map: BTreeMap<String, ArgValue>,
    },
    CallAction {
        action: ActionId,
        args: BTreeMap<String, ArgValue>,
    },
    CancelChildren {
        reason: ArgValue,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct BoundLimit(JsonInteger);

impl BoundLimit {
    #[must_use]
    pub fn new(value: u64) -> Option<Self> {
        JsonInteger::from_u64(value).and_then(Self::from_json_integer)
    }

    #[must_use]
    pub fn from_json_integer(value: JsonInteger) -> Option<Self> {
        value.is_positive().then_some(Self(value))
    }

    #[must_use]
    pub const fn as_json_integer(self) -> JsonInteger {
        self.0
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.as_i64().unsigned_abs()
    }
}

impl<'de> Deserialize<'de> for BoundLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::from_json_integer(JsonInteger::deserialize(deserializer)?)
            .ok_or_else(|| D::Error::custom("bound limit must be positive"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundByField {
    pub field: String,
    pub values: BTreeMap<String, BoundLimit>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundSpec {
    pub max: BoundLimit,
    pub by_field: Option<BoundByField>,
    pub on_limit: RoleName,
    pub guide: Option<GuideTemplate>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum BoundKey {
    Inline(StepName),
    Shared(BoundName),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepBound {
    Inline(BoundSpec),
    Shared(BoundName),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepSpec {
    pub order: Option<FieldName>,
    pub name: StepName,
    pub from: StateName,
    pub to: StateName,
    pub needs: Vec<NeedSpec>,
    pub then: Vec<EffectSpec>,
    pub bound: Option<StepBound>,
    pub optional: bool,
    pub guide: Option<GuideTemplate>,
    pub need_guides: BTreeMap<Vec<usize>, GuideTemplate>,
}

impl StepSpec {
    #[must_use]
    pub fn need_guide(&self, path: &[usize]) -> Option<&GuideTemplate> {
        self.need_guides.get(path)
    }
    #[must_use]
    pub fn bound_key(&self) -> Option<BoundKey> {
        match self.bound.as_ref()? {
            StepBound::Inline(_) => Some(BoundKey::Inline(self.name.clone())),
            StepBound::Shared(name) => Some(BoundKey::Shared(name.clone())),
        }
    }

    #[must_use]
    pub fn authorization(&self) -> Option<&AuthorizationTarget> {
        self.needs.iter().find_map(|need| match need {
            NeedSpec::Authorization(target) => Some(target),
            NeedSpec::Check { .. }
            | NeedSpec::Any { .. }
            | NeedSpec::Answer { .. }
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => None,
        })
    }

    #[must_use]
    pub fn answer_needs(&self) -> Vec<AnswerNeedRef<'_>> {
        let mut out = Vec::new();
        collect_answer_needs(&self.needs, &mut out);
        out
    }

    #[must_use]
    pub fn message_needs(&self) -> Vec<MessageNeedRef<'_>> {
        let mut out = Vec::new();
        collect_message_needs(&self.needs, &mut out);
        out
    }

    #[must_use]
    pub fn slot_needs(&self) -> Vec<&SlotName> {
        let mut out = Vec::new();
        collect_slot_needs(&self.needs, &mut out);
        out
    }

    #[must_use]
    pub fn cancels_children(&self) -> bool {
        self.then
            .iter()
            .any(|e| matches!(e, EffectSpec::CancelChildren { .. }))
    }
}

type AnswerNeedRef<'a> = (&'a [RoleName], Option<&'a [String]>, Option<&'a SeatLabel>);

type MessageNeedRef<'a> = (&'a MessageKindName, &'a [RoleName]);

fn collect_slot_needs<'a>(needs: &'a [NeedSpec], out: &mut Vec<&'a SlotName>) {
    for need in needs {
        match need {
            NeedSpec::Slot { slot } => out.push(slot),
            NeedSpec::Any { of } => collect_slot_needs(of, out),
            NeedSpec::Check { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Answer { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

fn collect_message_needs<'a>(needs: &'a [NeedSpec], out: &mut Vec<MessageNeedRef<'a>>) {
    for need in needs {
        match need {
            NeedSpec::Message {
                message_kind,
                from_roles,
            } => out.push((message_kind, from_roles)),
            NeedSpec::Any { of } => collect_message_needs(of, out),
            NeedSpec::Check { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. }
            | NeedSpec::Answer { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

fn collect_answer_needs<'a>(needs: &'a [NeedSpec], out: &mut Vec<AnswerNeedRef<'a>>) {
    for need in needs {
        match need {
            NeedSpec::Answer {
                roles,
                variants,
                seat_label,
                ..
            } => out.push((roles, variants.as_deref(), seat_label.as_ref())),
            NeedSpec::Any { of } => collect_answer_needs(of, out),
            NeedSpec::Check { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedFieldSource {
    Unsourced,
    Default(ExactJson),
    ByField {
        field: FieldName,
        values: BTreeMap<String, ExactJson>,
        default: ExactJson,
    },
    FromPredecessor(FieldName),
    DigestOf(FieldName),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineManagedFieldPolicy {
    pub source: ManagedFieldSource,
    pub allow_from_parent_effect: bool,
}

impl EngineManagedFieldPolicy {
    #[must_use]
    pub const fn default(&self) -> Option<&ExactJson> {
        match &self.source {
            ManagedFieldSource::Default(value)
            | ManagedFieldSource::ByField { default: value, .. } => Some(value),
            ManagedFieldSource::Unsourced
            | ManagedFieldSource::FromPredecessor(_)
            | ManagedFieldSource::DigestOf(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedRoleAnswerShape {
    shape: SchemaName,
    tag: Option<String>,
    variant_steps: BTreeMap<String, StepName>,
    catch_all_step: Option<StepName>,
}

impl AdmittedRoleAnswerShape {
    pub(super) const fn new(
        shape: SchemaName,
        tag: Option<String>,
        variant_steps: BTreeMap<String, StepName>,
        catch_all_step: Option<StepName>,
    ) -> Self {
        Self {
            shape,
            tag,
            variant_steps,
            catch_all_step,
        }
    }

    #[must_use]
    pub const fn shape(&self) -> &SchemaName {
        &self.shape
    }

    #[must_use]
    pub fn tag(&self) -> Option<&str> {
        self.tag.as_deref()
    }

    #[must_use]
    pub fn step_for_variant(&self, variant: &str) -> Option<&StepName> {
        self.variant_steps.get(variant)
    }

    #[must_use]
    pub const fn catch_all_step(&self) -> Option<&StepName> {
        self.catch_all_step.as_ref()
    }

    #[must_use]
    pub const fn variant_steps(&self) -> &BTreeMap<String, StepName> {
        &self.variant_steps
    }

    #[must_use]
    pub fn resolve_step(&self, payload: &DataMap) -> Option<&StepName> {
        let variant = self
            .tag
            .as_deref()
            .and_then(|tag| payload.get(tag)?.as_str());
        self.resolve_variant(variant)
    }

    #[must_use]
    pub fn resolve_variant(&self, variant: Option<&str>) -> Option<&StepName> {
        if let Some(step) = &self.catch_all_step {
            return Some(step);
        }
        self.variant_steps.get(variant?)
    }
}

pub type RoleAnswerShapeMap = BTreeMap<(StateName, RoleName), AdmittedRoleAnswerShape>;
pub(super) type ProtocolAdmission = (RoleAnswerShapeMap, BTreeSet<BoundKey>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithdrawSpec {
    pub roles: NonEmptyVec<RoleName>,
    pub states: Option<Vec<StateName>>,
    pub then: Vec<EffectSpec>,
    pub guide: Option<GuideTemplate>,
}

impl WithdrawSpec {
    #[must_use]
    pub fn allows_role(&self, role: &RoleName) -> bool {
        self.roles.iter().any(|r| r == role)
    }

    #[must_use]
    pub fn allows_state(&self, state: &StateName, proto: &ProtocolSpec) -> bool {
        !proto.is_final(state)
            && self
                .states
                .as_ref()
                .is_none_or(|states| states.contains(state))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionArg {
    Case,
    Parent,
    Field(FieldName),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySectionSpec {
    pub view: String,
    pub args: BTreeMap<String, SectionArg>,
    pub show: Option<Vec<String>>,
    pub limit: Option<NonZeroU64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplaySpec {
    pub title: Option<GuideTemplate>,
    pub prompt: Option<GuideTemplate>,
    pub link: Option<GuideTemplate>,
    pub fields: Vec<FieldName>,
    pub sections: Vec<DisplaySectionSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChildReplySpec {
    pub protocol: ProtocolName,
    pub state: StateName,
    pub parent_field: FieldName,
    pub child_field: FieldName,
    pub recipient_field: FieldName,
    pub field: FieldName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleProtocolBriefSpec {
    pub fields: Vec<FieldName>,
    pub sections: Vec<DisplaySectionSpec>,
    pub child_reply: Option<ChildReplySpec>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolSpec {
    pub order_by: Option<String>,
    pub states: Vec<StateName>,
    pub start: StateName,
    pub final_states: Vec<StateName>,
    pub standing_states: Vec<StateName>,
    pub slots: BTreeMap<SlotName, Vec<StateName>>,
    pub data_schema: SchemaName,
    pub open_data: Option<SchemaName>,
    pub engine_managed_fields: BTreeMap<String, EngineManagedFieldPolicy>,
    pub predecessor_field: Option<String>,
    pub predecessor_protocol: Option<ProtocolName>,
    pub role_views: BTreeMap<RoleName, ViewPolicy>,
    pub brief: Option<Vec<BriefPiece>>,
    pub role_briefs: BTreeMap<RoleName, Vec<BriefPiece>>,
    pub display: Option<DisplaySpec>,
    pub guide: Option<GuideTemplate>,
    pub children: Vec<ProtocolName>,
    pub bounds: BTreeMap<BoundName, BoundSpec>,
    pub steps: Vec<StepSpec>,
    pub withdraw: Option<WithdrawSpec>,
    pub role_answer_shapes: RoleAnswerShapeMap,
    pub deciding_states: BTreeSet<StateName>,
    pub linked_bounds: BTreeSet<BoundKey>,
    pub acks: BTreeMap<MessageKindName, AckDecl>,
    pub upcaster: Option<UpcasterId>,
}

impl ProtocolSpec {
    #[must_use]
    pub fn is_final(&self, state: &StateName) -> bool {
        self.final_states.contains(state)
    }

    #[must_use]
    pub fn is_standing(&self, state: &StateName) -> bool {
        self.standing_states.contains(state)
    }

    #[must_use]
    pub fn slot_contains(&self, slot: &SlotName, state: &StateName) -> bool {
        self.slots
            .get(slot)
            .is_some_and(|states| states.contains(state))
    }

    #[must_use]
    pub fn links_bounds(&self) -> bool {
        !self.linked_bounds.is_empty()
    }

    #[must_use]
    pub fn step_by_name(&self, name: &StepName) -> Option<&StepSpec> {
        self.steps.iter().find(|s| &s.name == name)
    }

    #[must_use]
    pub fn resolve_bound<'a>(&'a self, step: &'a StepSpec) -> Option<(BoundKey, &'a BoundSpec)> {
        match step.bound.as_ref()? {
            StepBound::Inline(spec) => Some((BoundKey::Inline(step.name.clone()), spec)),
            StepBound::Shared(name) => self
                .bounds
                .get(name)
                .map(|spec| (BoundKey::Shared(name.clone()), spec)),
        }
    }

    #[must_use]
    pub fn bound_spec(&self, key: &BoundKey) -> Option<&BoundSpec> {
        match key {
            BoundKey::Inline(step_name) => match self.step_by_name(step_name)?.bound.as_ref()? {
                StepBound::Inline(spec) => Some(spec),
                StepBound::Shared(_) => None,
            },
            BoundKey::Shared(name) => self.bounds.get(name),
        }
    }
}
