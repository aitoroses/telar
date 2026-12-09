use super::lib::{FieldError, Line, Span, Style, ago, suggest};
use crate::doc::{ColumnRole, ScalarColumnRole, ViewDoc, ViewMeta};
use crate::layout::{Layout, Toggle};
use jiff::{SignedDuration, Timestamp};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use telar_core::world::TimestampMs;

const TEXT_PREVIEW_LIMIT: usize = 160;

struct ViewTableCtx<'a> {
    doc: &'a ViewDoc,
    active_cols: &'a [String],
    hidden_rels: &'a [(String, String)],
    layout: &'a Layout,
    escape_cmd: &'a str,
}

#[must_use]
pub fn view(doc: &ViewDoc, layout: &Layout) -> Vec<Line> {
    let mut lines = Vec::new();
    lines.push(header_line(doc));
    let active_cols = shown_non_json_cols(doc);
    let hidden_rels = hidden_relation_cols(doc, &active_cols);
    let escape_cmd = format!("telar query {} --json", doc.view);
    if doc.rows.is_empty() {
        lines.push(empty_line(doc));
    } else {
        let ctx = ViewTableCtx {
            doc,
            active_cols: &active_cols,
            hidden_rels: &hidden_rels,
            layout,
            escape_cmd: &escape_cmd,
        };
        render_view_table(&ctx, &mut lines);
        if doc.count < doc.total {
            lines.push(overflow_line(doc));
        }
    }
    if let Some(footer) = hidden_footer(doc, &active_cols) {
        lines.push(footer);
    }
    for (idx, cmd) in doc.next.iter().enumerate() {
        lines.push(vec![
            Span::label("next:"),
            Span::gap(1),
            sourced(cmd.clone(), Style::Dim, format!("/next/{idx}"), None),
        ]);
    }
    if !doc.skipped.is_empty() {
        lines.push(skipped_line(doc));
    }
    lines
}

pub fn view_json_fields(doc: &ViewDoc, fields: &[String]) -> Result<String, FieldError> {
    for field in fields {
        if !doc.columns.contains_key(field) {
            return Err(FieldError {
                field: field.clone(),
                suggestion: suggest(field, doc.columns.keys().map(String::as_str)),
            });
        }
    }
    let rows: Vec<Value> = doc
        .rows
        .iter()
        .map(|row| {
            let mut picked = Map::new();
            for field in fields {
                picked.insert(
                    field.clone(),
                    row.get(field).cloned().unwrap_or(Value::Null),
                );
            }
            Value::Object(picked)
        })
        .collect();
    let mut out = Map::new();
    out.insert(
        String::from("fields"),
        Value::Array(fields.iter().cloned().map(Value::String).collect()),
    );
    out.insert(String::from("rows"), Value::Array(rows));
    Ok(Value::Object(out).to_string())
}

#[must_use]
pub fn view_help(meta: &ViewMeta) -> String {
    let mut lines = Vec::new();
    let mut arg_part = String::new();
    for arg in &meta.args {
        arg_part.push_str(" <");
        arg_part.push_str(&arg.name);
        arg_part.push('>');
    }
    lines.push(format!(
        "Usage: telar query {}{arg_part} [OPTIONS]",
        meta.name
    ));
    lines.push(meta.summary.clone());
    if !meta.args.is_empty() {
        lines.push(String::new());
        lines.push(String::from("Arguments:"));
        for arg in &meta.args {
            let desc = arg.description.as_deref().unwrap_or("");
            lines.push(format!("  <{}>  {desc}", arg.name).trim_end().to_owned());
        }
    }
    lines.push(String::new());
    lines.push(String::from("Columns:"));
    for (name, role) in &meta.columns {
        let note = if role.is_json() {
            " (json-only)"
        } else if meta.show.iter().any(|s| s == name) {
            " (default)"
        } else {
            ""
        };
        lines.push(format!("  {name}  {}{note}", role.label()));
    }
    append_help_flags_and_examples(meta, &mut lines);
    lines.join("\n")
}

