use super::lib::{FieldError, Line, Span, Style, shown, suggest};
use crate::doc::{CasesDoc, CasesRow, CasesScope};
use crate::layout::{Layout, Toggle};
use core::mem;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::world::TimestampMs;

type ColSpec = (&'static str, &'static str, &'static str, Style);

const SIMPLE_COLS: &[ColSpec] = &[
    ("instance", "instance", "INSTANCE", Style::Plain),
    ("protocol", "protocol", "PROTOCOL", Style::Plain),
    ("phase", "phase", "PHASE", Style::Plain),
    ("depth", "depth", "DEPTH", Style::Plain),
    ("openedAt", "openedAt", "OPENED", Style::Dim),
    ("stateSince", "stateSince", "STATE SINCE", Style::Dim),
    ("age", "ageMs", "AGE", Style::Dim),
    ("ageMs", "ageMs", "AGE", Style::Dim),
    ("title", "title", "TITLE", Style::Plain),
];

const SPECIAL_FIELDS: &[&str] = &["case", "state", "parent", "waitingOn", "cost"];

#[derive(Clone, PartialEq, Eq)]
enum Col {
    Case,
    State { with_age: bool },
    WaitingOn,
    Cost,
    Parent,
    Simple(&'static str, &'static str, Style),
    Data(String),
}

impl Col {
    fn header(&self) -> String {
        match self {
            Self::Case => String::from("CASE"),
            Self::State { .. } => String::from("STATE"),
            Self::WaitingOn => String::from("WAITS ON"),
            Self::Cost => String::from("COST"),
            Self::Parent => String::from("PARENT"),
            Self::Simple(_, h, _) => (*h).to_owned(),
            Self::Data(k) => k.to_ascii_uppercase(),
        }
    }

    const fn json_key(&self) -> &str {
        match self {
            Self::Case => "case",
            Self::State { .. } => "state",
            Self::WaitingOn => "waitingOn",
            Self::Cost => "cost",
            Self::Parent => "parent",
            Self::Simple(k, _, _) => k,
            Self::Data(k) => k.as_str(),
        }
    }
}

type InstanceGroup<'a> = (&'a str, Vec<usize>);
type FoldSlot = (usize, usize);

struct RenderCtx<'a> {
    doc: &'a CasesDoc,
    val: Value,
    max_w: Option<usize>,
    now: TimestampMs,
    lines: Vec<Line>,
    dropped: Vec<&'static str>,
    title_cut: bool,
}

pub fn cases_json_fields(doc: &CasesDoc, fields: &[String]) -> Result<String, FieldError> {
    let cols = resolve_cols(doc, fields)?;
    let rows = doc.rows.iter().map(|r| pick_row_json(r, &cols)).collect();
    let fnames = cols
        .iter()
        .map(|c| Value::String(c.json_key().to_owned()))
        .collect();
    let mut out = Map::new();
    out.insert(String::from("fields"), Value::Array(fnames));
    out.insert(String::from("rows"), Value::Array(rows));
    Ok(Value::Object(out).to_string())
}

fn pick_row_json(row: &CasesRow, cols: &[Col]) -> Value {
    let raw = serde_json::to_value(row).unwrap_or(Value::Null);
    let mut out = Map::new();
    for col in cols {
        let v = if let Col::Data(k) = col {
            row.data.get(k)
        } else {
            raw.get(col.json_key())
        };
        out.insert(col.json_key().to_owned(), v.cloned().unwrap_or(Value::Null));
    }
    Value::Object(out)
}

