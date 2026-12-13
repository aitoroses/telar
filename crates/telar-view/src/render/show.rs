use super::lib::{Line, Span, Style, plain, prefix_lines, shown};
use super::view as render_view;
use crate::build::ShowMode;
use crate::doc::{
    ShowBriefFieldDoc, ShowDebtDoc, ShowDoc, ShowMessageDoc, ShowOptionalStepDoc, ShowSeatDoc,
    ShowWaitingDoc,
};
use crate::layout::Layout;
use serde_json::Value;
use telar_core::case::CasePhase;
use telar_core::world::TimestampMs;

const LABEL_WIDTH: usize = 13;
const OPTIONAL_COMPACT_LIMIT: usize = 10;
const WAITING_COMPACT_LIMIT: usize = 10;
const META_LIST_COMPACT_LIMIT: usize = 24;
const DEBT_FIELD_BUDGET_CHARS: usize = 3_600;
const FIELD_COMPACT_MAX_CHARS: usize = 240;
const TITLE_COMPACT_MAX_CHARS: usize = 160;
const META_COMPACT_MAX_CHARS: usize = 80;
const MSG_COMPACT_MAX_CHARS: usize = 400;
const DEBT_MAX_BYTES: usize = 7_680;

struct DebtBody {
    fields: Vec<Line>,
    sections: Vec<Vec<Line>>,
    children: Vec<Line>,
}

#[derive(Default)]
struct DebtOmitted {
    fields: usize,
    sections: usize,
    children: usize,
}

impl DebtOmitted {
    const fn any(&self) -> bool {
        self.fields > 0 || self.sections > 0 || self.children > 0
    }
}

#[derive(Clone, Copy)]
struct DebtLimits {
    variants: usize,
    seat_labels: usize,
    answer_fields: usize,
}

impl DebtLimits {
    fn for_debt(debt: &ShowDebtDoc, mode: ShowMode) -> Self {
        let variants = debt.variants.as_ref().map_or(0, Vec::len);
        let seat_labels = debt.seat_label.as_ref().map_or(0, |l| l.values.len());
        let answer_fields = debt.answer_fields.len();
        Self {
            variants: list_limit(variants, mode),
            seat_labels: list_limit(seat_labels, mode),
            answer_fields: list_limit(answer_fields, mode),
        }
    }

    const fn shrink_one(&mut self) -> bool {
        if self.answer_fields > 0 {
            self.answer_fields = self.answer_fields.saturating_sub(1);
            true
        } else if self.variants > 0 {
            self.variants = self.variants.saturating_sub(1);
            true
        } else if self.seat_labels > 0 {
            self.seat_labels = self.seat_labels.saturating_sub(1);
            true
        } else {
            false
        }
    }
}

#[must_use]
pub fn show(doc: &ShowDoc, layout: &Layout, mode: ShowMode) -> Vec<Line> {
    let mut lines = Vec::new();
    let is_empty = doc.debts.is_empty() && doc.unread.is_empty() && doc.replies.is_empty();
    if is_empty && mode == ShowMode::Compact {
        lines.push(empty_line(doc, mode));
        if !doc.waiting.is_empty() {
            lines.push(Vec::new());
            render_waiting(&doc.waiting, ShowMode::Compact, &mut lines);
        }
        if !doc.optional_steps.is_empty() {
            lines.push(Vec::new());
            render_optional_steps(&doc.optional_steps, ShowMode::Compact, &mut lines);
        }
        return lines;
    }
    lines.push(seat_header_line(&doc.seat, &doc.instance, mode));
    if is_empty {
        lines.push(empty_line(doc, mode));
    } else {
        lines.push(Vec::new());
        lines.push(vec![Span::label("your turn")]);
        for (idx, debt) in doc.debts.iter().enumerate() {
            if idx > 0 {
                lines.push(Vec::new());
            }
            render_debt(idx, debt, layout, mode, &mut lines);
        }
        if !doc.unread.is_empty() {
            if !doc.debts.is_empty() {
                lines.push(Vec::new());
            }
            render_unread(&doc.unread, mode, &mut lines);
        }
        render_replies(doc, mode, &mut lines);
    }
    if !doc.waiting.is_empty() {
        lines.push(Vec::new());
        render_waiting(&doc.waiting, mode, &mut lines);
    }
    if !doc.optional_steps.is_empty() {
        lines.push(Vec::new());
        render_optional_steps(&doc.optional_steps, mode, &mut lines);
    }
    render_full_tail(doc, mode, &mut lines);
    lines
}

