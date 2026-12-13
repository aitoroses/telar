use super::cancelled::cancelled;
use super::status::{format_missing_need_scoped, missing_need_reason};
use crate::doc::{
    CaseDoc, CaseStatusDoc, Child, CostDoc, Link, NextNeedDoc, NextStepDoc, Repeat, SpecDoc,
    SpecMove, StateTime, StoryDoc, StoryEvent, ViewDoc, Waiting,
};
use core::iter;
use jiff::Timestamp;
use serde_json::Number;
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{
    CasePhase, CaseProgress, CaseSnapshot, DebtSubject, NextStep, OpenDebt, ReplayedWorld,
    UnreadCaseMessage,
};
use telar_core::case::{RecordedWork, SeatActs};
use telar_core::protocol::JsonNumber;
use telar_core::protocol::{
    CaseId, CasesHash, CasesSpec, CheckId, DataMap, ExactJson, FactId, GuideTemplate,
    render_guide_str,
};
use telar_core::seat::{SeatId, SeatKey, SeatRecord};
use telar_core::trail::{
    BatchId, Entry, EvidenceRef, Fact, MessageOrigin, OpenOrigin, ReadingsScope, WaitTarget, Work,
    WorkEvidence,
};
use telar_core::world::TimestampMs;

const ANSWER_WINDOW_MS: i64 = 60_000;
const QUOTE_MAX_CHARS: usize = 80;