pub fn cases(
    doc: &CasesDoc,
    fields: &[String],
    wide: Toggle,
    layout: &Layout,
) -> Result<Vec<Line>, FieldError> {
    let cols = resolve_cols(doc, fields)?;
    if doc.rows.is_empty() && doc.skipped.is_empty() {
        return Ok(vec![vec![Span::label("No matching cases.")]]);
    }
    let mut ctx = RenderCtx {
        doc,
        val: serde_json::to_value(doc).unwrap_or(Value::Null),
        max_w: (wide == Toggle::Off)
            .then_some(layout.width)
            .flatten()
            .map(usize::from),
        now: layout.now,
        lines: Vec::new(),
        dropped: Vec::new(),
        title_cut: false,
    };
    if !doc.rows.is_empty() {
        if doc.multi_instance.is_multi() {
            render_multi(&mut ctx, &cols);
        } else {
            render_section(&mut ctx, &(0..doc.rows.len()).collect::<Vec<_>>(), cols);
        }
    }
    if doc.overflow.is_some() {
        let left = vec![
            Span::label("…"),
            Span::gap(1),
            val_span(&ctx.val, "/overflow/summary", Style::Dim, ctx.now),
        ];
        let cmd = val_span(&ctx.val, "/overflow/command", Style::Dim, ctx.now);
        push_split_command(&mut ctx, left, cmd);
    }
    if !doc.skipped.is_empty() {
        let mut line = skipped_line(doc, &ctx.val, ctx.now);
        if let Some(w) = ctx.max_w
            && truncate_spans(&mut line, w)
        {
            ctx.title_cut = true;
        }
        ctx.lines.push(line);
    }
    if let Some(w) = ctx.max_w
        && (!ctx.dropped.is_empty() || ctx.title_cut)
    {
        push_hidden_footer(&mut ctx, w);
    }
    Ok(ctx.lines)
}

fn resolve_cols(doc: &CasesDoc, fields: &[String]) -> Result<Vec<Col>, FieldError> {
    if fields.is_empty() {
        return Ok(vec![
            Col::Case,
            Col::State { with_age: true },
            Col::WaitingOn,
            Col::Simple("title", "TITLE", Style::Plain),
        ]);
    }
    let data_keys: BTreeSet<&str> = doc
        .known_fields
        .iter()
        .map(String::as_str)
        .chain(
            doc.rows
                .iter()
                .flat_map(|r| r.data.keys().map(String::as_str)),
        )
        .collect();
    fields.iter().map(|f| parse_col(f, &data_keys)).collect()
}

fn parse_col(f: &str, data_keys: &BTreeSet<&str>) -> Result<Col, FieldError> {
    if let Some(&(_, k, h, st)) = SIMPLE_COLS.iter().find(|&&(n, _, _, _)| n == f) {
        return Ok(Col::Simple(k, h, st));
    }
    match f {
        "case" => Ok(Col::Case),
        "state" => Ok(Col::State { with_age: false }),
        "parent" => Ok(Col::Parent),
        "waitingOn" => Ok(Col::WaitingOn),
        "cost" => Ok(Col::Cost),
        other if data_keys.contains(other) => Ok(Col::Data(other.to_owned())),
        other => {
            let cands = SPECIAL_FIELDS
                .iter()
                .copied()
                .chain(SIMPLE_COLS.iter().map(|&(n, _, _, _)| n))
                .chain(data_keys.iter().copied());
            Err(FieldError {
                field: other.to_owned(),
                suggestion: suggest(other, cands),
            })
        }
    }
}

fn render_multi(ctx: &mut RenderCtx<'_>, cols: &[Col]) {
    let mut groups: Vec<InstanceGroup<'_>> = Vec::new();
    for (i, row) in ctx.doc.rows.iter().enumerate() {
        match groups.last_mut() {
            Some((inst, list)) if *inst == row.instance => list.push(i),
            Some(_) | None => groups.push((row.instance.as_str(), vec![i])),
        }
    }
    for (g_idx, (_, indices)) in groups.into_iter().enumerate() {
        if g_idx > 0 {
            ctx.lines.push(Vec::new());
        }
        ctx.lines.push(vec![
            val_span(
                &ctx.val,
                &format!("/instances/{g_idx}/instance"),
                Style::Label,
                ctx.now,
            ),
            Span::gap(1),
            Span::label("("),
            val_span(
                &ctx.val,
                &format!("/instances/{g_idx}/count"),
                Style::Dim,
                ctx.now,
            ),
            Span::label(")"),
        ]);
        render_section(ctx, &indices, cols.to_vec());
    }
}

