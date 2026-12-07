use super::home::TerminalMode;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OutputFormat {
    Auto,
    Json,
}

pub(super) const fn wants_json(format: OutputFormat, terminal: TerminalMode) -> bool {
    matches!(format, OutputFormat::Json) || matches!(terminal, TerminalMode::Pipe)
}

pub(super) fn render_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let widths = column_widths(headers.iter().map(|h| h.chars().count()).collect(), rows);
    let mut lines = Vec::with_capacity(rows.len().saturating_add(1));
    lines.push(format_row(headers.iter().copied(), &widths));
    for row in rows {
        lines.push(format_row(row.iter().map(String::as_str), &widths));
    }
    lines.join("\n")
}

pub(super) fn aligned_rows(rows: &[Vec<String>]) -> Vec<String> {
    let widths = column_widths(Vec::new(), rows);
    rows.iter()
        .map(|row| format_row(row.iter().map(String::as_str), &widths))
        .collect()
}

fn column_widths(mut widths: Vec<usize>, rows: &[Vec<String>]) -> Vec<usize> {
    for row in rows {
        for (idx, cell) in row.iter().enumerate() {
            let count = cell.chars().count();
            match widths.get_mut(idx) {
                Some(width) => *width = (*width).max(count),
                None => widths.push(count),
            }
        }
    }
    widths
}

fn format_row<'a>(cells: impl Iterator<Item = &'a str>, widths: &[usize]) -> String {
    let mut line = String::new();
    for (idx, cell) in cells.enumerate() {
        if idx > 0 {
            line.push_str("  ");
        }
        line.push_str(cell);
        let target = widths.get(idx).copied().unwrap_or(0);
        let pad = target.saturating_sub(cell.chars().count());
        for _ in 0..pad {
            line.push(' ');
        }
    }
    line.trim_end().to_owned()
}

pub(super) fn format_age(now_ms: i64, then_ms: i64) -> String {
    let delta_ms = now_ms.saturating_sub(then_ms).max(0);
    let secs = delta_ms.checked_div(1_000).unwrap_or(0);
    if secs < 60 {
        return format!("{secs}s ago");
    }
    let mins = secs.checked_div(60).unwrap_or(0);
    if mins < 60 {
        return format!("{mins}m ago");
    }
    let hours = mins.checked_div(60).unwrap_or(0);
    if hours < 24 {
        return format!("{hours}h ago");
    }
    let days = hours.checked_div(24).unwrap_or(0);
    format!("{days}d ago")
}

pub(super) fn truncate_cell(raw: &str, max_chars: usize) -> String {
    let clean: String = raw
        .chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let trimmed = clean.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let keep = max_chars.saturating_sub(3);
    let prefix: String = trimmed.chars().take(keep).collect();
    format!("{prefix}...")
}

pub(super) fn format_json_cell(value: &Value) -> String {
    match value {
        Value::Null => String::from("-"),
        Value::String(s) => truncate_cell(s, 60),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(_) | Value::Object(_) => truncate_cell(&value.to_string(), 60),
    }
}

pub(super) fn render_query_all_table(name: &str, rows: &[Value], skipped: &[Value]) -> String {
    let mut out = if rows.is_empty() {
        format!("No rows for query {name}.")
    } else {
        let keys = collect_row_columns(rows);
        let upper: Vec<String> = keys.iter().map(|k| k.to_ascii_uppercase()).collect();
        let headers: Vec<&str> = upper.iter().map(String::as_str).collect();
        let table_rows: Vec<Vec<String>> = rows
            .iter()
            .map(|row| {
                keys.iter()
                    .map(|k| {
                        row.get(k)
                            .map_or_else(|| String::from("-"), format_json_cell)
                    })
                    .collect()
            })
            .collect();
        render_table(&headers, &table_rows)
    };
    if let Some(footer) = format_skipped(skipped) {
        out.push('\n');
        out.push_str(&footer);
    }
    out
}

fn collect_row_columns(rows: &[Value]) -> Vec<String> {
    let mut keys = vec![String::from("instance")];
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        for key in obj.keys() {
            if !keys.iter().any(|existing| existing == key) {
                keys.push(key.clone());
            }
        }
    }
    keys
}

fn format_skipped(skipped: &[Value]) -> Option<String> {
    if skipped.is_empty() {
        return None;
    }
    let parts: Vec<String> = skipped
        .iter()
        .map(|entry| {
            let inst = entry.get("instance").and_then(Value::as_str).unwrap_or("?");
            let reason = entry.get("reason").and_then(Value::as_str).unwrap_or("?");
            format!("{inst} ({reason})")
        })
        .collect();
    Some(format!("Skipped: {}", parts.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::{OutputFormat, format_age, render_query_all_table, render_table, wants_json};
    use crate::cli::lib::home::TerminalMode;
    use serde_json::json;

    #[test]
    fn wants_json_honors_tty_pipe_and_explicit_flag() {
        assert!(!wants_json(OutputFormat::Auto, TerminalMode::Tty));
        assert!(wants_json(OutputFormat::Json, TerminalMode::Tty));
        assert!(wants_json(OutputFormat::Auto, TerminalMode::Pipe));
        assert!(wants_json(OutputFormat::Json, TerminalMode::Pipe));
    }

    #[test]
    fn render_table_aligns_columns_and_query_all_formats_rows_and_skipped() {
        let table = render_table(
            &["INSTANCE", "HOST"],
            &[
                vec![String::from("alpha"), String::from("running")],
                vec![String::from("b"), String::from("paused")],
            ],
        );
        assert_eq!(table, "INSTANCE  HOST\nalpha     running\nb         paused");
        assert_eq!(format_age(10_000, 5_000), "5s ago");
        assert_eq!(format_age(200_000, 20_000), "3m ago");

        let rendered = render_query_all_table(
            "cases",
            &[json!({"instance": "alpha", "case": "c-000001", "state": "open"})],
            &[json!({"instance": "beta", "reason": "NO_TRAIL"})],
        );
        assert!(rendered.contains("INSTANCE  CASE      STATE"), "{rendered}");
        assert!(rendered.contains("alpha     c-000001  open"), "{rendered}");
        assert!(rendered.contains("Skipped: beta (NO_TRAIL)"), "{rendered}");
    }
}
