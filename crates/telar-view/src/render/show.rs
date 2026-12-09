use super::lib::{Line, Span, Style, plain, prefix_lines, shown};
use super::view as render_view;
use crate::build::ShowMode;
use crate::doc::{
    ShowBriefFieldDoc, ShowDebtDoc, ShowDoc, ShowMessageDoc, ShowOptionalStepDoc, ShowSeatDoc,
};
use crate::layout::Layout;
use serde_json::Value;
use telar_core::world::TimestampMs;

const LABEL_WIDTH: usize = 13;
const OPTIONAL_COMPACT_LIMIT: usize = 10;
const DEBT_FIELD_BUDGET_CHARS: usize = 3_600;
const FIELD_COMPACT_MAX_CHARS: usize = 240;
const TITLE_COMPACT_MAX_CHARS: usize = 160;
const MSG_COMPACT_MAX_CHARS: usize = 400;
const DEBT_MAX_BYTES: usize = 8_192;

#[must_use]
pub fn show(doc: &ShowDoc, layout: &Layout, mode: ShowMode) -> Vec<Line> {
    let mut lines = Vec::new();
    let is_empty = doc.debts.is_empty() && doc.unread.is_empty();
    if is_empty && mode == ShowMode::Compact {
        lines.push(empty_line(doc));
        if !doc.optional_steps.is_empty() {
            lines.push(Vec::new());
            render_optional_steps(&doc.optional_steps, ShowMode::Compact, &mut lines);
        }
        return lines;
    }
    lines.push(seat_header_line(&doc.seat, &doc.instance));
    if is_empty {
        lines.push(empty_line(doc));
    }
    for (idx, debt) in doc.debts.iter().enumerate() {
        lines.push(Vec::new());
        render_debt(idx, debt, layout, mode, &mut lines);
    }
    if !doc.optional_steps.is_empty() {
        lines.push(Vec::new());
        render_optional_steps(&doc.optional_steps, mode, &mut lines);
    }
    if !doc.unread.is_empty() {
        lines.push(Vec::new());
        render_unread(&doc.unread, mode, &mut lines);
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

fn empty_line(doc: &ShowDoc) -> Line {
    vec![
        Span::label("nothing waits on"),
        Span::gap(1),
        sourced(
            doc.seat.role.clone(),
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

fn seat_header_line(seat: &ShowSeatDoc, instance: &str) -> Line {
    let mut spans = vec![
        sourced(seat.role.clone(), Style::Plain, String::from("/seat/role")),
        Span::gap(1),
        sourced(seat.id.clone(), Style::Id, String::from("/seat/id")),
    ];
    append_binding_spans(seat, &mut spans);
    spans.extend([
        Span::gap(1),
        Span::label("in"),
        Span::gap(1),
        sourced(instance.to_owned(), Style::Plain, String::from("/instance")),
    ]);
    append_seat_labels(seat, &mut spans);
    labeled_row("you", spans)
}

fn append_binding_spans(seat: &ShowSeatDoc, spans: &mut Line) {
    let b = &seat.binding;
    if let Some(proto) = &b.protocol
        && let Some(case) = &b.case
    {
        spans.extend([
            Span::gap(1),
            Span::label("on"),
            Span::gap(1),
            sourced(
                proto.clone(),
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
                field.clone(),
                Style::Plain,
                String::from("/seat/binding/field"),
            ),
            Span::label("="),
            sourced(
                value.clone(),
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
    let mut block = Vec::new();
    block.push(debt_head_line(idx, debt, layout.now));
    let shown_title = format_debt_title(&debt.title, &debt.case, mode);
    block.push(labeled_row(
        "",
        vec![sourced(
            shown_title,
            Style::Plain,
            format!("/debts/{idx}/title"),
        )],
    ));
    render_debt_fields(idx, &debt.fields, mode, &mut block);
    render_debt_sections(idx, debt, layout, &mut block);
    render_debt_children(idx, debt, &mut block);
    render_debt_answer(idx, debt, &mut block);
    render_debt_guide(idx, debt, mode, &mut block);
    if mode == ShowMode::Compact {
        enforce_debt_budget(&mut block);
    }
    lines.extend(block);
}

fn format_debt_title(raw: &str, case_id: &str, mode: ShowMode) -> String {
    if mode == ShowMode::Full {
        return raw.to_owned();
    }
    let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let total = raw.chars().count();
    if clean.chars().count() <= TITLE_COMPACT_MAX_CHARS {
        return clean;
    }
    let head: String = clean.chars().take(TITLE_COMPACT_MAX_CHARS).collect();
    format!("{head}… ({total} chars, telar case {case_id} --data)")
}

fn debt_head_line(idx: usize, debt: &ShowDebtDoc, now: TimestampMs) -> Line {
    let since_val = Value::String(debt.state_since.clone());
    let mut spans = vec![
        sourced(debt.case.clone(), Style::Id, format!("/debts/{idx}/case")),
        Span::gap(1),
        sourced(
            debt.shape.clone(),
            Style::Plain,
            format!("/debts/{idx}/shape"),
        ),
    ];
    if let Some(variants) = &debt.variants
        && !variants.is_empty()
    {
        spans.extend([Span::gap(1), Span::label("(")]);
        for (v_idx, var) in variants.iter().enumerate() {
            if v_idx > 0 {
                spans.extend([Span::gap(1), Span::label("|"), Span::gap(1)]);
            }
            spans.push(sourced(
                var.clone(),
                Style::Plain,
                format!("/debts/{idx}/variants/{v_idx}"),
            ));
        }
        spans.push(Span::label(")"));
    }
    spans.extend([
        Span::gap(1),
        Span::label("·"),
        Span::gap(1),
        sourced(
            debt.state.clone(),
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
    append_debt_meta(idx, debt, &mut spans);
    labeled_row("owe", spans)
}

fn append_debt_meta(idx: usize, debt: &ShowDebtDoc, spans: &mut Line) {
    if let Some(msg) = &debt.message {
        spans.extend([
            Span::gap(1),
            Span::label("message"),
            Span::gap(1),
            sourced(msg.clone(), Style::Id, format!("/debts/{idx}/message")),
        ]);
    }
    if let Some(lbl) = &debt.seat_label {
        spans.extend([
            Span::gap(1),
            Span::label("label"),
            Span::gap(1),
            sourced(
                lbl.key.clone(),
                Style::Dim,
                format!("/debts/{idx}/seatLabel/key"),
            ),
            Span::label("="),
        ]);
        for (v_idx, val) in lbl.values.iter().enumerate() {
            if v_idx > 0 {
                spans.push(Span::label(","));
            }
            spans.push(sourced(
                val.clone(),
                Style::Dim,
                format!("/debts/{idx}/seatLabel/values/{v_idx}"),
            ));
        }
    }
}

fn render_debt_fields(
    debt_idx: usize,
    fields: &[ShowBriefFieldDoc],
    mode: ShowMode,
    lines: &mut Vec<Line>,
) {
    let max_chars = if mode == ShowMode::Full {
        usize::MAX
    } else {
        DEBT_FIELD_BUDGET_CHARS
            .checked_div(fields.len())
            .unwrap_or(FIELD_COMPACT_MAX_CHARS)
            .clamp(40, FIELD_COMPACT_MAX_CHARS)
    };
    for (f_idx, field) in fields.iter().enumerate() {
        let lbl = if f_idx == 0 { "fields" } else { "" };
        let rendered = format_brief_value(&field.value, max_chars, &field.escape_command, mode);
        lines.push(labeled_row(
            lbl,
            vec![
                sourced(
                    field.name.clone(),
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
    if clean.chars().count() <= max_chars {
        return clean;
    }
    let head: String = clean.chars().take(max_chars).collect();
    format!("{head}… ({total} chars, {escape_cmd})")
}

fn render_debt_sections(
    debt_idx: usize,
    debt: &ShowDebtDoc,
    layout: &Layout,
    lines: &mut Vec<Line>,
) {
    for (s_idx, sec) in debt.sections.iter().enumerate() {
        let sec_lines = render_view::view(sec, layout);
        lines.extend(prefix_lines(
            sec_lines,
            &format!("/debts/{debt_idx}/sections/{s_idx}"),
        ));
    }
}

fn render_debt_children(debt_idx: usize, debt: &ShowDebtDoc, lines: &mut Vec<Line>) {
    for (c_idx, child) in debt.children.iter().enumerate() {
        let lbl = if c_idx == 0 { "children" } else { "" };
        let mut spans = vec![
            sourced(
                child.case.clone(),
                Style::Id,
                format!("/debts/{debt_idx}/children/{c_idx}/case"),
            ),
            Span::gap(1),
            sourced(
                child.protocol.clone(),
                Style::Plain,
                format!("/debts/{debt_idx}/children/{c_idx}/protocol"),
            ),
            Span::gap(1),
            sourced(
                child.state.clone(),
                Style::State,
                format!("/debts/{debt_idx}/children/{c_idx}/state"),
            ),
        ];
        if let Some(waiting) = &child.waiting {
            spans.extend([
                Span::gap(1),
                sourced(
                    waiting.clone(),
                    Style::Dim,
                    format!("/debts/{debt_idx}/children/{c_idx}/waiting"),
                ),
            ]);
        }
        lines.push(labeled_row(lbl, spans));
    }
}

fn render_debt_answer(debt_idx: usize, debt: &ShowDebtDoc, lines: &mut Vec<Line>) {
    let mut first = vec![sourced(
        debt.command.clone(),
        Style::Id,
        format!("/debts/{debt_idx}/command"),
    )];
    if !debt.answer_fields.is_empty() {
        first.extend([Span::gap(2), Span::label("(")]);
        for (a_idx, f) in debt.answer_fields.iter().enumerate() {
            if a_idx > 0 {
                first.extend([Span::label(","), Span::gap(1)]);
            }
            first.push(sourced(
                f.clone(),
                Style::Dim,
                format!("/debts/{debt_idx}/answerFields/{a_idx}"),
            ));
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

fn enforce_debt_budget(block: &mut Vec<Line>) {
    while plain(block).len() > DEBT_MAX_BYTES && block.len() > 3 {
        let drop_idx = block.len().saturating_sub(3);
        block.remove(drop_idx);
    }
}

fn render_optional_steps(steps: &[ShowOptionalStepDoc], mode: ShowMode, lines: &mut Vec<Line>) {
    let limit = if mode == ShowMode::Full {
        steps.len()
    } else {
        steps.len().min(OPTIONAL_COMPACT_LIMIT)
    };
    for (idx, step) in steps.iter().take(limit).enumerate() {
        lines.push(optional_step_line(idx, step));
    }
    if steps.len() > limit {
        lines.push(labeled_row(
            "",
            vec![
                Span::label("…"),
                Span::gap(1),
                Span::label("more optional steps:"),
                Span::gap(1),
                Span::label("telar show --full"),
            ],
        ));
    }
}

fn optional_step_line(idx: usize, step: &ShowOptionalStepDoc) -> Line {
    let lbl = if idx == 0 { "optional" } else { "" };
    labeled_row(
        lbl,
        vec![
            sourced(
                step.role.clone(),
                Style::Plain,
                format!("/optionalSteps/{idx}/role"),
            ),
            Span::gap(1),
            sourced(
                step.case.clone(),
                Style::Id,
                format!("/optionalSteps/{idx}/case"),
            ),
            Span::gap(1),
            sourced(
                step.step.clone(),
                Style::State,
                format!("/optionalSteps/{idx}/step"),
            ),
            Span::gap(2),
            sourced(
                step.what.clone(),
                Style::Dim,
                format!("/optionalSteps/{idx}/what"),
            ),
            Span::gap(2),
            sourced(
                step.command.clone(),
                Style::Id,
                format!("/optionalSteps/{idx}/command"),
            ),
        ],
    )
}

fn render_unread(unread: &[ShowMessageDoc], mode: ShowMode, lines: &mut Vec<Line>) {
    for (idx, msg) in unread.iter().enumerate() {
        let lbl = if idx == 0 { "unread" } else { "" };
        lines.push(labeled_row(
            lbl,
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
                    msg.kind.clone(),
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

fn format_message_text(raw: &str, mode: ShowMode) -> String {
    if mode == ShowMode::Full {
        return raw.to_owned();
    }
    let clean: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let total = raw.chars().count();
    if clean.chars().count() <= MSG_COMPACT_MAX_CHARS {
        return clean;
    }
    let head: String = clean.chars().take(MSG_COMPACT_MAX_CHARS).collect();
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
