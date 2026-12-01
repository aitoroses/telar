use super::admit::{Admit, admit_cases_json, admit_installation_exact};
use super::admit_computed::deciding_states;
use super::computed::{CauseField, CheckKind, RoleSeatLabels, SeatField, SeatLabel};
use super::grants::GranteeGrants;
use super::ids::{
    ActionId, Attempt, BoundName, CasesHash, CheckId, ClassName, FieldName, MessageKindName,
    NamespacedName, ObserverId, ProtocolName, RoleName, RosterHash, SchemaName, SpecHash,
    StateName, StepName,
};
use super::jcs::{ExactJson, JsonInteger, parse_exact_json};
use super::problems::NonEmptyVec;
use super::rules::RulesSpec;
use super::schema::{DataMap, TypeSchema};
use super::template::{GuideTemplate, ParsedTemplate};
use core::fmt;
use core::num::NonZeroU64;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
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
    pub const ALL: [Self; 7] = [
        Self::You,
        Self::Owes,
        Self::Guide,
        Self::Asked,
        Self::ParentOrder,
        Self::File,
        Self::Summary,
    ];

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
pub enum SpecProblemKind {
    InvalidJson,
    SchemaViolation,
    UnknownReference,
    UnboundedCycle,
    InvalidGraph,
    AmbiguousRoleDebtShape,
    UnpayableAuthorization,
    BindingAllNeedsAllView,
    BindingFieldNotRequiredString,
    BindingFieldWritten,
    BindingAncestorNotAbove,
    BindingAncestorRoot,
    CasesEndedFieldNotCaseRefs,
}

impl SpecProblemKind {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidJson => "INVALID_JSON",
            Self::SchemaViolation => "SCHEMA_VIOLATION",
            Self::UnknownReference => "UNKNOWN_REFERENCE",
            Self::UnboundedCycle => "UNBOUNDED_CYCLE",
            Self::InvalidGraph => "INVALID_GRAPH",
            Self::AmbiguousRoleDebtShape => "AMBIGUOUS_ROLE_DEBT_SHAPE",
            Self::UnpayableAuthorization => "UNPAYABLE_AUTHORIZATION",
            Self::BindingAllNeedsAllView => "BINDING_ALL_NEEDS_ALL_VIEW",
            Self::BindingFieldNotRequiredString => "BINDING_FIELD_NOT_REQUIRED_STRING",
            Self::BindingFieldWritten => "BINDING_FIELD_WRITTEN",
            Self::BindingAncestorNotAbove => "BINDING_ANCESTOR_NOT_ABOVE",
            Self::BindingAncestorRoot => "BINDING_ANCESTOR_ROOT",
            Self::CasesEndedFieldNotCaseRefs => "CASES_ENDED_FIELD_NOT_CASE_REFS",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecProblem {
    pub path: String,
    pub message: String,
    pub kind: SpecProblemKind,
}

impl SpecProblem {
    #[must_use]
    pub fn new(path: &str, message: impl Into<String>, kind: SpecProblemKind) -> Self {
        Self {
            path: path.to_owned(),
            message: message.into(),
            kind,
        }
    }
}

impl fmt::Display for SpecProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.path, self.message)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecVersion {
    pub spec: SpecHash,
    pub cases: CasesHash,
    pub roster: RosterHash,
}

impl SpecVersion {
    #[must_use]
    pub const fn spec_hash(&self) -> &SpecHash {
        &self.spec
    }

    #[must_use]
    pub const fn cases_hash(&self) -> &CasesHash {
        &self.cases
    }

