use super::admit::{admit_cases_value, admit_installation_value};
use super::ids::{
    ActionId, CasesHash, CheckId, ClassName, MessageKindName, ProtocolName, RoleName, RosterHash,
    SchemaName, SpecHash, StateName, StepName,
};
use super::jcs::parse_strict_json;
use super::schema::TypeSchema;
use crate::seat::ViewPolicy;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecProblemKind {
    InvalidJson,
    Schema,
    UnknownField,
    UnknownReference,
    CyclicSchemaRef,
    UnreachableState,
    DeadState,
    FinalHasOutgoingStep,
    UnboundedCycle,
    DuplicateStepName,
    InvalidTemplate,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{path}: {message}")]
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

    #[must_use]
    pub fn schema(path: &str, message: impl Into<String>) -> Self {
        Self::new(path, message, SpecProblemKind::Schema)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecVersion {
    spec: SpecHash,
    cases: CasesHash,
    roster: RosterHash,
}

impl SpecVersion {
    #[must_use]
    pub const fn new(spec: SpecHash, cases: CasesHash, roster: RosterHash) -> Self {
        Self {
            spec,
            cases,
            roster,
        }
    }

    #[must_use]
    pub const fn spec(&self) -> &SpecHash {
        &self.spec
    }

    #[must_use]
    pub const fn cases(&self) -> &CasesHash {
        &self.cases
    }

    #[must_use]
    pub const fn roster(&self) -> &RosterHash {
        &self.roster
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationDecl {
    pub role: RoleName,
    pub for_role: RoleName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassDecl {
    pub authorized_roles: Vec<RoleName>,
    pub delegated_when_away: Vec<DelegationDecl>,
    pub requires: Vec<CheckId>,
    pub admits_impossible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckDecl {
    pub input_schema: SchemaName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionDecl {
    pub input_schema: SchemaName,
    pub output_schema: SchemaName,
    pub class: Option<ClassName>,
    pub revert: Option<ActionId>,
    pub release: Option<ActionId>,
    pub reversible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckDecl {
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageDecl {
    pub payload_schema: SchemaName,
    pub template: String,
    pub ack: AckDecl,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgValue {
    Field(String),
    Answer(String),
    Literal(Value),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizationTarget {
    Fixed(ClassName),
    FromCaseField {
        field: String,
        allowed_classes: Vec<ClassName>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildrenCondition {
    Ended,
    State(StateName),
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
    },
    Authorization(AuthorizationTarget),
    Children {
        protocol: Option<ProtocolName>,
        condition: ChildrenCondition,
        allow_empty: bool,
    },
    Message {
        message_kind: MessageKindName,
        from_roles: Vec<RoleName>,
    },
    BoundReached {
        step: StepName,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundByField {
    pub field: String,
    pub values: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundSpec {
    pub max: u32,
    pub by_field: Option<BoundByField>,
    pub on_limit: RoleName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepSpec {
    pub name: StepName,
    pub from: StateName,
    pub to: StateName,
    pub needs: Vec<NeedSpec>,
    pub then: Vec<EffectSpec>,
    pub bound: Option<BoundSpec>,
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolSpec {
    pub states: Vec<StateName>,
    pub start: StateName,
    pub final_states: Vec<StateName>,
    pub data_schema: SchemaName,
    pub open_data: Option<SchemaName>,
    pub engine_managed_fields: BTreeMap<String, Value>,
    pub predecessor_field: Option<String>,
    pub role_views: BTreeMap<RoleName, ViewPolicy>,
    pub children: Vec<ProtocolName>,
    pub steps: Vec<StepSpec>,
}

impl ProtocolSpec {
    #[must_use]
    pub fn is_final(&self, state: &StateName) -> bool {
        self.final_states.contains(state)
    }

    #[must_use]
    pub fn effective_view(
        &self,
        role: &RoleName,
        defaults: &BTreeMap<RoleName, ViewPolicy>,
    ) -> Option<ViewPolicy> {
        self.role_views
            .get(role)
            .or_else(|| defaults.get(role))
            .copied()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffortLevel {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatBinding {
    pub provider: String,
    pub model: String,
    pub effort: EffortLevel,
    pub fallback: Option<Box<Self>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RosterSpec {
    pub seating: BTreeMap<RoleName, SeatBinding>,
    pub caps: BTreeMap<String, f64>,
    pub spend_cap_usd: Option<f64>,
    pub grants: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CasesSpec {
    name: String,
    governed_by: ClassName,
    schemas: BTreeMap<SchemaName, TypeSchema>,
    classes: BTreeMap<ClassName, ClassDecl>,
    roles: BTreeMap<RoleName, ViewPolicy>,
    checks: BTreeMap<CheckId, CheckDecl>,
    actions: BTreeMap<ActionId, ActionDecl>,
    messages: BTreeMap<MessageKindName, MessageDecl>,
    root: ProtocolName,
    protocols: BTreeMap<ProtocolName, ProtocolSpec>,
    canonical_cases_json: String,
    cases_hash: CasesHash,
}

impl CasesSpec {
    pub(super) fn from_parts(parts: CasesSpecParts) -> Self {
        Self {
            name: parts.name,
            governed_by: parts.governed_by,
            schemas: parts.schemas,
            classes: parts.classes,
            roles: parts.roles,
            checks: parts.checks,
            actions: parts.actions,
            messages: parts.messages,
            root: parts.root,
            protocols: parts.protocols,
            canonical_cases_json: parts.canonical_cases_json,
            cases_hash: parts.cases_hash,
        }
    }

    pub fn from_canonical_json(raw: &str) -> Result<Self, Vec<SpecProblem>> {
        let value = parse_strict_json(raw).map_err(|err| {
            vec![SpecProblem::new(
                "",
                err.to_string(),
                SpecProblemKind::InvalidJson,
            )]
        })?;
        admit_cases_value(&value)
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
    pub fn canonical_cases_json(&self) -> &str {
        &self.canonical_cases_json
    }

    #[must_use]
    pub const fn cases_hash(&self) -> &CasesHash {
        &self.cases_hash
    }
}

pub(super) struct CasesSpecParts {
    pub name: String,
    pub governed_by: ClassName,
    pub schemas: BTreeMap<SchemaName, TypeSchema>,
    pub classes: BTreeMap<ClassName, ClassDecl>,
    pub roles: BTreeMap<RoleName, ViewPolicy>,
    pub checks: BTreeMap<CheckId, CheckDecl>,
    pub actions: BTreeMap<ActionId, ActionDecl>,
    pub messages: BTreeMap<MessageKindName, MessageDecl>,
    pub root: ProtocolName,
    pub protocols: BTreeMap<ProtocolName, ProtocolSpec>,
    pub canonical_cases_json: String,
    pub cases_hash: CasesHash,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InstallationSpec {
    version: SpecVersion,
    cases: CasesSpec,
    roster: RosterSpec,
}

impl InstallationSpec {
    pub(super) const fn new(version: SpecVersion, cases: CasesSpec, roster: RosterSpec) -> Self {
        Self {
            version,
            cases,
            roster,
        }
    }

    pub fn from_json(raw: &str) -> Result<Self, Vec<SpecProblem>> {
        let value = parse_strict_json(raw).map_err(|err| {
            vec![SpecProblem::new(
                "",
                err.to_string(),
                SpecProblemKind::InvalidJson,
            )]
        })?;
        admit_installation_value(&value)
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
    pub const fn roster(&self) -> &RosterSpec {
        &self.roster
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StoredInstallationSpec(Value);

impl StoredInstallationSpec {
    #[must_use]
    pub const fn from_value(value: Value) -> Self {
        Self(value)
    }

    pub fn from_json_str(raw: &str) -> Result<Self, Vec<SpecProblem>> {
        let value = parse_strict_json(raw).map_err(|err| {
            vec![SpecProblem::new(
                "",
                err.to_string(),
                SpecProblemKind::InvalidJson,
            )]
        })?;
        Ok(Self(value))
    }

    pub fn admit(self) -> Result<InstallationSpec, Vec<SpecProblem>> {
        admit_installation_value(&self.0)
    }
}
