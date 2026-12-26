use super::lib::{Line, Span, Style, duration};
use super::status::{GROUP_LABEL_WIDTH, push_case_id_spans, render_next, sourced, waiting_line};
use crate::doc::{InstanceSelection, StatusDoc};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::mem;
use telar_core::protocol::is_valid_instance_name;

type Key<'a> = (Option<&'a str>, &'a str);
type Roots<'a> = BTreeSet<Root<'a>>;
const MAX_INLINE_ROOTS: usize = 4;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Root<'a> {
    key: Key<'a>,
    section: &'static str,
    index: usize,
}

struct Pending<'a> {
    remaining: usize,
    roots: Roots<'a>,
}

fn visible_roots<'a>(
    doc: &'a StatusDoc,
    dependents: &BTreeMap<Key<'a>, Vec<usize>>,
) -> VecDeque<(Key<'a>, Roots<'a>)> {
    let mut ready = VecDeque::new();
    for (section, index, key) in doc
        .running
        .iter()
        .enumerate()
        .map(|(i, r)| ("running", i, (r.instance.as_deref(), r.case.as_str())))
        .chain(
            doc.stuck
                .iter()
                .enumerate()
                .map(|(i, r)| ("stuck", i, (r.instance.as_deref(), r.case.as_str()))),
        )
        .chain(
            doc.your_turn
                .iter()
                .enumerate()
                .map(|(i, r)| ("yourTurn", i, (r.instance.as_deref(), r.case.as_str()))),
        )
        .chain(
            doc.idle
                .iter()
                .enumerate()
                .map(|(i, r)| ("idle", i, (r.instance.as_deref(), r.case.as_str()))),
        )
        .chain(
            doc.waiting
                .iter()
                .enumerate()
                .filter(|(_, row)| row.targets.is_empty())
                .map(|(i, r)| ("waiting", i, (r.instance.as_deref(), r.case.as_str()))),
        )
    {
        if dependents.contains_key(&key) {
            ready.push_back((
                key,
                Roots::from([Root {
                    key,
                    section,
                    index,
                }]),
            ));
        }
    }

    ready
}

fn prerequisites(doc: &StatusDoc) -> BTreeMap<Roots<'_>, Vec<usize>> {
    let mut dependents: BTreeMap<Key<'_>, Vec<usize>> = BTreeMap::new();
    let mut pending = Vec::with_capacity(doc.waiting.len());
    for (index, row) in doc.waiting.iter().enumerate() {
        for target in &row.targets {
            dependents
                .entry((row.instance.as_deref(), target))
                .or_default()
                .push(index);
        }
        pending.push(Pending {
            remaining: row.targets.len(),
            roots: Roots::new(),
        });
    }

    let mut ready = visible_roots(doc, &dependents);
    let mut groups = BTreeMap::<Roots<'_>, Vec<usize>>::new();
    while let Some((key, roots)) = ready.pop_front() {
        let Some(rows) = dependents.remove(&key) else {
            continue;
        };
        for index in rows {
            let (Some(row), Some(wait)) = (doc.waiting.get(index), pending.get_mut(index)) else {
                continue;
            };
            if wait.roots.len() > MAX_INLINE_ROOTS {
                continue;
            }
            wait.roots.extend(roots.iter().copied());
            wait.remaining = wait.remaining.saturating_sub(1);
            if wait.remaining == 0 && wait.roots.len() <= MAX_INLINE_ROOTS {
                let targets = mem::take(&mut wait.roots);
                groups.entry(targets.clone()).or_default().push(index);
                ready.push_back(((row.instance.as_deref(), row.case.as_str()), targets));
            }
        }
    }
    groups
}

pub(super) fn count_line(label: &str, count: usize) -> Line {
    vec![
        Span::label(label),
        Span::gap(GROUP_LABEL_WIDTH.saturating_sub(label.len()).max(2)),
        Span::label(&format!(
            "{count} {}",
            if count == 1 { "case" } else { "cases" }
        )),
    ]
}

