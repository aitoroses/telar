use serde::Serialize;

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
    pub links: Vec<Link>,
    pub time: Vec<StateTime>,
    pub repeated: Vec<Repeat>,
    pub children: Vec<Child>,
    pub spec: SpecDoc,
    pub fields: Vec<String>,
}

impl CaseDoc {
    pub const FORMAT: &'static str = "telar.case/1";
    pub const JSON_ONLY: &'static [&'static str] =
        &["/format", "/titleSource", "/time/*/from", "/time/*/current"];
    pub const LABELS: &'static [&'static str] = &[
        "waiting on",
        "links",
        "time",
        "repeated",
        "children",
        "spec",
        "fields",
        "nobody owes a debt",
        "none",
        "opened",
        "under",
        "since",
        "owes",
        "unseated",
        "moved from",
        "to",
        "at",
        "·",
        "+",
        "×",
    ];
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
