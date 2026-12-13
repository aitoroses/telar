use super::admit::{Admit, admit_cases_json, admit_installation_exact};
use super::admit_computed::deciding_states;
use super::computed::{CheckKind, RoleSeatLabels};
use super::grants::GranteeGrants;
use super::ids::{
    ActionId, CasesHash, CheckId, ClassName, FieldName, MessageKindName, NamespacedName,
    NonEmptyString, ObserverId, ProtocolName, RoleName, RosterHash, SchemaName, SlotLimit,
    SlotName, SpecHash,
};
use super::jcs::{ExactJson, parse_exact_json};
use super::rules::RulesSpec;
use super::schema::{DataMap, TypeSchema};
use super::spec_protocol::{
    AckDecl, BriefPiece, MessageDecl, ProtocolAdmission, ProtocolSpec, RoleProtocolBriefSpec,
    ViewPolicy,
};
use super::template::{GuideTemplate, ParsedTemplate};
use core::fmt;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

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
    ChildrenReplacementsFieldNotPairs,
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
            Self::ChildrenReplacementsFieldNotPairs => "CHILDREN_REPLACEMENTS_FIELD_NOT_PAIRS",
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
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvidenceDelegationDecl {
    pub role: RoleName,
    pub for_role: RoleName,
    pub field: NonEmptyString,
    pub kinds: Vec<NonEmptyString>,
}

const fn is_blank_char(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{0085}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
    )
}

pub(super) fn trim_blank(s: &str) -> &str {
    s.trim_matches(is_blank_char)
}

#[must_use]
pub fn is_blank(s: &str) -> bool {
    trim_blank(s).is_empty()
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "RawClassDecl")]
pub struct ClassDecl {
    pub authorized_roles: Vec<RoleName>,
    pub delegated_when_away: Vec<DelegationDecl>,
    pub delegated_with_evidence: Vec<EvidenceDelegationDecl>,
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
    #[serde(default)]
    delegated_with_evidence: Vec<EvidenceDelegationDecl>,
    requires: Vec<CheckId>,
    admits_impossible: bool,
    guide: Option<String>,
}

impl From<RawClassDecl> for ClassDecl {
    fn from(raw: RawClassDecl) -> Self {
        Self {
            authorized_roles: raw.authorized_roles,
            delegated_when_away: raw.delegated_when_away,
            delegated_with_evidence: raw.delegated_with_evidence,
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
    OnBehalfOfWithEvidence {
        for_role: &'a RoleName,
        field: &'a NonEmptyString,
        kinds: &'a [NonEmptyString],
    },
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
        if let Some(d) = self
            .delegated_when_away
            .iter()
            .find(|d| &d.role == role && !available(&d.for_role))
        {
            return Some(ClassAuthority::OnBehalfOf(&d.for_role));
        }
        self.delegated_with_evidence
            .iter()
            .find(|d| &d.role == role)
            .map(|d| ClassAuthority::OnBehalfOfWithEvidence {
                for_role: &d.for_role,
                field: &d.field,
                kinds: &d.kinds,
            })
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
    pub advisory: bool,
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
    pub slots: BTreeMap<SlotName, SlotLimit>,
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

#[derive(Debug, Clone)]
pub struct CasesSpec {
    body: Arc<CasesSpecBody>,
}

impl PartialEq for CasesSpec {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.body, &other.body) || self.body == other.body
    }
}

impl Eq for CasesSpec {}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CasesSpecBody {
    name: String,
    schemas: BTreeMap<SchemaName, TypeSchema>,
    classes: BTreeMap<ClassName, ClassDecl>,
    roles: BTreeMap<RoleName, ViewPolicy>,
    role_seat_labels: BTreeMap<RoleName, RoleSeatLabels>,
    role_guides: BTreeMap<RoleName, GuideTemplate>,
    role_briefs: BTreeMap<RoleName, Vec<BriefPiece>>,
    role_protocol_briefs: BTreeMap<RoleName, BTreeMap<ProtocolName, RoleProtocolBriefSpec>>,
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
    pub schemas: BTreeMap<SchemaName, TypeSchema>,
    pub classes: BTreeMap<ClassName, ClassDecl>,
    pub roles: BTreeMap<RoleName, ViewPolicy>,
    pub role_seat_labels: BTreeMap<RoleName, RoleSeatLabels>,
    pub role_guides: BTreeMap<RoleName, GuideTemplate>,
    pub role_briefs: BTreeMap<RoleName, Vec<BriefPiece>>,
    pub role_protocol_briefs: BTreeMap<RoleName, BTreeMap<ProtocolName, RoleProtocolBriefSpec>>,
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
        let body = CasesSpecBody {
            name: parts.name,
            schemas: parts.schemas,
            classes: parts.classes,
            roles: parts.roles,
            role_seat_labels: parts.role_seat_labels,
            role_guides: parts.role_guides,
            role_briefs: parts.role_briefs,
            role_protocol_briefs: parts.role_protocol_briefs,
            checks: parts.checks,
            actions: parts.actions,
            messages: parts.messages,
            root: parts.root,
            protocols: parts.protocols,
            hooks: parts.hooks,
            canonical_cases_json: parts.canonical_cases_json,
            cases_hash: parts.cases_hash,
        };
        Self {
            body: Arc::new(body),
        }
    }