fn render_section(ctx: &mut RenderCtx<'_>, indices: &[usize], mut cols: Vec<Col>) {
    let mut cells = build_cells(ctx, indices, &cols);
    if let Some(w) = ctx.max_w {
        fit_width(ctx, indices, &mut cols, &mut cells, w);
    }
    let widths = measure_widths(&cols, &cells);
    let headers: Vec<Line> = cols
        .iter()
        .map(|c| vec![Span::label(&c.header())])
        .collect();
    ctx.lines.push(format_span_row(&headers, &widths));
    let fold_after = folded_positions(ctx.doc, indices);
    for (pos, _) in indices.iter().enumerate() {
        if let Some(row_cells) = cells.get(pos) {
            ctx.lines.push(format_span_row(row_cells, &widths));
        }
        push_cancel_reason(ctx, indices, pos);
        if let Some(f_list) = fold_after.get(&pos) {
            emit_folded_after(ctx, indices, f_list);
        }
    }
}

fn push_cancel_reason(ctx: &mut RenderCtx<'_>, indices: &[usize], pos: usize) {
    let Some(&i) = indices.get(pos) else {
        return;
    };
    let Some(row) = (ctx.doc.rows.get(i)).filter(|r| r.cancelled.is_some()) else {
        return;
    };
    let (mut line, levels) = (Vec::new(), if ctx.doc.flat { 0 } else { row.depth });
    for level in 1..=levels.saturating_add(1) {
        if !ctx.doc.flat && has_more_at_depth(ctx.doc, indices, pos, level) {
            line.extend([Span::label("│"), Span::gap(1)]);
        } else {
            line.push(Span::gap(2));
        }
    }
    let reason = val_span(
        &ctx.val,
        &format!("/rows/{i}/cancelled/reason"),
        Style::Dim,
        ctx.now,
    );
    line.extend([Span::gap(2), Span::label("reason:"), Span::gap(1), reason]);
    if let Some(w) = ctx.max_w
        && truncate_spans(&mut line, w)
    {
        ctx.title_cut = true;
    }
    ctx.lines.push(line);
}

fn emit_folded_after(ctx: &mut RenderCtx<'_>, indices: &[usize], f_list: &[FoldSlot]) {
    let total_f = f_list.len();
    for (fi, &(p_pos, f_idx)) in f_list.iter().enumerate() {
        let p_depth = indices
            .get(p_pos)
            .and_then(|&ri| ctx.doc.rows.get(ri))
            .map_or(0, |r| r.depth);
        let more = if fi.saturating_add(1) < total_f {
            Toggle::On
        } else {
            Toggle::Off
        };
        let pref = tree_prefix(ctx.doc, indices, p_pos, p_depth.saturating_add(1), more);
        push_folded_line(ctx, f_idx, pref);
    }
}

fn build_cells(ctx: &RenderCtx<'_>, indices: &[usize], cols: &[Col]) -> Vec<Vec<Line>> {
    indices
        .iter()
        .enumerate()
        .map(|(pos, &i)| {
            let depth = ctx.doc.rows.get(i).map_or(0, |r| r.depth);
            let pref = if ctx.doc.flat || depth == 0 {
                Vec::new()
            } else {
                let more = if has_more_at_depth(ctx.doc, indices, pos, depth) {
                    Toggle::On
                } else {
                    Toggle::Off
                };
                tree_prefix(ctx.doc, indices, pos, depth, more)
            };
            cols.iter()
                .map(|col| cell_spans(ctx, i, col, &pref))
                .collect()
        })
        .collect()
}

fn fit_width(
    ctx: &mut RenderCtx<'_>,
    indices: &[usize],
    cols: &mut Vec<Col>,
    cells: &mut Vec<Vec<Line>>,
    max_w: usize,
) {
    let is_title = |c: &Col| matches!(c, Col::Simple("title", _, _));
    for target in ["COST", "PROTOCOL", "AGE"] {
        let widths = measure_widths(cols, cells);
        let total = total_table_width(&widths);
        if total <= max_w {
            return;
        }
        let title_room = cols
            .iter()
            .position(is_title)
            .and_then(|i| widths.get(i).copied())
            .is_some_and(|tw| total.saturating_sub(tw).saturating_add(20) <= max_w);
        if target == "AGE" && title_room {
            break;
        }
        if drop_column(cols, target) {
            if !ctx.dropped.contains(&target) {
                ctx.dropped.push(target);
            }
            *cells = build_cells(ctx, indices, cols);
        }
    }
    let widths = measure_widths(cols, cells);
    let total = total_table_width(&widths);
    if total > max_w {
        let cut_col = cols
            .iter()
            .position(is_title)
            .unwrap_or_else(|| cols.len().saturating_sub(1));
        let room = max_w
            .saturating_sub(total.saturating_sub(widths.get(cut_col).copied().unwrap_or(0)))
            .max(4);
        for row in cells.iter_mut() {
            if let Some(cell) = row.get_mut(cut_col)
                && truncate_spans(cell, room)
            {
                ctx.title_cut = true;
            }
        }
    }
}