pub type Owed = (OpenDebt, Option<SeatId>);
pub type ChildCase = (CaseSnapshot, Option<String>);
pub type ViewScope<'a> = (&'a BTreeSet<CaseId>, Option<&'a SeatId>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataMode {
    Summary,
    WithData,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoryMode {
    Folded,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaseAge {
    pub since_ms: TimestampMs,
    pub age_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaseAgeInput {
    pub phase: CasePhase,
    pub opened_at: TimestampMs,
    pub last_step_at: Option<TimestampMs>,
    pub ended_at: Option<TimestampMs>,
    pub running_turn_started_at: Option<TimestampMs>,
    pub now: TimestampMs,
}

#[must_use]
pub fn case_age(input: CaseAgeInput) -> CaseAge {
    let last_step = input.last_step_at.unwrap_or(input.opened_at);
    if !matches!(
        input.phase,
        CasePhase::Open | CasePhase::FinalPendingEffects
    ) {
        let end = input.ended_at.unwrap_or(last_step);
        return CaseAge {
            since_ms: end,
            age_ms: end.as_i64().saturating_sub(input.opened_at.as_i64()).max(0),
        };
    }
    let since_ms = input.running_turn_started_at.unwrap_or(last_step);
    let age_ms = input.now.as_i64().saturating_sub(since_ms.as_i64()).max(0);
    CaseAge { since_ms, age_ms }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseInputs {
    pub case: CaseSnapshot,
    pub spec: Option<CasesSpec>,
    pub advisory_checks: BTreeSet<(CasesHash, CheckId)>,
    pub status: Option<CaseStatusDoc>,
    pub sections: Vec<ViewDoc>,
    pub waiting: Vec<Owed>,
    pub unread_messages: Vec<UnreadCaseMessage>,
    pub next_steps: Vec<NextStep>,
    pub children: Vec<ChildCase>,
    pub entries: Vec<Entry>,
    pub trail: Vec<Entry>,
    pub seats: BTreeMap<SeatId, SeatRecord>,
    pub visible_cases: Option<BTreeSet<CaseId>>,
    pub viewer_seat: Option<SeatId>,
    pub cost: Option<CostDoc>,
    pub last_step_at: Option<TimestampMs>,
    pub running_turn_started_at: Option<TimestampMs>,
    pub now: TimestampMs,
}

#[must_use]
pub fn fallback_title(snap: &CaseSnapshot) -> String {
    let protocol = snap.protocol().as_str();
    snap.parent()
        .map_or_else(|| protocol.to_owned(), |p| format!("{protocol} of {p}"))
}

#[must_use]
pub fn case_title(world: &ReplayedWorld, snap: &CaseSnapshot) -> (String, &'static str) {
    case_title_with_spec(world.spec(snap.spec_version()), snap)
}

#[must_use]
pub fn case_title_from_parts(
    template: Option<&str>,
    protocol: &str,
    parent: Option<&str>,
    data: &DataMap,
) -> (String, &'static str) {
    if let Some(raw) = template {
        let rendered = render_guide_str(raw, data);
        if !rendered.trim().is_empty() {
            return (rendered, "declared");
        }
    }
    let fallback = parent.map_or_else(|| protocol.to_owned(), |p| format!("{protocol} of {p}"));
    (fallback, "fallback")
}

#[must_use]
pub fn case_title_with_spec(
    spec: Option<&CasesSpec>,
    snap: &CaseSnapshot,
) -> (String, &'static str) {
    let template = spec
        .and_then(|s| s.protocols().get(snap.protocol()))
        .and_then(|p| p.display.as_ref())
        .and_then(|d| d.title.as_ref())
        .map(GuideTemplate::raw);
    case_title_from_parts(
        template,
        snap.protocol().as_str(),
        snap.parent().map(CaseId::as_str),
        snap.data(),
    )
}

fn ordered_fields(spec: Option<&CasesSpec>, snap: &CaseSnapshot) -> Vec<String> {
    let declared = spec
        .and_then(|s| s.protocols().get(snap.protocol()))
        .and_then(|p| p.display.as_ref())
        .map_or(&[][..], |d| d.fields.as_slice());
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for field in declared {
        let name = field.as_str();
        if snap.data().contains_key(name) && seen.insert(name.to_owned()) {
            out.push(name.to_owned());
        }
    }
    for key in snap.data().keys() {
        if seen.insert(key.clone()) {
            out.push(key.clone());
        }
    }
    out
}

#[must_use]
pub fn case_inputs(world: &ReplayedWorld, id: &CaseId, now: TimestampMs) -> Option<CaseInputs> {
    case_inputs_scoped(world, id, None, now)
}

#[must_use]
pub fn case_inputs_scoped(
    world: &ReplayedWorld,
    id: &CaseId,
    scope: Option<ViewScope<'_>>,
    now: TimestampMs,
) -> Option<CaseInputs> {
    let visible = scope.map(|(v, _)| v);
    if visible.is_some_and(|set| !set.contains(id)) {
        return None;
    }
    let case = world.cases().get(id)?.clone();
    let (waiting, unread_messages) = actionable_waiting(world, id);
    let children = (world.cases().values())
        .filter(|child| {
            child.parent() == Some(id) && visible.is_none_or(|set| set.contains(child.id()))
        })
        .map(|child| (child.clone(), first_actionable_role(world, child.id())))
        .collect();
    let entries: Vec<Entry> = (world.entries().iter())
        .filter(|entry| entry.fact().case_id() == Some(id))
        .cloned()
        .collect();
    let trail = world.entries().to_vec();
    let spec = world.spec(case.spec_version()).cloned();
    let advisory_checks = collect_advisory_checks(|v| world.spec(v), &entries, case.spec_version());
    let status = default_case_status(world, id, visible);
    Some(CaseInputs {
        case,
        spec,
        advisory_checks,
        status,
        sections: Vec::new(),
        waiting,
        unread_messages,
        next_steps: world.next_steps(id).to_vec(),
        children,
        entries,
        trail,
        seats: world.seats().clone(),
        visible_cases: visible.cloned(),
        viewer_seat: scope.and_then(|(_, s)| s.cloned()),
        cost: None,
        last_step_at: world.case_last_step_at(id),
        running_turn_started_at: None,
        now,
    })
}

fn actionable_waiting(world: &ReplayedWorld, id: &CaseId) -> (Vec<Owed>, Vec<UnreadCaseMessage>) {
    match world.case_progress(id) {
        Some(CaseProgress::Actionable {
            debts,
            unread_messages,
            ..
        }) => (
            debts
                .iter()
                .map(|debt| (debt.clone(), seat_of(world, debt)))
                .collect(),
            unread_messages.clone(),
        ),
        Some(CaseProgress::Waiting { .. } | CaseProgress::Idle { .. }) | None => {
            (Vec::new(), Vec::new())
        }
    }
}

fn first_actionable_role(world: &ReplayedWorld, id: &CaseId) -> Option<String> {
    match world.case_progress(id) {
        Some(CaseProgress::Actionable { roles, .. }) => {
            roles.iter().next().map(|r| r.as_str().to_owned())
        }
        Some(CaseProgress::Waiting { .. } | CaseProgress::Idle { .. }) | None => None,
    }
}

fn idle_case_status() -> CaseStatusDoc {
    CaseStatusDoc {
        kind: String::from("idle"),
        roles: Vec::new(),
        missing: None,
        role: None,
        seat: None,
        thread: None,
        reason: None,
        last_reply: None,
    }
}

fn default_case_status(
    world: &ReplayedWorld,
    id: &CaseId,
    visible: Option<&BTreeSet<CaseId>>,
) -> Option<CaseStatusDoc> {
    match world.case_progress(id)? {
        CaseProgress::Actionable {
            debts,
            unread_messages,
            ..
        } if unread_messages.is_empty()
            && !debts.is_empty()
            && debts.iter().all(OpenDebt::is_standing) =>
        {
            Some(idle_case_status())
        }
        CaseProgress::Actionable { roles, .. } => Some(CaseStatusDoc {
            kind: String::from("running"),
            roles: roles.iter().map(|r| r.as_str().to_owned()).collect(),
            missing: None,
            role: None,
            seat: None,
            thread: None,
            reason: None,
            last_reply: None,
        }),
        CaseProgress::Waiting { missing, .. } => Some(CaseStatusDoc {
            kind: String::from("waiting"),
            roles: Vec::new(),
            missing: Some(format_missing_need_scoped(missing, Some(world), visible)),
            role: None,
            seat: None,
            thread: None,
            reason: missing_need_reason(missing),
            last_reply: None,
        }),
        CaseProgress::Idle { .. } => Some(idle_case_status()),
    }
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
    case_with_data(inputs, DataMode::Summary)
}

#[must_use]
pub fn case_with_data(inputs: &CaseInputs, mode: DataMode) -> CaseDoc {
    let snap = &inputs.case;
    let time = time(inputs);
    let opened = opened_at(inputs);
    let age = case_age(CaseAgeInput {
        phase: snap.phase(),
        opened_at: opened,
        last_step_at: inputs
            .last_step_at
            .or_else(|| last_step_at_from_entries(&inputs.entries)),
        ended_at: ended_at(&inputs.entries),
        running_turn_started_at: inputs.running_turn_started_at,
        now: inputs.now,
    });
    let state_since = iso(age.since_ms);
    let parent = snap.parent().map(|p| p.as_str().to_owned());
    let value = |(k, v): (&String, &ExactJson)| (k.clone(), v.to_value());
    let data = (mode == DataMode::WithData).then(|| snap.data().iter().map(value).collect());
    let (title, title_source) = case_title_with_spec(inputs.spec.as_ref(), snap);
    let fields = ordered_fields(inputs.spec.as_ref(), snap);
    CaseDoc {
        format: CaseDoc::FORMAT,
        case: snap.id().as_str().to_owned(),
        state: snap.state().as_str().to_owned(),
        phase: snap.phase().as_str(),
        cancelled: cancelled(snap, age.since_ms),
        opened_at: iso(opened),
        title,
        title_source,
        status: inputs.status.clone(),
        waiting_on: waiting(inputs, &state_since),
        next_steps: next_steps(&inputs.next_steps),
        cost: inputs.cost.clone().unwrap_or_else(|| {
            cost_map(&inputs.trail, &inputs.seats)
                .remove(snap.id())
                .unwrap_or_else(empty_cost)
        }),
        links: links(inputs),
        repeated: repeated(&inputs.entries),
        children: children(inputs),
        spec: spec(inputs),
        fields,
        sections: inputs.sections.clone(),
        data,
        protocol: snap.protocol().as_str().to_owned(),
        parent,
        state_since,
        time,
    }
}

fn next_steps(steps: &[NextStep]) -> Vec<NextStepDoc> {
    steps
        .iter()
        .map(|s| NextStepDoc {
            step: s.step.as_str().to_owned(),
            to: s.to.as_str().to_owned(),
            blocked_by_bound: s.blocked_by_bound,
            needs: s
                .needs
                .iter()
                .map(|n| NextNeedDoc {
                    kind: n.kind.to_owned(),
                    detail: n.detail.clone(),
                    status: n.status.as_str().to_owned(),
                    advisory: n.advisory,
                })
                .collect(),
        })
        .collect()
}

type CostAcc = (usize, usize, usize, f64);
type SeatActIndex<'a> = BTreeMap<&'a SeatId, Vec<(i64, &'a CaseId)>>;

#[must_use]
pub fn case_cost_from_index<'a>(
    cid: &CaseId,
    known: &BTreeSet<&'a CaseId>,
    index: (&'a SeatActs, &'a [RecordedWork]),
    seats: &'a BTreeMap<SeatId, SeatRecord>,
) -> CostDoc {
    let mut map = cost_map_from_index(known, index, seats);
    map.remove(cid).unwrap_or_else(empty_cost)
}

pub(super) fn cost_map_from_index<'a>(
    known: &BTreeSet<&'a CaseId>,
    (seat_acts, recorded_work): (&'a SeatActs, &'a [RecordedWork]),
    seats: &'a BTreeMap<SeatId, SeatRecord>,
) -> BTreeMap<CaseId, CostDoc> {
    let (mut acts, mut acc) = (SeatActIndex::new(), BTreeMap::new());
    for (s, l) in seat_acts {
        let mut v: Vec<_> = l.iter().map(|(at, c)| (at.as_i64(), c)).collect();
        v.sort_unstable_by_key(|(at, _)| *at);
        acts.insert(s, v);
    }
    let parse = |u: &str| JsonNumber::parse(u).ok().map(|n| n.as_f64());
    for (sid, [s, e], cs, usd) in recorded_work {
        let w = Work {
            id: s.clone(),
            started_at: s.clone(),
            ended_at: e.clone(),
            evidence: None,
            cases: cs.clone(),
            outcome: None,
            profile: None,
            session: None,
        };
        let bind = seats.get(sid).map(SeatRecord::binding);
        let targets = work_targets((known, &acts), bind, sid, &w);
        record_work_cost(&mut acc, &targets, usd.as_deref().and_then(parse));
    }
    let done = |(id, (t, u, s, usd))| (id, finish_cost(t, u, s, usd));
    acc.into_iter().map(done).collect()
}

pub(super) fn cost_map(
    trail: &[Entry],
    seats: &BTreeMap<SeatId, SeatRecord>,
) -> BTreeMap<CaseId, CostDoc> {
    let known_cases = index_known_cases(trail);
    let seat_acts = index_seat_acts(trail, seats);
    let mut acc: BTreeMap<CaseId, CostAcc> = BTreeMap::new();
    for entry in trail {
        let Fact::WorkRecorded { seat_id, work } = entry.fact() else {
            continue;
        };
        let usd = work_turn_usd(work.evidence.as_ref());
        let binding = seats.get(seat_id).map(SeatRecord::binding);
        let targets = work_targets((&known_cases, &seat_acts), binding, seat_id, work);
        record_work_cost(&mut acc, &targets, usd);
    }
    acc.into_iter()
        .map(|(id, (t, u, s, usd))| (id, finish_cost(t, u, s, usd)))
        .collect()
}

fn index_known_cases(trail: &[Entry]) -> BTreeSet<&CaseId> {
    trail
        .iter()
        .filter_map(|entry| {
            let Fact::CaseOpened { case_id, .. } = entry.fact() else {
                return None;
            };
            Some(case_id)
        })
        .collect()
}

fn index_seat_acts<'a>(
    trail: &'a [Entry],
    seats: &'a BTreeMap<SeatId, SeatRecord>,
) -> SeatActIndex<'a> {
    let mut index: SeatActIndex<'a> = BTreeMap::new();
    for entry in trail {
        if let Some((seat_id, case_id)) = seat_act(entry, seats) {
            index
                .entry(seat_id)
                .or_default()
                .push((entry.at().as_i64(), case_id));
        }
    }
    for list in index.values_mut() {
        list.sort_unstable_by_key(|(at, _)| *at);
    }
    index
}

