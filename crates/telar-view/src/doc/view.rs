use super::lib::SkippedInstance;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScalarColumnRole {
    Id,
    Fact,
    Case,
    Title,
    Text,
    State,
    Role,
    Enum,
    Time,
    Duration,
    Money,
    Count,
    Ratio,
    Link,
    Refs,
    Json,
}

impl ScalarColumnRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Id => "id",
            Self::Fact => "fact",
            Self::Case => "case",
            Self::Title => "title",
            Self::Text => "text",
            Self::State => "state",
            Self::Role => "role",
            Self::Enum => "enum",
            Self::Time => "time",
            Self::Duration => "duration",
            Self::Money => "money",
            Self::Count => "count",
            Self::Ratio => "ratio",
            Self::Link => "link",
            Self::Refs => "refs",
            Self::Json => "json",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ColumnRole {
    Scalar(ScalarColumnRole),
    Relation { fact: String },
}

impl ColumnRole {
    #[must_use]
    pub const fn is_json(&self) -> bool {
        matches!(self, Self::Scalar(ScalarColumnRole::Json))
    }

    #[must_use]
    pub const fn is_text(&self) -> bool {
        matches!(self, Self::Scalar(ScalarColumnRole::Text))
    }

    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Scalar(role) => role.as_str().to_owned(),
            Self::Relation { fact } => format!("fact:{fact}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ViewCompletes {
    Kind(String),
    Values(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewArgMeta {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completes: Option<ViewCompletes>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewMeta {
    pub name: String,
    pub summary: String,
    #[serde(default)]
    pub args: Vec<ViewArgMeta>,
    pub columns: BTreeMap<String, ColumnRole>,
    pub show: Vec<String>,
    #[serde(default, rename = "match")]
    pub match_cols: Vec<String>,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
    #[serde(default)]
    pub next: Vec<String>,
    #[serde(default)]
    pub examples: Vec<String>,
}

const fn default_limit() -> usize {
    50
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewDoc {
    pub format: &'static str,
    pub view: String,
    pub args: BTreeMap<String, String>,
    pub count: usize,
    pub total: usize,
    pub limit: usize,
    pub columns: BTreeMap<String, ColumnRole>,
    pub show: Vec<String>,
    pub rows: Vec<Map<String, Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub empty: Option<String>,
    pub next: Vec<String>,
    pub skipped: Vec<SkippedInstance>,
    #[serde(skip)]
    pub positional_args: Vec<String>,
}

impl ViewDoc {
    pub const FORMAT: &'static str = "telar.view/1";
    pub const LABELS: &'static [&'static str] = &[
        ":",
        "of",
        "no rows",
        "…",
        "showing",
        "--limit 0",
        "hidden:",
        "next:",
        "Skipped:",
        ",",
        "(",
        ")",
        "--fields",
        "(text)",
        "(refs)",
        "(json-only)",
        "-",
    ];

    #[must_use]
    pub fn cmd_with_options(&self, options: &[&str]) -> String {
        if !self.positional_args.is_empty() || self.args.is_empty() {
            return format_view_cmd(&self.view, options, &self.positional_args);
        }
        let fallback: Vec<String> = self.args.values().cloned().collect();
        format_view_cmd(&self.view, options, &fallback)
    }

    #[must_use]
    pub fn escape_cmd(&self) -> String {
        self.cmd_with_options(&["--json"])
    }
}

#[must_use]
pub fn format_view_cmd(view: &str, options: &[&str], positional_args: &[String]) -> String {
    let mut out = format!("telar query {view}");
    let needs_terminator = positional_args.iter().any(|arg| arg.starts_with('-'));
    if needs_terminator {
        for opt in options {
            out.push(' ');
            out.push_str(&format_arg(opt));
        }
        out.push_str(" --");
        for arg in positional_args {
            out.push(' ');
            out.push_str(&format_arg(arg));
        }
    } else {
        for arg in positional_args {
            out.push(' ');
            out.push_str(&format_arg(arg));
        }
        for opt in options {
            out.push(' ');
            out.push_str(&format_arg(opt));
        }
    }
    out
}

fn format_arg(raw: &str) -> String {
    let safe = !raw.is_empty()
        && raw.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'@' | b'+' | b',')
        });
    if safe {
        raw.to_owned()
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}