fn drop_column(cols: &mut Vec<Col>, name: &str) -> bool {
    let pos = match name {
        "COST" => cols.iter().position(|c| *c == Col::Cost),
        "PROTOCOL" => cols
            .iter()
            .position(|c| matches!(c, Col::Simple("protocol", _, _))),
        "AGE" => cols
            .iter()
            .position(|c| matches!(c, Col::Simple("ageMs", _, _))),
        _ => None,
    };
    if let Some(idx) = pos {
        cols.remove(idx);
        return true;
    }
    if name == "AGE"
        && let Some(col) = cols
            .iter_mut()
            .find(|c| **c == Col::State { with_age: true })
    {
        *col = Col::State { with_age: false };
        return true;
    }
    false
}

fn truncate_spans(spans: &mut [Span], room: usize) -> bool {
    if spans_bytes(spans) <= room && spans_width(spans) <= room {
        return false;
    }
    let (mut left, mut cut) = (room.saturating_sub(3).max(1), false);
    for span in spans.iter_mut() {
        if cut {
            span.text.clear();
            continue;
        }
        let count = span.text.chars().count();
        if count <= left {
            left = left.saturating_sub(count);
        } else {
            let head: String = span.text.chars().take(left).collect();
            span.text = format!("{head}…");
            cut = true;
        }
    }
    cut
}

fn cell_spans(ctx: &RenderCtx<'_>, i: usize, col: &Col, pref: &[Span]) -> Line {
    let Some(row) = ctx.doc.rows.get(i) else {
        return Vec::new();
    };
    let at = |f: &str, st: Style| val_span(&ctx.val, &format!("/rows/{i}/{f}"), st, ctx.now);
    match col {
        Col::Case => {
            let mut out = pref.to_vec();
            if ctx.doc.multi_instance.is_multi() {
                out.extend([at("instance", Style::Id), Span::label("/")]);
            }
            out.push(at("case", Style::Id));
            out
        }
        Col::State { .. } if row.cancelled.is_some() => cancelled_state_spans(&at),
        Col::State { with_age: true } => state_with_age_spans(row, &at),
        Col::State { with_age: false } => vec![at("state", Style::State)],
        Col::WaitingOn => waiting_on_spans(ctx, i, row),
        Col::Cost => match (row.cost.known, row.cost.usd.as_ref()) {
            (true, Some(_)) => vec![at("cost/usd", Style::Plain)],
            (false, Some(_)) => vec![Span::label("≥"), at("cost/usd", Style::Plain)],
            (_, None) => vec![Span::label("unknown")],
        },
        Col::Parent => row
            .parent
            .as_ref()
            .map_or_else(|| vec![Span::label("-")], |_| vec![at("parent", Style::Id)]),
        Col::Simple(k, _, st) => vec![at(k, *st)],
        Col::Data(k) if row.data.contains_key(k) => vec![at(
            &format!("data/{}", k.replace('~', "~0").replace('/', "~1")),
            Style::Plain,
        )],
        Col::Data(_) => vec![Span::label("-")],
    }
}

fn cancelled_state_spans(at: &impl Fn(&str, Style) -> Span) -> Line {
    let when = at("cancelled/at", Style::Dim);
    let was = [Span::label("("), Span::label("was"), Span::gap(1)];
    let mut cell = vec![at("phase", Style::State), Span::gap(1), when, Span::gap(1)];
    cell.extend(
        was.into_iter()
            .chain([at("state", Style::State), Span::label(")")]),
    );
    cell
}

fn state_with_age_spans(row: &CasesRow, at: &impl Fn(&str, Style) -> Span) -> Line {
    if !is_idle_row(row) {
        return vec![
            at("state", Style::State),
            Span::gap(1),
            at("ageMs", Style::Dim),
        ];
    }
    vec![
        at("state", Style::State),
        Span::gap(1),
        Span::label("·"),
        Span::gap(1),
        Span::label("idle"),
        Span::gap(1),
        Span::label("·"),
        Span::gap(1),
        Span::label("last step"),
        Span::gap(1),
        at("ageMs", Style::Dim),
        Span::gap(1),
        Span::label("ago"),
    ]
}

