use serde_json::Value;
use std::collections::BTreeMap;
use telar_core::case::{CasePhase, CheckOutcome};
use telar_core::protocol::{
    CheckId, DataMap, InstallationSpec, NamespacedName, ProtocolName, StateName,
};
use telar_core::world::TimestampMs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationIssue {
    pub path: String,
    pub message: String,
}

impl ValidationIssue {
    #[must_use]
    pub fn new(path: &str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            message: message.into(),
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
pub struct ScenarioWorld {
    pub clock_start: TimestampMs,
    pub unsupported_fields: Vec<UnsupportedNotice>,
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
pub struct ScenarioStep {
    pub note: Option<String>,
    pub input: ScenarioInput,
    pub has_bind: bool,
    pub expect: Option<StepExpect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScenarioInput {
    Open {
        protocol: ProtocolName,
        data: DataMap,
        alias: Option<String>,
        unsupported_fields: Vec<&'static str>,
    },
    CheckEvent {
        check: CheckId,
        args: DataMap,
        outcome: CheckOutcome,
        hint: Option<String>,
    },
    ClockAt(TimestampMs),
    ClockAdvanceMs(u64),
    Cancel {
        case_alias: String,
        reason: String,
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
pub struct ResultExpect {
    pub ok: Option<bool>,
    pub code: Option<String>,
    pub reason_contains: Option<String>,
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
pub struct StepExpect {
    pub result: Option<ResultExpect>,
    pub states: BTreeMap<String, StateName>,
    pub phases: BTreeMap<String, CasePhase>,
    pub data: BTreeMap<String, Value>,
    pub trail: Option<TrailExpect>,
    pub world: Option<WorldExpect>,
    pub extensions: BTreeMap<NamespacedName, Value>,
    pub unsupported_fields: Vec<&'static str>,
}
