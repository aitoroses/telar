use serde::Serialize;
use serde_json::{Number, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaseDoc {
    pub format: &'static str,
    pub case: String,
    pub protocol: String,
    pub state: String,
    pub state_since: String,
    pub opened_at: String,
    pub parent: Option<String>,
    pub title: String,
    pub title_source: &'static str,
    pub waiting_on: Vec<Waiting>,
    pub next_steps: Vec<NextStepDoc>,
    pub cost: CostDoc,
    pub links: Vec<Link>,
    pub time: Vec<StateTime>,
    pub repeated: Vec<Repeat>,
    pub children: Vec<Child>,
    pub spec: SpecDoc,
    pub fields: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<BTreeMap<String, Value>>,
}

impl CaseDoc {
    pub const FORMAT: &'static str = "telar.case/1";
    pub const JSON_ONLY: &'static [&'static str] = &[
        "/format",
        "/titleSource",
        "/nextSteps/*/blockedByBound",
        "/cost/known",
        "/cost/turns",
        "/cost/unknownTurns",
        "/cost/sharedTurns",
        "/time/*/from",
        "/time/*/current",
    ];
    pub const LABELS: &'static [&'static str] = &[
        "waiting on",
        "next steps",
        "cost",
        "links",
        "time",
        "repeated",
        "children",
        "spec",
        "fields",
        "data",
        "nobody owes a debt",
        "none",
        "opened",
        "under",
        "since",
        "owes",
        "unseated",
        "needs",
        "blocked",
        "unknown",
        "shared",
        "moved from",
        "to",
        "at",
        "→",
        "·",
        "+",
        "×",
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NextStepDoc {
    pub step: String,
    pub to: String,
    pub blocked_by_bound: bool,
    pub needs: Vec<NextNeedDoc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NextNeedDoc {
    pub kind: String,
    pub detail: String,
    pub status: String,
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
    pub waiting: Option<String>,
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
