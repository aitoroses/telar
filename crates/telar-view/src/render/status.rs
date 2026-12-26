use super::status_summary as summary;

use super::lib::{Line, Span, Style, duration, format_bytes, format_exact_bytes, is_http_url};
use crate::doc::{
    DiskLowerBoundDoc, DiskUsageDoc, LowerBoundOverBudget, StatusActionableDoc, StatusDiskDoc,
    StatusDoc, StatusIdleDoc, StatusInstanceDoc, StatusSinceDoc, StatusStuckDoc, StatusWaitingDoc,
    StatusYourTurnDoc,
};
use crate::layout::{Layout, Toggle};

pub(super) const GROUP_LABEL_WIDTH: usize = 12;

#[must_use]
pub fn status(doc: &StatusDoc, layout: &Layout) -> Vec<Line> {
    render_status(doc, layout, Detail::AllCases)
}

#[must_use]
pub fn status_summary(doc: &StatusDoc, layout: &Layout) -> Vec<Line> {
    render_status(doc, layout, Detail::Summary)
}

#[derive(Clone, Copy)]
enum Detail {
    Summary,
    AllCases,
}

fn render_status(doc: &StatusDoc, layout: &Layout, detail: Detail) -> Vec<Line> {
    let compact = matches!(detail, Detail::Summary);
    let mut lines = Vec::new();
    for (idx, inst) in doc.instances.iter().enumerate() {
        if idx > 0 {
            lines.push(Vec::new());
        }
        render_instance(idx, inst, &mut lines);
    }
    if !doc.instances.is_empty() {
        lines.push(Vec::new());
    }
    if !doc.your_turn.is_empty() {
        render_your_turn_group(&doc.your_turn, layout, &mut lines);
    }
    render_stuck_group(&doc.stuck, &mut lines);
    render_actionable_group("running", "/running", &doc.running, &mut lines);
    let collapsed = if compact {
        summary::render_waiting(doc, &mut lines)
    } else {
        None
    };
    if collapsed.is_none() {
        render_waiting_group(&doc.waiting, &mut lines);
    }
    let count_idle = compact && doc.idle.len() > 1;
    if count_idle {
        lines.push(summary::count_line("idle", doc.idle.len()));
    } else if !doc.idle.is_empty() {
        render_idle_group(&doc.idle, &mut lines);
    }
    if collapsed.is_some() || count_idle {
        lines.push(vec![Span::label(if doc.multi_instance {
            "details: telar status --all --all-cases"
        } else {
            "details: telar status --all-cases"
        })]);
    }
    if let Some(since) = &doc.since {
        lines.push(Vec::new());
        lines.push(render_since(since));
    }
    if !doc.next.is_empty() {
        lines.push(Vec::new());
        lines.push(summary::next_line(doc, collapsed.as_ref()));
    }
    lines
}

pub(super) const fn sourced(text: String, style: Style, pointer: String) -> Span {
    Span {
        text,
        style,
        link: None,
        source: Some(pointer),
    }
}

fn render_instance(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    lines.push(instance_header(idx, inst));
    if !inst.imports.is_empty() {
        lines.push(instance_imports(idx, &inst.imports));
    }
    if let Some(err) = &inst.error {
        lines.push(vec![
            Span::gap(2),
            Span::label("error"),
            Span::gap(2),
            sourced(
                err.code.clone(),
                Style::State,
                format!("/instances/{idx}/error/code"),
            ),
            Span::label(":"),
            Span::gap(1),
            sourced(
                err.message.clone(),
                Style::Plain,
                format!("/instances/{idx}/error/message"),
            ),
        ]);
    }
    if let Some(hint) = &inst.hint {
        lines.push(vec![
            Span::gap(2),
            Span::label("hint"),
            Span::gap(2),
            sourced(hint.clone(), Style::Dim, format!("/instances/{idx}/hint")),
        ]);
    }
    render_instance_checks(idx, inst, lines);
    render_instance_extras(idx, inst, lines);
}