fn provenance_seat<'a>(
    entry: &Entry,
    seats: &'a BTreeMap<SeatId, SeatRecord>,
) -> Option<&'a SeatId> {
    let lookup = |raw: &str| {
        let sid = SeatId::new(raw).ok()?;
        seats.get_key_value(&sid).map(|(k, _)| k)
    };
    entry
        .provenance()
        .reference()
        .and_then(lookup)
        .or_else(|| lookup(entry.provenance().source()))
}

fn seat_act<'a>(
    entry: &'a Entry,
    seats: &'a BTreeMap<SeatId, SeatRecord>,
) -> Option<(&'a SeatId, &'a CaseId)> {
    if let Fact::AnswerRecorded {
        case_id, seat_id, ..
    }
    | Fact::MessageRead {
        case_id, seat_id, ..
    }
    | Fact::MessageAcked {
        case_id, seat_id, ..
    } = entry.fact()
    {
        return Some((seat_id, case_id));
    }
    if let Fact::MessageRecorded {
        case_id,
        origin: MessageOrigin::DirectSeat { from_seat },
        ..
    } = entry.fact()
    {
        return Some((from_seat, case_id));
    }
    if let Fact::CaseWaitRecorded {
        case_id, by_seat, ..
    }
    | Fact::CaseWithdrawn {
        case_id, by_seat, ..
    } = entry.fact()
    {
        return Some((by_seat, case_id));
    }
    if let Fact::CaseOpened { case_id, .. } = entry.fact() {
        return provenance_seat(entry, seats).map(|seat_id| (seat_id, case_id));
    }
    None
}