fn append_help_flags_and_examples(meta: &ViewMeta, lines: &mut Vec<String>) {
    lines.push(String::new());
    lines.push(String::from("Options:"));
    lines.push(String::from(
        "  --fields <FIELDS>       Select columns to show",
    ));
    lines.push(String::from(
        "  --match <TEXT>          Filter declared match columns",
    ));
    lines.push(format!(
        "  --limit <N>             Max rows (default {}; 0 unlimited)",
        meta.limit
    ));
    lines.push(String::from(
        "  --since <DURATION|DATE> Filter the time column",
    ));
    lines.push(String::from(
        "  --json                  Print telar.view/1 JSON",
    ));
    lines.push(String::from("  --no-pager              Do not run a pager"));
    if !meta.examples.is_empty() {
        lines.push(String::new());
        lines.push(String::from("Examples:"));
        for example in &meta.examples {
            lines.push(format!("  {example}"));
        }
    }
}

pub fn verify_view_both_ways(doc: &ViewDoc, lines: &[Line], layout: &Layout) -> Result<(), String> {
    let value = serde_json::to_value(doc).map_err(|e| e.to_string())?;
    let spans: Vec<&Span> = lines.iter().flatten().collect();
    let escape_cmd = format!("telar query {} --json", doc.view);
    check_spans_a(doc, &value, &spans, layout, &escape_cmd)?;
    check_shown_b(doc, &spans)?;
    check_labels_and_json_c(doc, &spans)
}

fn check_spans_a(
    doc: &ViewDoc,
    value: &Value,
    spans: &[&Span],
    layout: &Layout,
    escape_cmd: &str,
) -> Result<(), String> {
    for span in spans {
        let Some(ptr) = span.source.as_deref() else {
            continue;
        };
        if let Some((idx, col)) = parse_row_pointer(ptr) {
            let role = doc
                .columns
                .get(&col)
                .ok_or_else(|| format!("(a) {ptr} names unknown column {col:?}"))?;
            if role.is_json() {
                return Err(format!("(c) json column {col:?} rendered in text at {ptr}"));
            }
            let cell = doc
                .rows
                .get(idx)
                .and_then(|r| r.get(&col))
                .unwrap_or(&Value::Null);
            let want = format_role_value(role, cell, layout.now, escape_cmd);
            let cut_ok = matches!(role, ColumnRole::Scalar(ScalarColumnRole::Title))
                && layout.width.is_some()
                && span
                    .text
                    .strip_suffix('…')
                    .is_some_and(|p| want.starts_with(p) && p.len() < want.len());
            if span.text != want && !cut_ok {
                return Err(format!(
                    "(a) {ptr} shows {:?}, its value renders {want:?}",
                    span.text
                ));
            }
            continue;
        }
        let want = scalar_at(value, ptr);
        if span.text != want {
            return Err(format!(
                "(a) {ptr} shows {:?}, its value renders {want:?}",
                span.text
            ));
        }
    }
    Ok(())
}

fn check_shown_b(doc: &ViewDoc, spans: &[&Span]) -> Result<(), String> {
    let seen: BTreeSet<&str> = spans.iter().filter_map(|s| s.source.as_deref()).collect();
    for (idx, row) in doc.rows.iter().enumerate() {
        for col in &doc.show {
            if doc.columns.get(col).is_some_and(ColumnRole::is_json) {
                continue;
            }
            let val = row.get(col).unwrap_or(&Value::Null);
            if val.is_null()
                && !matches!(
                    doc.columns.get(col),
                    Some(ColumnRole::Scalar(ScalarColumnRole::Money))
                )
            {
                continue;
            }
            let ptr = format!("/rows/{idx}/{}", escape_ptr(col));
            if !seen.contains(ptr.as_str()) {
                return Err(format!("(b) {ptr} is in the JSON and not in the text"));
            }
        }
    }
    if doc.rows.is_empty() && doc.empty.is_some() && !seen.contains("/empty") {
        return Err(String::from(
            "(b) /empty is in the JSON and not in the text",
        ));
    }
    for idx in 0..doc.next.len() {
        let ptr = format!("/next/{idx}");
        if !seen.contains(ptr.as_str()) {
            return Err(format!("(b) {ptr} is in the JSON and not in the text"));
        }
    }
    for idx in 0..doc.skipped.len() {
        for field in ["instance", "reason"] {
            let ptr = format!("/skipped/{idx}/{field}");
            if !seen.contains(ptr.as_str()) {
                return Err(format!("(b) {ptr} is in the JSON and not in the text"));
            }
        }
    }
    Ok(())
}