fn render_full_tail(doc: &ShowDoc, mode: ShowMode, lines: &mut Vec<Line>) {
    if mode != ShowMode::Full {
        return;
    }
    if let Some(guide) = &doc.guide {
        lines.push(Vec::new());
        lines.push(labeled_row(
            "guide",
            vec![sourced(guide.clone(), Style::Plain, String::from("/guide"))],
        ));
    }
    if let Some(cases) = &doc.cases
        && !cases.is_empty()
    {
        lines.push(Vec::new());
        for (idx, c) in cases.iter().enumerate() {
            let lbl = if idx == 0 { "cases" } else { "" };
            lines.push(labeled_row(
                lbl,
                vec![
                    sourced(c.case.clone(), Style::Id, format!("/cases/{idx}/case")),
                    Span::gap(1),
                    sourced(
                        c.protocol.clone(),
                        Style::Plain,
                        format!("/cases/{idx}/protocol"),
                    ),
                    Span::gap(1),
                    sourced(c.state.clone(), Style::State, format!("/cases/{idx}/state")),
                    Span::gap(1),
                    sourced(c.title.clone(), Style::Plain, format!("/cases/{idx}/title")),
                ],
            ));
        }
    }
}

fn empty_line(doc: &ShowDoc, mode: ShowMode) -> Line {
    vec![
        Span::label("nothing waits on"),
        Span::gap(1),
        sourced(
            format_compact_meta(&doc.seat.role, mode),
            Style::Plain,
            String::from("/seat/role"),
        ),
        Span::gap(1),
        sourced(doc.seat.id.clone(), Style::Id, String::from("/seat/id")),
        Span::gap(1),
        Span::label("in"),
        Span::gap(1),
        sourced(
            doc.instance.clone(),
            Style::Plain,
            String::from("/instance"),
        ),
    ]
}

fn seat_header_line(seat: &ShowSeatDoc, instance: &str, mode: ShowMode) -> Line {
    let mut spans = vec![
        sourced(
            format_compact_meta(&seat.role, mode),
            Style::Plain,
            String::from("/seat/role"),
        ),
        Span::gap(1),
        sourced(seat.id.clone(), Style::Id, String::from("/seat/id")),
    ];
    append_binding_spans(seat, mode, &mut spans);
    spans.extend([
        Span::gap(1),
        Span::label("in"),
        Span::gap(1),
        sourced(instance.to_owned(), Style::Plain, String::from("/instance")),
    ]);
    append_seat_labels(seat, &mut spans);
    labeled_row("you", spans)
}

fn append_binding_spans(seat: &ShowSeatDoc, mode: ShowMode, spans: &mut Line) {
    let b = &seat.binding;
    if let Some(proto) = &b.protocol
        && let Some(case) = &b.case
    {
        spans.extend([
            Span::gap(1),
            Span::label("on"),
            Span::gap(1),
            sourced(
                format_compact_meta(proto, mode),
                Style::Plain,
                String::from("/seat/binding/protocol"),
            ),
            Span::gap(1),
            sourced(case.clone(), Style::Id, String::from("/seat/binding/case")),
        ]);
    } else if let Some(case) = &b.case {
        spans.extend([
            Span::gap(1),
            Span::label("on"),
            Span::gap(1),
            sourced(case.clone(), Style::Id, String::from("/seat/binding/case")),
        ]);
    } else if let Some(field) = &b.field
        && let Some(value) = &b.value
    {
        spans.extend([
            Span::gap(1),
            sourced(
                format_compact_meta(field, mode),
                Style::Plain,
                String::from("/seat/binding/field"),
            ),
            Span::label("="),
            sourced(
                format_compact_meta(value, mode),
                Style::Plain,
                String::from("/seat/binding/value"),
            ),
        ]);
    } else {
        spans.extend([Span::gap(1), Span::label("all")]);
    }
}