fn work_targets<'a>(
    (known_cases, seat_acts): (&BTreeSet<&'a CaseId>, &SeatActIndex<'a>),
    binding: Option<&'a SeatKey>,
    seat_id: &SeatId,
    work: &'a Work,
) -> BTreeSet<&'a CaseId> {
    if let Some(SeatKey::Case { case_id }) = binding {
        return BTreeSet::from([case_id]);
    }
    if !work.cases.is_empty() {
        let valid: BTreeSet<&'a CaseId> = work
            .cases
            .iter()
            .filter(|cid| known_cases.contains(cid))
            .collect();
        if !valid.is_empty() {
            return valid;
        }
    }
    let inferred = window_cases(
        seat_acts,
        seat_id,
        work.started_at.as_str(),
        work.ended_at.as_str(),
    );
    if !inferred.is_empty() {
        return inferred;
    }
    if let Some(SeatKey::Ancestor { case_id, .. }) = binding {
        return BTreeSet::from([case_id]);
    }
    BTreeSet::new()
}

fn record_work_cost(
    acc: &mut BTreeMap<CaseId, CostAcc>,
    targets: &BTreeSet<&CaseId>,
    usd: Option<f64>,
) {
    if targets.len() == 1
        && let Some(&cid) = targets.first()
    {
        record_owned(acc.entry(cid.clone()).or_default(), usd);
    } else if targets.len() > 1 {
        let share = usd.and_then(|v| u32::try_from(targets.len()).ok().map(|n| v / f64::from(n)));
        for &cid in targets {
            record_shared(acc.entry(cid.clone()).or_default(), share);
        }
    }
}

fn window_cases<'a>(
    seat_acts: &SeatActIndex<'a>,
    seat: &SeatId,
    start: &str,
    end: &str,
) -> BTreeSet<&'a CaseId> {
    let (Ok(s), Ok(e)) = (start.parse::<Timestamp>(), end.parse::<Timestamp>()) else {
        return BTreeSet::new();
    };
    let Some(list) = seat_acts.get(seat) else {
        return BTreeSet::new();
    };
    let (lo, hi) = (
        s.as_millisecond(),
        e.as_millisecond().saturating_add(ANSWER_WINDOW_MS),
    );
    let idx = list.partition_point(|(at, _)| *at < lo);
    list.iter()
        .skip(idx)
        .take_while(|(at, _)| *at <= hi)
        .map(|(_, cid)| *cid)
        .collect()
}

fn record_owned(slot: &mut CostAcc, usd: Option<f64>) {
    slot.0 = slot.0.saturating_add(1);
    match usd {
        Some(v) => slot.3 += v,
        None => slot.1 = slot.1.saturating_add(1),
    }
}

fn record_shared(slot: &mut CostAcc, usd: Option<f64>) {
    slot.0 = slot.0.saturating_add(1);
    slot.2 = slot.2.saturating_add(1);
    match usd {
        Some(v) => slot.3 += v,
        None => slot.1 = slot.1.saturating_add(1),
    }
}

pub(super) fn empty_cost() -> CostDoc {
    finish_cost(0, 0, 0, 0.0)
}