const fn is_idle_row(row: &CasesRow) -> bool {
    row.idle.is_idle() && !row.gate_broken
}

fn waiting_on_spans(ctx: &RenderCtx<'_>, i: usize, row: &CasesRow) -> Line {
    let at = |f: &str| val_span(&ctx.val, &format!("/rows/{i}/{f}"), Style::Plain, ctx.now);
    let spans = if row.waiting_on.is_empty() {
        row.missing.as_ref().map_or_default(|_| vec![at("missing")])
    } else {
        (0..row.waiting_on.len())
            .flat_map(|j| {
                (j > 0)
                    .then(|| Span::label(","))
                    .into_iter()
                    .chain([at(&format!("waitingOn/{j}"))])
            })
            .collect()
    };
    with_broken_tag(spans, row)
}

fn with_broken_tag(mut spans: Line, row: &CasesRow) -> Line {
    if spans.is_empty() {
        return vec![Span::label(if row.gate_broken {
            "[gate broken]"
        } else {
            "-"
        })];
    }
    if row.gate_broken {
        spans.extend([Span::gap(1), Span::label("[gate broken]")]);
    }
    spans
}

fn tree_prefix(doc: &CasesDoc, indices: &[usize], pos: usize, depth: usize, more: Toggle) -> Line {
    let mut out = Vec::new();
    for level in 1..depth {
        if has_more_at_depth(doc, indices, pos, level) {
            out.extend([Span::label("│"), Span::gap(1)]);
        } else {
            out.push(Span::gap(2));
        }
    }
    out.extend([
        Span::label(if more == Toggle::On { "├" } else { "└" }),
        Span::gap(1),
    ]);
    out
}

fn has_more_at_depth(doc: &CasesDoc, indices: &[usize], pos: usize, depth: usize) -> bool {
    for &next_i in indices.iter().skip(pos.saturating_add(1)) {
        let Some(row) = doc.rows.get(next_i) else {
            continue;
        };
        if row.depth < depth {
            break;
        }
        if row.depth == depth {
            return true;
        }
    }
    indices
        .get(pos)
        .and_then(|&i| doc.rows.get(i))
        .is_some_and(|row| {
            row.depth == depth
                && row.parent.as_deref().is_some_and(|parent| {
                    let key = if doc.multi_instance.is_multi() {
                        format!("{}/{parent}", row.instance)
                    } else {
                        parent.to_owned()
                    };
                    doc.folded.iter().any(|f| f.parent == key)
                })
        })
}

fn row_key(scope: CasesScope, row: &CasesRow) -> String {
    if scope.is_multi() {
        format!("{}/{}", row.instance, row.case)
    } else {
        row.case.clone()
    }
}

fn folded_positions(doc: &CasesDoc, indices: &[usize]) -> BTreeMap<usize, Vec<FoldSlot>> {
    let mut map: BTreeMap<usize, Vec<FoldSlot>> = BTreeMap::new();
    for (f_idx, f) in doc.folded.iter().enumerate() {
        let Some(parent_pos) = indices.iter().position(|&ri| {
            doc.rows
                .get(ri)
                .is_some_and(|r| row_key(doc.multi_instance, r) == f.parent)
        }) else {
            continue;
        };
        let p_depth = indices
            .get(parent_pos)
            .and_then(|&ri| doc.rows.get(ri))
            .map_or(0, |r| r.depth);
        let mut last = parent_pos;
        for (p, &ri) in indices
            .iter()
            .enumerate()
            .skip(parent_pos.saturating_add(1))
        {
            if doc.rows.get(ri).is_some_and(|r| r.depth > p_depth) {
                last = p;
            } else {
                break;
            }
        }
        map.entry(last).or_default().push((parent_pos, f_idx));
    }
    map
}