fn instance_header(idx: usize, inst: &StatusInstanceDoc) -> Line {
    let mut spans = vec![
        sourced(
            inst.name.clone(),
            Style::Id,
            format!("/instances/{idx}/name"),
        ),
        Span::gap(1),
        Span::label("·"),
        Span::gap(1),
        Span::label("host"),
        Span::gap(1),
        sourced(
            inst.host.clone(),
            Style::State,
            format!("/instances/{idx}/host"),
        ),
    ];
    if let Some(ver) = &inst.telar_version {
        spans.extend([
            Span::gap(1),
            Span::label("·"),
            Span::gap(1),
            sourced(
                ver.clone(),
                Style::Dim,
                format!("/instances/{idx}/telarVersion"),
            ),
        ]);
    }
    if let Some(cli) = &inst.cli_version {
        spans.extend([
            Span::gap(1),
            Span::label("("),
            Span::label("cli"),
            Span::gap(1),
            sourced(
                cli.clone(),
                Style::Dim,
                format!("/instances/{idx}/cliVersion"),
            ),
            Span::label(")"),
        ]);
    }
    append_install_and_age(idx, inst, &mut spans);
    spans
}

fn append_install_and_age(idx: usize, inst: &StatusInstanceDoc, spans: &mut Line) {
    if let Some(name) = &inst.install_name {
        spans.extend([
            Span::gap(1),
            Span::label("·"),
            Span::gap(1),
            sourced(
                name.clone(),
                Style::Plain,
                format!("/instances/{idx}/installName"),
            ),
        ]);
        if let Some(ver) = &inst.install_version {
            spans.extend([
                Span::gap(1),
                sourced(
                    ver.clone(),
                    Style::Dim,
                    format!("/instances/{idx}/installVersion"),
                ),
            ]);
        }
    } else if let Some(ver) = &inst.install_version {
        spans.extend([
            Span::gap(1),
            Span::label("·"),
            Span::gap(1),
            sourced(
                ver.clone(),
                Style::Dim,
                format!("/instances/{idx}/installVersion"),
            ),
        ]);
    }
    if let Some(age) = inst.last_pass_age_ms {
        spans.extend([
            Span::gap(1),
            Span::label("·"),
            Span::gap(1),
            sourced(
                duration(age),
                Style::Dim,
                format!("/instances/{idx}/lastPassAgeMs"),
            ),
            Span::gap(1),
            Span::label("ago"),
        ]);
    }
}

fn instance_imports(idx: usize, imports: &[String]) -> Line {
    let mut spans = vec![Span::gap(2), Span::label("imports"), Span::gap(2)];
    for (imp_idx, imp) in imports.iter().enumerate() {
        if imp_idx > 0 {
            spans.extend([Span::label(","), Span::gap(1)]);
        }
        spans.push(sourced(
            imp.clone(),
            Style::Dim,
            format!("/instances/{idx}/imports/{imp_idx}"),
        ));
    }
    spans
}

fn render_instance_checks(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    let Some(checks) = &inst.checks else {
        return;
    };
    for (c_idx, chk) in checks.iter().enumerate() {
        let mut spans = vec![
            Span::gap(2),
            Span::label("check"),
            Span::gap(2),
            sourced(
                chk.name.clone(),
                Style::Plain,
                format!("/instances/{idx}/checks/{c_idx}/name"),
            ),
            Span::gap(1),
            Span::label(if chk.ok { "ok" } else { "fail" }),
        ];
        if let Some(detail) = &chk.detail {
            spans.extend([
                Span::gap(1),
                sourced(
                    detail.clone(),
                    Style::Dim,
                    format!("/instances/{idx}/checks/{c_idx}/detail"),
                ),
            ]);
        }
        lines.push(spans);
    }
}