fn work_turn_usd(evidence: Option<&WorkEvidence>) -> Option<f64> {
    let ev = evidence?;
    (ev.readings_scope == Some(ReadingsScope::Work)).then_some(())?;
    ev.readings
        .iter()
        .find(|(k, _)| k.as_str() == "usd")
        .map(|(_, num)| num.as_f64())
}

fn finish_cost(turns: usize, unknown_turns: usize, shared_turns: usize, usd_sum: f64) -> CostDoc {
    let known = turns > 0 && unknown_turns == 0;
    let usd = (turns > unknown_turns)
        .then(|| Number::from_f64(usd_sum))
        .flatten();
    let mut parts = Vec::new();
    if unknown_turns > 0 {
        parts.push(format!("{unknown_turns} turns without per-turn readings"));
    }
    if shared_turns > 0 {
        parts.push(format!("{shared_turns} shared turns split across cases"));
    }
    if !known && parts.is_empty() {
        parts.push(String::from("no work recorded"));
    }
    let reason = (!parts.is_empty()).then(|| parts.join("; "));
    CostDoc {
        known,
        usd,
        reason,
        turns,
        unknown_turns,
        shared_turns,
    }
}

#[must_use]
pub fn story(inputs: &CaseInputs, mode: StoryMode) -> StoryDoc {
    let id = inputs.case.id();
    let msgs = viewer_messages(&inputs.trail, inputs.viewer_seat.as_ref());
    let case_entries: Vec<&Entry> = inputs
        .trail
        .iter()
        .filter(|entry| {
            entry_belongs_to_case(entry, id, &inputs.seats)
                && entry_visible_to_viewer(entry, inputs, &msgs)
        })
        .collect();
    let advisory_ctx = (&inputs.advisory_checks, inputs.spec.as_ref());
    if mode == StoryMode::All {
        let events = case_entries
            .into_iter()
            .map(|e| StoryEvent {
                batch: e.batch_id().as_str().to_owned(),
                at: iso(e.at()),
                summary: single_fact_summary(e, advisory_ctx),
                guards: Vec::new(),
            })
            .collect();
        return StoryDoc {
            format: StoryDoc::FORMAT,
            case: id.as_str().to_owned(),
            all: true,
            hidden_seat_updates: 0,
            events,
        };
    }
    fold_story(id, &case_entries, advisory_ctx)
}

fn viewer_messages<'a>(trail: &'a [Entry], viewer: Option<&SeatId>) -> BTreeSet<&'a FactId> {
    let Some(seat) = viewer else {
        return BTreeSet::new();
    };
    trail
        .iter()
        .filter_map(|entry| match entry.fact() {
            Fact::MessageDelivered(d) if d.seat_id() == seat => Some(d.message()),
            Fact::MessageWithheld {
                message, seat_id, ..
            } if seat_id == seat => Some(message),
            Fact::SpecAdopted { .. }
            | Fact::RulesAdopted { .. }
            | Fact::CaseMoved { .. }
            | Fact::CaseOpened { .. }
            | Fact::SeatBound { .. }
            | Fact::SeatClosed { .. }
            | Fact::RoleAvailabilityChanged { .. }
            | Fact::AnswerRecorded { .. }
            | Fact::AuthorizationRecorded { .. }
            | Fact::MessageRecorded { .. }
            | Fact::MessageDelivered(_)
            | Fact::MessageWithheld { .. }
            | Fact::CaseDataRecorded { .. }
            | Fact::BoundLimitReached { .. }
            | Fact::BoundResolved { .. }
            | Fact::CheckObserved { .. }
            | Fact::StepTaken { .. }
            | Fact::CaseClosed { .. }
            | Fact::CaseCancelled { .. }
            | Fact::ChildEnded { .. }
            | Fact::ExtensionObserved(_)
            | Fact::ClockAdvanced { .. }
            | Fact::MessageRead { .. }
            | Fact::MessageAcked { .. }
            | Fact::AckMissed { .. }
            | Fact::AckMissOpenRefused { .. }
            | Fact::ActionRequested { .. }
            | Fact::ActionCompleted { .. }
            | Fact::WorkRecorded { .. }
            | Fact::CaseWaitRecorded { .. }
            | Fact::CaseWaitCleared { .. }
            | Fact::CaseWithdrawn { .. } => None,
        })
        .collect()
}

fn entry_visible_to_viewer(
    entry: &Entry,
    inputs: &CaseInputs,
    viewer_msgs: &BTreeSet<&FactId>,
) -> bool {
    match entry.fact() {
        Fact::ChildEnded { child_case_id, .. } => inputs
            .visible_cases
            .as_ref()
            .is_none_or(|vis| vis.contains(child_case_id)),
        Fact::MessageDelivered(d) => inputs.viewer_seat.as_ref().is_none_or(|s| d.seat_id() == s),
        Fact::MessageWithheld { seat_id, .. }
        | Fact::MessageRead { seat_id, .. }
        | Fact::MessageAcked { seat_id, .. } => {
            inputs.viewer_seat.as_ref().is_none_or(|s| seat_id == s)
        }
        Fact::MessageRecorded { .. } => {
            inputs.viewer_seat.is_none() || viewer_msgs.contains(entry.id())
        }
        Fact::AckMissed { message, .. } | Fact::AckMissOpenRefused { message, .. } => {
            inputs.viewer_seat.is_none() || viewer_msgs.contains(message)
        }
        Fact::SpecAdopted { .. }
        | Fact::RulesAdopted { .. }
        | Fact::CaseMoved { .. }
        | Fact::CaseOpened { .. }
        | Fact::SeatBound { .. }
        | Fact::SeatClosed { .. }
        | Fact::RoleAvailabilityChanged { .. }
        | Fact::AnswerRecorded { .. }
        | Fact::AuthorizationRecorded { .. }
        | Fact::CaseDataRecorded { .. }
        | Fact::BoundLimitReached { .. }
        | Fact::BoundResolved { .. }
        | Fact::CheckObserved { .. }
        | Fact::StepTaken { .. }
        | Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. }
        | Fact::ExtensionObserved(_)
        | Fact::ClockAdvanced { .. }
        | Fact::ActionRequested { .. }
        | Fact::ActionCompleted { .. }
        | Fact::WorkRecorded { .. }
        | Fact::CaseWaitRecorded { .. }
        | Fact::CaseWaitCleared { .. }
        | Fact::CaseWithdrawn { .. } => true,
    }
}

