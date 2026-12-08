use crate::doc::CaseDoc;
use crate::layout::Layout;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use telar_core::world::TimestampMs;

const LABEL_WIDTH: usize = 13;
const HASH_LENS: [usize; 2] = [40, 64];
const SHORT_HASH: usize = 12;
const SUFFIXES: [&str; 2] = ["+", "×"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Plain,
    Label,
    Id,
    State,
    Dim,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
    pub link: Option<String>,
    pub source: Option<String>,
}

pub type Line = Vec<Span>;

impl Span {
    fn label(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            style: Style::Label,
            link: None,
            source: None,
        }
    }

    fn gap(width: usize) -> Self {
        Self {
            text: " ".repeat(width.max(1)),
            style: Style::Plain,
            link: None,
            source: None,
        }
    }
}

pub fn json<T: Serialize>(doc: &T) -> serde_json::Result<String> {
    serde_json::to_string(doc)
}

#[must_use]
pub fn shown(pointer: &str, value: &Value, now: TimestampMs) -> String {
    match value {
        Value::String(text) => shown_text(text, now),
        Value::Number(_) if pointer.ends_with("/durationMs") => {
            i64::deserialize(value).map_or_else(|_| value.to_string(), duration)
        }
        Value::Null => String::from("-"),
        Value::Number(_) | Value::Bool(_) | Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

fn shown_text(text: &str, now: TimestampMs) -> String {
    if HASH_LENS.contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return text.chars().take(SHORT_HASH).collect();
    }
    match text.parse::<Timestamp>() {
        Ok(at) if text.ends_with('Z') => ago(TimestampMs::new(at.as_millisecond()), now),
        Ok(_) | Err(_) => text.to_owned(),
    }
}

#[must_use]
pub fn ago(at: TimestampMs, now: TimestampMs) -> String {
    format!("{} ago", duration(now.as_i64().saturating_sub(at.as_i64())))
}

#[must_use]
pub fn duration(ms: i64) -> String {
    let secs = SignedDuration::from_millis(ms.max(0)).as_secs();
    let (mins, s) = (secs / 60, secs % 60);
    let (hours, m) = (mins / 60, mins % 60);
    let (days, h) = (hours / 24, hours % 24);
    match (days, hours, mins) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, _) if s == 0 => format!("{m}m"),
        (0, 0, _) => format!("{m}m{s:02}"),
        (0, _, _) => format!("{h}h{m:02}m"),
        _ => format!("{days}d{h}h"),
    }
}

#[must_use]
pub fn plain(lines: &[Line]) -> String {
    lines.iter().fold(String::new(), |mut out, line| {
        let text: String = line.iter().map(|span| span.text.as_str()).collect();
        out.push_str(text.trim_end());
        out.push('\n');
        out
    })
}

struct Writer<'a> {
    doc: &'a Value,
    now: TimestampMs,
    label: String,
    lines: Vec<Line>,
}

impl Writer<'_> {
    fn value(&self, pointer: &str, style: Style) -> Span {
        let found = self.doc.pointer(pointer).unwrap_or(&Value::Null);
        Span {
            text: shown(pointer, found, self.now),
            style,
            link: None,
            source: Some(pointer.to_owned()),
        }
    }

    fn row(&mut self, label: &str, spans: Line) {
        let head = if self.label == label {
            vec![Span::gap(LABEL_WIDTH)]
        } else {
            vec![
                Span::label(label),
                Span::gap(LABEL_WIDTH.saturating_sub(label.len())),
            ]
        };
        label.clone_into(&mut self.label);
        self.lines
            .push(head.into_iter().chain(spaced(spans)).collect());
    }

    fn items(&self, pointer: &str) -> usize {
        self.doc
            .pointer(pointer)
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    }
}

fn spaced(spans: Line) -> impl Iterator<Item = Span> {
    spans.into_iter().enumerate().flat_map(|(index, span)| {
        let joined = index == 0 || SUFFIXES.contains(&span.text.as_str());
        (!joined).then(|| Span::gap(1)).into_iter().chain([span])
    })
}

pub fn case(doc: &CaseDoc, layout: &Layout) -> serde_json::Result<Vec<Line>> {
    let value = serde_json::to_value(doc)?;
    let mut w = Writer {
        doc: &value,
        now: layout.now,
        label: String::new(),
        lines: Vec::new(),
    };
    head(&mut w);
    waiting(&mut w);
    links(&mut w);
    time(&mut w);
    repeated(&mut w);
    children(&mut w);
    spec(&mut w);
    fields(&mut w);
    Ok(w.lines)
}