fn render_instance_extras(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    render_disk(idx, inst, lines);
    render_unobservable(idx, inst, lines);
    render_check_errors(idx, inst, lines);
    render_seat_key_errors(idx, inst, lines);
    render_runner_errors(idx, inst, lines);
    render_pinned(idx, inst, lines);
    render_rotated(idx, inst, lines);
    render_inbox(idx, inst, lines);
    render_held(idx, inst, lines);
}

fn render_disk(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    match &inst.disk {
        Some(StatusDiskDoc::Disk(disk)) => render_disk_complete(idx, disk, lines),
        Some(StatusDiskDoc::DiskLowerBound(lb)) => render_disk_lower_bound(idx, lb, lines),
        None => {}
    }
}

fn render_disk_complete(idx: usize, disk: &DiskUsageDoc, lines: &mut Vec<Line>) {
    let total_style = if disk.over_budget {
        Style::State
    } else {
        Style::Plain
    };
    let ptr = |field: &str| format!("/instances/{idx}/disk/{field}");
    let mut spans = vec![
        Span::gap(2),
        Span::label("disk"),
        Span::gap(2),
        sourced(
            format_bytes(disk.total_bytes),
            total_style,
            ptr("totalBytes"),
        ),
        Span::gap(1),
        Span::label("/"),
        Span::gap(1),
        sourced(
            format_bytes(disk.budget_bytes),
            Style::Dim,
            ptr("budgetBytes"),
        ),
        Span::gap(1),
        Span::label("("),
        Span::label("share"),
        Span::gap(1),
        sourced(
            format_bytes(disk.share_bytes),
            Style::Dim,
            ptr("shareBytes"),
        ),
        Span::label(","),
        Span::gap(1),
        Span::label("state"),
        Span::gap(1),
        sourced(
            format_bytes(disk.state_bytes),
            Style::Dim,
            ptr("stateBytes"),
        ),
        Span::label(")"),
    ];
    if disk.over_budget {
        spans.extend([Span::gap(1), Span::label("[over budget]")]);
    }
    lines.push(spans);
}

fn render_disk_lower_bound(idx: usize, lb: &DiskLowerBoundDoc, lines: &mut Vec<Line>) {
    let proven_over = lb.over_budget == LowerBoundOverBudget::Proven;
    let total_style = if proven_over {
        Style::State
    } else {
        Style::Plain
    };
    let ptr = |field: &str| format!("/instances/{idx}/diskLowerBound/{field}");
    let total = format_exact_bytes(lb.total_bytes_at_least);
    let budget = format_bytes(lb.budget_bytes);
    let share = format_bytes(lb.share_bytes);
    let state = format_exact_bytes(lb.state_bytes_at_least);
    let mut spans = vec![
        Span::gap(2),
        Span::label("disk"),
        Span::gap(2),
        Span::label("at least"),
        Span::gap(1),
        sourced(total, total_style, ptr("totalBytesAtLeast")),
        Span::gap(1),
        Span::label("/"),
        Span::gap(1),
        sourced(budget, Style::Dim, ptr("budgetBytes")),
        Span::gap(1),
        Span::label("("),
        Span::label("share"),
        Span::gap(1),
        sourced(share, Style::Dim, ptr("shareBytes")),
        Span::label(","),
        Span::gap(1),
        Span::label("state"),
        Span::gap(1),
        Span::label("at least"),
        Span::gap(1),
        sourced(state, Style::Dim, ptr("stateBytesAtLeast")),
        Span::label(")"),
        Span::gap(1),
        Span::label("[incomplete]"),
        Span::gap(1),
        Span::label("·"),
        Span::gap(1),
        sourced(lb.reason.clone(), Style::Dim, ptr("reason")),
    ];
    if proven_over {
        spans.extend([Span::gap(1), Span::label("[over budget]")]);
    }
    lines.push(spans);
}

