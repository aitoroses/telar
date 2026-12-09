#[must_use]
pub fn render_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let widths = column_widths(headers.iter().map(|h| h.chars().count()).collect(), rows);
    let mut lines = Vec::with_capacity(rows.len().saturating_add(1));
    lines.push(format_row(headers.iter().copied(), &widths));
    for row in rows {
        lines.push(format_row(row.iter().map(String::as_str), &widths));
    }
    lines.join("\n")
}

#[must_use]
pub fn aligned_rows(rows: &[Vec<String>]) -> Vec<String> {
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

#[must_use]
pub fn format_age(now_ms: i64, then_ms: i64) -> String {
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

#[must_use]
pub fn truncate_cell(raw: &str, max_chars: usize) -> String {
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

#[cfg(test)]
mod tests {
    use super::{format_age, render_table};

    #[test]
    fn render_table_aligns_columns() {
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
    }
}
