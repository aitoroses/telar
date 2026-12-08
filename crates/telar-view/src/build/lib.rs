use crate::doc::{CaseDoc, Child, Link, Repeat, SpecDoc, SpecMove, StateTime, Waiting};
use core::iter;
use jiff::Timestamp;
use std::collections::BTreeMap;
use telar_core::case::{CaseSnapshot, OpenDebt, ReplayedWorld};
use telar_core::protocol::CaseId;
use telar_core::seat::SeatId;
use telar_core::trail::{BatchId, Entry, Fact};
use telar_core::world::TimestampMs;

pub type Owed = (OpenDebt, Option<SeatId>);
pub type ChildCase = (CaseSnapshot, Option<String>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseInputs {
    pub case: CaseSnapshot,
    pub waiting: Vec<Owed>,
    pub children: Vec<ChildCase>,
    pub entries: Vec<Entry>,
    pub now: TimestampMs,
}

#[must_use]
pub fn case_inputs(world: &ReplayedWorld, id: &CaseId, now: TimestampMs) -> Option<CaseInputs> {
    let case = world.cases().get(id)?.clone();
    let waiting = waiting_debts(world, id)
        .map(|debt| (debt.clone(), seat_of(world, debt)))
        .collect();
    let children = (world.cases().values())
        .filter(|child| child.parent() == Some(id))
        .map(|child| {
            let role = waiting_debts(world, child.id()).next();
            (
                child.clone(),
                role.map(|debt| debt.role().as_str().to_owned()),
            )
        })
        .collect();
    let entries = (world.entries().iter())
        .filter(|entry| entry.fact().case_id() == Some(id))
        .cloned()
        .collect();
    Some(CaseInputs {
        case,
        waiting,
        children,
        entries,
        now,
    })
}

fn waiting_debts<'a>(world: &'a ReplayedWorld, id: &CaseId) -> impl Iterator<Item = &'a OpenDebt> {
    world.debts(id).iter().filter(|debt| debt.is_waiting())
}

fn seat_of(world: &ReplayedWorld, debt: &OpenDebt) -> Option<SeatId> {
    let same = |held: &OpenDebt| {
        (held.case_id(), held.role(), held.shape()) == (debt.case_id(), debt.role(), debt.shape())
    };
    (world.seats().iter())
        .filter(|(_, record)| record.as_active().is_some())
        .find(|(seat, _)| world.seat_debts(seat).iter().any(same))
        .map(|(seat, _)| seat.clone())
}

#[must_use]
pub fn iso(at: TimestampMs) -> String {
    Timestamp::from_millisecond(at.as_i64()).map_or_else(|_| String::new(), |t| t.to_string())
}

#[must_use]
pub fn case(inputs: &CaseInputs) -> CaseDoc {
    let snap = &inputs.case;
    let time = time(inputs);
    let state_since = time.last().map_or_else(String::new, |row| row.from.clone());
    let protocol = snap.protocol().as_str().to_owned();
    let parent = snap.parent().map(|p| p.as_str().to_owned());
    CaseDoc {
        format: CaseDoc::FORMAT,
        case: snap.id().as_str().to_owned(),
        state: snap.state().as_str().to_owned(),
        opened_at: iso(opened_at(inputs)),
        title: parent
            .as_ref()
            .map_or_else(|| protocol.clone(), |p| format!("{protocol} of {p}")),
        title_source: "fallback",
        waiting_on: waiting(inputs, &state_since),
        links: links(&inputs.entries),
        repeated: repeated(&inputs.entries),
        children: children(inputs),
        spec: spec(inputs),
        fields: snap.data().keys().cloned().collect(),
        protocol,
        parent,
        state_since,
        time,
    }
}

fn opened_at(inputs: &CaseInputs) -> TimestampMs {
    (inputs.entries.iter())
        .find(|entry| matches!(entry.fact(), Fact::CaseOpened { .. }))
        .map_or(inputs.now, Entry::at)
}