fn render_unobservable(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    for (u_idx, item) in inst.unobservable.iter().enumerate() {
        lines.push(vec![
            Span::gap(2),
            Span::label("unobservable"),
            Span::gap(2),
            sourced(
                item.check.clone(),
                Style::Plain,
                format!("/instances/{idx}/unobservable/{u_idx}/check"),
            ),
            Span::label(":"),
            Span::gap(1),
            sourced(
                item.why.clone(),
                Style::Dim,
                format!("/instances/{idx}/unobservable/{u_idx}/why"),
            ),
        ]);
    }
}

fn render_check_errors(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    for (e_idx, item) in inst.check_errors.iter().enumerate() {
        lines.push(vec![
            Span::gap(2),
            Span::label("check error"),
            Span::gap(2),
            sourced(
                item.check.clone(),
                Style::Plain,
                format!("/instances/{idx}/checkErrors/{e_idx}/check"),
            ),
            Span::gap(1),
            sourced(
                item.code.clone(),
                Style::State,
                format!("/instances/{idx}/checkErrors/{e_idx}/code"),
            ),
            Span::label(":"),
            Span::gap(1),
            sourced(
                item.message.clone(),
                Style::Dim,
                format!("/instances/{idx}/checkErrors/{e_idx}/message"),
            ),
        ]);
    }
}

fn render_seat_key_errors(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    for (s_idx, item) in inst.seat_key_errors.iter().enumerate() {
        lines.push(vec![
            Span::gap(2),
            Span::label("seat error"),
            Span::gap(2),
            sourced(
                item.role.clone(),
                Style::Plain,
                format!("/instances/{idx}/seatKeyErrors/{s_idx}/role"),
            ),
            Span::gap(1),
            sourced(
                item.case.clone(),
                Style::Id,
                format!("/instances/{idx}/seatKeyErrors/{s_idx}/case"),
            ),
            Span::gap(1),
            sourced(
                item.code.clone(),
                Style::State,
                format!("/instances/{idx}/seatKeyErrors/{s_idx}/code"),
            ),
            Span::label(":"),
            Span::gap(1),
            sourced(
                item.message.clone(),
                Style::Dim,
                format!("/instances/{idx}/seatKeyErrors/{s_idx}/message"),
            ),
        ]);
    }
}

fn render_runner_errors(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    for (r_idx, item) in inst.runner_errors.iter().enumerate() {
        let base = format!("/instances/{idx}/runnerErrors/{r_idx}");
        let sp = |t: String, s, f| sourced(t, s, format!("{base}/{f}"));
        lines.push(vec![
            Span::gap(2),
            Span::label("runner error"),
            Span::gap(2),
            sp(item.role.clone(), Style::Plain, "role"),
            Span::gap(1),
            sp(item.operation.clone(), Style::Dim, "operation"),
            Span::gap(1),
            sp(item.code.clone(), Style::State, "code"),
            Span::label(":"),
            Span::gap(1),
            sp(item.message.clone(), Style::Dim, "message"),
            Span::gap(1),
            Span::label("("),
            sp(
                item.consecutive_failures.to_string(),
                Style::Dim,
                "consecutiveFailures",
            ),
            Span::gap(1),
            Span::label("failures"),
            Span::label(")"),
        ]);
    }
}

fn render_pinned(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    for (p_idx, item) in inst.pinned.iter().enumerate() {
        let short_ver: String = item.version.chars().take(12).collect();
        lines.push(vec![
            Span::gap(2),
            Span::label("pinned"),
            Span::gap(2),
            sourced(
                item.case.clone(),
                Style::Id,
                format!("/instances/{idx}/pinned/{p_idx}/case"),
            ),
            Span::gap(1),
            sourced(
                item.protocol.clone(),
                Style::Plain,
                format!("/instances/{idx}/pinned/{p_idx}/protocol"),
            ),
            Span::gap(1),
            sourced(
                item.state.clone(),
                Style::State,
                format!("/instances/{idx}/pinned/{p_idx}/state"),
            ),
            Span::gap(1),
            sourced(
                short_ver,
                Style::Dim,
                format!("/instances/{idx}/pinned/{p_idx}/version"),
            ),
            Span::gap(1),
            sourced(
                item.why.clone(),
                Style::Dim,
                format!("/instances/{idx}/pinned/{p_idx}/why"),
            ),
        ]);
    }
}