    pub(super) fn classes_mut(&mut self) -> &mut BTreeMap<ClassName, ClassDecl> {
        &mut Arc::make_mut(&mut self.body).classes
    }

    pub(super) fn role_guides_mut(&mut self) -> &mut BTreeMap<RoleName, GuideTemplate> {
        &mut Arc::make_mut(&mut self.body).role_guides
    }

    pub(super) fn checks_mut(&mut self) -> &mut BTreeMap<CheckId, CheckDecl> {
        &mut Arc::make_mut(&mut self.body).checks
    }

    pub(super) fn actions_mut(&mut self) -> &mut BTreeMap<ActionId, ActionDecl> {
        &mut Arc::make_mut(&mut self.body).actions
    }

    pub(super) fn protocols_mut(&mut self) -> &mut BTreeMap<ProtocolName, ProtocolSpec> {
        &mut Arc::make_mut(&mut self.body).protocols
    }

    pub(super) fn set_parsed_templates(
        &mut self,
        templates: BTreeMap<MessageKindName, ParsedTemplate>,
    ) {
        for (mid, parsed) in templates {
            if let Some(msg) = Arc::make_mut(&mut self.body).messages.get_mut(&mid) {
                msg.parsed_template = parsed;
            }
        }
    }

    pub(super) fn set_protocol_admission(
        &mut self,
        admitted: BTreeMap<ProtocolName, ProtocolAdmission>,
    ) {
        for (pname, (shapes, linked)) in admitted {
            if let Some(proto) = Arc::make_mut(&mut self.body).protocols.get_mut(&pname) {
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
        self.body
            .protocols
            .get(protocol)
            .and_then(|p| p.acks.get(kind))
            .or_else(|| self.body.messages.get(kind).map(|m| &m.ack))
            .unwrap_or(&NO_ACK)
    }

    #[must_use]
    pub fn effective_role_view(
        &self,
        protocol: &ProtocolName,
        role: &RoleName,
    ) -> Option<ViewPolicy> {
        self.body
            .protocols
            .get(protocol)
            .and_then(|p| p.role_views.get(role))
            .or_else(|| self.body.roles.get(role))
            .copied()
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.body.name
    }

    #[must_use]
    pub fn schemas(&self) -> &BTreeMap<SchemaName, TypeSchema> {
        &self.body.schemas
    }

    #[must_use]
    pub fn classes(&self) -> &BTreeMap<ClassName, ClassDecl> {
        &self.body.classes
    }

    #[must_use]
    pub fn roles(&self) -> &BTreeMap<RoleName, ViewPolicy> {
        &self.body.roles
    }

    #[must_use]
    pub fn effective_brief(
        &self,
        protocol: Option<&ProtocolName>,
        role: &RoleName,
    ) -> &[BriefPiece] {
        let proto = protocol.and_then(|p| self.body.protocols.get(p));
        proto
            .and_then(|p| p.role_briefs.get(role).or(p.brief.as_ref()))
            .or_else(|| self.body.role_briefs.get(role))
            .map_or(&BriefPiece::DEFAULT, Vec::as_slice)
    }

    #[must_use]
    pub fn role_guides(&self) -> &BTreeMap<RoleName, GuideTemplate> {
        &self.body.role_guides
    }

    #[must_use]
    pub fn role_briefs(&self) -> &BTreeMap<RoleName, Vec<BriefPiece>> {
        &self.body.role_briefs
    }

    #[must_use]
    pub fn role_protocol_briefs(
        &self,
    ) -> &BTreeMap<RoleName, BTreeMap<ProtocolName, RoleProtocolBriefSpec>> {
        &self.body.role_protocol_briefs
    }

    #[must_use]
    pub fn role_protocol_brief(
        &self,
        role: &RoleName,
        protocol: &ProtocolName,
    ) -> Option<&RoleProtocolBriefSpec> {
        self.body.role_protocol_briefs.get(role)?.get(protocol)
    }

    #[must_use]
    pub fn role_seat_labels(&self) -> &BTreeMap<RoleName, RoleSeatLabels> {
        &self.body.role_seat_labels
    }

    #[must_use]
    pub fn checks(&self) -> &BTreeMap<CheckId, CheckDecl> {
        &self.body.checks
    }

    #[must_use]
    pub fn actions(&self) -> &BTreeMap<ActionId, ActionDecl> {
        &self.body.actions
    }

    #[must_use]
    pub fn messages(&self) -> &BTreeMap<MessageKindName, MessageDecl> {
        &self.body.messages
    }

    #[must_use]
    pub fn root(&self) -> &ProtocolName {
        &self.body.root
    }

    #[must_use]
    pub fn protocols(&self) -> &BTreeMap<ProtocolName, ProtocolSpec> {
        &self.body.protocols
    }

    #[must_use]
    pub fn hooks(&self) -> &HooksDecl {
        &self.body.hooks
    }

    #[must_use]
    pub fn canonical_cases_json(&self) -> &str {
        &self.body.canonical_cases_json
    }

    #[must_use]
    pub fn cases_hash(&self) -> &CasesHash {
        &self.body.cases_hash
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