fn dependency_line(doc: &StatusDoc, roots: &Roots<'_>, count: usize) -> Line {
    let mut line = vec![
        Span::gap(2),
        Span::label(&if count == 1 {
            String::from("1 case depends on ")
        } else {
            format!("{count} cases depend on ")
        }),
    ];
    for (i, root) in roots.iter().enumerate() {
        if i > 0 {
            line.push(Span::label(" + "));
        }
        let base = format!("/{}/{}", root.section, root.index);
        push_case_id_spans(root.key.0, root.key.1, &base, &mut line);
        if root.section == "idle"
            && let Some(idle) = doc.idle.get(root.index)
        {
            line.push(Span::label(" (idle) "));
            line.push(sourced(
                super::truncate_cell(&idle.title, 88),
                Style::Plain,
                format!("{base}/title"),
            ));
            line.push(Span::gap(2));
            line.push(sourced(
                idle.state.clone(),
                Style::State,
                format!("{base}/state"),
            ));
            line.push(Span::label(" · last step "));
            line.push(sourced(
                duration(idle.age_ms),
                Style::Dim,
                format!("{base}/ageMs"),
            ));
            line.push(Span::label(" ago"));
        }
        if root.section == "yourTurn" {
            line.push(Span::label(&format!(
                " (your turn #{})",
                root.index.saturating_add(1)
            )));
        }
    }
    line
}

pub(super) struct Collapsed {
    idle_root: Option<usize>,
}

pub(super) fn render_waiting(doc: &StatusDoc, lines: &mut Vec<Line>) -> Option<Collapsed> {
    if !doc.waiting.iter().any(|row| !row.targets.is_empty()) {
        return None;
    }
    let mut groups: Vec<_> = prerequisites(doc)
        .into_iter()
        .filter(|(roots, rows)| {
            rows.len() > 1
                || (doc.idle.len() > 1 && roots.iter().any(|root| root.section == "idle"))
        })
        .collect();
    if groups.is_empty() {
        return None;
    }
    let idle_root = match groups.as_slice() {
        [(roots, rows)] if rows.len() == doc.waiting.len() => {
            match roots.iter().collect::<Vec<_>>()[..] {
                [root] if root.section == "idle" => Some(root.index),
                _ => None,
            }
        }
        _ => None,
    };
    groups.sort_by_key(|(_, rows)| Reverse(rows.len()));
    let mut grouped = BTreeSet::new();
    lines.push(count_line("waiting", doc.waiting.len()));
    for (roots, rows) in groups {
        lines.push(dependency_line(doc, &roots, rows.len()));
        grouped.extend(rows);
    }
    for (i, row) in doc.waiting.iter().enumerate() {
        if !grouped.contains(&i) {
            lines.push(waiting_line(i, row));
        }
    }
    Some(Collapsed { idle_root })
}

fn is_case_id(id: &str) -> bool {
    id.strip_prefix("c-")
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn quiet_instance(doc: &StatusDoc, name: &str) -> bool {
    let mut named = doc.instances.iter().filter(|inst| inst.name == name);
    matches!(
        (named.next(), named.next()),
        (Some(inst), None)
            if inst.error.is_none()
                && inst.hint.is_none()
                && inst.unobservable.is_empty()
                && inst.check_errors.is_empty()
                && inst.seat_key_errors.is_empty()
                && inst.runner_errors.is_empty()
                && inst.checks.is_none()
    )
}

pub(super) fn next_line(doc: &StatusDoc, collapsed: Option<&Collapsed>) -> Line {
    candidate(doc, collapsed).unwrap_or_else(|| render_next(&doc.next))
}

fn candidate(doc: &StatusDoc, collapsed: Option<&Collapsed>) -> Option<Line> {
    let index = collapsed?.idle_root?;
    let idle = doc.idle.get(index)?;
    let generic = matches!(doc.next.as_slice(), [only] if only == "telar case <id>");
    let clear = doc.your_turn.is_empty() && doc.stuck.is_empty() && doc.running.is_empty();
    let scoped = match (doc.multi_instance, idle.instance.as_deref()) {
        (true, Some(name)) => is_valid_instance_name(name) && quiet_instance(doc, name),
        (false, None) => matches!(
            doc.instances.as_slice(),
            [only] if doc.selection == InstanceSelection::Implicit && quiet_instance(doc, &only.name)
        ),
        _ => false,
    };
    let sharing = doc
        .idle
        .iter()
        .map(|row| &row.case)
        .chain(doc.waiting.iter().map(|row| &row.case))
        .filter(|case| **case == idle.case)
        .count();
    if !(generic && clear && scoped && is_case_id(&idle.case) && sharing == 1) {
        return None;
    }
    let mut line = vec![
        Span::label("next:"),
        Span::gap(1),
        Span::label("telar case "),
    ];
    push_case_id_spans(
        idle.instance.as_deref(),
        &idle.case,
        &format!("/idle/{index}"),
        &mut line,
    );
    Some(line)
}