fn render_rotated(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    for (r_idx, item) in inst.rotated_seats.iter().enumerate() {
        let mut spans = vec![
            Span::gap(2),
            Span::label("rotated"),
            Span::gap(2),
            sourced(
                item.role.clone(),
                Style::Plain,
                format!("/instances/{idx}/rotatedSeats/{r_idx}/role"),
            ),
        ];
        if let Some(case) = &item.case {
            spans.extend([
                Span::gap(1),
                sourced(
                    case.clone(),
                    Style::Id,
                    format!("/instances/{idx}/rotatedSeats/{r_idx}/case"),
                ),
            ]);
        }
        spans.extend([
            Span::gap(1),
            sourced(
                item.rotations.to_string(),
                Style::Dim,
                format!("/instances/{idx}/rotatedSeats/{r_idx}/rotations"),
            ),
            Span::gap(1),
            Span::label("rotations"),
        ]);
        lines.push(spans);
    }
}

fn push_inbox_cases(cases: &[String], base: &str, spans: &mut Line) {
    if cases.is_empty() {
        return;
    }
    spans.push(Span::gap(1));
    for (c_idx, cid) in cases.iter().enumerate() {
        if c_idx > 0 {
            spans.extend([Span::label(","), Span::gap(1)]);
        }
        spans.push(sourced(
            cid.clone(),
            Style::Id,
            format!("{base}/cases/{c_idx}"),
        ));
    }
}

fn render_inbox(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    for (q_idx, item) in inst.inbox.iter().enumerate() {
        let base = format!("/instances/{idx}/inbox/{q_idx}");
        let mut spans = vec![
            Span::gap(2),
            Span::label("inbox"),
            Span::gap(2),
            sourced(item.id.clone(), Style::Id, format!("{base}/id")),
            Span::gap(1),
            sourced(item.role.clone(), Style::Plain, format!("{base}/role")),
        ];
        push_inbox_cases(&item.cases, &base, &mut spans);
        spans.extend([
            Span::label(":"),
            Span::gap(1),
            sourced(
                item.question.clone(),
                Style::Plain,
                format!("{base}/question"),
            ),
        ]);
        lines.push(spans);
    }
}

fn render_held(idx: usize, inst: &StatusInstanceDoc, lines: &mut Vec<Line>) {
    for (hi, item) in inst.held_seats.iter().enumerate() {
        let p = |f| format!("/instances/{idx}/heldSeats/{hi}/{f}");
        let mut s = vec![Span::gap(2), Span::label("held"), Span::gap(2)];
        s.push(sourced(item.role.clone(), Style::Plain, p("role")));
        if let Some(c) = &item.case {
            s.extend([Span::gap(1), sourced(c.clone(), Style::Id, p("case"))]);
        }
        s.extend([
            Span::gap(1),
            sourced(item.surface.clone(), Style::Dim, p("surface")),
        ]);
        lines.push(s);
    }
}

fn empty_group_line(label: &str) -> Line {
    vec![
        Span::label(label),
        Span::gap(GROUP_LABEL_WIDTH.saturating_sub(label.len()).max(2)),
        Span::label("nothing"),
    ]
}

pub(super) fn push_case_id_spans(
    instance: Option<&str>,
    case: &str,
    ptr_base: &str,
    spans: &mut Line,
) {
    if let Some(inst) = instance {
        spans.push(sourced(
            inst.to_owned(),
            Style::Id,
            format!("{ptr_base}/instance"),
        ));
        spans.push(Span::label("/"));
    }
    spans.push(sourced(
        case.to_owned(),
        Style::Id,
        format!("{ptr_base}/case"),
    ));
}

