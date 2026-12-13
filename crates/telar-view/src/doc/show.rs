use super::lib::Child;
use super::view::ViewDoc;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowDoc {
    pub format: &'static str,
    pub instance: String,
    pub digest: String,
    pub seat: ShowSeatDoc,
    pub debts: Vec<ShowDebtDoc>,
    pub waiting: Vec<ShowWaitingDoc>,
    pub optional_steps: Vec<ShowOptionalStepDoc>,
    pub unread: Vec<ShowMessageDoc>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<ShowReplyDoc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guide: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cases: Option<Vec<ShowCaseDoc>>,
}

impl ShowDoc {
    pub const FORMAT: &'static str = "telar.show/2";
    pub const EMPTY_OMITTED: &'static [&'static str] = &["replies"];
    pub const JSON_ONLY: &'static [&'static str] = &[
        "/format",
        "/digest",
        "/seat/binding/kind",
        "/seat/phase",
        "/seat/guideBytes",
        "/debts/*/protocol",
        "/debts/*/role",
        "/debts/*/waiting",
        "/debts/*/fields/*/escapeCommand",
        "/debts/*/guideBytes",
        "/debts/*/children/*/phase",
        "/waiting/*/protocol",
        "/waiting/*/state",
        "/waiting/*/stuck",
        "/optionalSteps/*/protocol",
        "/optionalSteps/*/state",
        "/optionalSteps/*/to",
        "/unread/*/delivery",
        "/unread/*/read",
        "/unread/*/ack",
        "/cases/*/phase",
        "/cases/*/parent",
    ];
    pub const LABELS: &'static [&'static str] = &[
        "you",
        "your turn",
        "stuck",
        "waiting (do nothing; you will be woken)",
        "you can also",
        "owe",
        "optional",
        "unread",
        "reply",
        "to",
        "question",
        "telar read",
        "children",
        "answer",
        "guide",
        "cases",
        "fields",
        "on",
        "in",
        "all",
        "since",
        "was",
        "message",
        "label",
        "=",
        "|",
        "·",
        "(",
        ")",
        ",",
        ":",
        "nothing waits on",
        "telar show --full",
        "telar show --json",
        "/",
        "omitted:",
        "sections",
        "bytes",
        "…",
        "optional steps",
        "more optional steps:",
        "more stuck cases:",
        "more waiting cases:",
        "[gate broken]",
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowWaitingDoc {
    pub case: String,
    pub protocol: String,
    pub state: String,
    pub title: String,
    pub missing: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stuck: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowSeatDoc {
    pub id: String,
    pub role: String,
    pub binding: ShowBindingDoc,
    pub labels: BTreeMap<String, String>,
    pub phase: String,
    pub guide_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowBindingDoc {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowSeatLabelDoc {
    pub key: String,
    pub values: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowBriefFieldDoc {
    pub name: String,
    pub value: Value,
    pub escape_command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowDebtDoc {
    pub case: String,
    pub protocol: String,
    pub state: String,
    pub state_since: String,
    pub title: String,
    pub role: String,
    pub shape: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variants: Option<Vec<String>>,
    pub waiting: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seat_label: Option<ShowSeatLabelDoc>,
    pub fields: Vec<ShowBriefFieldDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<ViewDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Child>,
    pub answer_fields: Vec<String>,
    pub command: String,
    pub dry_run_command: String,
    pub guide_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guide: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowOptionalStepDoc {
    pub role: String,
    pub case: String,
    pub protocol: String,
    pub state: String,
    pub step: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub what: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowMessageDoc {
    pub case: String,
    pub message: String,
    pub kind: String,
    pub ack: String,
    pub delivery: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub read: bool,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowReplyDoc {
    pub id: String,
    pub ask_id: String,
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowCaseDoc {
    pub case: String,
    pub protocol: String,
    pub state: String,
    pub phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub title: String,
}