fn append_seat_labels(seat: &ShowSeatDoc, spans: &mut Line) {
    if seat.labels.is_empty() {
        return;
    }
    spans.extend([Span::gap(1), Span::label("(")]);
    for (idx, (key, val)) in seat.labels.iter().enumerate() {
        if idx > 0 {
            spans.extend([Span::label(","), Span::gap(1)]);
        }
        let esc = escape_ptr(key);
        spans.push(sourced(
            format!("{key}={val}"),
            Style::Dim,
            format!("/seat/labels/{esc}"),
        ));
    }
    spans.push(Span::label(")"));
}

fn render_debt(
    idx: usize,
    debt: &ShowDebtDoc,
    layout: &Layout,
    mode: ShowMode,
    lines: &mut Vec<Line>,
) {
    let body = DebtBody {
        fields: render_debt_fields(idx, &debt.fields, mode),
        sections: render_debt_sections(idx, debt, layout),
        children: render_debt_children(idx, debt, mode),
    };
    let limits = DebtLimits::for_debt(debt, mode);
    if mode == ShowMode::Compact {
        lines.extend(assemble_compact_debt(idx, debt, layout.now, body, limits));
    } else {
        let head = render_debt_head_block(idx, debt, layout.now, limits, mode);
        let tail = render_debt_tail_block(idx, debt, limits, mode);
        lines.extend(assemble_debt_lines(
            idx,
            &head,
            &body,
            &DebtOmitted::default(),
            &tail,
        ));
    }
}

fn render_debt_head_block(
    idx: usize,
    debt: &ShowDebtDoc,
    now: TimestampMs,
    limits: DebtLimits,
    mode: ShowMode,
) -> Vec<Line> {
    vec![
        debt_head_line(idx, debt, now, limits, mode),
        labeled_row(
            "",
            vec![sourced(
                format_debt_title(&debt.title, &debt.case, mode),
                Style::Plain,
                format!("/debts/{idx}/title"),
            )],
        ),
    ]
}

fn render_debt_tail_block(
    idx: usize,
    debt: &ShowDebtDoc,
    limits: DebtLimits,
    mode: ShowMode,
) -> Vec<Line> {
    let mut tail = Vec::new();
    render_debt_answer(idx, debt, limits.answer_fields, mode, &mut tail);
    render_debt_guide(idx, debt, mode, &mut tail);
    tail
}

fn assemble_compact_debt(
    idx: usize,
    debt: &ShowDebtDoc,
    now: TimestampMs,
    mut body: DebtBody,
    mut limits: DebtLimits,
) -> Vec<Line> {
    let mut omitted = DebtOmitted::default();
    loop {
        let head = render_debt_head_block(idx, debt, now, limits, ShowMode::Compact);
        let tail = render_debt_tail_block(idx, debt, limits, ShowMode::Compact);
        let lines = assemble_debt_lines(idx, &head, &body, &omitted, &tail);
        if plain(&lines).len() <= DEBT_MAX_BYTES {
            return lines;
        }
        if body.children.pop().is_some() {
            omitted.children = omitted.children.saturating_add(1);
        } else if body.sections.pop().is_some() {
            omitted.sections = omitted.sections.saturating_add(1);
        } else if body.fields.pop().is_some() {
            omitted.fields = omitted.fields.saturating_add(1);
        } else if !limits.shrink_one() {
            return lines;
        }
    }
}

fn assemble_debt_lines(
    idx: usize,
    head: &[Line],
    body: &DebtBody,
    omitted: &DebtOmitted,
    tail: &[Line],
) -> Vec<Line> {
    let mut out = Vec::new();
    out.extend(head.iter().cloned());
    out.extend(body.fields.iter().cloned());
    for sec in &body.sections {
        out.extend(sec.iter().cloned());
    }
    out.extend(body.children.iter().cloned());
    if omitted.any() {
        out.push(debt_overflow_line(idx, omitted));
    }
    out.extend(tail.iter().cloned());
    out
}