fn check_labels_and_json_c(doc: &ViewDoc, spans: &[&Span]) -> Result<(), String> {
    let headers: BTreeSet<String> = doc
        .show
        .iter()
        .filter(|c| !doc.columns.get(*c).is_some_and(ColumnRole::is_json))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    for span in spans {
        if let Some(ptr) = span.source.as_deref() {
            if let Some((_, col)) = parse_row_pointer(ptr)
                && doc.columns.get(&col).is_some_and(ColumnRole::is_json)
            {
                return Err(format!("(c) json column {col:?} must never appear in text"));
            }
            continue;
        }
        let text = span.text.trim();
        if text.is_empty() {
            continue;
        }
        let known = ViewDoc::LABELS.contains(&text)
            || headers.contains(text)
            || doc.columns.contains_key(text);
        if !known {
            return Err(format!("(c) label {text:?} is not in ViewDoc vocabulary"));
        }
    }
    Ok(())
}

fn header_line(doc: &ViewDoc) -> Line {
    vec![
        sourced(doc.view.clone(), Style::Label, String::from("/view"), None),
        Span::label(":"),
        Span::gap(1),
        sourced(
            doc.count.to_string(),
            Style::Dim,
            String::from("/count"),
            None,
        ),
        Span::gap(1),
        Span::label("of"),
        Span::gap(1),
        sourced(
            doc.total.to_string(),
            Style::Dim,
            String::from("/total"),
            None,
        ),
    ]
}

fn empty_line(doc: &ViewDoc) -> Line {
    doc.empty.as_ref().map_or_else(
        || vec![Span::label("no rows")],
        |text| {
            vec![sourced(
                text.clone(),
                Style::Dim,
                String::from("/empty"),
                None,
            )]
        },
    )
}

fn overflow_line(doc: &ViewDoc) -> Line {
    vec![
        Span::label("…"),
        Span::gap(1),
        Span::label("showing"),
        Span::gap(1),
        sourced(
            doc.count.to_string(),
            Style::Dim,
            String::from("/count"),
            None,
        ),
        Span::gap(1),
        Span::label("of"),
        Span::gap(1),
        sourced(
            doc.total.to_string(),
            Style::Dim,
            String::from("/total"),
            None,
        ),
        Span::gap(2),
        Span::label("--limit 0"),
    ]
}

fn skipped_line(doc: &ViewDoc) -> Line {
    let mut out = vec![Span::label("Skipped:"), Span::gap(1)];
    for (idx, item) in doc.skipped.iter().enumerate() {
        if idx > 0 {
            out.extend([Span::label(","), Span::gap(1)]);
        }
        out.extend([
            sourced(
                item.instance.clone(),
                Style::Plain,
                format!("/skipped/{idx}/instance"),
                None,
            ),
            Span::gap(1),
            Span::label("("),
            sourced(
                item.reason.clone(),
                Style::Dim,
                format!("/skipped/{idx}/reason"),
                None,
            ),
            Span::label(")"),
        ]);
    }
    out
}

fn hidden_footer(doc: &ViewDoc, active_cols: &[String]) -> Option<Line> {
    let active: BTreeSet<&str> = active_cols.iter().map(String::as_str).collect();
    let hidden: Vec<(&String, &ColumnRole)> = doc
        .columns
        .iter()
        .filter(|(name, _)| !active.contains(name.as_str()))
        .collect();
    if hidden.is_empty() {
        return None;
    }
    let mut out = vec![Span::label("hidden:"), Span::gap(1)];
    for (idx, (name, role)) in hidden.iter().enumerate() {
        if idx > 0 {
            out.extend([Span::label(","), Span::gap(1)]);
        }
        out.push(Span::label(name));
        if role.is_json() {
            out.extend([Span::gap(1), Span::label("(json-only)")]);
        } else if role.is_text() {
            out.extend([Span::gap(1), Span::label("(text)")]);
        } else if matches!(role, ColumnRole::Scalar(ScalarColumnRole::Refs)) {
            out.extend([Span::gap(1), Span::label("(refs)")]);
        }
    }
    out.extend([Span::gap(2), Span::label("--fields")]);
    Some(out)
}