fn render_your_turn_group(items: &[StatusYourTurnDoc], layout: &Layout, lines: &mut Vec<Line>) {
    lines.push(vec![Span::label("your turn")]);
    for (idx, item) in items.iter().enumerate() {
        let base = format!("/yourTurn/{idx}");
        let mut spans = vec![
            Span::gap(2),
            sourced(
                item.question.clone(),
                Style::Plain,
                format!("{base}/question"),
            ),
        ];
        if let Some(url) = &item.link {
            spans.push(Span::gap(2));
            spans.push(your_turn_link_span(
                url,
                item.link_label.as_deref(),
                &base,
                layout,
            ));
        }
        lines.push(spans);
    }
}

fn your_turn_link_span(url: &str, link_label: Option<&str>, base: &str, layout: &Layout) -> Span {
    if layout.links == Toggle::On && is_http_url(url) {
        let (text, field) = link_label.map_or((url, "link"), |label| (label, "linkLabel"));
        return Span {
            text: text.to_owned(),
            style: Style::Id,
            link: Some(url.to_owned()),
            source: Some(format!("{base}/{field}")),
        };
    }
    sourced(url.to_owned(), Style::Id, format!("{base}/link"))
}

fn render_actionable_group(
    label: &str,
    ptr_root: &str,
    items: &[StatusActionableDoc],
    lines: &mut Vec<Line>,
) {
    if items.is_empty() {
        lines.push(empty_group_line(label));
        return;
    }
    lines.push(vec![Span::label(label)]);
    for (idx, item) in items.iter().enumerate() {
        let base = format!("{ptr_root}/{idx}");
        let mut spans = vec![Span::gap(2)];
        push_case_id_spans(item.instance.as_deref(), &item.case, &base, &mut spans);
        spans.extend([
            Span::gap(2),
            sourced(item.title.clone(), Style::Plain, format!("{base}/title")),
            Span::gap(2),
            sourced(item.state.clone(), Style::State, format!("{base}/state")),
            Span::gap(1),
            Span::label("·"),
            Span::gap(1),
        ]);
        for (r_idx, role) in item.roles.iter().enumerate() {
            if r_idx > 0 {
                spans.extend([Span::label(","), Span::gap(1)]);
            }
            spans.push(sourced(
                role.clone(),
                Style::Plain,
                format!("{base}/roles/{r_idx}"),
            ));
        }
        spans.extend([
            Span::gap(1),
            Span::label("·"),
            Span::gap(1),
            sourced(duration(item.age_ms), Style::Dim, format!("{base}/ageMs")),
        ]);
        lines.push(spans);
    }
}

fn render_stuck_group(items: &[StatusStuckDoc], lines: &mut Vec<Line>) {
    if items.is_empty() {
        lines.push(empty_group_line("stuck"));
        return;
    }
    lines.push(vec![Span::label("stuck")]);
    for (idx, item) in items.iter().enumerate() {
        let base = format!("/stuck/{idx}");
        let mut spans = vec![Span::gap(2)];
        push_case_id_spans(item.instance.as_deref(), &item.case, &base, &mut spans);
        spans.extend([
            Span::gap(2),
            sourced(item.title.clone(), Style::Plain, format!("{base}/title")),
            Span::gap(2),
            sourced(item.state.clone(), Style::State, format!("{base}/state")),
        ]);
        if let Some(role) = &item.role {
            spans.extend([
                Span::gap(1),
                Span::label("·"),
                Span::gap(1),
                sourced(role.clone(), Style::Plain, format!("{base}/role")),
            ]);
        }
        push_gate_broken_badge(&mut spans, &item.reason);
        spans.extend([
            Span::gap(1),
            Span::label("·"),
            Span::gap(1),
            sourced(item.reason.clone(), Style::Plain, format!("{base}/reason")),
            Span::gap(1),
            Span::label("·"),
            Span::gap(1),
            sourced(duration(item.age_ms), Style::Dim, format!("{base}/ageMs")),
        ]);
        lines.push(spans);
        if let Some(reply) = &item.last_reply {
            lines.push(vec![
                Span::gap(4),
                Span::label("last reply:"),
                Span::gap(1),
                sourced(reply.clone(), Style::Dim, format!("{base}/lastReply")),
            ]);
        }
    }
}