fn debt_overflow_line(idx: usize, omitted: &DebtOmitted) -> Line {
    let mut spans = vec![
        Span::label("…"),
        Span::gap(1),
        Span::label("omitted:"),
        Span::gap(1),
    ];
    let items = [
        (omitted.fields, "fields", format!("/debts/{idx}/fields")),
        (
            omitted.sections,
            "sections",
            format!("/debts/{idx}/sections"),
        ),
        (
            omitted.children,
            "children",
            format!("/debts/{idx}/children"),
        ),
    ];
    let mut added = 0usize;
    for (count, label, ptr) in items {
        if count == 0 {
            continue;
        }
        if added > 0 {
            spans.extend([Span::label(","), Span::gap(1)]);
        }
        spans.push(sourced(count.to_string(), Style::Dim, ptr));
        spans.extend([Span::gap(1), Span::label(label)]);
        added = added.saturating_add(1);
    }
    spans.extend([
        Span::gap(1),
        Span::label("·"),
        Span::gap(1),
        Span::label("telar show --full"),
        Span::gap(1),
        Span::label("/"),
        Span::gap(1),
        Span::label("telar show --json"),
    ]);
    labeled_row("", spans)
}

fn format_debt_title(raw: &str, case_id: &str, mode: ShowMode) -> String {
    if mode == ShowMode::Full {
        return raw.to_owned();
    }
    let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let total = raw.chars().count();
    let Some(head) = take_bounded(&clean, TITLE_COMPACT_MAX_CHARS) else {
        return clean;
    };
    format!("{head}… ({total} chars, telar case {case_id} --data)")
}

fn format_compact_meta(raw: &str, mode: ShowMode) -> String {
    if mode == ShowMode::Full {
        return raw.to_owned();
    }
    let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let total = raw.chars().count();
    let Some(head) = take_bounded(&clean, META_COMPACT_MAX_CHARS) else {
        return clean;
    };
    format!("{head}… ({total} chars, telar show --full)")
}

fn take_bounded(clean: &str, max_chars: usize) -> Option<String> {
    let max_bytes = max_chars.saturating_mul(2);
    if clean.chars().count() <= max_chars && clean.len() <= max_bytes {
        return None;
    }
    let mut out = String::new();
    for (count, ch) in clean.chars().enumerate() {
        if count >= max_chars || out.len().saturating_add(ch.len_utf8()) > max_bytes {
            break;
        }
        out.push(ch);
    }
    Some(out)
}

fn debt_head_line(
    idx: usize,
    debt: &ShowDebtDoc,
    now: TimestampMs,
    limits: DebtLimits,
    mode: ShowMode,
) -> Line {
    let since_val = Value::String(debt.state_since.clone());
    let mut spans = vec![
        sourced(debt.case.clone(), Style::Id, format!("/debts/{idx}/case")),
        Span::gap(1),
        sourced(
            format_compact_meta(&debt.shape, mode),
            Style::Plain,
            format!("/debts/{idx}/shape"),
        ),
    ];
    if let Some(variants) = &debt.variants
        && !variants.is_empty()
    {
        append_variants_spans(idx, variants, limits.variants, mode, &mut spans);
    }
    spans.extend([
        Span::gap(1),
        Span::label("·"),
        Span::gap(1),
        sourced(
            format_compact_meta(&debt.state, mode),
            Style::State,
            format!("/debts/{idx}/state"),
        ),
        Span::gap(1),
        Span::label("since"),
        Span::gap(1),
        sourced(
            shown(&format!("/debts/{idx}/stateSince"), &since_val, now),
            Style::Dim,
            format!("/debts/{idx}/stateSince"),
        ),
    ]);
    append_debt_meta(idx, debt, limits.seat_labels, mode, &mut spans);
    labeled_row("owe", spans)
}

fn append_variants_spans(
    idx: usize,
    variants: &[String],
    limit: usize,
    mode: ShowMode,
    spans: &mut Line,
) {
    let shown_count = variants.len().min(limit);
    spans.extend([Span::gap(1), Span::label("(")]);
    for (v_idx, var) in variants.iter().take(shown_count).enumerate() {
        if v_idx > 0 {
            spans.extend([Span::gap(1), Span::label("|"), Span::gap(1)]);
        }
        spans.push(sourced(
            format_compact_meta(var, mode),
            Style::Plain,
            format!("/debts/{idx}/variants/{v_idx}"),
        ));
    }
    if variants.len() > shown_count {
        append_inline_overflow(
            shown_count,
            variants.len().saturating_sub(shown_count),
            format!("/debts/{idx}/variants"),
            spans,
        );
    }
    spans.push(Span::label(")"));
}