fn shown_non_json_cols(doc: &ViewDoc) -> Vec<String> {
    doc.show
        .iter()
        .filter(|c| !doc.columns.get(*c).is_some_and(ColumnRole::is_json))
        .cloned()
        .collect()
}

fn hidden_relation_cols(doc: &ViewDoc, active_cols: &[String]) -> Vec<(String, String)> {
    let active: BTreeSet<&str> = active_cols.iter().map(String::as_str).collect();
    doc.columns
        .iter()
        .filter_map(|(name, role)| match role {
            ColumnRole::Relation { fact } if !active.contains(name.as_str()) => {
                Some((name.clone(), fact.clone()))
            }
            ColumnRole::Relation { .. } | ColumnRole::Scalar(_) => None,
        })
        .collect()
}

fn render_view_table(ctx: &ViewTableCtx<'_>, lines: &mut Vec<Line>) {
    let mut cells: Vec<Vec<Line>> = ctx
        .doc
        .rows
        .iter()
        .enumerate()
        .map(|(row_idx, row)| {
            ctx.active_cols
                .iter()
                .map(|col| cell_line(ctx, row_idx, row, col))
                .collect()
        })
        .collect();
    if let Some(max_w) = ctx.layout.width.map(usize::from) {
        fit_title_width(ctx.doc, ctx.active_cols, &mut cells, max_w);
    }
    let widths = measure_widths(ctx.active_cols, &cells);
    let headers: Vec<Line> = ctx
        .active_cols
        .iter()
        .map(|c| vec![Span::label(&c.to_ascii_uppercase())])
        .collect();
    lines.push(format_span_row(&headers, &widths));
    for row_cells in &cells {
        lines.push(format_span_row(row_cells, &widths));
    }
}

fn cell_line(ctx: &ViewTableCtx<'_>, row_idx: usize, row: &Map<String, Value>, col: &str) -> Line {
    let Some(role) = ctx.doc.columns.get(col) else {
        return vec![Span::label("-")];
    };
    let val = row.get(col).unwrap_or(&Value::Null);
    let text = format_role_value(role, val, ctx.layout.now, ctx.escape_cmd);
    let link = matches!(role, ColumnRole::Scalar(ScalarColumnRole::Link))
        && ctx.layout.links == Toggle::On
        && val.is_string();
    let ptr = format!("/rows/{row_idx}/{}", escape_ptr(col));
    let mut spans = Vec::new();
    if matches!(role, ColumnRole::Scalar(ScalarColumnRole::Title)) {
        for (rel_col, fact) in ctx.hidden_rels {
            if let Some(Value::String(target)) = row.get(rel_col)
                && !target.is_empty()
            {
                spans.push(sourced(
                    format!("({fact} {target})"),
                    Style::Dim,
                    format!("/rows/{row_idx}/{}", escape_ptr(rel_col)),
                    None,
                ));
                spans.push(Span::gap(1));
            }
        }
    }
    if val.is_null() && !matches!(role, ColumnRole::Scalar(ScalarColumnRole::Money)) {
        spans.push(Span::label("-"));
    } else {
        spans.push(sourced(
            text.clone(),
            role_style(role),
            ptr,
            link.then_some(text),
        ));
    }
    spans
}

const fn role_style(role: &ColumnRole) -> Style {
    match role {
        ColumnRole::Scalar(
            ScalarColumnRole::Id
            | ScalarColumnRole::Fact
            | ScalarColumnRole::Case
            | ScalarColumnRole::Link,
        ) => Style::Id,
        ColumnRole::Scalar(ScalarColumnRole::State) => Style::State,
        ColumnRole::Scalar(ScalarColumnRole::Time | ScalarColumnRole::Duration)
        | ColumnRole::Relation { .. } => Style::Dim,
        ColumnRole::Scalar(
            ScalarColumnRole::Title
            | ScalarColumnRole::Text
            | ScalarColumnRole::Role
            | ScalarColumnRole::Enum
            | ScalarColumnRole::Money
            | ScalarColumnRole::Count
            | ScalarColumnRole::Ratio
            | ScalarColumnRole::Refs
            | ScalarColumnRole::Json,
        ) => Style::Plain,
    }
}