    #[must_use]
    pub const fn roster_hash(&self) -> &RosterHash {
        &self.roster
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DelegationDecl {
    pub role: RoleName,
    pub for_role: RoleName,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "RawClassDecl")]
pub struct ClassDecl {
    pub authorized_roles: Vec<RoleName>,
    pub delegated_when_away: Vec<DelegationDecl>,
    pub requires: Vec<CheckId>,
    pub admits_impossible: bool,
    pub guide: Option<GuideTemplate>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawClassDecl {
    authorized_roles: Vec<RoleName>,
    #[serde(default)]
    delegated_when_away: Vec<DelegationDecl>,
    requires: Vec<CheckId>,
    admits_impossible: bool,
    guide: Option<String>,
}

impl From<RawClassDecl> for ClassDecl {
    fn from(raw: RawClassDecl) -> Self {
        Self {
            authorized_roles: raw.authorized_roles,
            delegated_when_away: raw.delegated_when_away,
            requires: raw.requires,
            admits_impossible: raw.admits_impossible,
            guide: raw.guide.map(GuideTemplate::unparsed),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassAuthority<'a> {
    Own,
    OnBehalfOf(&'a RoleName),
}

impl ClassDecl {
    #[must_use]
    pub fn role_authority(
        &self,
        role: &RoleName,
        available: impl Fn(&RoleName) -> bool,
    ) -> Option<ClassAuthority<'_>> {
        if self.authorized_roles.contains(role) {
            return Some(ClassAuthority::Own);
        }
        self.delegated_when_away
            .iter()
            .find(|d| &d.role == role && !available(&d.for_role))
            .map(|d| ClassAuthority::OnBehalfOf(&d.for_role))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckObserveDecl {
    pub observer: ObserverId,
    pub params: DataMap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckDecl {
    pub input_schema: SchemaName,
    pub kind: CheckKind,
    pub observe: Option<CheckObserveDecl>,
    pub guide: Option<GuideTemplate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "RawActionDecl")]
pub struct ActionDecl {
    pub input_schema: SchemaName,
    pub output_schema: SchemaName,
    pub class: Option<ClassName>,
    pub revert: Option<ActionId>,
    pub release: Option<ActionId>,
    pub reversible: bool,
    pub guide: Option<GuideTemplate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawActionDecl {
    input: SchemaName,
    output: SchemaName,
    class: Option<ClassName>,
    revert: Option<ActionId>,
    release: Option<ActionId>,
    #[serde(default)]
    reversible: bool,
    guide: Option<String>,
}

impl From<RawActionDecl> for ActionDecl {
    fn from(raw: RawActionDecl) -> Self {
        Self {
            input_schema: raw.input,
            output_schema: raw.output,
            class: raw.class,
            revert: raw.revert,
            release: raw.release,
            reversible: raw.reversible,
            guide: raw.guide.map(GuideTemplate::unparsed),
        }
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
    EndedIn(FinalStateName),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeedSpec {
    Check {
        check: CheckId,
        args: BTreeMap<String, ArgValue>,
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
}

type AnswerNeedRef<'a> = (&'a [RoleName], Option<&'a [String]>, Option<&'a SeatLabel>);

type MessageNeedRef<'a> = (&'a MessageKindName, &'a [RoleName]);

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
pub struct ProtocolSpec {
    pub states: Vec<StateName>,
    pub start: StateName,
    pub final_states: Vec<StateName>,
    pub standing_states: Vec<StateName>,
    pub data_schema: SchemaName,
    pub open_data: Option<SchemaName>,
    pub engine_managed_fields: BTreeMap<String, EngineManagedFieldPolicy>,
    pub predecessor_field: Option<String>,
    pub predecessor_protocol: Option<ProtocolName>,
    pub role_views: BTreeMap<RoleName, ViewPolicy>,
    pub brief: Option<Vec<BriefPiece>>,
    pub role_briefs: BTreeMap<RoleName, Vec<BriefPiece>>,
    pub guide: Option<GuideTemplate>,
    pub children: Vec<ProtocolName>,
    pub bounds: BTreeMap<BoundName, BoundSpec>,
    pub steps: Vec<StepSpec>,
    pub role_answer_shapes: RoleAnswerShapeMap,
    pub deciding_states: BTreeSet<StateName>,
    pub linked_bounds: BTreeSet<BoundKey>,
    pub acks: BTreeMap<MessageKindName, AckDecl>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EffortLevel {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FallbackSeatBinding {
    pub provider: String,
    pub model: String,
    pub effort: EffortLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatBinding {
    pub provider: String,
    pub model: String,
    pub effort: EffortLevel,
    pub fallback: Option<FallbackSeatBinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "by", rename_all = "lowercase", deny_unknown_fields)]
pub enum RoleBinding {
    Case,
    All,
    Field { field: FieldName },
    Ancestor { protocol: ProtocolName },
}

impl fmt::Display for RoleBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Case => f.write_str("case"),
            Self::All => f.write_str("all"),
            Self::Field { field } => write!(f, "field {field}"),
            Self::Ancestor { protocol } => write!(f, "ancestor {protocol}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RosterSpec {
    pub seating: BTreeMap<RoleName, SeatBinding>,
    pub bindings: BTreeMap<RoleName, RoleBinding>,
    pub caps: BTreeMap<String, f64>,
    pub spend_cap_usd: Option<f64>,
    pub grants: BTreeMap<String, GranteeGrants>,
    pub canonical_roster_json: String,
    pub roster_hash: RosterHash,
}

impl RosterSpec {
    #[must_use]
    pub fn grants_for(&self, grantee: &str) -> Option<&GranteeGrants> {
        self.grants.get(grantee)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HooksDecl {
    pub send: Option<NamespacedName>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CasesSpec {
    name: String,
    governed_by: ClassName,
    schemas: BTreeMap<SchemaName, TypeSchema>,
    classes: BTreeMap<ClassName, ClassDecl>,
    roles: BTreeMap<RoleName, ViewPolicy>,
    role_seat_labels: BTreeMap<RoleName, RoleSeatLabels>,
    role_guides: BTreeMap<RoleName, GuideTemplate>,
    role_briefs: BTreeMap<RoleName, Vec<BriefPiece>>,
    checks: BTreeMap<CheckId, CheckDecl>,
    actions: BTreeMap<ActionId, ActionDecl>,
    messages: BTreeMap<MessageKindName, MessageDecl>,
    root: ProtocolName,
    protocols: BTreeMap<ProtocolName, ProtocolSpec>,
    hooks: HooksDecl,
    canonical_cases_json: String,
    cases_hash: CasesHash,
}

pub(super) struct CasesSpecParts {
    pub name: String,
    pub governed_by: ClassName,
    pub schemas: BTreeMap<SchemaName, TypeSchema>,
    pub classes: BTreeMap<ClassName, ClassDecl>,
    pub roles: BTreeMap<RoleName, ViewPolicy>,
    pub role_seat_labels: BTreeMap<RoleName, RoleSeatLabels>,
    pub role_guides: BTreeMap<RoleName, GuideTemplate>,
    pub role_briefs: BTreeMap<RoleName, Vec<BriefPiece>>,
    pub checks: BTreeMap<CheckId, CheckDecl>,
    pub actions: BTreeMap<ActionId, ActionDecl>,
    pub messages: BTreeMap<MessageKindName, MessageDecl>,
    pub root: ProtocolName,
    pub protocols: BTreeMap<ProtocolName, ProtocolSpec>,
    pub hooks: HooksDecl,
    pub canonical_cases_json: String,
    pub cases_hash: CasesHash,
}

impl CasesSpec {
    pub(super) fn from_parts(mut parts: CasesSpecParts) -> Self {
        for proto in parts.protocols.values_mut() {
            proto.deciding_states = deciding_states(proto, &parts.checks);
        }
        Self {
            name: parts.name,
            governed_by: parts.governed_by,
            schemas: parts.schemas,
            classes: parts.classes,
            roles: parts.roles,
            role_seat_labels: parts.role_seat_labels,
            role_guides: parts.role_guides,
            role_briefs: parts.role_briefs,
            checks: parts.checks,
            actions: parts.actions,
            messages: parts.messages,
            root: parts.root,
            protocols: parts.protocols,
            hooks: parts.hooks,
            canonical_cases_json: parts.canonical_cases_json,
            cases_hash: parts.cases_hash,
        }
    }

    pub(super) const fn classes_mut(&mut self) -> &mut BTreeMap<ClassName, ClassDecl> {
        &mut self.classes
    }

    pub(super) const fn role_guides_mut(&mut self) -> &mut BTreeMap<RoleName, GuideTemplate> {
        &mut self.role_guides
    }

    pub(super) const fn checks_mut(&mut self) -> &mut BTreeMap<CheckId, CheckDecl> {
        &mut self.checks
    }

    pub(super) const fn actions_mut(&mut self) -> &mut BTreeMap<ActionId, ActionDecl> {
        &mut self.actions
    }

    pub(super) const fn protocols_mut(&mut self) -> &mut BTreeMap<ProtocolName, ProtocolSpec> {
        &mut self.protocols
    }

    pub(super) fn set_parsed_templates(
        &mut self,
        templates: BTreeMap<MessageKindName, ParsedTemplate>,
    ) {
        for (mid, parsed) in templates {
            if let Some(msg) = self.messages.get_mut(&mid) {
                msg.parsed_template = parsed;
            }
        }
    }

    pub(super) fn set_protocol_admission(
        &mut self,
        admitted: BTreeMap<ProtocolName, ProtocolAdmission>,
    ) {
        for (pname, (shapes, linked)) in admitted {
            if let Some(proto) = self.protocols.get_mut(&pname) {
                proto.role_answer_shapes = shapes;
                proto.linked_bounds = linked;
            }
        }
    }

    pub fn from_canonical_json(raw: &str) -> Result<Self, Vec<SpecProblem>> {
        admit_cases_json(raw)
    }

    #[must_use]
    pub fn effective_ack(&self, protocol: &ProtocolName, kind: &MessageKindName) -> &AckDecl {
        static NO_ACK: AckDecl = AckDecl::None;
        self.protocols
            .get(protocol)
            .and_then(|p| p.acks.get(kind))
            .or_else(|| self.messages.get(kind).map(|m| &m.ack))
            .unwrap_or(&NO_ACK)
    }

    #[must_use]
    pub fn effective_role_view(
        &self,
        protocol: &ProtocolName,
        role: &RoleName,
    ) -> Option<ViewPolicy> {
        self.protocols
            .get(protocol)
            .and_then(|p| p.role_views.get(role))
            .or_else(|| self.roles.get(role))
            .copied()
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub const fn governed_by(&self) -> &ClassName {
        &self.governed_by
    }

    #[must_use]
    pub const fn schemas(&self) -> &BTreeMap<SchemaName, TypeSchema> {
        &self.schemas
    }

    #[must_use]
    pub const fn classes(&self) -> &BTreeMap<ClassName, ClassDecl> {
        &self.classes
    }

    #[must_use]
    pub const fn roles(&self) -> &BTreeMap<RoleName, ViewPolicy> {
        &self.roles
    }

    #[must_use]
    pub fn effective_brief(
        &self,
        protocol: Option<&ProtocolName>,
        role: &RoleName,
    ) -> &[BriefPiece] {
        let proto = protocol.and_then(|p| self.protocols.get(p));
        proto
            .and_then(|p| p.role_briefs.get(role).or(p.brief.as_ref()))
            .or_else(|| self.role_briefs.get(role))
            .map_or(&BriefPiece::ALL, Vec::as_slice)
    }

    #[must_use]
    pub const fn role_guides(&self) -> &BTreeMap<RoleName, GuideTemplate> {
        &self.role_guides
    }

    #[must_use]
    pub const fn role_briefs(&self) -> &BTreeMap<RoleName, Vec<BriefPiece>> {
        &self.role_briefs
    }

    #[must_use]
    pub const fn role_seat_labels(&self) -> &BTreeMap<RoleName, RoleSeatLabels> {
        &self.role_seat_labels
    }

    #[must_use]
    pub const fn checks(&self) -> &BTreeMap<CheckId, CheckDecl> {
        &self.checks
    }

    #[must_use]
    pub const fn actions(&self) -> &BTreeMap<ActionId, ActionDecl> {
        &self.actions
    }

    #[must_use]
    pub const fn messages(&self) -> &BTreeMap<MessageKindName, MessageDecl> {
        &self.messages
    }

    #[must_use]
    pub const fn root(&self) -> &ProtocolName {
        &self.root
    }

    #[must_use]
    pub const fn protocols(&self) -> &BTreeMap<ProtocolName, ProtocolSpec> {
        &self.protocols
    }

    #[must_use]
    pub const fn hooks(&self) -> &HooksDecl {
        &self.hooks
    }

    #[must_use]
    pub fn canonical_cases_json(&self) -> &str {
        &self.canonical_cases_json
    }

    #[must_use]
    pub const fn cases_hash(&self) -> &CasesHash {
        &self.cases_hash
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstallationSpec {
    version: SpecVersion,
    cases: CasesSpec,
    roster: RosterSpec,
    rules: RulesSpec,
}

impl InstallationSpec {
    pub(super) fn new(
        version: SpecVersion,
        (cases, roster, rules): (CasesSpec, RosterSpec, RulesSpec),
    ) -> Self {
        Self {
            version,
            cases,
            roster,
            rules,
        }
    }

    pub fn from_json(raw: &str) -> Result<Self, Vec<SpecProblem>> {
        StoredInstallationSpec::from_json_str(raw)?.admit()
    }

    #[must_use]
    pub const fn version(&self) -> &SpecVersion {
        &self.version
    }

    #[must_use]
    pub const fn cases(&self) -> &CasesSpec {
        &self.cases
    }

    #[must_use]
    pub fn into_cases(self) -> CasesSpec {
        self.cases
    }

    #[must_use]
    pub const fn roster(&self) -> &RosterSpec {
        &self.roster
    }

    #[must_use]
    pub const fn rules(&self) -> &RulesSpec {
        &self.rules
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredInstallationSpec {
    raw: Value,
    exact: ExactJson,
}

impl Serialize for StoredInstallationSpec {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.raw.serialize(serializer)
    }
}

impl StoredInstallationSpec {
    #[must_use]
    pub fn from_exact(exact: ExactJson) -> Self {
        Self {
            raw: exact.to_value(),
            exact,
        }
    }

    pub fn from_json_str(raw: &str) -> Result<Self, Vec<SpecProblem>> {
        let exact = parse_exact_json(raw).map_err(|err| {
            vec![SpecProblem::new(
                err.path(),
                err.detail(),
                SpecProblemKind::InvalidJson,
            )]
        })?;
        Ok(Self::from_exact(exact))
    }

    pub fn admit(self) -> Result<InstallationSpec, Vec<SpecProblem>> {
        admit_installation_exact(&self.exact, &self.raw, Admit::Installation)
    }

    #[must_use]
    pub const fn as_value(&self) -> &Value {
        &self.raw
    }

    #[must_use]
    pub const fn as_exact(&self) -> &ExactJson {
        &self.exact
    }
}