fn append_debt_meta(
    idx: usize,
    debt: &ShowDebtDoc,
    label_limit: usize,
    mode: ShowMode,
    spans: &mut Line,
) {
    if let Some(msg) = &debt.message {
        spans.extend([
            Span::gap(1),
            Span::label("message"),
            Span::gap(1),
            sourced(msg.clone(), Style::Id, format!("/debts/{idx}/message")),
        ]);
    }
    if let Some(lbl) = &debt.seat_label {
        let shown_count = lbl.values.len().min(label_limit);
        spans.extend([
            Span::gap(1),
            Span::label("label"),
            Span::gap(1),
            sourced(
                format_compact_meta(&lbl.key, mode),
                Style::Dim,
                format!("/debts/{idx}/seatLabel/key"),
            ),
            Span::label("="),
        ]);
        for (v_idx, val) in lbl.values.iter().take(shown_count).enumerate() {
            if v_idx > 0 {
                spans.push(Span::label(","));
            }
            spans.push(sourced(
                format_compact_meta(val, mode),
                Style::Dim,
                format!("/debts/{idx}/seatLabel/values/{v_idx}"),
            ));
        }
        if lbl.values.len() > shown_count {
            append_inline_overflow(
                shown_count,
                lbl.values.len().saturating_sub(shown_count),
                format!("/debts/{idx}/seatLabel/values"),
                spans,
            );
        }
    }
}

fn list_limit(total: usize, mode: ShowMode) -> usize {
    if mode == ShowMode::Full {
        total
    } else {
        total.min(META_LIST_COMPACT_LIMIT)
    }
}

fn append_inline_overflow(shown_count: usize, omitted: usize, ptr: String, spans: &mut Line) {
    if shown_count > 0 {
        spans.extend([Span::label(","), Span::gap(1)]);
    }
    spans.extend([
        Span::label("…"),
        Span::gap(1),
        sourced(omitted.to_string(), Style::Dim, ptr),
        Span::gap(1),
        Span::label("·"),
        Span::gap(1),
        Span::label("telar show --full"),
        Span::gap(1),
        Span::label("/"),
        Span::gap(1),
        Span::label("telar show --json"),
    ]);
}

fn render_debt_fields(debt_idx: usize, fields: &[ShowBriefFieldDoc], mode: ShowMode) -> Vec<Line> {
    let max_chars = if mode == ShowMode::Full {
        usize::MAX
    } else {
        DEBT_FIELD_BUDGET_CHARS
            .checked_div(fields.len())
            .unwrap_or(FIELD_COMPACT_MAX_CHARS)
            .clamp(40, FIELD_COMPACT_MAX_CHARS)
    };
    let mut out = Vec::with_capacity(fields.len());
    for (f_idx, field) in fields.iter().enumerate() {
        let lbl = if f_idx == 0 { "fields" } else { "" };
        let rendered = format_brief_value(&field.value, max_chars, &field.escape_command, mode);
        out.push(labeled_row(
            lbl,
            vec![
                sourced(
                    format_compact_meta(&field.name, mode),
                    Style::Label,
                    format!("/debts/{debt_idx}/fields/{f_idx}/name"),
                ),
                Span::label(":"),
                Span::gap(1),
                sourced(
                    rendered,
                    Style::Plain,
                    format!("/debts/{debt_idx}/fields/{f_idx}/value"),
                ),
            ],
        ));
    }
    out
}

fn format_brief_value(value: &Value, max_chars: usize, escape_cmd: &str, mode: ShowMode) -> String {
    let raw = match value {
        Value::String(s) => s.clone(),
        Value::Null => String::from("-"),
        Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => value.to_string(),
    };
    if mode == ShowMode::Full {
        return raw;
    }
    let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let total = raw.chars().count();
    let Some(head) = take_bounded(&clean, max_chars) else {
        return clean;
    };
    format!("{head}… ({total} chars, {escape_cmd})")
}

fn render_debt_sections(debt_idx: usize, debt: &ShowDebtDoc, layout: &Layout) -> Vec<Vec<Line>> {
    debt.sections
        .iter()
        .enumerate()
        .map(|(s_idx, sec)| {
            prefix_lines(
                render_view::view(sec, layout),
                &format!("/debts/{debt_idx}/sections/{s_idx}"),
            )
        })
        .collect()
}