#[must_use]
pub fn format_role_value(
    role: &ColumnRole,
    value: &Value,
    now: TimestampMs,
    escape_cmd: &str,
) -> String {
    match role {
        ColumnRole::Scalar(
            ScalarColumnRole::Id
            | ScalarColumnRole::Fact
            | ScalarColumnRole::Case
            | ScalarColumnRole::State
            | ScalarColumnRole::Role
            | ScalarColumnRole::Enum
            | ScalarColumnRole::Link
            | ScalarColumnRole::Count,
        ) => format_plain_scalar(value),
        ColumnRole::Scalar(ScalarColumnRole::Title) => collapse_ws(&format_plain_scalar(value)),
        ColumnRole::Scalar(ScalarColumnRole::Text) => format_text_preview(value, escape_cmd),
        ColumnRole::Scalar(ScalarColumnRole::Time) => format_time_value(value, now),
        ColumnRole::Scalar(ScalarColumnRole::Duration) => format_duration_value(value),
        ColumnRole::Scalar(ScalarColumnRole::Money) => format_money_value(value),
        ColumnRole::Scalar(ScalarColumnRole::Ratio) => format_ratio_value(value),
        ColumnRole::Scalar(ScalarColumnRole::Refs) => format_refs_value(value),
        ColumnRole::Relation { fact } => value
            .as_str()
            .map_or_else(|| String::from("-"), |v| format!("({fact} {v})")),
        ColumnRole::Scalar(ScalarColumnRole::Json) => String::new(),
    }
}

fn format_plain_scalar(value: &Value) -> String {
    match value {
        Value::Null => String::from("-"),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(_) | Value::Object(_) => value.to_string(),
    }
}

fn collapse_ws(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_text_preview(value: &Value, escape_cmd: &str) -> String {
    let Value::String(raw) = value else {
        return format_plain_scalar(value);
    };
    let clean = collapse_ws(raw);
    let total = raw.chars().count();
    if clean.chars().count() <= TEXT_PREVIEW_LIMIT {
        return clean;
    }
    let head: String = clean.chars().take(TEXT_PREVIEW_LIMIT).collect();
    format!("{head}… ({total} chars, {escape_cmd})")
}

fn format_time_value(value: &Value, now: TimestampMs) -> String {
    let ts = match value {
        Value::String(s) => s.parse::<Timestamp>().ok(),
        Value::Number(_) => i64::deserialize(value)
            .ok()
            .and_then(|ms| Timestamp::from_millisecond(ms).ok()),
        Value::Null | Value::Bool(_) | Value::Array(_) | Value::Object(_) => None,
    };
    let Some(ts) = ts else {
        return format_plain_scalar(value);
    };
    let delta = now.as_i64().saturating_sub(ts.as_millisecond());
    if (0..86_400_000).contains(&delta) {
        ago(TimestampMs::new(ts.as_millisecond()), now)
    } else {
        ts.strftime("%Y-%m-%d %H:%M").to_string()
    }
}

fn format_duration_value(value: &Value) -> String {
    let Ok(ms) = i64::deserialize(value) else {
        return format_plain_scalar(value);
    };
    let secs = SignedDuration::from_millis(ms.max(0)).as_secs();
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;
    if days > 0 {
        format!("{days}d {hours:02}h")
    } else if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else if mins > 0 {
        format!("{mins}m {rem:02}s")
    } else {
        format!("{rem}s")
    }
}

fn format_money_value(value: &Value) -> String {
    match value {
        Value::Null => String::from("unknown"),
        Value::Number(n) => n
            .as_f64()
            .map_or_else(|| value.to_string(), |v| format!("${v:.2}")),
        Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            format_plain_scalar(value)
        }
    }
}

fn format_ratio_value(value: &Value) -> String {
    match value {
        Value::Number(n) => n
            .as_f64()
            .map_or_else(|| value.to_string(), |v| format!("{:.1}%", v * 100.0)),
        Value::Null | Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            format_plain_scalar(value)
        }
    }
}

