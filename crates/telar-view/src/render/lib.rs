use super::view as render_view;
use crate::doc::{CaseDoc, StateTime, StoryDoc};
use crate::layout::{Layout, Toggle};
use core::iter::once;
use core::mem;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use telar_core::case::CasePhase;
use telar_core::world::TimestampMs;

const LABEL_WIDTH: usize = 13;
const HASH_LENS: [usize; 2] = [40, 64];
const SHORT_HASH: usize = 12;
const SUFFIXES: [&str; 6] = ["+", "×", "]", ")", ",", ":"];
const KIB: u64 = 1_024;
const MIB: u64 = 1_048_576;
const GIB: u64 = 1_073_741_824;
const TIB: u64 = 1_099_511_627_776;
const BYTE_UNITS: &[(u64, &str)] = &[(TIB, "TiB"), (GIB, "GiB"), (MIB, "MiB"), (KIB, "KiB")];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field: String,
    pub suggestion: Option<String>,
}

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
    pub(super) fn label(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            style: Style::Label,
            link: None,
            source: None,
        }
    }

    pub(super) fn gap(width: usize) -> Self {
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

pub fn json_fields<T: Serialize>(
    doc: &T,
    fields: &[String],
    empty_omitted: &[&str],
) -> Result<String, FieldError> {
    let value = serde_json::to_value(doc).unwrap_or(Value::Null);
    let Some(obj) = value.as_object() else {
        return Ok(value.to_string());
    };
    validate_fields(obj, fields, empty_omitted)?;
    let mut picked = Map::new();
    for field in fields {
        if let Some(v) = obj.get(field) {
            picked.insert(field.clone(), v.clone());
        }
    }
    Ok(Value::Object(picked).to_string())
}

pub fn filter_lines(
    doc: &Value,
    lines: Vec<Line>,
    (fields, empty_omitted): (&[String], &[&str]),
) -> Result<Vec<Line>, FieldError> {
    if let Some(obj) = doc.as_object() {
        validate_fields(obj, fields, empty_omitted)?;
    }
    let prefixes: Vec<String> = fields.iter().map(|f| format!("/{f}")).collect();
    let keep = |line: &Line| line.iter().any(|span| span_matches(span, &prefixes));
    Ok(lines.into_iter().filter(keep).collect())
}

fn span_matches(span: &Span, prefixes: &[String]) -> bool {
    span.source.as_deref().is_some_and(|src| {
        prefixes.iter().any(|p| {
            src == p
                || src
                    .strip_prefix(p.as_str())
                    .is_some_and(|r| r.starts_with('/'))
        })
    })
}

fn validate_fields(
    obj: &Map<String, Value>,
    fields: &[String],
    empty_omitted: &[&str],
) -> Result<(), FieldError> {
    for field in fields {
        if !obj.contains_key(field) && !empty_omitted.contains(&field.as_str()) {
            let known = obj.keys().map(String::as_str);
            let suggestion = suggest(field, known.chain(empty_omitted.iter().copied()));
            return Err(FieldError {
                field: field.clone(),
                suggestion,
            });
        }
    }
    Ok(())
}

#[must_use]
pub fn suggest<'a>(needle: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let low = needle.to_lowercase();
    candidates
        .into_iter()
        .filter_map(|cand| {
            let c_low = cand.to_lowercase();
            let dist = edit_distance(&low, &c_low);
            let close = dist <= 2 || c_low.starts_with(&low) || low.starts_with(&c_low);
            close.then_some((dist, cand))
        })
        .min_by_key(|(dist, cand)| (*dist, *cand))
        .map(|(_, cand)| cand.to_owned())
}

fn edit_distance(a: &str, b: &str) -> usize {
    let (ac, bc): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev2: Vec<usize> = vec![0; bc.len().saturating_add(1)];
    let mut prev: Vec<usize> = (0..=bc.len()).collect();
    let mut curr = vec![0; bc.len().saturating_add(1)];
    for (i, &ca) in ac.iter().enumerate() {
        if let Some(slot) = curr.first_mut() {
            *slot = i.saturating_add(1);
        }
        for (j, &cb) in bc.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let del = prev
                .get(j.saturating_add(1))
                .copied()
                .unwrap_or(0)
                .saturating_add(1);
            let ins = curr.get(j).copied().unwrap_or(0).saturating_add(1);
            let sub = prev.get(j).copied().unwrap_or(0).saturating_add(cost);
            let mut best = del.min(ins).min(sub);
            if i > 0
                && j > 0
                && ac.get(i.saturating_sub(1)) == Some(&cb)
                && bc.get(j.saturating_sub(1)) == Some(&ca)
            {
                let tr = prev2
                    .get(j.saturating_sub(1))
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(1);
                best = best.min(tr);
            }
            if let Some(slot) = curr.get_mut(j.saturating_add(1)) {
                *slot = best;
            }
        }
        mem::swap(&mut prev2, &mut prev);
        mem::swap(&mut prev, &mut curr);
    }
    prev.last().copied().unwrap_or(0)
}