fn render_debt_children(debt_idx: usize, debt: &ShowDebtDoc, mode: ShowMode) -> Vec<Line> {
    let mut out = Vec::with_capacity(debt.children.len());
    for (c_idx, child) in debt.children.iter().enumerate() {
        let lbl = if c_idx == 0 { "children" } else { "" };
        let at = |f: &str| format!("/debts/{debt_idx}/children/{c_idx}/{f}");
        let meta =
            |text: &str, style, f: &str| sourced(format_compact_meta(text, mode), style, at(f));
        let mut spans = vec![
            sourced(child.case.clone(), Style::Id, at("case")),
            Span::gap(1),
        ];
        spans.extend([
            meta(&child.protocol, Style::Plain, "protocol"),
            Span::gap(1),
        ]);
        if child.phase == CasePhase::Cancelled.as_str() {
            spans.extend([meta(child.phase, Style::State, "phase"), Span::gap(1)]);
            spans.extend([Span::label("("), Span::label("was"), Span::gap(1)]);
        }
        spans.push(meta(&child.state, Style::State, "state"));
        if child.phase == CasePhase::Cancelled.as_str() {
            spans.push(Span::label(")"));
        }
        if let Some(waiting) = &child.waiting {
            spans.extend([Span::gap(1), meta(waiting, Style::Dim, "waiting")]);
        }
        out.push(labeled_row(lbl, spans));
    }
    out
}

fn render_debt_answer(
    debt_idx: usize,
    debt: &ShowDebtDoc,
    field_limit: usize,
    mode: ShowMode,
    lines: &mut Vec<Line>,
) {
    let mut first = vec![sourced(
        debt.command.clone(),
        Style::Id,
        format!("/debts/{debt_idx}/command"),
    )];
    if !debt.answer_fields.is_empty() {
        let shown_count = debt.answer_fields.len().min(field_limit);
        first.extend([Span::gap(2), Span::label("(")]);
        for (a_idx, f) in debt.answer_fields.iter().take(shown_count).enumerate() {
            if a_idx > 0 {
                first.extend([Span::label(","), Span::gap(1)]);
            }
            first.push(sourced(
                format_compact_meta(f, mode),
                Style::Dim,
                format!("/debts/{debt_idx}/answerFields/{a_idx}"),
            ));
        }
        if debt.answer_fields.len() > shown_count {
            append_inline_overflow(
                shown_count,
                debt.answer_fields.len().saturating_sub(shown_count),
                format!("/debts/{debt_idx}/answerFields"),
                &mut first,
            );
        }
        first.push(Span::label(")"));
    }
    lines.push(labeled_row("answer", first));
    lines.push(labeled_row(
        "",
        vec![sourced(
            debt.dry_run_command.clone(),
            Style::Dim,
            format!("/debts/{debt_idx}/dryRunCommand"),
        )],
    ));
}

fn render_debt_guide(debt_idx: usize, debt: &ShowDebtDoc, mode: ShowMode, lines: &mut Vec<Line>) {
    if mode == ShowMode::Full {
        if let Some(guide) = &debt.guide {
            lines.push(labeled_row(
                "guide",
                vec![sourced(
                    guide.clone(),
                    Style::Plain,
                    format!("/debts/{debt_idx}/guide"),
                )],
            ));
        }
    } else if debt.guide_bytes > 0 {
        lines.push(labeled_row(
            "guide",
            vec![
                sourced(
                    debt.guide_bytes.to_string(),
                    Style::Dim,
                    format!("/debts/{debt_idx}/guideBytes"),
                ),
                Span::gap(1),
                Span::label("bytes"),
                Span::gap(1),
                Span::label("·"),
                Span::gap(1),
                Span::label("telar show --full"),
            ],
        ));
    }
}

fn render_waiting(waiting: &[ShowWaitingDoc], mode: ShowMode, lines: &mut Vec<Line>) {
    let stuck: Vec<(usize, &ShowWaitingDoc)> = waiting
        .iter()
        .enumerate()
        .filter(|(_, item)| item.stuck)
        .collect();
    let normal: Vec<(usize, &ShowWaitingDoc)> = waiting
        .iter()
        .enumerate()
        .filter(|(_, item)| !item.stuck)
        .collect();
    if !stuck.is_empty() {
        render_waiting_group("stuck", "more stuck cases:", &stuck, mode, lines);
    }
    if !normal.is_empty() {
        if !stuck.is_empty() {
            lines.push(Vec::new());
        }
        render_waiting_group(
            "waiting (do nothing; you will be woken)",
            "more waiting cases:",
            &normal,
            mode,
            lines,
        );
    }
}

