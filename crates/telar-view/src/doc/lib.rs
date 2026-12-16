use super::view::ViewDoc;
use serde::Serialize;
use serde_json::{Number, Value};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{BoundUsage, NextStep};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaseDoc {
    pub format: &'static str,
    pub case: String,
    pub protocol: String,
    pub state: String,
    pub phase: &'static str,
    pub cancelled: Option<Cancelled>,
    pub state_since: String,
    pub opened_at: String,
    pub parent: Option<String>,
    pub title: String,
    pub title_source: &'static str,
    pub status: Option<CaseStatusDoc>,
    pub waiting_on: Vec<Waiting>,
    pub next_steps: Vec<NextStepDoc>,
    pub cost: CostDoc,
    pub links: Vec<Link>,
    pub time: Vec<StateTime>,
    pub repeated: Vec<Repeat>,
    pub children: Vec<Child>,
    pub spec: SpecDoc,
    pub fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<ViewDoc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<BTreeMap<String, Value>>,
}

impl CaseDoc {
    pub const FORMAT: &'static str = "telar.case/1";
    pub const JSON_ONLY: &'static [&'static str] = &[
        "/format",
        "/phase",
        "/cancelled/at",
        "/children/*/phase",
        "/titleSource",
        "/status/kind",
        "/status/roles/*",
        "/nextSteps/*/blockedByBound",
        "/nextSteps/*/needs/*/advisory",
        "/cost/known",
        "/cost/turns",
        "/cost/unknownTurns",
        "/cost/sharedTurns",
        "/links/*/kind",
        "/links/*/advisory",
        "/time/*/from",
        "/time/*/current",
        "/spec/moves/*/from",
        "/spec/moves/*/to",
        "/spec/moves/*/at",
    ];
    pub const LABELS: &'static [&'static str] = &[
        "status",
        "waiting on",
        "note",
        "next steps",
        "cost",
        "links",
        "time",
        "repeated",
        "children",
        "spec",
        "fields",
        "data",
        "stuck",
        "stuck on",
        "[gate broken]",
        "[advisory]",
        "thread",
        "last reply",
        "idle",
        "last step",
        "none",
        "opened",
        "under",
        "since",
        "owes",
        "cancelled",
        "was",
        "unseated",
        "needs",
        "blocked",
        "unknown",
        "shared",
        "runs",
        "move",
        "moves",
        "(",
        ")",
        ",",
        ":",
        "→",
        "·",
        "+",
        "×",
        "≥",
    ];
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaseStatusDoc {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seat: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reply: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NextStepDoc {
    pub step: String,
    pub to: String,
    pub blocked_by_bound: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bound: Option<BoundUsage>,
    pub needs: Vec<NextNeedDoc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NextNeedDoc {
    pub kind: String,
    pub detail: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub advisory: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guide: Option<String>,
}

impl From<&NextStep> for NextStepDoc {
    fn from(step: &NextStep) -> Self {
        Self {
            step: step.step.as_str().to_owned(),
            to: step.to.as_str().to_owned(),
            blocked_by_bound: step.blocked_by_bound,
            bound: step.bound,
            needs: step
                .needs
                .iter()
                .map(|n| NextNeedDoc {
                    kind: n.kind.to_owned(),
                    detail: n.detail.clone(),
                    status: n.status.as_str().to_owned(),
                    advisory: n.advisory,
                    guide: n.guide.clone(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CostDoc {
    pub known: bool,
    pub usd: Option<Number>,
    pub reason: Option<String>,
    pub turns: usize,
    pub unknown_turns: usize,
    pub shared_turns: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryDoc {
    pub format: &'static str,
    pub case: String,
    pub all: bool,
    pub hidden_seat_updates: usize,
    pub events: Vec<StoryEvent>,
}

impl StoryDoc {
    pub const FORMAT: &'static str = "telar.story/1";
    pub const JSON_ONLY: &'static [&'static str] = &[
        "/format",
        "/case",
        "/all",
        "/hiddenSeatUpdates",
        "/events/*/batch",
    ];
    pub const LABELS: &'static [&'static str] = &[
        "[",
        "]",
        "(",
        "seat update: --story --all)",
        "seat updates: --story --all)",
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoryEvent {
    pub batch: String,
    pub at: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub guards: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Waiting {
    pub role: String,
    pub seat: Option<String>,
    pub shape: String,
    pub since: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Link {
    pub check: String,
    pub kind: String,
    pub id: Option<String>,
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub advisory: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateTime {
    pub state: String,
    pub from: String,
    pub duration_ms: i64,
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Repeat {
    pub step: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Child {
    pub case: String,
    pub protocol: String,
    pub state: String,
    pub phase: &'static str,
    pub waiting: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cancelled {
    pub at: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpecDoc {
    pub version: String,
    pub moves: Vec<SpecMove>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpecMove {
    pub from: String,
    pub to: String,
    pub at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CasesScope {
    Single,
    Multi,
}

impl CasesScope {
    #[must_use]
    pub const fn is_multi(self) -> bool {
        matches!(self, Self::Multi)
    }
}

impl Serialize for CasesScope {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(self.is_multi())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CasesDoc {
    pub format: &'static str,
    pub instance: Option<String>,
    pub multi_instance: CasesScope,
    pub instances: Vec<InstanceCount>,
    pub total: usize,
    pub shown: usize,
    pub flat: bool,
    pub rows: Vec<CasesRow>,
    pub folded: Vec<FoldedChildren>,
    pub overflow: Option<OverflowMarker>,
    pub wide_command: String,
    pub skipped: Vec<SkippedInstance>,
    #[serde(skip)]
    pub known_fields: BTreeSet<String>,
}

impl CasesDoc {
    pub const FORMAT: &'static str = "telar.cases/1";
    pub const JSON_ONLY: &'static [&'static str] = &[
        "/format",
        "/instance",
        "/multiInstance",
        "/total",
        "/shown",
        "/flat",
        "/rows/*/instance",
        "/rows/*/protocol",
        "/rows/*/phase",
        "/rows/*/parent",
        "/rows/*/depth",
        "/rows/*/openedAt",
        "/rows/*/stateSince",
        "/rows/*/cost/known",
        "/rows/*/cost/usd",
        "/rows/*/cost/reason",
        "/rows/*/cost/turns",
        "/rows/*/cost/unknownTurns",
        "/rows/*/cost/sharedTurns",
        "/rows/*/gateBroken",
        "/folded/*/parent",
        "/overflow/hidden",
        "/wideCommand",
    ];
    pub const LABELS: &'static [&'static str] = &[
        "INSTANCE",
        "CASE",
        "PROTOCOL",
        "STATE",
        "PHASE",
        "PARENT",
        "DEPTH",
        "OPENED",
        "STATE SINCE",
        "AGE",
        "WAITS ON",
        "TITLE",
        "COST",
        "-",
        "/",
        "·",
        "idle",
        "last step",
        "ago",
        "was",
        "reason:",
        "├",
        "└",
        "│",
        "closed",
        "(",
        ")",
        ",",
        ";",
        "\\",
        "…",
        "hidden at",
        "columns:",
        "titles cut",
        "No matching cases.",
        "Skipped:",
        "unknown",
        "≥",
        "[gate broken]",
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstanceCount {
    pub instance: String,
    pub count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum RowIdle {
    #[default]
    Active,
    Idle,
}

impl RowIdle {
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CasesRow {
    pub instance: String,
    pub case: String,
    pub protocol: String,
    pub state: String,
    pub phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled: Option<Cancelled>,
    pub parent: Option<String>,
    pub depth: usize,
    pub opened_at: String,
    pub state_since: String,
    pub age_ms: i64,
    pub waiting_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing: Option<String>,
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub gate_broken: bool,
    #[serde(skip)]
    pub idle: RowIdle,
    pub title: String,
    pub cost: CostDoc,
    pub data: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoldedChildren {
    pub parent: String,
    pub protocol: String,
    pub count: usize,
    pub states: BTreeMap<String, usize>,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverflowMarker {
    pub hidden: usize,
    pub summary: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedInstance {
    pub instance: String,
    pub reason: String,
}