fn time(inputs: &CaseInputs) -> Vec<StateTime> {
    let (first, changes) = state_changes(&inputs.entries);
    let first = first.unwrap_or_else(|| inputs.case.state().as_str().to_owned());
    let entered: Vec<Entered> = iter::once((first, opened_at(inputs)))
        .chain(changes)
        .collect();
    let ends = (entered.iter().skip(1).map(|(_, at)| *at)).chain([inputs.now]);
    let last = entered.len().saturating_sub(1);
    (entered.iter().zip(ends).enumerate())
        .map(|(index, ((state, from), until))| StateTime {
            state: state.clone(),
            from: iso(*from),
            duration_ms: until.as_i64().saturating_sub(from.as_i64()),
            current: index == last,
        })
        .collect()
}

type Entered = (String, TimestampMs);

fn state_changes(entries: &[Entry]) -> (Option<String>, Vec<Entered>) {
    let mut first = None;
    let mut rows: Vec<Entered> = Vec::new();
    let mut batch: Option<&BatchId> = None;
    for entry in entries {
        let Fact::StepTaken { from, to, .. } = entry.fact() else {
            continue;
        };
        if from == to {
            continue;
        }
        first.get_or_insert_with(|| from.as_str().to_owned());
        let row = (to.as_str().to_owned(), entry.at());
        match rows.last_mut() {
            Some(last) if batch == Some(entry.batch_id()) => *last = row,
            Some(_) | None => rows.push(row),
        }
        batch = Some(entry.batch_id());
    }
    (first, rows)
}

fn waiting(inputs: &CaseInputs, since: &str) -> Vec<Waiting> {
    (inputs.waiting.iter())
        .map(|(debt, seat)| Waiting {
            role: debt.role().as_str().to_owned(),
            seat: seat.as_ref().map(|s| s.as_str().to_owned()),
            shape: debt.shape().as_str().to_owned(),
            since: since.to_owned(),
        })
        .collect()
}

fn links(entries: &[Entry]) -> Vec<Link> {
    let mut latest = BTreeMap::new();
    for entry in entries {
        if let Fact::CheckObserved {
            check, evidence, ..
        } = entry.fact()
        {
            let refs = evidence.as_ref().map_or_default(|e| e.refs.clone());
            latest.insert(check.as_str().to_owned(), refs);
        }
    }
    (latest.into_iter())
        .flat_map(|(check, refs)| {
            refs.into_iter().map(move |r| Link {
                check: check.clone(),
                kind: r.kind.as_str().to_owned(),
                id: r.id.map(|id| id.as_str().to_owned()),
                url: r.url.map(|url| url.as_str().to_owned()),
            })
        })
        .collect()
}

fn repeated(entries: &[Entry]) -> Vec<Repeat> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for entry in entries {
        if let Fact::StepTaken { step, .. } = entry.fact() {
            let count = counts.entry(step.as_str().to_owned()).or_default();
            *count = count.saturating_add(1);
        }
    }
    (counts.into_iter())
        .filter(|(_, count)| *count > 1)
        .map(|(step, count)| Repeat { step, count })
        .collect()
}

fn children(inputs: &CaseInputs) -> Vec<Child> {
    (inputs.children.iter())
        .map(|(child, waiting)| Child {
            case: child.id().as_str().to_owned(),
            protocol: child.protocol().as_str().to_owned(),
            state: child.state().as_str().to_owned(),
            waiting: waiting.clone(),
        })
        .collect()
}

fn spec(inputs: &CaseInputs) -> SpecDoc {
    let moves = (inputs.entries.iter())
        .filter_map(|entry| {
            let Fact::CaseMoved { from, to, .. } = entry.fact() else {
                return None;
            };
            Some(SpecMove {
                from: from.as_str().to_owned(),
                to: to.as_str().to_owned(),
                at: iso(entry.at()),
            })
        })
        .collect();
    SpecDoc {
        version: inputs.case.spec_version().as_str().to_owned(),
        moves,
    }
}