fn render_waiting_group(
    heading: &str,
    more_label: &str,
    items: &[(usize, &ShowWaitingDoc)],
    mode: ShowMode,
    lines: &mut Vec<Line>,
) {
    lines.push(vec![Span::label(heading)]);
    let limit = if mode == ShowMode::Full {
        items.len()
    } else {
        items.len().min(WAITING_COMPACT_LIMIT)
    };
    for &(idx, item) in items.iter().take(limit) {
        let mut spans = vec![
            Span::gap(2),
            sourced(item.case.clone(), Style::Id, format!("/waiting/{idx}/case")),
            Span::gap(2),
            sourced(
                format_compact_meta(&item.title, mode),
                Style::Plain,
                format!("/waiting/{idx}/title"),
            ),
            Span::gap(2),
        ];
        if item.stuck && item.missing.starts_with("gate broken") {
            spans.extend([Span::label("[gate broken]"), Span::gap(1)]);
        }
        spans.push(sourced(
            format_compact_meta(&item.missing, mode),
            Style::Dim,
            format!("/waiting/{idx}/missing"),
        ));
        lines.push(spans);
    }
    if items.len() > limit {
        let omitted = items.len().saturating_sub(limit);
        lines.push(vec![
            Span::gap(2),
            Span::label("…"),
            Span::gap(1),
            sourced(omitted.to_string(), Style::Dim, String::from("/waiting")),
            Span::gap(1),
            Span::label(more_label),
            Span::gap(1),
            Span::label("telar show --full"),
        ]);
    }
}

fn render_optional_steps(steps: &[ShowOptionalStepDoc], mode: ShowMode, lines: &mut Vec<Line>) {
    lines.push(vec![Span::label("you can also")]);
    if mode == ShowMode::Full {
        for (idx, step) in steps.iter().enumerate() {
            let lbl = if idx == 0 { "optional" } else { "" };
            lines.push(optional_step_line(lbl, idx, step, mode));
        }
        return;
    }
    let groups = group_optional_steps(steps);
    let limit = groups.len().min(OPTIONAL_COMPACT_LIMIT);
    for (row_idx, (case_id, indices)) in groups.iter().take(limit).enumerate() {
        let lbl = if row_idx == 0 { "optional" } else { "" };
        if let &[idx] = indices.as_slice()
            && let Some(step) = steps.get(idx)
        {
            lines.push(optional_step_line(lbl, idx, step, mode));
        } else if let Some(&first_idx) = indices.first() {
            lines.push(folded_optional_step_line(
                lbl,
                first_idx,
                case_id,
                indices.len(),
            ));
        }
    }
    let omitted: usize = groups.iter().skip(limit).map(|(_, list)| list.len()).sum();
    if omitted > 0 {
        lines.push(optional_steps_overflow_line(omitted));
    }
}

type OptionalGroup<'a> = (&'a str, Vec<usize>);

fn group_optional_steps(steps: &[ShowOptionalStepDoc]) -> Vec<OptionalGroup<'_>> {
    let mut groups: Vec<OptionalGroup<'_>> = Vec::new();
    for (idx, step) in steps.iter().enumerate() {
        if let Some((_, list)) = groups.iter_mut().find(|(c, _)| *c == step.case.as_str()) {
            list.push(idx);
        } else {
            groups.push((step.case.as_str(), vec![idx]));
        }
    }
    groups
}

fn folded_optional_step_line(lbl: &str, first_idx: usize, case_id: &str, count: usize) -> Line {
    labeled_row(
        lbl,
        vec![
            sourced(
                case_id.to_owned(),
                Style::Id,
                format!("/optionalSteps/{first_idx}/case"),
            ),
            Span::gap(2),
            sourced(
                count.to_string(),
                Style::Dim,
                format!("/optionalSteps/{first_idx}"),
            ),
            Span::gap(1),
            Span::label("optional steps"),
            Span::gap(1),
            Span::label("·"),
            Span::gap(1),
            Span::label("telar show --full"),
        ],
    )
}