fn push_folded_line(ctx: &mut RenderCtx<'_>, f_idx: usize, mut left: Line) {
    let Some(fold) = ctx.doc.folded.get(f_idx) else {
        return;
    };
    let at = |f: &str, st: Style| val_span(&ctx.val, &format!("/folded/{f_idx}/{f}"), st, ctx.now);
    left.extend([
        at("count", Style::Dim),
        Span::gap(1),
        at("protocol", Style::Plain),
        Span::gap(1),
        Span::label("closed"),
    ]);
    if !fold.states.is_empty() {
        left.extend([Span::gap(1), Span::label("(")]);
        for (idx, state) in fold.states.keys().enumerate() {
            if idx > 0 {
                left.extend([Span::label(","), Span::gap(1)]);
            }
            let esc = state.replace('~', "~0").replace('/', "~1");
            left.push(at(&format!("states/{esc}"), Style::Dim));
        }
        left.push(Span::label(")"));
    }
    let cmd = at("command", Style::Dim);
    push_split_command(ctx, left, cmd);
}

fn push_split_command(ctx: &mut RenderCtx<'_>, mut left: Line, cmd: Span) {
    let needed = spans_bytes(&left)
        .saturating_add(2)
        .saturating_add(cmd.text.len());
    if let Some(w) = ctx.max_w
        && needed > w
    {
        if truncate_spans(&mut left, w) {
            ctx.title_cut = true;
        }
        ctx.lines.push(left);
        ctx.lines.extend(wrap_command(&cmd, w));
    } else {
        left.extend([Span::gap(2), cmd]);
        ctx.lines.push(left);
    }
}

fn wrap_command(cmd: &Span, max_w: usize) -> Vec<Line> {
    if cmd.text.len().saturating_add(2) <= max_w {
        return vec![vec![Span::gap(2), cmd.clone()]];
    }
    let tokens = tokenize_shell(&cmd.text);
    let total = tokens.len();
    let (mut lines, mut cur, mut indent) = (Vec::new(), String::new(), 2_usize);
    for (idx, tok) in tokens.into_iter().enumerate() {
        let trail = if idx.saturating_add(1) < total { 2 } else { 0 };
        if !cur.is_empty() {
            let next_len = indent
                .saturating_add(cur.len())
                .saturating_add(1)
                .saturating_add(tok.len())
                .saturating_add(trail);
            if next_len <= max_w {
                cur.push(' ');
                cur.push_str(&tok);
                continue;
            }
            lines.push(cont_line(cmd, indent, mem::take(&mut cur), Toggle::On));
            indent = 4;
        }
        if indent.saturating_add(tok.len()).saturating_add(trail) <= max_w {
            cur = tok;
        } else {
            push_long_token(&mut lines, &mut cur, &mut indent, &tok, (cmd, max_w, trail));
        }
    }
    if !cur.is_empty() {
        lines.push(plain_cmd_line(cmd, indent, cur));
    }
    lines
}

fn push_long_token(
    lines: &mut Vec<Line>,
    cur: &mut String,
    indent: &mut usize,
    tok: &str,
    (cmd, max_w, trail): (&Span, usize, usize),
) {
    let quoted = if tok.starts_with('\'') && tok.ends_with('\'') {
        Toggle::On
    } else {
        Toggle::Off
    };
    let raw = if quoted == Toggle::On {
        tok.strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .unwrap_or(tok)
            .replace("'\\''", "'")
    } else {
        tok.to_owned()
    };
    let mut rem: Vec<char> = raw.chars().collect();
    while !rem.is_empty() {
        let whole = fmt_piece(&rem, quoted);
        if indent.saturating_add(whole.len()).saturating_add(trail) <= max_w {
            *cur = whole;
            return;
        }
        let room = max_w.saturating_sub(*indent).saturating_sub(1).max(1);
        let take = fit_piece(&rem, room, quoted);
        let head: Vec<char> = rem.drain(..take).collect();
        let text = fmt_piece(&head, quoted);
        if rem.is_empty() {
            *cur = text;
            return;
        }
        lines.push(cont_line(cmd, *indent, text, Toggle::Off));
        *indent = 0;
    }
}

fn fit_piece(chars: &[char], room: usize, quoted: Toggle) -> usize {
    let is_q = quoted == Toggle::On;
    let (mut count, mut used) = (0_usize, if is_q { 2_usize } else { 0_usize });
    for &ch in chars {
        let add = if is_q && ch == '\'' { 4 } else { ch.len_utf8() };
        if count > 0 && used.saturating_add(add) > room {
            break;
        }
        used = used.saturating_add(add);
        count = count.saturating_add(1);
    }
    count.max(1)
}