fn format_refs_value(value: &Value) -> String {
    let Value::Array(items) = value else {
        return String::from("0 refs");
    };
    if items.is_empty() {
        return String::from("0 refs");
    }
    let mut kinds = Vec::new();
    for item in items {
        if let Some(kind) = item.get("kind").and_then(Value::as_str)
            && !kinds.iter().any(|k| k == kind)
        {
            kinds.push(kind.to_owned());
        }
    }
    let noun = if items.len() == 1 { "ref" } else { "refs" };
    if kinds.is_empty() {
        format!("{} {noun}", items.len())
    } else {
        format!("{} {noun}: {}", items.len(), kinds.join(", "))
    }
}

fn fit_title_width(doc: &ViewDoc, active_cols: &[String], cells: &mut [Vec<Line>], max_w: usize) {
    let widths = measure_widths(active_cols, cells);
    let total = widths
        .iter()
        .sum::<usize>()
        .saturating_add(widths.len().saturating_sub(1).saturating_mul(2));
    if total <= max_w {
        return;
    }
    let Some(title_idx) = active_cols.iter().position(|c| {
        matches!(
            doc.columns.get(c),
            Some(ColumnRole::Scalar(ScalarColumnRole::Title))
        )
    }) else {
        return;
    };
    let other = total.saturating_sub(widths.get(title_idx).copied().unwrap_or(0));
    let room = max_w.saturating_sub(other).max(8);
    for row in cells.iter_mut() {
        if let Some(cell) = row.get_mut(title_idx) {
            truncate_title_cell(cell, room);
        }
    }
}

fn truncate_title_cell(cell: &mut [Span], room: usize) {
    let Some((last, prefix)) = cell.split_last_mut() else {
        return;
    };
    let prefix_len: usize = prefix.iter().map(|s| s.text.chars().count()).sum();
    let len = last.text.chars().count();
    if prefix_len.saturating_add(len) <= room {
        return;
    }
    let left = room.saturating_sub(prefix_len).saturating_sub(1).max(1);
    if left < len {
        let head: String = last.text.chars().take(left).collect();
        last.text = format!("{head}…");
    }
}

fn measure_widths(cols: &[String], cells: &[Vec<Line>]) -> Vec<usize> {
    let mut widths: Vec<usize> = cols.iter().map(|c| c.chars().count()).collect();
    for row in cells {
        for (idx, cell) in row.iter().enumerate() {
            let w: usize = cell.iter().map(|s| s.text.chars().count()).sum();
            if let Some(slot) = widths.get_mut(idx) {
                *slot = (*slot).max(w);
            }
        }
    }
    widths
}

fn format_span_row(cells: &[Line], widths: &[usize]) -> Line {
    let (mut out, last) = (Vec::new(), cells.len().saturating_sub(1));
    for (idx, cell) in cells.iter().enumerate() {
        if idx > 0 {
            out.push(Span::gap(2));
        }
        out.extend(cell.iter().cloned());
        if idx < last {
            let w: usize = cell.iter().map(|s| s.text.chars().count()).sum();
            let pad = widths.get(idx).copied().unwrap_or(0).saturating_sub(w);
            if pad > 0 {
                out.push(Span::gap(pad));
            }
        }
    }
    out
}

const fn sourced(text: String, style: Style, source: String, link: Option<String>) -> Span {
    Span {
        text,
        style,
        link,
        source: Some(source),
    }
}

fn escape_ptr(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}

fn unescape_ptr(seg: &str) -> String {
    seg.replace("~1", "/").replace("~0", "~")
}

fn parse_row_pointer(ptr: &str) -> Option<(usize, String)> {
    let rest = ptr.strip_prefix("/rows/")?;
    let (idx_str, col) = rest.split_once('/')?;
    if col.contains('/') {
        return None;
    }
    let idx = idx_str.parse::<usize>().ok()?;
    Some((idx, unescape_ptr(col)))
}

fn scalar_at(doc: &Value, ptr: &str) -> String {
    doc.pointer(ptr)
        .map_or_else(|| String::from("-"), format_plain_scalar)
}