fn push_gate_broken_badge(spans: &mut Line, reason: &str) {
    if reason.starts_with("gate broken") {
        spans.extend([
            Span::gap(1),
            Span::label("·"),
            Span::gap(1),
            Span::label("[gate broken]"),
        ]);
    }
}

fn render_waiting_group(items: &[StatusWaitingDoc], lines: &mut Vec<Line>) {
    if items.is_empty() {
        lines.push(empty_group_line("waiting"));
        return;
    }
    lines.push(vec![Span::label("waiting")]);
    for (idx, item) in items.iter().enumerate() {
        lines.push(waiting_line(idx, item));
    }
}

pub(super) fn waiting_line(idx: usize, item: &StatusWaitingDoc) -> Line {
    let base = format!("/waiting/{idx}");
    let mut spans = vec![Span::gap(2)];
    push_case_id_spans(item.instance.as_deref(), &item.case, &base, &mut spans);
    spans.extend([
        Span::gap(2),
        sourced(item.title.clone(), Style::Plain, format!("{base}/title")),
        Span::gap(2),
        sourced(
            item.missing.clone(),
            Style::Plain,
            format!("{base}/missing"),
        ),
        Span::gap(1),
        Span::label("·"),
        Span::gap(1),
        sourced(duration(item.age_ms), Style::Dim, format!("{base}/ageMs")),
    ]);
    spans
}

fn render_idle_group(items: &[StatusIdleDoc], lines: &mut Vec<Line>) {
    lines.push(vec![Span::label("idle")]);
    for (idx, item) in items.iter().enumerate() {
        let base = format!("/idle/{idx}");
        let mut spans = vec![Span::gap(2)];
        push_case_id_spans(item.instance.as_deref(), &item.case, &base, &mut spans);
        spans.extend([
            Span::gap(2),
            sourced(item.title.clone(), Style::Plain, format!("{base}/title")),
            Span::gap(2),
            Span::label("idle"),
            Span::gap(1),
            Span::label("·"),
            Span::gap(1),
            Span::label("last step"),
            Span::gap(1),
            sourced(duration(item.age_ms), Style::Dim, format!("{base}/ageMs")),
            Span::gap(1),
            Span::label("ago"),
        ]);
        lines.push(spans);
    }
}

fn render_since(since: &StatusSinceDoc) -> Line {
    vec![
        Span::label("since"),
        Span::gap(1),
        sourced(since.raw.clone(), Style::Dim, String::from("/since/raw")),
        Span::gap(2),
        Span::label("opened"),
        Span::gap(1),
        sourced(
            since.opened.to_string(),
            Style::Plain,
            String::from("/since/opened"),
        ),
        Span::gap(1),
        Span::label("·"),
        Span::gap(1),
        Span::label("closed"),
        Span::gap(1),
        sourced(
            since.closed.to_string(),
            Style::Plain,
            String::from("/since/closed"),
        ),
        Span::gap(1),
        Span::label("·"),
        Span::gap(1),
        Span::label("cancelled"),
        Span::gap(1),
        sourced(
            since.cancelled.to_string(),
            Style::Plain,
            String::from("/since/cancelled"),
        ),
    ]
}

pub(super) fn render_next(next: &[String]) -> Line {
    let mut spans = vec![Span::label("next:"), Span::gap(1)];
    for (idx, cmd) in next.iter().enumerate() {
        if idx > 0 {
            spans.extend([Span::gap(1), Span::label("·"), Span::gap(1)]);
        }
        spans.push(sourced(cmd.clone(), Style::Dim, format!("/next/{idx}")));
    }
    spans
}