fn fmt_piece(chars: &[char], quoted: Toggle) -> String {
    let body: String = chars.iter().collect();
    if quoted == Toggle::On {
        format!("'{}'", body.replace('\'', "'\\''"))
    } else {
        body
    }
}

fn cont_line(cmd: &Span, indent: usize, text: String, spaced: Toggle) -> Line {
    let mut line = plain_cmd_line(cmd, indent, text);
    if spaced == Toggle::On {
        line.push(Span::gap(1));
    }
    line.push(Span::label("\\"));
    line
}

fn plain_cmd_line(cmd: &Span, indent: usize, text: String) -> Line {
    let mut line = Vec::new();
    if indent > 0 {
        line.push(Span::gap(indent));
    }
    line.push(Span {
        text,
        style: cmd.style,
        link: None,
        source: cmd.source.clone(),
    });
    line
}

fn tokenize_shell(text: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    for ch in text.chars() {
        if ch == '\'' {
            quoted = !quoted;
            cur.push(ch);
        } else if ch == ' ' && !quoted {
            if !cur.is_empty() {
                out.push(mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn skipped_line(doc: &CasesDoc, val: &Value, now: TimestampMs) -> Line {
    let mut out = vec![Span::label("Skipped:"), Span::gap(1)];
    for i in 0..doc.skipped.len() {
        if i > 0 {
            out.extend([Span::label(","), Span::gap(1)]);
        }
        out.extend([
            val_span(val, &format!("/skipped/{i}/instance"), Style::Plain, now),
            Span::gap(1),
            Span::label("("),
            val_span(val, &format!("/skipped/{i}/reason"), Style::Dim, now),
            Span::label(")"),
        ]);
    }
    out
}

fn push_hidden_footer(ctx: &mut RenderCtx<'_>, w: usize) {
    let mut left = vec![
        Span::label("hidden at"),
        Span::gap(1),
        Span {
            text: w.to_string(),
            style: Style::Dim,
            link: None,
            source: None,
        },
        Span::gap(1),
        Span::label("columns:"),
        Span::gap(1),
    ];
    for (i, &col) in ctx.dropped.iter().enumerate() {
        if i > 0 {
            left.extend([Span::label(","), Span::gap(1)]);
        }
        left.push(Span::label(col));
    }
    if ctx.title_cut {
        if !ctx.dropped.is_empty() {
            left.extend([Span::label(";"), Span::gap(1)]);
        }
        left.push(Span::label("titles cut"));
    }
    let cmd = val_span(&ctx.val, "/wideCommand", Style::Dim, ctx.now);
    push_split_command(ctx, left, cmd);
}

fn format_span_row(cells: &[Line], widths: &[usize]) -> Line {
    let (mut out, last) = (Vec::new(), cells.len().saturating_sub(1));
    for (idx, cell) in cells.iter().enumerate() {
        if idx > 0 {
            out.push(Span::gap(2));
        }
        out.extend(cell.iter().cloned());
        if idx < last {
            let pad = widths
                .get(idx)
                .copied()
                .unwrap_or(0)
                .saturating_sub(spans_width(cell));
            if pad > 0 {
                out.push(Span::gap(pad));
            }
        }
    }
    out
}

fn measure_widths(cols: &[Col], cells: &[Vec<Line>]) -> Vec<usize> {
    let mut widths: Vec<usize> = cols.iter().map(|c| c.header().chars().count()).collect();
    for row in cells {
        for (idx, cell) in row.iter().enumerate() {
            if let Some(slot) = widths.get_mut(idx) {
                *slot = (*slot).max(spans_width(cell));
            }
        }
    }
    widths
}

fn total_table_width(widths: &[usize]) -> usize {
    widths
        .iter()
        .sum::<usize>()
        .saturating_add(widths.len().saturating_sub(1).saturating_mul(2))
}

fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.text.chars().count()).sum()
}

fn spans_bytes(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.text.len()).sum()
}

fn val_span(val: &Value, ptr: &str, style: Style, now: TimestampMs) -> Span {
    let found = val.pointer(ptr).unwrap_or(&Value::Null);
    Span {
        text: shown(ptr, found, now),
        style,
        link: None,
        source: Some(ptr.to_owned()),
    }
}
