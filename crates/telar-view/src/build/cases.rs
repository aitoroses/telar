use super::cancelled::{cancelled, shown_state};
use super::lib::cost_map_from_index;
use super::lib::{CaseAgeInput, case_age, case_title_with_spec, empty_cost, iso};
use super::status::format_missing_need_with;
use crate::doc::{
    CasesDoc, CasesRow, CasesScope, CostDoc, FoldedChildren, InstanceCount, OverflowMarker,
    RowIdle, SkippedInstance,
};
use crate::layout::Toggle;
use crate::render::suggest;
use core::cmp::Reverse;
use core::fmt::Debug;
use jiff::Timestamp;
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{CasePhase, CaseProgress, CaseSnapshot, Engine, OpenDebt, SeatMessage};
use telar_core::protocol::{CaseId, CasesHash, CasesSpec, RoleName, TypeSchemaKind};
use telar_core::seat::{SeatId, SeatKey, SeatRecord};
use telar_core::trail::TrailStore;
use telar_core::world::{Clock, TimestampMs};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PhaseFilter {
    #[default]
    Open,
    Closed,
    All,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ListLayout {
    #[default]
    Tree,
    Flat,
}

pub const DEFAULT_CASES_LIMIT: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CasesFilter {
    pub phase: PhaseFilter,
    pub since: Option<(TimestampMs, String)>,
    pub protocol: Option<String>,
    pub state: Option<String>,
    pub waiting_on: Option<String>,
    pub under: Option<String>,
    pub stuck: Toggle,
    pub limit: Option<usize>,
    pub layout: ListLayout,
    pub match_words: Vec<String>,
    pub fields: Vec<String>,
}

impl Default for CasesFilter {
    fn default() -> Self {
        Self {
            phase: PhaseFilter::Open,
            since: None,
            protocol: None,
            state: None,
            waiting_on: None,
            under: None,
            stuck: Toggle::Off,
            limit: None,
            layout: ListLayout::Tree,
            match_words: Vec::new(),
            fields: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstanceVocab {
    pub protocols: BTreeSet<String>,
    pub states: BTreeSet<String>,
    pub roles: BTreeSet<String>,
    pub fields: BTreeSet<String>,
}

pub trait CasesWorld: Debug {
    fn snapshot(&self, id: &CaseId) -> Option<&CaseSnapshot>;
    fn case_snapshots(&self) -> Vec<&CaseSnapshot>;
    fn loaded_specs(&self) -> &BTreeMap<CasesHash, CasesSpec>;
    fn seats(&self) -> &BTreeMap<SeatId, SeatRecord>;
    fn role_availability(&self) -> &BTreeMap<RoleName, bool>;
    fn timings(&self) -> BTreeMap<CaseId, Timing>;
    fn case_last_step_at(&self, id: &CaseId) -> Option<TimestampMs>;
    fn case_progress(&self, id: &CaseId) -> Option<CaseProgress>;
    fn seat_debts(&self, s: &SeatId) -> Vec<OpenDebt>;
    fn seat_messages(&self, s: &SeatId) -> Vec<SeatMessage>;
    fn cost_map(&self) -> BTreeMap<CaseId, CostDoc>;
}

impl<S: TrailStore + Debug, C: Clock + Debug> CasesWorld for Engine<S, C> {
    fn snapshot(&self, id: &CaseId) -> Option<&CaseSnapshot> {
        Self::snapshot(self, id)
    }
    fn case_snapshots(&self) -> Vec<&CaseSnapshot> {
        Self::case_snapshots(self).collect()
    }
    fn loaded_specs(&self) -> &BTreeMap<CasesHash, CasesSpec> {
        Self::loaded_specs(self)
    }
    fn seats(&self) -> &BTreeMap<SeatId, SeatRecord> {
        Self::seats(self)
    }
    fn role_availability(&self) -> &BTreeMap<RoleName, bool> {
        Self::role_availability(self)
    }
    fn timings(&self) -> BTreeMap<CaseId, Timing> {
        let mk = |s: &CaseSnapshot| {
            let (op, end, _) = Self::case_timing(self, s.id())?;
            let step = end.or_else(|| Self::case_last_step_at(self, s.id()));
            Some((s.id().clone(), (op, end, step.unwrap_or(op))))
        };
        Self::case_snapshots(self).filter_map(mk).collect()
    }
    fn case_last_step_at(&self, id: &CaseId) -> Option<TimestampMs> {
        Self::case_last_step_at(self, id)
    }
    fn case_progress(&self, id: &CaseId) -> Option<CaseProgress> {
        Self::case_progress(self, id)
    }
    fn seat_debts(&self, s: &SeatId) -> Vec<OpenDebt> {
        Self::seat_debts(self, s)
    }
    fn seat_messages(&self, s: &SeatId) -> Vec<SeatMessage> {
        Self::seat_messages(self, s)
    }
    fn cost_map(&self) -> BTreeMap<CaseId, CostDoc> {
        let ids = Self::case_snapshots(self).map(CaseSnapshot::id).collect();
        cost_map_from_index(&ids, Self::cost_index(self), Self::seats(self))
    }
}

#[derive(Debug)]
pub struct InstanceCases<'a> {
    pub instance: String,
    pub world: &'a dyn CasesWorld,
    pub visible: Option<&'a BTreeSet<CaseId>>,
    pub viewer_seat: Option<&'a SeatId>,
    pub stuck: Option<&'a BTreeSet<CaseId>>,
    pub gate_broken: Option<&'a BTreeSet<CaseId>>,
    pub running_turns: Option<&'a BTreeMap<CaseId, TimestampMs>>,
    pub vocab: InstanceVocab,
}

#[derive(Debug)]
pub struct CasesInputs<'a> {
    pub instances: Vec<InstanceCases<'a>>,
    pub scope: CasesScope,
    pub skipped: Vec<SkippedInstance>,
    pub now: TimestampMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CasesError {
    pub code: &'static str,
    pub message: String,
    pub fix: String,
}

type Timing = (TimestampMs, Option<TimestampMs>, TimestampMs);
type RowSlot = (usize, CaseId, usize);
type KidsMap = BTreeMap<CaseId, Vec<CaseId>>;
type InstCtx<'a> = (usize, &'a InstanceCases<'a>, &'a BTreeMap<CaseId, Timing>);
type UnderTarget = (usize, CaseId);
type Validated = (InstanceVocab, Option<UnderTarget>);
type FoldGroup<'a> = (&'a str, Vec<&'a CaseId>);

struct QueryCtx<'a> {
    filter: &'a CasesFilter,
    under: Option<UnderTarget>,
    words: Vec<String>,
    scope: CasesScope,
}

pub fn cases(inputs: &CasesInputs<'_>, filter: &CasesFilter) -> Result<CasesDoc, CasesError> {
    let (vocab, under) = validate_filters(inputs, filter)?;
    let words = filter
        .match_words
        .iter()
        .flat_map(|s| s.split_whitespace())
        .map(str::to_lowercase)
        .collect();
    let q = QueryCtx {
        filter,
        under,
        words,
        scope: inputs.scope,
    };
    let (mut slots, mut folded, mut all_timings) = (Vec::new(), Vec::new(), Vec::new());
    for (idx, inst) in inputs.instances.iter().enumerate() {
        let timings = inst.world.timings();
        build_instance((idx, inst), &timings, &q, &mut slots, &mut folded);
        all_timings.push(timings);
    }
    let total = slots.len();
    let instance = (!inputs.scope.is_multi())
        .then(|| inputs.instances.first().map(|i| i.instance.clone()))
        .flatten();
    let overflow = apply_limit(inputs, &mut slots, &mut folded, filter, instance.as_deref());
    let wide_command = wide_cmd(filter, instance.as_deref());
    let rows = build_rows(inputs, &slots, &all_timings);
    let instances = instance_counts(inputs.scope, &rows);
    Ok(CasesDoc {
        format: CasesDoc::FORMAT,
        instance,
        multi_instance: inputs.scope,
        instances,
        total,
        shown: rows.len(),
        flat: filter.layout == ListLayout::Flat,
        rows,
        folded,
        overflow,
        wide_command,
        skipped: inputs.skipped.clone(),
        known_fields: vocab.fields,
    })
}

fn build_rows(
    inputs: &CasesInputs<'_>,
    slots: &[RowSlot],
    timings: &[BTreeMap<CaseId, Timing>],
) -> Vec<CasesRow> {
    let mut costs: BTreeMap<usize, BTreeMap<CaseId, CostDoc>> = BTreeMap::new();
    for &(idx, _, _) in slots {
        costs.entry(idx).or_insert_with(|| {
            inputs
                .instances
                .get(idx)
                .map_or_default(|i| i.world.cost_map())
        });
    }
    slots
        .iter()
        .filter_map(|(idx, id, depth)| {
            let inst = inputs.instances.get(*idx)?;
            let snap = inst.world.snapshot(id)?;
            let c = costs
                .get(idx)
                .and_then(|m| m.get(id))
                .cloned()
                .unwrap_or_else(empty_cost);
            Some(make_row(
                inst,
                snap,
                timings.get(*idx)?.get(id),
                (inputs.now, *depth),
                c,
            ))
        })
        .collect()
}

fn instance_counts(scope: CasesScope, rows: &[CasesRow]) -> Vec<InstanceCount> {
    if !scope.is_multi() {
        return Vec::new();
    }
    let mut out: Vec<InstanceCount> = Vec::new();
    for row in rows {
        match out.last_mut() {
            Some(last) if last.instance == row.instance => {
                last.count = last.count.saturating_add(1);
            }
            Some(_) | None => out.push(InstanceCount {
                instance: row.instance.clone(),
                count: 1,
            }),
        }
    }
    out
}

fn apply_limit(
    inputs: &CasesInputs<'_>,
    slots: &mut Vec<RowSlot>,
    folded: &mut Vec<FoldedChildren>,
    filter: &CasesFilter,
    single_inst: Option<&str>,
) -> Option<OverflowMarker> {
    let total = slots.len();
    let limit = filter.limit.unwrap_or(DEFAULT_CASES_LIMIT);
    if limit == 0 || total <= limit {
        return None;
    }
    slots.truncate(limit);
    let kept: BTreeSet<String> = slots
        .iter()
        .filter_map(|(i, id, _)| {
            Some(qualify(
                &inputs.instances.get(*i)?.instance,
                id.as_str(),
                inputs.scope,
            ))
        })
        .collect();
    folded.retain(|f| kept.contains(&f.parent));
    let hidden = total.saturating_sub(slots.len());
    Some(OverflowMarker {
        hidden,
        summary: format!("{hidden} more"),
        command: overflow_cmd(filter, single_inst),
    })
}

fn validate_filters(
    inputs: &CasesInputs<'_>,
    filter: &CasesFilter,
) -> Result<Validated, CasesError> {
    let (vocab, seats) = collect_vocab(inputs);
    if let Some(p) = filter.protocol.as_deref()
        && !vocab.protocols.contains(p)
    {
        return Err(unknown(
            "UNKNOWN_PROTOCOL",
            "protocol",
            p,
            "--protocol",
            &vocab.protocols,
        ));
    }
    if let Some(s) = filter.state.as_deref()
        && !vocab.states.contains(s)
    {
        return Err(unknown(
            "UNKNOWN_STATE",
            "state",
            s,
            "--state",
            &vocab.states,
        ));
    }
    if let Some(w) = filter.waiting_on.as_deref() {
        validate_waiting_on(inputs, w, &vocab.roles, &seats)?;
    }
    let under = filter
        .under
        .as_deref()
        .map(|r| validate_under(inputs, r))
        .transpose()?;
    Ok((vocab, under))
}

fn validate_waiting_on(
    inputs: &CasesInputs<'_>,
    target: &str,
    roles: &BTreeSet<String>,
    seats: &BTreeSet<String>,
) -> Result<(), CasesError> {
    if target == "me" {
        return inputs
            .instances
            .iter()
            .any(|i| i.viewer_seat.is_some())
            .then_some(())
            .ok_or_else(|| CasesError {
                code: "NO_SEAT",
                message: String::from("--waiting-on me requires TELAR_SEAT"),
                fix: String::from("Set TELAR_SEAT=<instance>/<seat> or pass a role name."),
            });
    }
    if roles.contains(target) || seats.contains(target) {
        return Ok(());
    }
    let all: BTreeSet<String> = roles.iter().chain(seats).cloned().collect();
    Err(unknown(
        "UNKNOWN_WAITING_ON",
        "role or seat",
        target,
        "--waiting-on",
        &all,
    ))
}

fn validate_under(inputs: &CasesInputs<'_>, raw: &str) -> Result<UnderTarget, CasesError> {
    let vis = |i: &InstanceCases<'_>, id: &CaseId| i.visible.is_none_or(|v| v.contains(id));
    if let Ok(id) = CaseId::new(raw) {
        let hits: Vec<usize> = inputs
            .instances
            .iter()
            .enumerate()
            .filter(|(_, i)| i.world.snapshot(&id).is_some() && vis(i, &id))
            .map(|(idx, _)| idx)
            .collect();
        if let [idx] = hits.as_slice() {
            return Ok((*idx, id));
        }
        if hits.len() > 1 {
            let cands: Vec<String> = hits
                .iter()
                .filter_map(|&idx| {
                    inputs
                        .instances
                        .get(idx)
                        .map(|i| format!("{}/{}", i.instance, id.as_str()))
                })
                .collect();
            let first = cands.first().cloned().unwrap_or_default();
            return Err(CasesError {
                code: "AMBIGUOUS_CASE",
                message: format!("multiple instances have case {raw}: {}", cands.join(", ")),
                fix: format!("telar cases --under {first}"),
            });
        }
    }
    let ids = inputs.instances.iter().flat_map(|i| {
        i.world
            .case_snapshots()
            .into_iter()
            .map(CaseSnapshot::id)
            .filter(|id| vis(i, id))
            .map(CaseId::as_str)
    });
    let fix = suggest(raw, ids).map_or_else(
        || String::from("telar cases"),
        |s| format!("telar cases --under {s}"),
    );
    Err(CasesError {
        code: "NOT_FOUND",
        message: format!("no case {raw} on this trail"),
        fix,
    })
}

fn unknown(
    code: &'static str,
    kind: &str,
    given: &str,
    flag: &str,
    known: &BTreeSet<String>,
) -> CasesError {
    let fix = suggest(given, known.iter().map(String::as_str)).map_or_else(
        || String::from("telar cases --help"),
        |s| format!("telar cases {flag} {s}"),
    );
    CasesError {
        code,
        message: format!("unknown {kind} {given:?}"),
        fix,
    }
}

fn collect_vocab(inputs: &CasesInputs<'_>) -> (InstanceVocab, BTreeSet<String>) {
    let (mut v, mut seats) = (InstanceVocab::default(), BTreeSet::new());
    for inst in &inputs.instances {
        v.protocols.extend(inst.vocab.protocols.iter().cloned());
        v.states.extend(inst.vocab.states.iter().cloned());
        v.roles.extend(inst.vocab.roles.iter().cloned());
        v.fields.extend(inst.vocab.fields.iter().cloned());
        v.roles.extend(
            inst.world
                .role_availability()
                .keys()
                .map(|r| r.as_str().to_owned()),
        );
        for (sid, rec) in inst.world.seats() {
            if let (Some(vis), SeatKey::Case { case_id }) = (inst.visible, rec.binding())
                && !vis.contains(case_id)
            {
                continue;
            }
            seats.insert(sid.as_str().to_owned());
            v.roles.insert(rec.role().as_str().to_owned());
        }
        for sp in inst.world.loaded_specs().values() {
            add_spec_vocab(sp, &mut v);
        }
        for snap in inst.world.case_snapshots() {
            if inst.visible.is_some_and(|vis| !vis.contains(snap.id())) {
                continue;
            }
            v.protocols.insert(snap.protocol().as_str().to_owned());
            v.states.insert(snap.state().as_str().to_owned());
            v.fields.extend(snap.data().keys().cloned());
        }
    }
    (v, seats)
}

fn add_spec_vocab(sp: &CasesSpec, v: &mut InstanceVocab) {
    v.roles
        .extend(sp.roles().keys().map(|r| r.as_str().to_owned()));
    for (n, p) in sp.protocols() {
        v.protocols.insert(n.as_str().to_owned());
        v.states
            .extend(p.states.iter().map(|s| s.as_str().to_owned()));
        if let Some(TypeSchemaKind::Struct { fields, .. }) =
            sp.schemas().get(&p.data_schema).map(|x| &x.kind)
        {
            v.fields.extend(fields.keys().cloned());
        }
    }
}

fn build_instance(
    (inst_idx, inst): (usize, &InstanceCases<'_>),
    timings: &BTreeMap<CaseId, Timing>,
    q: &QueryCtx<'_>,
    slots: &mut Vec<RowSlot>,
    folded: &mut Vec<FoldedChildren>,
) {
    let subtree = match q.under.as_ref() {
        Some((ti, _)) if *ti != inst_idx => return,
        Some((_, root)) => Some(subtree_ids(inst.world, inst.visible, root)),
        None => None,
    };
    let matched: BTreeSet<CaseId> = inst
        .world
        .case_snapshots()
        .into_iter()
        .filter(|s| matches_case(inst, s, timings.get(s.id()), q, subtree.as_ref()))
        .map(|s| s.id().clone())
        .collect();
    if q.filter.layout == ListLayout::Flat {
        let mut ids: Vec<&CaseId> = matched.iter().collect();
        sort_ids(&mut ids, inst.world, timings);
        slots.extend(ids.into_iter().map(|id| (inst_idx, id.clone(), 0)));
        return;
    }
    let (mut children, mut roots): (KidsMap, Vec<&CaseId>) = (BTreeMap::new(), Vec::new());
    for id in &matched {
        match inst.world.snapshot(id).and_then(CaseSnapshot::parent) {
            Some(p) if matched.contains(p) => {
                children.entry(p.clone()).or_default().push(id.clone());
            }
            Some(_) | None => roots.push(id),
        }
    }
    sort_ids(&mut roots, inst.world, timings);
    for root in roots {
        emit_node(
            (inst_idx, inst, timings),
            (&children, q),
            (root, 0),
            slots,
            folded,
        );
    }
}

fn emit_node(
    (inst_idx, inst, timings): InstCtx<'_>,
    (children, q): (&KidsMap, &QueryCtx<'_>),
    (id, depth): (&CaseId, usize),
    slots: &mut Vec<RowSlot>,
    folded: &mut Vec<FoldedChildren>,
) {
    slots.push((inst_idx, id.clone(), depth));
    let Some(kids) = children.get(id) else {
        return;
    };
    let mut by_proto: BTreeMap<&str, Vec<&CaseId>> = BTreeMap::new();
    for kid in kids {
        if let Some(s) = inst.world.snapshot(kid) {
            by_proto.entry(s.protocol().as_str()).or_default().push(kid);
        }
    }
    let can_fold = !matches!(q.under.as_ref(), Some((ti, r)) if *ti == inst_idx && r == id);
    let (mut expanded, mut groups) = (Vec::new(), Vec::new());
    for (proto, group) in by_proto {
        if can_fold && group.iter().all(|k| all_ended(inst.world, children, k)) {
            groups.push((proto, group));
        } else {
            expanded.extend(group);
        }
    }
    sort_ids(&mut expanded, inst.world, timings);
    for kid in expanded {
        emit_node(
            (inst_idx, inst, timings),
            (children, q),
            (kid, depth.saturating_add(1)),
            slots,
            folded,
        );
    }
    push_folded(inst, q.scope, id, &groups, folded);
}

fn push_folded(
    inst: &InstanceCases<'_>,
    scope: CasesScope,
    id: &CaseId,
    groups: &[FoldGroup<'_>],
    folded: &mut Vec<FoldedChildren>,
) {
    let parent = qualify(&inst.instance, id.as_str(), scope);
    let cmd = if scope.is_multi() {
        format!("telar cases --under {parent} --all")
    } else {
        format!(
            "telar cases -i {} --under {parent} --all",
            shell_q(&inst.instance)
        )
    };
    for (proto, group) in groups {
        let mut states = BTreeMap::new();
        for kid in group {
            if let Some(s) = inst.world.snapshot(kid) {
                let n = states.entry(shown_state(s).to_owned()).or_insert(0_usize);
                *n = n.saturating_add(1);
            }
        }
        folded.push(FoldedChildren {
            parent: parent.clone(),
            protocol: (*proto).to_owned(),
            count: group.len(),
            states,
            command: cmd.clone(),
        });
    }
}

fn all_ended(world: &dyn CasesWorld, children: &KidsMap, id: &CaseId) -> bool {
    world.snapshot(id).is_some_and(|s| !is_open(s.phase()))
        && children
            .get(id)
            .is_none_or(|kids| kids.iter().all(|k| all_ended(world, children, k)))
}

const fn is_open(phase: CasePhase) -> bool {
    matches!(phase, CasePhase::Open | CasePhase::FinalPendingEffects)
}

fn sort_ids(ids: &mut [&CaseId], world: &dyn CasesWorld, timings: &BTreeMap<CaseId, Timing>) {
    ids.sort_by_key(|id| {
        let open = world.snapshot(id).is_some_and(|s| is_open(s.phase()));
        let opened = timings.get(*id).map_or(0_i64, |t| t.0.as_i64());
        (!open, Reverse(opened), Reverse((*id).clone()))
    });
}

fn matches_case(
    inst: &InstanceCases<'_>,
    snap: &CaseSnapshot,
    timing: Option<&Timing>,
    q: &QueryCtx<'_>,
    subtree: Option<&BTreeSet<CaseId>>,
) -> bool {
    let open = is_open(snap.phase());
    let phase_ok = match q.filter.phase {
        PhaseFilter::Closed => !open,
        PhaseFilter::All => true,
        PhaseFilter::Open => open || !q.words.is_empty(),
    };
    if !phase_ok
        || inst.visible.is_some_and(|v| !v.contains(snap.id()))
        || q.filter
            .since
            .as_ref()
            .is_some_and(|(c, _)| timing.is_none_or(|t| t.2.as_i64() < c.as_i64()))
        || q.filter
            .protocol
            .as_deref()
            .is_some_and(|p| snap.protocol().as_str() != p)
        || q.filter
            .state
            .as_deref()
            .is_some_and(|s| snap.state().as_str() != s)
        || q.filter
            .waiting_on
            .as_deref()
            .is_some_and(|w| !matches_waiting_on(inst, snap.id(), w))
        || subtree.is_some_and(|set| !set.contains(snap.id()))
        || (q.filter.stuck == Toggle::On && inst.stuck.is_none_or(|set| !set.contains(snap.id())))
    {
        return false;
    }
    q.words.is_empty() || {
        let sp = inst.world.loaded_specs().get(snap.spec_version());
        let low = case_title_with_spec(sp, snap).0.to_lowercase();
        q.words.iter().all(|w| low.contains(w.as_str()))
    }
}

fn matches_waiting_on(inst: &InstanceCases<'_>, id: &CaseId, target: &str) -> bool {
    let by_seat = |s: &SeatId| {
        inst.world
            .seat_debts(s)
            .iter()
            .any(|d| d.is_waiting() && d.case_id() == id)
            || inst
                .world
                .seat_messages(s)
                .iter()
                .any(|m| m.is_actionable_unread() && &m.case_id == id)
    };
    if target == "me" {
        return inst.viewer_seat.is_some_and(by_seat);
    }
    if let Ok(seat) = SeatId::new(target)
        && inst.world.seats().contains_key(&seat)
    {
        return by_seat(&seat);
    }
    matches!(
        inst.world.case_progress(id),
        Some(CaseProgress::Actionable { roles, .. }) if roles.iter().any(|r| r.as_str() == target)
    )
}

fn subtree_ids(
    world: &dyn CasesWorld,
    visible: Option<&BTreeSet<CaseId>>,
    root: &CaseId,
) -> BTreeSet<CaseId> {
    let mut set = BTreeSet::new();
    for snap in world
        .case_snapshots()
        .into_iter()
        .filter(|s| visible.is_none_or(|v| v.contains(s.id())))
    {
        let mut cur = Some(snap.id());
        while let Some(cid) = cur {
            if cid == root {
                set.insert(snap.id().clone());
                break;
            }
            cur = world.snapshot(cid).and_then(CaseSnapshot::parent);
        }
    }
    set
}

struct RowProgress {
    waiting_on: Vec<String>,
    missing: Option<String>,
    idle: RowIdle,
}

fn row_progress(inst: &InstanceCases<'_>, id: &CaseId) -> RowProgress {
    match inst.world.case_progress(id) {
        Some(CaseProgress::Actionable {
            roles,
            debts,
            unread_messages,
            ..
        }) => {
            let waiting_on = roles.iter().map(|r| r.as_str().to_owned()).collect();
            let standing_only = unread_messages.is_empty()
                && !debts.is_empty()
                && debts.iter().all(OpenDebt::is_standing);
            RowProgress {
                waiting_on,
                missing: None,
                idle: if standing_only {
                    RowIdle::Idle
                } else {
                    RowIdle::Active
                },
            }
        }
        Some(CaseProgress::Waiting { missing, .. }) => RowProgress {
            waiting_on: Vec::new(),
            missing: Some(format_missing_need_with(
                &missing,
                |cid| inst.world.snapshot(cid),
                inst.visible,
            )),
            idle: RowIdle::Active,
        },
        Some(CaseProgress::Idle { .. }) => RowProgress {
            waiting_on: Vec::new(),
            missing: None,
            idle: RowIdle::Idle,
        },
        None => RowProgress {
            waiting_on: Vec::new(),
            missing: None,
            idle: RowIdle::Active,
        },
    }
}

fn make_row(
    inst: &InstanceCases<'_>,
    snap: &CaseSnapshot,
    timing: Option<&Timing>,
    (now, depth): (TimestampMs, usize),
    cost: CostDoc,
) -> CasesRow {
    let opened = timing.map_or(now, |t| t.0);
    let ended = timing.and_then(|t| t.1.or(Some(t.2)));
    let age = case_age(CaseAgeInput {
        phase: snap.phase(),
        opened_at: opened,
        last_step_at: inst.world.case_last_step_at(snap.id()),
        ended_at: ended,
        running_turn_started_at: inst.running_turns.and_then(|m| m.get(snap.id()).copied()),
        now,
    });
    let progress = row_progress(inst, snap.id());
    let gate_broken = is_open(snap.phase())
        && inst
            .gate_broken
            .is_some_and(|broken| broken.contains(snap.id()));
    let idle = if gate_broken {
        RowIdle::Active
    } else {
        progress.idle
    };
    CasesRow {
        instance: inst.instance.clone(),
        case: snap.id().as_str().to_owned(),
        protocol: snap.protocol().as_str().to_owned(),
        state: snap.state().as_str().to_owned(),
        phase: snap.phase().as_str().to_owned(),
        cancelled: cancelled(snap, age.since_ms),
        parent: snap.parent().map(|p| p.as_str().to_owned()),
        depth,
        opened_at: iso(opened),
        state_since: iso(age.since_ms),
        age_ms: age.age_ms,
        waiting_on: progress.waiting_on,
        missing: progress.missing,
        gate_broken,
        idle,
        title: case_title_with_spec(inst.world.loaded_specs().get(snap.spec_version()), snap).0,
        cost,
        data: snap
            .data()
            .iter()
            .map(|(k, v)| (k.clone(), v.to_value()))
            .collect(),
    }
}

fn qualify(instance: &str, case: &str, scope: CasesScope) -> String {
    if scope.is_multi() {
        format!("{instance}/{case}")
    } else {
        case.to_owned()
    }
}

fn shell_q(raw: &str) -> String {
    if raw.chars().any(char::is_whitespace) {
        format!("'{}'", raw.replace('\'', "'\\''"))
    } else {
        raw.to_owned()
    }
}

fn base_cmd(filter: &CasesFilter, single_inst: Option<&str>) -> Vec<String> {
    let mut parts = vec![String::from("telar cases")];
    if let Some(inst) = single_inst {
        parts.push(format!("-i {}", shell_q(inst)));
    }
    match filter.phase {
        PhaseFilter::Closed => parts.push(String::from("--closed")),
        PhaseFilter::All => parts.push(String::from("--all")),
        PhaseFilter::Open => {}
    }
    if let Some((_, raw)) = &filter.since {
        parts.push(format!("--since {}", shell_q(raw)));
    }
    for (flag, val) in [
        ("--protocol", &filter.protocol),
        ("--state", &filter.state),
        ("--waiting-on", &filter.waiting_on),
        ("--under", &filter.under),
    ] {
        if let Some(v) = val {
            parts.push(format!("{flag} {}", shell_q(v)));
        }
    }
    if filter.stuck == Toggle::On {
        parts.push(String::from("--stuck"));
    }
    if filter.layout == ListLayout::Flat {
        parts.push(String::from("--flat"));
    }
    for m in &filter.match_words {
        let norm = m.split_whitespace().collect::<Vec<_>>().join(" ");
        if !norm.is_empty() {
            parts.push(format!("--match {}", shell_q(&norm)));
        }
    }
    if !filter.fields.is_empty() {
        parts.push(format!("--fields {}", shell_q(&filter.fields.join(","))));
    }
    parts
}

fn overflow_cmd(filter: &CasesFilter, single_inst: Option<&str>) -> String {
    let mut parts = base_cmd(filter, single_inst);
    parts.push(String::from("--limit 0"));
    parts.join(" ")
}

fn wide_cmd(filter: &CasesFilter, single_inst: Option<&str>) -> String {
    let mut parts = base_cmd(filter, single_inst);
    if let Some(limit) = filter.limit {
        parts.push(format!("--limit {limit}"));
    }
    parts.push(String::from("--wide"));
    parts.join(" ")
}

#[must_use]
pub fn parse_since(raw: &str, now: TimestampMs) -> Option<TimestampMs> {
    if let Ok(ts) = raw.parse::<Timestamp>() {
        return Some(TimestampMs::new(ts.as_millisecond()));
    }
    if raw.len() == 10
        && let Ok(ts) = format!("{raw}T00:00:00Z").parse::<Timestamp>()
    {
        return Some(TimestampMs::new(ts.as_millisecond()));
    }
    let (mut total, mut digits, mut saw) = (0_i64, String::new(), false);
    for ch in raw.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
            continue;
        }
        let mult: i64 = match ch {
            's' => 1_000,
            'm' => 60_000,
            'h' => 3_600_000,
            'd' => 86_400_000,
            'w' => 604_800_000,
            _ => return None,
        };
        total = total.saturating_add(digits.parse::<i64>().ok()?.saturating_mul(mult));
        digits.clear();
        saw = true;
    }
    (saw && digits.is_empty()).then(|| TimestampMs::new(now.as_i64().saturating_sub(total)))
}