fn entry_belongs_to_case(entry: &Entry, id: &CaseId, seats: &BTreeMap<SeatId, SeatRecord>) -> bool {
    if entry.fact().case_id() == Some(id) {
        return true;
    }
    matches!(
        entry.fact(),
        Fact::SeatClosed { seat_id }
            if matches!(seats.get(seat_id).map(SeatRecord::binding), Some(SeatKey::Case { case_id }) if case_id == id)
    )
}

type AdvisoryCtx<'a> = (&'a BTreeSet<(CasesHash, CheckId)>, Option<&'a CasesSpec>);

#[must_use]
pub fn collect_advisory_checks<'a>(
    spec_of: impl Fn(&CasesHash) -> Option<&'a CasesSpec>,
    entries: &[Entry],
    current: &CasesHash,
) -> BTreeSet<(CasesHash, CheckId)> {
    let mut versions: BTreeSet<&CasesHash> = entries.iter().map(Entry::spec_version).collect();
    versions.insert(current);
    versions
        .into_iter()
        .filter_map(|ver| spec_of(ver).map(|spec| (ver, spec)))
        .flat_map(|(ver, spec)| {
            spec.checks()
                .iter()
                .filter(|(_, decl)| decl.advisory)
                .map(move |(cid, _)| (ver.clone(), cid.clone()))
        })
        .collect()
}

fn is_advisory_check(
    spec_version: &CasesHash,
    check: &CheckId,
    (advisory, spec): AdvisoryCtx<'_>,
) -> bool {
    advisory.contains(&(spec_version.clone(), check.clone()))
        || spec
            .filter(|s| s.cases_hash() == spec_version)
            .and_then(|s| s.checks().get(check))
            .is_some_and(|decl| decl.advisory)
}

fn fold_story(id: &CaseId, entries: &[&Entry], advisory: AdvisoryCtx<'_>) -> StoryDoc {
    let mut events = Vec::new();
    let mut hidden_seat_updates = 0_usize;
    for batch in entries.chunk_by(|a, b| a.batch_id() == b.batch_id()) {
        if batch
            .iter()
            .all(|e| matches!(e.fact(), Fact::SeatBound { .. } | Fact::SeatClosed { .. }))
        {
            hidden_seat_updates = hidden_seat_updates.saturating_add(batch.len());
            continue;
        }
        if let Some(first) = batch.first() {
            let (summary, guards) = summarize_batch(batch, advisory);
            events.push(StoryEvent {
                batch: first.batch_id().as_str().to_owned(),
                at: iso(first.at()),
                summary,
                guards,
            });
        }
    }
    StoryDoc {
        format: StoryDoc::FORMAT,
        case: id.as_str().to_owned(),
        all: false,
        hidden_seat_updates,
        events,
    }
}

fn summarize_batch(batch: &[&Entry], advisory: AdvisoryCtx<'_>) -> (String, Vec<String>) {
    let (mut parts, mut steps, mut guards, mut ended, mut fields) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for entry in batch {
        let fact = entry.fact();
        if let Fact::CaseDataRecorded { field, .. } = fact {
            fields.push(field.as_str());
        } else if let Fact::ChildEnded {
            child_case_id,
            outcome,
            ..
        } = fact
        {
            ended.push(format!("{child_case_id} {}", outcome.as_str()));
        } else if let Fact::StepTaken { to, .. } = fact {
            steps.push(to.as_str());
        } else if matches!(fact, Fact::CheckObserved { method, .. } if method.is_computed()) {
            guards.extend(computed_guard_label(entry, advisory));
        } else if matches!(fact, Fact::SeatBound { .. } | Fact::SeatClosed { .. })
            || matches!(fact, Fact::CaseClosed { state, .. } if steps.last() == Some(&state.as_str()))
        {
        } else {
            parts.push(single_fact_summary(entry, advisory));
        }
    }
    if !ended.is_empty() {
        parts.push(format!("children ended: {}", ended.join(", ")));
    }
    if parts.is_empty() && !fields.is_empty() {
        parts.push(format!("updated {}", fields.join(", ")));
    }
    let mut line = parts.join(" · ");
    for to in steps {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str("→ ");
        line.push_str(to);
    }
    (line, guards)
}

