use serde::{Serialize, Serializer};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusDoc {
    pub format: &'static str,
    pub multi_instance: bool,
    pub instances: Vec<StatusInstanceDoc>,
    pub your_turn: Vec<StatusYourTurnDoc>,
    pub stuck: Vec<StatusStuckDoc>,
    pub running: Vec<StatusActionableDoc>,
    pub waiting: Vec<StatusWaitingDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub idle: Vec<StatusIdleDoc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<StatusSinceDoc>,
    pub next: Vec<String>,
    #[serde(skip)]
    pub selection: InstanceSelection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceSelection {
    Implicit,
    Explicit,
}

impl StatusDoc {
    #[must_use]
    pub const fn selected(mut self, instance: Option<&str>) -> Self {
        if instance.is_some() {
            self.selection = InstanceSelection::Explicit;
        }
        self
    }

    pub const FORMAT: &'static str = "telar.status/2";
    pub const JSON_ONLY: &'static [&'static str] = &[
        "/format",
        "/multiInstance",
        "/instances/*/lastPassAt",
        "/instances/*/unobservable/*/since",
        "/instances/*/checkErrors/*/fix",
        "/instances/*/seatKeyErrors/*/fix",
        "/instances/*/runnerErrors/*/sinceMs",
        "/instances/*/runnerErrors/*/nextRetryAtMs",
        "/instances/*/checks/*/ok",
        "/instances/*/disk/overBudget",
        "/instances/*/diskLowerBound/overBudget",
        "/instances/*/inbox/*/seat",
        "/instances/*/inbox/*/askedAtMs",
        "/yourTurn/*/case",
        "/yourTurn/*/instance",
        "/yourTurn/*/protocol",
        "/yourTurn/*/state",
        "/yourTurn/*/title",
        "/yourTurn/*/linkLabel",
        "/yourTurn/*/roles/*",
        "/yourTurn/*/sinceMs",
        "/yourTurn/*/ageMs",
        "/stuck/*/protocol",
        "/stuck/*/sinceMs",
        "/running/*/protocol",
        "/running/*/sinceMs",
        "/waiting/*/protocol",
        "/waiting/*/state",
        "/waiting/*/sinceMs",
        "/idle/*/protocol",
        "/idle/*/state",
        "/idle/*/sinceMs",
        "/since/cutoff",
    ];
    pub const LABELS: &'static [&'static str] = &[
        "host",
        "·",
        "(",
        ")",
        ",",
        ":",
        "/",
        "cli",
        "ago",
        "imports",
        "error",
        "hint",
        "check",
        "ok",
        "fail",
        "disk",
        "at least",
        "share",
        "state",
        "[incomplete]",
        "[over budget]",
        "unobservable",
        "check error",
        "seat error",
        "runner error",
        "failures",
        "pinned",
        "rotated",
        "rotations",
        "inbox",
        "held",
        "your turn",
        "stuck",
        "running",
        "waiting",
        "idle",
        "last step",
        "nothing",
        "last reply:",
        "since",
        "opened",
        "closed",
        "cancelled",
        "next:",
        "[gate broken]",
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusInstanceDoc {
    pub name: String,
    pub host: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telar_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<String>,
    pub last_pass_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_pass_age_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<StatusErrorDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unobservable: Vec<StatusUnobservableDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub check_errors: Vec<StatusCheckErrorDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seat_key_errors: Vec<StatusSeatKeyErrorDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runner_errors: Vec<StatusRunnerErrorDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned: Vec<StatusPinnedDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rotated_seats: Vec<StatusRotatedDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held_seats: Vec<StatusHeldDoc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checks: Option<Vec<StatusCheckDoc>>,
    #[serde(flatten)]
    pub disk: Option<StatusDiskDoc>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inbox: Vec<StatusInboxItemDoc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusInboxItemDoc {
    pub id: String,
    pub seat: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cases: Vec<String>,
    pub question: String,
    pub asked_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StatusDiskDoc {
    Disk(DiskUsageDoc),
    DiskLowerBound(DiskLowerBoundDoc),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskUsageDoc {
    pub total_bytes: u64,
    pub share_bytes: u64,
    pub state_bytes: u64,
    pub budget_bytes: u64,
    pub over_budget: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LowerBoundOverBudget {
    Proven,
    Unknown,
}

impl Serialize for LowerBoundOverBudget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Proven => serializer.serialize_bool(true),
            Self::Unknown => serializer.serialize_none(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskLowerBoundDoc {
    pub total_bytes_at_least: u64,
    pub share_bytes: u64,
    pub state_bytes_at_least: u64,
    pub budget_bytes: u64,
    pub over_budget: LowerBoundOverBudget,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusErrorDoc {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusUnobservableDoc {
    pub check: String,
    pub args: Value,
    pub why: String,
    pub since: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusCheckErrorDoc {
    pub check: String,
    pub args: Value,
    pub code: String,
    pub message: String,
    pub fix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusSeatKeyErrorDoc {
    pub role: String,
    pub case: String,
    pub code: String,
    pub message: String,
    pub fix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusRunnerErrorDoc {
    pub role: String,
    pub operation: String,
    pub code: String,
    pub message: String,
    pub consecutive_failures: u32,
    pub since_ms: i64,
    pub next_retry_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPinnedDoc {
    pub case: String,
    pub protocol: String,
    pub state: String,
    pub version: String,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusRotatedDoc {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case: Option<String>,
    pub rotations: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusHeldDoc {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case: Option<String>,
    pub surface: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusCheckDoc {
    pub name: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusYourTurnDoc {
    pub case: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    pub protocol: String,
    pub state: String,
    pub title: String,
    pub question: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_label: Option<String>,
    pub roles: Vec<String>,
    pub since_ms: i64,
    pub age_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusActionableDoc {
    pub case: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    pub protocol: String,
    pub state: String,
    pub title: String,
    pub roles: Vec<String>,
    pub since_ms: i64,
    pub age_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusStuckDoc {
    pub case: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    pub protocol: String,
    pub state: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reply: Option<String>,
    pub since_ms: i64,
    pub age_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusWaitingDoc {
    #[serde(skip)]
    pub targets: Vec<String>,
    pub case: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    pub protocol: String,
    pub state: String,
    pub title: String,
    pub missing: String,
    pub since_ms: i64,
    pub age_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusIdleDoc {
    pub case: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    pub protocol: String,
    pub state: String,
    pub title: String,
    pub since_ms: i64,
    pub age_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusSinceDoc {
    pub raw: String,
    pub cutoff: String,
    pub opened: usize,
    pub closed: usize,
    pub cancelled: usize,
}
