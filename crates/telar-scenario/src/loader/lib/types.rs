use core::fmt::{self, Display, Formatter};
use serde_json::Value;
use std::collections::BTreeMap;
use telar_core::case::{CasePhase, CheckOutcome, RoleAvailability};
use telar_core::protocol::{
    ActionId, Audience, CheckId, DataMap, ExactJson, InstallationSpec, MessageKindName,
    NamespacedName, NonEmptyString, ProtocolName, RoleName, StateName,
};
use telar_core::seat::SeatLabels;
use telar_core::trail::Evidence;
use telar_core::world::{HttpMethod, NetworkScheme, TimestampMs};
use telar_std::host::{RunnerReport, SourceInstance};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationIssue {
    pub path: String,
    pub message: String,
    pub code: Option<&'static str>,
}

impl ValidationIssue {
    #[must_use]
    pub fn new(path: &str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            message: message.into(),
            code: None,
        }
    }

    #[must_use]
    pub fn coded(path: &str, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code: Some(code),
            ..Self::new(path, message)
        }
    }
}

impl Display for ValidationIssue {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self.code {
            Some(code) => write!(f, "{} [{code}]: {}", self.path, self.message),
            None => write!(f, "{}: {}", self.path, self.message),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedNotice {
    pub path: String,
    pub feature: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptedSeatReply {
    pub on_case: Option<String>,
    pub on_shape: Option<String>,
    pub payload: DataMap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkStub {
    pub scheme: Option<NetworkScheme>,
    pub authority: Option<String>,
    pub method: HttpMethod,
    pub path: String,
    pub status: u16,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioWorld {
    pub clock_start: TimestampMs,
    pub seats: BTreeMap<RoleName, Vec<ScriptedSeatReply>>,
    pub actions: BTreeMap<ActionId, ActionStub>,
    pub network: Vec<NetworkStub>,
    pub process: Option<Vec<ProcessStub>>,
    pub unsupported_fields: Vec<UnsupportedNotice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessStub {
    pub executable: String,
    pub args: Option<Vec<String>>,
    pub stdin: Option<String>,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionStub {
    pub returns: Option<ExactJson>,
    pub returns_sequence: Vec<ExactJson>,
    pub by_args: Vec<(Value, ExactJson)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoadedScenario {
    pub id: String,
    pub title: String,
    pub stories: Vec<String>,
    pub spec: InstallationSpec,
    pub config: Option<Value>,
    pub world: ScenarioWorld,
    pub steps: Vec<ScenarioStep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepBind {
    Case {
        protocol: ProtocolName,
        parent: Option<String>,
        for_role: Option<RoleName>,
        scope: Option<NonEmptyString>,
        index: i64,
    },
    Seat {
        role: RoleName,
        case: Option<String>,
        scope: Option<NonEmptyString>,
        index: i64,
    },
    Message {
        kind: MessageKindName,
        case: Option<String>,
        index: i64,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioStep {
    pub note: Option<String>,
    pub input: ScenarioInput,
    pub binds: BTreeMap<String, StepBind>,
    pub expect: Option<StepExpect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScenarioSeatBinding {
    Case {
        case_alias: String,
    },
    All,
    Field {
        field: NonEmptyString,
        value: NonEmptyString,
    },
    Ancestor {
        protocol: ProtocolName,
        case_alias: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScenarioWaitTarget {
    Case { case_alias: String },
    Check { check: CheckId, args: DataMap },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScenarioInput {
    Open {
        protocol: ProtocolName,
        parent: Option<String>,
        for_role: Option<RoleName>,
        scope: Option<NonEmptyString>,
        data: DataMap,
        alias: Option<String>,
    },
    BindSeat {
        role: RoleName,
        binding: ScenarioSeatBinding,
        labels: SeatLabels,
        alias: String,
    },
    CloseSeat {
        seat_alias: String,
    },
    RunnerReport {
        seat_alias: String,
        report: RunnerReport,
    },
    RoleAvailability {
        role: RoleName,
        available: RoleAvailability,
        reason: Option<NonEmptyString>,
    },
    Answer {
        case_alias: String,
        seat_alias: String,
        message_alias: Option<String>,
        payload: DataMap,
    },
    Read {
        seat_alias: String,
        message_alias: String,
    },
    Message {
        case_alias: String,
        seat_alias: String,
        to_role: RoleName,
        message_kind: MessageKindName,
        payload: DataMap,
    },
    CheckEvent {
        check: CheckId,
        args: DataMap,
        outcome: CheckOutcome,
        hint: Option<String>,
        evidence: Option<Evidence>,
    },
    ClockAt(TimestampMs),
    ClockAdvanceMs(u64),
    Cancel {
        case_alias: String,
        reason: String,
    },
    Wait {
        case_alias: String,
        seat_alias: String,
        targets: Vec<ScenarioWaitTarget>,
        reason: Option<NonEmptyString>,
    },
    Withdraw {
        case_alias: String,
        seat_alias: String,
        reason: Option<NonEmptyString>,
    },
    Adopt {
        spec: Box<InstallationSpec>,
    },
    SourcePoll {
        instance: Box<SourceInstance>,
    },
    Extension {
        kind: NamespacedName,
        payload: Value,
    },
    Unsupported {
        kind: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldProblemExpect {
    pub path: String,
    pub code: String,
    pub fix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultExpect {
    pub ok: Option<bool>,
    pub code: Option<String>,
    pub reason_contains: Option<String>,
    pub fields: Option<Vec<FieldProblemExpect>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrailScope {
    Step,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountExpect {
    pub matcher: Value,
    pub equals: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrailExpect {
    pub scope: TrailScope,
    pub contains: Vec<Value>,
    pub sequence: Vec<Value>,
    pub counts: Vec<CountExpect>,
    pub absent: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitedCheckExpect {
    pub check: String,
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldExpect {
    pub awaited_checks: Option<Vec<AwaitedCheckExpect>>,
    pub has_calls: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionFieldExpect {
    pub path: String,
    pub description: Option<String>,
    pub kind: Option<String>,
    pub required: Option<bool>,
    pub audience: Option<Audience>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionsExpect {
    pub fields: Vec<InstructionFieldExpect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebtExpect {
    pub message: Option<String>,
    pub shape: String,
    pub scope: Option<String>,
    pub variants: Option<Vec<String>>,
    pub reason: Option<String>,
    pub instructions: Option<InstructionsExpect>,
}

pub type RoleDebts = BTreeMap<RoleName, Vec<DebtExpect>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatDebtExpect {
    pub case_alias: String,
    pub shape: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewExpect {
    pub visible_cases: Option<Vec<String>>,
    pub hidden_cases: Option<Vec<String>>,
    pub case_data: BTreeMap<String, Value>,
    pub guides: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepExpect {
    pub result: Option<ResultExpect>,
    pub states: BTreeMap<String, StateName>,
    pub phases: BTreeMap<String, CasePhase>,
    pub data: BTreeMap<String, Value>,
    pub debts: BTreeMap<String, RoleDebts>,
    pub seat_debts: BTreeMap<String, Vec<SeatDebtExpect>>,
    pub views: BTreeMap<String, ViewExpect>,
    pub trail: Option<TrailExpect>,
    pub world: Option<WorldExpect>,
    pub extensions: BTreeMap<NamespacedName, Value>,
    pub unsupported_fields: Vec<&'static str>,
}