fn optional_steps_overflow_line(omitted: usize) -> Line {
    labeled_row(
        "",
        vec![
            Span::label("…"),
            Span::gap(1),
            sourced(
                omitted.to_string(),
                Style::Dim,
                String::from("/optionalSteps"),
            ),
            Span::gap(1),
            Span::label("more optional steps:"),
            Span::gap(1),
            Span::label("telar show --full"),
        ],
    )
}

fn optional_step_line(lbl: &str, idx: usize, step: &ShowOptionalStepDoc, mode: ShowMode) -> Line {
    let src = |text, style, field| sourced(text, style, format!("/optionalSteps/{idx}/{field}"));
    let meta = |raw: &str| format_compact_meta(raw, mode);
    labeled_row(
        lbl,
        vec![
            src(meta(&step.role), Style::Plain, "role"),
            Span::gap(1),
            src(step.case.clone(), Style::Id, "case"),
            Span::gap(1),
            src(meta(&step.step), Style::State, "step"),
            Span::gap(2),
            src(meta(&step.what), Style::Dim, "what"),
            Span::gap(2),
            src(step.command.clone(), Style::Id, "command"),
        ],
    )
}

fn render_unread(unread: &[ShowMessageDoc], mode: ShowMode, lines: &mut Vec<Line>) {
    for (idx, msg) in unread.iter().enumerate() {
        lines.push(labeled_row(
            if idx == 0 { "unread" } else { "" },
            vec![
                sourced(
                    msg.message.clone(),
                    Style::Id,
                    format!("/unread/{idx}/message"),
                ),
                Span::gap(1),
                sourced(msg.case.clone(), Style::Id, format!("/unread/{idx}/case")),
                Span::gap(1),
                sourced(
                    format_compact_meta(&msg.kind, mode),
                    Style::Plain,
                    format!("/unread/{idx}/kind"),
                ),
                Span::gap(2),
                sourced(
                    msg.command.clone(),
                    Style::Id,
                    format!("/unread/{idx}/command"),
                ),
            ],
        ));
        if let Some(text) = &msg.text {
            let shown_text = format_message_text(text, mode);
            lines.push(labeled_row(
                "",
                vec![sourced(
                    shown_text,
                    Style::Plain,
                    format!("/unread/{idx}/text"),
                )],
            ));
        }
    }
}

fn render_replies(doc: &ShowDoc, mode: ShowMode, lines: &mut Vec<Line>) {
    let gap_before = !doc.replies.is_empty() && (!doc.debts.is_empty() || !doc.unread.is_empty());
    lines.extend(gap_before.then(Vec::new));
    for (idx, reply) in doc.replies.iter().enumerate() {
        let src = |text, style, field| sourced(text, style, format!("/replies/{idx}/{field}"));
        let id = || src(reply.id.clone(), Style::Id, "id");
        let (to, read, gap) = (Span::label("to"), Span::label("telar read"), Span::gap);
        let ask = src(reply.ask_id.clone(), Style::Id, "askId");
        let head = vec![id(), gap(1), to, gap(1), ask, gap(2), read, gap(1), id()];
        lines.push(labeled_row(if idx == 0 { "reply" } else { "" }, head));
        for (label, text) in [("question", &reply.question), ("answer", &reply.answer)] {
            let shown = src(format_message_text(text, mode), Style::Plain, label);
            let row = vec![Span::label(label), Span::gap(1), shown];
            lines.push(labeled_row("", row));
        }
    }
}

fn format_message_text(raw: &str, mode: ShowMode) -> String {
    if mode == ShowMode::Full {
        return raw.to_owned();
    }
    let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let total = raw.chars().count();
    let Some(head) = take_bounded(&clean, MSG_COMPACT_MAX_CHARS) else {
        return clean;
    };
    format!("{head}… ({total} chars, telar show --full)")
}

fn labeled_row(label: &str, spans: Line) -> Line {
    let mut row = if label.is_empty() {
        vec![Span::gap(LABEL_WIDTH)]
    } else {
        vec![
            Span::label(label),
            Span::gap(LABEL_WIDTH.saturating_sub(label.len())),
        ]
    };
    row.extend(spans);
    row
}

const fn sourced(text: String, style: Style, source: String) -> Span {
    Span {
        text,
        style,
        link: None,
        source: Some(source),
    }
}

fn escape_ptr(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}