fn head(w: &mut Writer<'_>) {
    let mut first = vec![
        w.value("/case", Style::Id),
        w.value("/protocol", Style::Plain),
        w.value("/state", Style::State),
        Span::label("since"),
        w.value("/stateSince", Style::Dim),
        Span::label("·"),
        Span::label("opened"),
        w.value("/openedAt", Style::Dim),
    ];
    if w.doc.get("parent").is_some_and(|p| !p.is_null()) {
        first.extend([Span::label("under"), w.value("/parent", Style::Id)]);
    }
    w.lines.push(spaced(first).collect());
    let title = vec![w.value("/title", Style::Plain)];
    w.lines.push(title);
}

fn waiting(w: &mut Writer<'_>) {
    let count = w.items("/waitingOn");
    if count == 0 {
        w.row("waiting on", vec![Span::label("nobody owes a debt")]);
    }
    for index in 0..count {
        let at = |field: &str| format!("/waitingOn/{index}/{field}");
        let seated = w.doc.pointer(&at("seat")).is_some_and(|s| !s.is_null());
        let seat = if seated {
            w.value(&at("seat"), Style::Id)
        } else {
            Span::label("unseated")
        };
        let spans = vec![
            w.value(&at("role"), Style::Plain),
            seat,
            Span::label("owes"),
            w.value(&at("shape"), Style::Plain),
            Span::label("since"),
            w.value(&at("since"), Style::Dim),
        ];
        w.row("waiting on", spans);
    }
}

fn links(w: &mut Writer<'_>) {
    for index in 0..w.items("/links") {
        let at = |field: &str| format!("/links/{index}/{field}");
        let mut spans = vec![
            w.value(&at("check"), Style::Plain),
            w.value(&at("kind"), Style::Plain),
        ];
        for field in ["id", "url"] {
            if w.doc.pointer(&at(field)).is_some_and(|v| !v.is_null()) {
                let mut span = w.value(&at(field), Style::Id);
                span.link = (field == "url").then(|| span.text.clone());
                spans.push(span);
            }
        }
        w.row("links", spans);
    }
}

fn time(w: &mut Writer<'_>) {
    let mut spans = Vec::new();
    for index in 0..w.items("/time") {
        spans.push(w.value(&format!("/time/{index}/state"), Style::State));
        spans.push(w.value(&format!("/time/{index}/durationMs"), Style::Dim));
        if w.doc.pointer(&format!("/time/{index}/current")) == Some(&Value::Bool(true)) {
            spans.push(Span::label("+"));
        }
    }
    w.row("time", spans);
}

fn repeated(w: &mut Writer<'_>) {
    let mut spans = Vec::new();
    for index in 0..w.items("/repeated") {
        spans.push(w.value(&format!("/repeated/{index}/step"), Style::Plain));
        spans.push(w.value(&format!("/repeated/{index}/count"), Style::Plain));
        spans.push(Span::label("×"));
    }
    if !spans.is_empty() {
        w.row("repeated", spans);
    }
}

fn children(w: &mut Writer<'_>) {
    let count = w.items("/children");
    if count == 0 {
        w.row("children", vec![Span::label("none")]);
    }
    for index in 0..count {
        let at = |field: &str| format!("/children/{index}/{field}");
        let mut spans = vec![
            w.value(&at("case"), Style::Id),
            w.value(&at("protocol"), Style::Plain),
            w.value(&at("state"), Style::State),
        ];
        if w.doc.pointer(&at("waiting")).is_some_and(|v| !v.is_null()) {
            spans.push(w.value(&at("waiting"), Style::Plain));
        }
        w.row("children", spans);
    }
}

fn spec(w: &mut Writer<'_>) {
    let mut spans = vec![w.value("/spec/version", Style::Id)];
    for index in 0..w.items("/spec/moves") {
        let at = |field: &str| format!("/spec/moves/{index}/{field}");
        spans.extend([
            Span::label("moved from"),
            w.value(&at("from"), Style::Id),
            Span::label("to"),
            w.value(&at("to"), Style::Id),
            Span::label("at"),
            w.value(&at("at"), Style::Dim),
        ]);
    }
    w.row("spec", spans);
}

fn fields(w: &mut Writer<'_>) {
    let count = w.items("/fields");
    let spans = if count == 0 {
        vec![Span::label("none")]
    } else {
        (0..count)
            .map(|index| w.value(&format!("/fields/{index}"), Style::Plain))
            .collect()
    };
    w.row("fields", spans);
}