fn computed_guard_label(entry: &Entry, advisory: AdvisoryCtx<'_>) -> Option<String> {
    let Fact::CheckObserved {
        check, ok, hint, ..
    } = entry.fact()
    else {
        return None;
    };
    let adv = is_advisory_check(entry.spec_version(), check, advisory);
    if !*ok && !adv {
        return None;
    }
    let mut label = hint.as_deref().map_or_else(
        || format!("{check} {}", if *ok { "ok" } else { "failed" }),
        ToOwned::to_owned,
    );
    if adv {
        label.push_str(" (advisory)");
    }
    Some(label)
}

fn single_fact_summary(entry: &Entry, advisory: AdvisoryCtx<'_>) -> String {
    if let Some(s) = core_fact_summary(entry, advisory) {
        return s;
    }
    let fact = entry.fact();
    if let Fact::CaseDataRecorded { field, .. } = fact {
        return format!("set {field}");
    }
    if let Fact::ChildEnded {
        child_case_id,
        outcome,
        ..
    } = fact
    {
        return format!("child {child_case_id} {}", outcome.as_str());
    }
    if let Fact::SeatBound { seat_id, role, .. } = fact {
        return format!("seat {seat_id} bound as {role}");
    }
    if let Fact::SeatClosed { seat_id } = fact {
        return format!("seat {seat_id} closed");
    }
    if let Fact::CaseMoved { from, to, .. } = fact {
        let short = |h: &CasesHash| h.as_str().chars().take(12).collect::<String>();
        return format!("spec moved {} → {}", short(from), short(to));
    }
    if let Fact::CaseCancelled { reason, .. } = fact {
        return format!("cancelled: {reason}");
    }
    if let Some(summary) = wait_withdraw_summary(fact) {
        return summary;
    }
    if let Some(summary) = authorization_summary(fact) {
        return summary;
    }
    fact.kind_str().to_owned()
}

fn authorization_summary(fact: &Fact) -> Option<String> {
    let Fact::AuthorizationRecorded {
        class,
        by_role,
        on_behalf_of,
        evidence,
        ..
    } = fact
    else {
        return None;
    };
    let mut text = on_behalf_of.as_ref().map_or_else(
        || format!("{by_role} authorized {class}"),
        |for_role| format!("{by_role} authorized {class} on behalf of {for_role}"),
    );
    if !evidence.is_empty() {
        let cites: Vec<String> = evidence.iter().map(format_evidence_ref).collect();
        text.push_str(" (citing ");
        text.push_str(&cites.join(", "));
        text.push(')');
    }
    Some(text)
}

fn format_evidence_ref(evidence: &EvidenceRef) -> String {
    match (&evidence.id, &evidence.url) {
        (Some(id), Some(url)) => format!("{} {id} ({url})", evidence.kind),
        (Some(id), None) => format!("{} {id}", evidence.kind),
        (None, Some(url)) => format!("{} {url}", evidence.kind),
        (None, None) => evidence.kind.as_str().to_owned(),
    }
}