#[must_use]
pub fn shown(pointer: &str, value: &Value, now: TimestampMs) -> String {
    if let Some(rest) = pointer.strip_prefix("/data/") {
        return shown_data_leaf(rest, value);
    }
    if let Some(state) = folded_state_key(pointer) {
        return format!("{value} {state}");
    }
    match value {
        Value::String(text) if pointer.starts_with("/events/") && pointer.ends_with("/at") => {
            clock_hm(text)
        }
        Value::String(text)
            if pointer == "/status/missing"
                || (pointer.starts_with("/rows/") && pointer.ends_with("/missing")) =>
        {
            strip_waiting_prefix(text).to_owned()
        }
        Value::String(text) => shown_text(text, now),
        Value::Number(_)
            if pointer.ends_with("/durationMs")
                || pointer.ends_with("/ageMs")
                || pointer.ends_with("/lastPassAgeMs") =>
        {
            i64::deserialize(value).map_or_else(|_| value.to_string(), duration)
        }
        Value::Number(_)
            if pointer.ends_with("/totalBytes")
                || pointer.ends_with("/shareBytes")
                || pointer.ends_with("/stateBytes")
                || pointer.ends_with("/budgetBytes") =>
        {
            u64::deserialize(value).map_or_else(|_| value.to_string(), format_bytes)
        }
        Value::Number(_)
            if pointer.ends_with("/totalBytesAtLeast")
                || pointer.ends_with("/stateBytesAtLeast") =>
        {
            u64::deserialize(value).map_or_else(|_| value.to_string(), format_exact_bytes)
        }
        Value::Number(num) if pointer.ends_with("/cost/usd") => num
            .as_f64()
            .map_or_else(|| value.to_string(), |v| format!("${v:.2}")),
        Value::Null => String::from("-"),
        Value::Number(_) | Value::Bool(_) | Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

fn strip_waiting_prefix(text: &str) -> &str {
    text.strip_prefix("waiting on ")
        .or_else(|| text.strip_prefix("waiting for "))
        .unwrap_or(text)
}

fn folded_state_key(pointer: &str) -> Option<String> {
    let rest = pointer.strip_prefix("/folded/")?;
    let (_, after) = rest.split_once("/states/")?;
    (!after.is_empty() && !after.contains('/')).then(|| after.replace("~1", "/").replace("~0", "~"))
}

fn shown_data_leaf(rest: &str, value: &Value) -> String {
    let path = rest
        .split('/')
        .map(|seg| seg.replace("~1", "/").replace("~0", "~"))
        .collect::<Vec<_>>()
        .join(".");
    let rendered = match value {
        Value::String(text) => text.clone(),
        Value::Null => String::from("-"),
        Value::Number(_) | Value::Bool(_) | Value::Array(_) | Value::Object(_) => value.to_string(),
    };
    format!("{path}: {rendered}")
}

fn clock_hm(text: &str) -> String {
    text.parse::<Timestamp>()
        .map_or_else(|_| text.to_owned(), |t| t.strftime("%H:%M").to_string())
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
pub fn format_exact_bytes(bytes: u64) -> String {
    format!("{bytes} B")
}

#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    if bytes < KIB {
        return format!("{bytes} B");
    }
    let val = u128::from(bytes);
    for (idx, &(unit, suffix)) in BYTE_UNITS.iter().enumerate() {
        if bytes >= unit {
            let u = u128::from(unit);
            let half = u.checked_div(2).unwrap_or(0);
            let scaled = val
                .saturating_mul(10)
                .saturating_add(half)
                .checked_div(u)
                .unwrap_or(0);
            if scaled >= 10_240
                && let Some(prev_idx) = idx.checked_sub(1)
                && let Some(&(_, next_suffix)) = BYTE_UNITS.get(prev_idx)
            {
                return format!("1.0 {next_suffix}");
            }
            let whole = scaled / 10;
            let tenth = scaled % 10;
            return format!("{whole}.{tenth} {suffix}");
        }
    }
    format!("{bytes} B")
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
    links: Toggle,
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

    fn present(&self, pointer: &str) -> bool {
        self.doc.pointer(pointer).is_some_and(|v| !v.is_null())
    }

    fn items(&self, pointer: &str) -> usize {
        self.doc
            .pointer(pointer)
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    }
}

fn spaced(spans: Line) -> impl Iterator<Item = Span> {
    let mut prev_open = false;
    spans
        .into_iter()
        .enumerate()
        .flat_map(move |(index, span)| {
            let joined = index == 0 || prev_open || SUFFIXES.contains(&span.text.as_str());
            prev_open = span.text == "[" || span.text == "(";
            (!joined).then(|| Span::gap(1)).into_iter().chain([span])
        })
}

pub fn case(doc: &CaseDoc, layout: &Layout) -> serde_json::Result<Vec<Line>> {
    let value = serde_json::to_value(doc)?;
    let mut w = Writer {
        doc: &value,
        now: layout.now,
        links: layout.links,
        label: String::new(),
        lines: Vec::new(),
    };
    head(&mut w);
    waiting(&mut w);
    next_steps(&mut w);
    cost(&mut w);
    links(&mut w);
    time(&mut w, &doc.time);
    repeated(&mut w);
    children(&mut w);
    spec(&mut w);
    fields(&mut w);
    data(&mut w, &doc.fields);
    for (idx, section) in doc.sections.iter().enumerate() {
        w.lines.push(Vec::new());
        let sec_lines = render_view::view(section, layout);
        w.lines
            .extend(prefix_lines(sec_lines, &format!("/sections/{idx}")));
    }
    Ok(w.lines)
}

pub(super) fn prefix_lines(lines: Vec<Line>, prefix: &str) -> Vec<Line> {
    lines
        .into_iter()
        .map(|line| {
            line.into_iter()
                .map(|mut span| {
                    if let Some(src) = span.source {
                        span.source = Some(format!("{prefix}{src}"));
                    }
                    span
                })
                .collect()
        })
        .collect()
}

pub fn story(doc: &StoryDoc, layout: &Layout) -> serde_json::Result<Vec<Line>> {
    let value = serde_json::to_value(doc)?;
    let w = Writer {
        doc: &value,
        now: layout.now,
        links: layout.links,
        label: String::new(),
        lines: Vec::new(),
    };
    let mut lines = Vec::new();
    for i in 0..w.items("/events") {
        let mut spans = vec![
            w.value(&format!("/events/{i}/at"), Style::Dim),
            Span::gap(2),
            w.value(&format!("/events/{i}/summary"), Style::Plain),
        ];
        for j in 0..w.items(&format!("/events/{i}/guards")) {
            spans.extend([
                Span::gap(1),
                Span::label("["),
                w.value(&format!("/events/{i}/guards/{j}"), Style::Dim),
                Span::label("]"),
            ]);
        }
        lines.push(spans);
    }
    if doc.hidden_seat_updates > 0 {
        let suffix = if doc.hidden_seat_updates == 1 {
            "seat update: --story --all)"
        } else {
            "seat updates: --story --all)"
        };
        let tail = vec![
            Span::label("("),
            w.value("/hiddenSeatUpdates", Style::Dim),
            Span::label(suffix),
        ];
        lines.push(spaced(tail).collect());
    }
    Ok(lines)
}

fn head(w: &mut Writer<'_>) {
    let cancelled = is_cancelled(w, "/phase");
    let mut first = vec![
        w.value("/case", Style::Id),
        w.value("/protocol", Style::Plain),
    ];
    if cancelled {
        first.extend([
            w.value("/phase", Style::State),
            w.value("/stateSince", Style::Dim),
        ]);
        first.extend(was(w.value("/state", Style::State)));
    } else {
        first.extend([
            w.value("/state", Style::State),
            Span::label("since"),
            w.value("/stateSince", Style::Dim),
        ]);
    }
    first.extend([
        Span::label("·"),
        Span::label("opened"),
        w.value("/openedAt", Style::Dim),
    ]);
    if w.doc.get("parent").is_some_and(|p| !p.is_null()) {
        first.extend([Span::label("under"), w.value("/parent", Style::Id)]);
    }
    w.lines.push(spaced(first).collect());
    let title = vec![w.value("/title", Style::Plain)];
    w.lines.push(title);
    if cancelled {
        w.row(
            "cancelled",
            vec![w.value("/cancelled/reason", Style::Plain)],
        );
    }
}

fn is_cancelled(w: &Writer<'_>, phase: &str) -> bool {
    w.doc.pointer(phase).and_then(Value::as_str) == Some(CasePhase::Cancelled.as_str())
}

fn was(state: Span) -> [Span; 4] {
    [
        Span::label("("),
        Span::label("was"),
        state,
        Span::label(")"),
    ]
}

fn render_empty_waiting(w: &mut Writer<'_>, status_kind: Option<&str>) {
    match status_kind {
        Some("waiting") if w.present("/status/missing") => {
            w.row("waiting on", vec![w.value("/status/missing", Style::Plain)]);
            if w.present("/status/reason") {
                w.row("note", vec![w.value("/status/reason", Style::Dim)]);
            }
        }
        Some("stuck") => render_stuck_status(w, "waiting on"),
        Some("idle") => render_idle_status(w, "waiting on"),
        Some("running") => {
            let kind = w.value("/status/kind", Style::Plain);
            let roles = (0..w.items("/status/roles"))
                .map(|i| w.value(&format!("/status/roles/{i}"), Style::Plain));
            let spans = once(kind).chain(roles).collect();
            w.row("status", spans);
        }
        _ => w.row("waiting on", vec![Span::label("none")]),
    }
}

fn render_idle_status(w: &mut Writer<'_>, label: &str) {
    w.row(
        label,
        vec![
            Span::label("idle"),
            Span::label("·"),
            Span::label("last step"),
            w.value("/stateSince", Style::Dim),
        ],
    );
}

fn waiting(w: &mut Writer<'_>) {
    let count = w.items("/waitingOn");
    let status_kind = w.doc.pointer("/status/kind").and_then(Value::as_str);
    if count == 0 {
        render_empty_waiting(w, status_kind);
        return;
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
    match status_kind {
        Some("stuck") => render_stuck_status(w, "status"),
        Some("idle") => render_idle_status(w, "status"),
        _ => {}
    }
}

fn render_stuck_status(w: &mut Writer<'_>, label: &str) {
    let has_role = w.present("/status/role");
    let has_seat = w.present("/status/seat");
    let has_thread = w.present("/status/thread");
    let mut spans = vec![Span::label(if has_role || has_seat || has_thread {
        "stuck on"
    } else {
        "stuck"
    })];
    if has_role {
        spans.push(w.value("/status/role", Style::Plain));
    }
    if has_seat || has_thread {
        spans.push(Span::label("("));
        if has_seat {
            spans.push(w.value("/status/seat", Style::Id));
        }
        if has_seat && has_thread {
            spans.push(Span::label(","));
        }
        if has_thread {
            spans.push(Span::label("thread"));
            spans.push(w.value("/status/thread", Style::Id));
        }
        spans.push(Span::label(")"));
    }
    push_stuck_reason(w, &mut spans);
    w.row(label, spans);
    if w.present("/status/lastReply") {
        w.row(
            label,
            vec![
                Span::label("last reply"),
                Span::label(":"),
                w.value("/status/lastReply", Style::Dim),
            ],
        );
    }
}

fn push_stuck_reason(w: &Writer<'_>, spans: &mut Line) {
    let Some(reason) = w.doc.pointer("/status/reason").and_then(Value::as_str) else {
        return;
    };
    if reason.starts_with("gate broken") {
        spans.push(Span::label("[gate broken]"));
    }
    spans.push(Span::label(":"));
    spans.push(w.value("/status/reason", Style::Plain));
}

pub(super) fn is_http_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

fn links(w: &mut Writer<'_>) {
    for indices in group_link_indices(w) {
        let Some(&first) = indices.first() else {
            continue;
        };
        let primary = primary_link_index(w, &indices).unwrap_or(first);
        let mut spans = vec![w.value(&format!("/links/{primary}/check"), Style::Plain)];
        if let Some(res_idx) = latest_link_result_index(w, &indices) {
            spans.push(w.value(&format!("/links/{res_idx}/result"), Style::State));
        }
        if w.doc.pointer(&format!("/links/{primary}/advisory")) == Some(&Value::Bool(true)) {
            spans.push(Span::label("[advisory]"));
        }
        if indices.len() > 1 {
            spans.extend([
                Span::label("("),
                Span {
                    text: indices.len().to_string(),
                    style: Style::Dim,
                    link: None,
                    source: Some(format!("/links/{primary}")),
                },
                Span::label("runs"),
                Span::label(")"),
            ]);
        }
        push_primary_link(w, primary, &mut spans);
        w.row("links", spans);
    }
}

type LinkGroup = (String, Vec<usize>);

fn group_link_indices(w: &Writer<'_>) -> Vec<Vec<usize>> {
    let mut groups: Vec<LinkGroup> = Vec::new();
    for index in 0..w.items("/links") {
        let check = w
            .doc
            .pointer(&format!("/links/{index}/check"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if !check.starts_with("authorization ")
            && let Some((_, list)) = groups.iter_mut().find(|(c, _)| *c == check)
        {
            list.push(index);
        } else {
            groups.push((check, vec![index]));
        }
    }
    groups.into_iter().map(|(_, list)| list).collect()
}

fn primary_link_index(w: &Writer<'_>, indices: &[usize]) -> Option<usize> {
    indices
        .iter()
        .copied()
        .find(|&idx| {
            w.doc
                .pointer(&format!("/links/{idx}/url"))
                .and_then(Value::as_str)
                .is_some_and(is_http_url)
        })
        .or_else(|| indices.first().copied())
}

fn latest_link_result_index(w: &Writer<'_>, indices: &[usize]) -> Option<usize> {
    indices.iter().rev().copied().find(|&idx| {
        w.doc
            .pointer(&format!("/links/{idx}/result"))
            .is_some_and(|v| !v.is_null())
    })
}

fn push_primary_link(w: &Writer<'_>, primary: usize, spans: &mut Vec<Span>) {
    let at = |field: &str| format!("/links/{primary}/{field}");
    let has_id = w.doc.pointer(&at("id")).is_some_and(|v| !v.is_null());
    let target_url = w
        .doc
        .pointer(&at("url"))
        .and_then(Value::as_str)
        .filter(|u| is_http_url(u))
        .map(ToOwned::to_owned);
    if w.links == Toggle::On
        && let Some(url) = target_url
    {
        let mut span = w.value(&at(if has_id { "id" } else { "url" }), Style::Id);
        span.link = Some(url);
        spans.push(span);
    } else {
        push_plain_link_fields(w, &at, spans);
    }
}

fn push_plain_link_fields(w: &Writer<'_>, at: &impl Fn(&str) -> String, spans: &mut Vec<Span>) {
    for field in ["id", "url"] {
        if w.doc.pointer(&at(field)).is_some_and(|v| !v.is_null()) {
            spans.push(w.value(&at(field), Style::Id));
        }
    }
}

struct TimeGroup<'a> {
    state: &'a str,
    first: usize,
    visits: usize,
    total_ms: i64,
    current: bool,
}

fn group_time_visits(rows: &[StateTime]) -> Vec<TimeGroup<'_>> {
    let mut groups: Vec<TimeGroup<'_>> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if let Some(group) = groups.iter_mut().find(|g| g.state == row.state) {
            group.visits = group.visits.saturating_add(1);
            group.total_ms = group.total_ms.saturating_add(row.duration_ms);
            group.current |= row.current;
        } else {
            groups.push(TimeGroup {
                state: row.state.as_str(),
                first: index,
                visits: 1,
                total_ms: row.duration_ms,
                current: row.current,
            });
        }
    }
    groups
}