fn wait_withdraw_summary(fact: &Fact) -> Option<String> {
    if let Fact::CaseWaitRecorded {
        by_role,
        by_seat,
        targets,
        reason,
        ..
    } = fact
    {
        let target_list = targets
            .iter()
            .map(|t| match t {
                WaitTarget::Case { case_id } => case_id.as_str().to_owned(),
                WaitTarget::Check { check, .. } => format!("check {check}"),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let suffix = reason
            .as_ref()
            .map_or_else(String::new, |r| format!(": \"{r}\""));
        return Some(format!(
            "{by_role} {by_seat} waiting on {target_list}{suffix}"
        ));
    }
    if let Fact::CaseWaitCleared { cause, .. } = fact {
        return Some(format!("wait cleared ({})", cause.as_str()));
    }
    if let Fact::CaseWithdrawn {
        by_role,
        by_seat,
        reason,
        ..
    } = fact
    {
        return Some(format!("{by_role} {by_seat} withdrawn: {reason}"));
    }
    None
}

fn core_fact_summary(entry: &Entry, advisory: AdvisoryCtx<'_>) -> Option<String> {
    let fact = entry.fact();
    if let Fact::CaseOpened {
        protocol,
        parent,
        origin,
        ..
    } = fact
    {
        let text = match origin {
            OpenOrigin::ChildEffect {
                parent_case_id,
                parent_step,
            } => {
                format!("opened {protocol} by step {parent_step} on {parent_case_id}")
            }
            OpenOrigin::Source(ev) => {
                format!("opened {protocol} by source {} key {}", ev.instance, ev.key)
            }
            OpenOrigin::External | OpenOrigin::AckMissed { .. } => parent.as_ref().map_or_else(
                || format!("opened {protocol}"),
                |p| format!("opened {protocol} under {p}"),
            ),
        };
        return Some(text);
    }
    if let Fact::AnswerRecorded {
        role,
        seat_id,
        shape,
        payload,
        ..
    } = fact
    {
        let quote =
            first_decision(payload).map_or_else(String::new, |q| format!(": \"{}\"", cut_80(q)));
        return Some(format!(
            "{role} {seat_id} answered {}{quote}",
            shape.as_str()
        ));
    }
    if let Fact::CheckObserved { check, ok, .. } = fact {
        return Some(check_observed_summary(entry, (check, *ok), advisory));
    }
    if let Fact::StepTaken { step, from, to, .. } = fact {
        return Some(format!("step {step}: {from} → {to}"));
    }
    if let Fact::CaseClosed { state, .. } = fact {
        return Some(format!("closed {state}"));
    }
    None
}

fn check_observed_summary(
    entry: &Entry,
    (check, ok): (&CheckId, bool),
    advisory: AdvisoryCtx<'_>,
) -> String {
    let verdict = if ok { "ok" } else { "failed" };
    let suffix = if is_advisory_check(entry.spec_version(), check, advisory) {
        " (advisory)"
    } else {
        ""
    };
    format!("{check} {verdict}{suffix}")
}

fn first_decision(payload: &BTreeMap<String, ExactJson>) -> Option<&str> {
    let ExactJson::Array(items) = payload.get("decisions")? else {
        return None;
    };
    let first = items.first()?;
    first
        .as_str()
        .or_else(|| first.get("decision").and_then(ExactJson::as_str))
}

fn cut_80(text: &str) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(QUOTE_MAX_CHARS).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn opened_at(inputs: &CaseInputs) -> TimestampMs {
    (inputs.entries.iter())
        .find(|entry| matches!(entry.fact(), Fact::CaseOpened { .. }))
        .map_or(inputs.now, Entry::at)
}

fn last_step_at_from_entries(entries: &[Entry]) -> Option<TimestampMs> {
    entries
        .iter()
        .rev()
        .find(|entry| matches!(entry.fact(), Fact::StepTaken { .. }))
        .map(Entry::at)
}

fn ended_at(entries: &[Entry]) -> Option<TimestampMs> {
    entries
        .iter()
        .rev()
        .find(|entry| {
            matches!(
                entry.fact(),
                Fact::CaseClosed { .. } | Fact::CaseCancelled { .. }
            )
        })
        .map(Entry::at)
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
    let mut out: Vec<Waiting> = inputs
        .waiting
        .iter()
        .map(|(debt, seat)| Waiting {
            role: debt.role().as_str().to_owned(),
            seat: seat.as_ref().map(|s| s.as_str().to_owned()),
            shape: debt.shape().as_str().to_owned(),
            since: since.to_owned(),
        })
        .collect();
    let ack_msgs: BTreeSet<&FactId> = inputs
        .waiting
        .iter()
        .filter_map(|(debt, _)| match debt.subject() {
            DebtSubject::Message(mid) => Some(mid),
            DebtSubject::State => None,
        })
        .collect();
    let debt_seats: BTreeSet<&SeatId> = inputs
        .waiting
        .iter()
        .filter_map(|(_, seat)| seat.as_ref())
        .collect();
    for msg in &inputs.unread_messages {
        if ack_msgs.contains(&msg.message) {
            continue;
        }
        let msg_since = inputs
            .entries
            .iter()
            .find(|e| e.id() == &msg.message)
            .map_or_else(|| since.to_owned(), |e| iso(e.at()));
        let shape = format!("read {}", msg.message_kind);
        for sid in &msg.unread_seats {
            if debt_seats.contains(sid) {
                continue;
            }
            out.push(Waiting {
                role: msg.to_role.as_str().to_owned(),
                seat: Some(sid.as_str().to_owned()),
                shape: shape.clone(),
                since: msg_since.clone(),
            });
        }
    }
    out
}

fn links(inputs: &CaseInputs) -> Vec<Link> {
    let advisory = (&inputs.advisory_checks, inputs.spec.as_ref());
    let mut latest = BTreeMap::new();
    let mut auth_links = Vec::new();
    for entry in &inputs.entries {
        if let Fact::CheckObserved {
            check,
            ok,
            evidence,
            ..
        } = entry.fact()
        {
            let refs = evidence.as_ref().map_or_default(|e| e.refs.clone());
            let result = if *ok { "ok" } else { "fail" };
            let adv = is_advisory_check(entry.spec_version(), check, advisory);
            latest.insert(check.as_str().to_owned(), (result, adv, refs));
        } else {
            collect_auth_links(entry.fact(), &mut auth_links);
        }
    }
    let mut out: Vec<Link> = (latest.into_iter())
        .flat_map(|(check, (result, adv, refs))| {
            refs.into_iter().map(move |r| Link {
                check: check.clone(),
                kind: r.kind.as_str().to_owned(),
                id: r.id.map(|id| id.as_str().to_owned()),
                url: r.url.map(|url| url.as_str().to_owned()),
                result: Some(result.to_owned()),
                advisory: adv,
            })
        })
        .collect();
    out.extend(auth_links);
    out
}

fn collect_auth_links(fact: &Fact, out: &mut Vec<Link>) {
    let Fact::AuthorizationRecorded {
        class,
        by_role,
        on_behalf_of,
        evidence,
        ..
    } = fact
    else {
        return;
    };
    if evidence.is_empty() {
        return;
    }
    let label = on_behalf_of.as_ref().map_or_else(
        || format!("authorization {class} ({by_role})"),
        |for_role| format!("authorization {class} ({by_role} for {for_role})"),
    );
    out.extend(evidence.iter().map(|r| Link {
        check: label.clone(),
        kind: r.kind.as_str().to_owned(),
        id: r.id.as_ref().map(|id| id.as_str().to_owned()),
        url: r.url.as_ref().map(|url| url.as_str().to_owned()),
        result: Some(String::from("ok")),
        advisory: false,
    }));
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
            phase: child.phase().as_str(),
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