fn time(w: &mut Writer<'_>, rows: &[StateTime]) {
    let mut spans = Vec::new();
    for group in group_time_visits(rows) {
        spans.push(w.value(&format!("/time/{}/state", group.first), Style::State));
        if group.visits > 1 {
            spans.extend([
                Span {
                    text: group.visits.to_string(),
                    style: Style::Dim,
                    link: None,
                    source: Some(format!("/time/{}", group.first)),
                },
                Span::label("×"),
                Span {
                    text: duration(group.total_ms),
                    style: Style::Dim,
                    link: None,
                    source: Some(format!("/time/{}/durationMs", group.first)),
                },
            ]);
        } else {
            spans.push(w.value(&format!("/time/{}/durationMs", group.first), Style::Dim));
        }
        if group.current {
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
        ];
        if is_cancelled(w, &at("phase")) {
            spans.push(w.value(&at("phase"), Style::State));
            spans.extend(was(w.value(&at("state"), Style::State)));
        } else {
            spans.push(w.value(&at("state"), Style::State));
        }
        if w.doc.pointer(&at("waiting")).is_some_and(|v| !v.is_null()) {
            spans.push(w.value(&at("waiting"), Style::Plain));
        }
        w.row("children", spans);
    }
}

fn spec(w: &mut Writer<'_>) {
    let mut spans = vec![w.value("/spec/version", Style::Id)];
    let count = w.items("/spec/moves");
    if count > 0 {
        let unit = if count == 1 { "move" } else { "moves" };
        spans.extend([
            Span::label("("),
            Span {
                text: count.to_string(),
                style: Style::Dim,
                link: None,
                source: Some(String::from("/spec/moves")),
            },
            Span::label(unit),
            Span::label(")"),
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

fn next_steps(w: &mut Writer<'_>) {
    let count = w.items("/nextSteps");
    if count == 0 {
        w.row("next steps", vec![Span::label("none")]);
        return;
    }
    for i in 0..count {
        let path = format!("/nextSteps/{i}");
        let mut spans = vec![
            w.value(&format!("{path}/step"), Style::Plain),
            Span::label("→"),
            w.value(&format!("{path}/to"), Style::State),
        ];
        if w.doc.pointer(&format!("{path}/blockedByBound")) == Some(&Value::Bool(true)) {
            spans.push(Span::label("blocked"));
            if w.doc.pointer(&format!("{path}/bound")).is_some() {
                spans.extend([
                    w.value(&format!("{path}/bound/used"), Style::Plain),
                    Span::label("used, limit"),
                    w.value(&format!("{path}/bound/limit"), Style::Plain),
                ]);
            }
        }
        for j in 0..w.items(&format!("{path}/needs")) {
            let at = |key| format!("{path}/needs/{j}/{key}");
            spans.extend([
                Span::label("needs"),
                w.value(&at("kind"), Style::Dim),
                w.value(&at("detail"), Style::Plain),
                w.value(&at("status"), Style::Dim),
            ]);
            if w.doc.pointer(&at("guide")).is_some() {
                spans.push(w.value(&at("guide"), Style::Plain));
            }
            if w.doc.pointer(&at("advisory")) == Some(&Value::Bool(true)) {
                spans.push(Span::label("[advisory]"));
            }
        }
        w.row("next steps", spans);
    }
}

fn cost(w: &mut Writer<'_>) {
    let has_usd = w.present("/cost/usd");
    let known = w.doc.pointer("/cost/known") == Some(&Value::Bool(true));
    let mut spans = if has_usd {
        if known {
            vec![w.value("/cost/usd", Style::Plain)]
        } else {
            vec![Span::label("≥"), w.value("/cost/usd", Style::Plain)]
        }
    } else {
        vec![Span::label("unknown")]
    };
    if w.present("/cost/reason") {
        if has_usd && !known {
            spans.extend([
                Span::label("("),
                w.value("/cost/reason", Style::Dim),
                Span::label(")"),
            ]);
        } else {
            spans.push(w.value("/cost/reason", Style::Dim));
        }
    }
    w.row("cost", spans);
}

fn data(w: &mut Writer<'_>, field_order: &[String]) {
    let Some(val) = w.doc.get("data").cloned() else {
        return;
    };
    let Some(map) = val.as_object() else {
        return;
    };
    if map.is_empty() {
        w.row("data", vec![Span::label("none")]);
        return;
    }
    let mut seen = BTreeSet::new();
    for key in field_order.iter().chain(map.keys()) {
        if let Some(item) = map.get(key)
            && seen.insert(key.as_str())
        {
            let escaped = key.replace('~', "~0").replace('/', "~1");
            render_data_leaf(w, &format!("/data/{escaped}"), item);
        }
    }
}

fn render_data_leaf(w: &mut Writer<'_>, ptr: &str, value: &Value) {
    match value {
        Value::Object(map) if !map.is_empty() => {
            for (key, item) in map {
                let escaped = key.replace('~', "~0").replace('/', "~1");
                render_data_leaf(w, &format!("{ptr}/{escaped}"), item);
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for (index, item) in items.iter().enumerate() {
                render_data_leaf(w, &format!("{ptr}/{index}"), item);
            }
        }
        Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_) => {
            w.row("data", vec![w.value(ptr, Style::Plain)]);
        }
    }
}
