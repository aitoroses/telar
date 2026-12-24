use super::answer::answer_instructions;
use super::computed::eval_std_computed;
use super::inbox::{SeatDelivery, SeatMessage, compute_seat_messages};
use super::needs::{BoundEval, NeedInputs, PeerEval, UsedNeeds, eval_need};
use super::next_steps::{format_children_detail, format_slot_detail};
use super::queries::{
    DebtReason, DebtSubject, Listing, OpenDebt, compute_seat_debts, compute_table_seat_view,
};
use super::refusal::{
    bound_guide, contract_guide_for_debt, render_need_guide, role_guide, step_guide,
};
use super::table_apply::resolve_args;
use super::{CasePhase, CaseRecord, CaseTable, ComputedHolds, Seams};
use crate::protocol::{
    BriefPiece, CaseId, CasesHash, CasesSpec, ClassName, DataMap, ExactJson, Instructions,
    LabelKey, LabelValue, NeedSpec, ProtocolName, ProtocolSpec, RoleName, SchemaName, StateName,
    StepName, StepSpec, TypeSchema, TypeSchemaKind,
};
use crate::seat::{SeatId, SeatKey, SeatRecord, SeatView};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatBrief {
    pub pieces: Vec<BriefPiece>,
    pub child_reply: Option<ExactJson>,
    pub you: Option<BriefYou>,
    pub owes: Option<Vec<BriefDebt>>,
    pub guide: Option<BriefGuideSet>,
    pub asked: Option<Vec<SeatMessage>>,
    pub parent_order: Option<Vec<BriefParentOrder>>,
    pub file: Option<Vec<BriefFileRef>>,
    pub summary: Option<Vec<BriefCaseSummary>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefYou {
    pub seat_id: SeatId,
    pub role: RoleName,
    pub binding: SeatKey,
    pub labels: BTreeMap<LabelKey, LabelValue>,
    pub guide: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefCondition {
    pub kind: &'static str,
    pub detail: String,
    pub met: bool,
    pub guide: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefStep {
    pub name: StepName,
    pub to: StateName,
    pub guide: Option<String>,
    pub bound_guide: Option<String>,
    pub conditions: Vec<BriefCondition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefDebt {
    pub debt: OpenDebt,
    pub protocol: ProtocolName,
    pub state: StateName,
    pub spec_version: CasesHash,
    pub contract: Instructions,
    pub contract_guide: Option<String>,
    pub bound_guide: Option<String>,
    pub steps: Vec<BriefStep>,
    pub missing: Vec<BriefCondition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefStepGuide {
    pub step: StepName,
    pub guide: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefConditionGuide {
    pub step: StepName,
    pub kind: &'static str,
    pub detail: String,
    pub met: bool,
    pub guide: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefClassGuide {
    pub class: ClassName,
    pub guide: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefContractGuide {
    pub shape: SchemaName,
    pub guide: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefCaseGuide {
    pub case_id: CaseId,
    pub protocol: ProtocolName,
    pub state: StateName,
    pub spec_version: CasesHash,
    pub role: Option<String>,
    pub protocol_guide: Option<String>,
    pub steps: Vec<BriefStepGuide>,
    pub conditions: Vec<BriefConditionGuide>,
    pub classes: Vec<BriefClassGuide>,
    pub contracts: Vec<BriefContractGuide>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefGuideSet {
    pub role: Option<String>,
    pub cases: Vec<BriefCaseGuide>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefParentOrder {
    pub case_id: CaseId,
    pub parent_id: CaseId,
    pub protocol: ProtocolName,
    pub state: StateName,
    pub data: DataMap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefFileRef {
    pub case_id: CaseId,
    pub field: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BriefCaseSummary {
    pub case_id: CaseId,
    pub protocol: ProtocolName,
    pub state: StateName,
    pub phase: CasePhase,
    pub data: DataMap,
}

pub(super) fn compute_seat_brief(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    seat_id: &SeatId,
    (validators, evaluators): Seams<'_>,
) -> Option<SeatBrief> {
    let view = compute_table_seat_view(artifacts, table, seat_id)?;
    let owed = (seat_id, Listing::Owed);
    let debts = compute_seat_debts(artifacts, table, owed, (validators, &mut *evaluators));
    compute_seat_brief_with_computed(
        artifacts,
        table,
        (seat_id, &view, &debts),
        (validators, evaluators),
    )
}

pub(super) fn compute_seat_brief_with_computed(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (seat_id, view, debts): (&SeatId, &SeatView, &[OpenDebt]),
    (validators, evaluators): Seams<'_>,
) -> Option<SeatBrief> {
    let seat = table.seats.get(seat_id)?;
    let focus = focus_cases(seat, debts, view, table);
    let primary = primary_spec(artifacts, table, seat, debts, &focus);
    let pieces = primary.map_or_else(
        || BriefPiece::DEFAULT.to_vec(),
        |(spec, proto)| spec.effective_brief(proto, seat.role()).to_vec(),
    );
    let has = |p: BriefPiece| pieces.contains(&p);
    let primary_role_guide = primary.and_then(|(spec, _)| role_guide(spec, seat.role()));
    Some(SeatBrief {
        child_reply: child_reply(artifacts, table, seat, debts),
        you: has(BriefPiece::You).then(|| build_you(seat, primary_role_guide.clone())),
        owes: has(BriefPiece::Owes).then(|| {
            build_owes(
                artifacts,
                table,
                view,
                debts,
                (validators, &mut *evaluators),
            )
        }),
        guide: has(BriefPiece::Guide).then(|| {
            build_guide_set(
                (artifacts, table, view),
                (seat, &focus),
                primary_role_guide,
                (validators, &mut *evaluators),
            )
        }),
        asked: has(BriefPiece::Asked).then(|| build_asked(table, seat_id, &focus)),
        parent_order: has(BriefPiece::ParentOrder)
            .then(|| build_parent_orders(table, view, &focus)),
        file: has(BriefPiece::File).then(|| build_file_refs(artifacts, table, view, &focus)),
        summary: has(BriefPiece::Summary).then(|| build_summaries(table, view, &focus)),
        pieces,
    })
}

fn child_reply(
    artifacts: Artifacts<'_>,
    table: &CaseTable,
    seat: &SeatRecord,
    debts: &[OpenDebt],
) -> Option<ExactJson> {
    let SeatKey::Case { case_id } = seat.binding() else {
        return None;
    };
    let parent = table.cases.get(case_id)?;
    let snap = &parent.snapshot;
    let spec = artifacts.get(snap.spec_version())?;
    let reply = spec
        .role_protocol_brief(seat.role(), snap.protocol())?
        .child_reply
        .as_ref()?;
    seat.as_active()?;
    if !debts
        .iter()
        .any(|d| d.case_id() == case_id && matches!(d.subject(), DebtSubject::State))
    {
        return None;
    }
    let key = snap
        .data()
        .get(reply.parent_field.as_str())?
        .as_str()
        .filter(|s| !s.is_empty())?;
    let mut matches = parent.children.iter().filter_map(|id| {
        let child = &table.cases.get(id)?.snapshot;
        (child.parent() == Some(case_id)
            && child.protocol() == &reply.protocol
            && child.spec_version() == snap.spec_version()
            && child.data().get(reply.child_field.as_str())?.as_str()? == key
            && child.data().get(reply.recipient_field.as_str())?.as_str()? == seat.id().as_str())
        .then_some(child)
    });
    let child = matches.next()?;
    if matches.next().is_some()
        || child.phase() != CasePhase::Closed
        || child.state() != &reply.state
    {
        return None;
    }
    child.data().get(reply.field.as_str()).cloned()
}

fn focus_cases(
    seat: &SeatRecord,
    debts: &[OpenDebt],
    view: &SeatView,
    table: &CaseTable,
) -> Vec<CaseId> {
    let lasting = !matches!(seat.binding(), SeatKey::Case { .. });
    if lasting && !debts.is_empty() {
        let mut ids: BTreeSet<CaseId> = BTreeSet::new();
        for d in debts {
            ids.insert(d.case_id().clone());
        }
        return ids.into_iter().collect();
    }
    if lasting {
        let open: Vec<CaseId> = view
            .case_data()
            .keys()
            .filter(|cid| {
                table
                    .cases
                    .get(*cid)
                    .is_some_and(|r| r.snapshot.phase() == CasePhase::Open)
            })
            .cloned()
            .collect();
        if !open.is_empty() {
            return open;
        }
    }
    view.case_data().keys().cloned().collect()
}

type Artifacts<'a> = &'a BTreeMap<CasesHash, CasesSpec>;
type PrimarySpec<'a> = (&'a CasesSpec, Option<&'a ProtocolName>);
type GuideBuffers<'a> = (
    &'a mut Vec<BriefStepGuide>,
    &'a mut Vec<BriefConditionGuide>,
);
type GuideMaps<'a> = (
    &'a mut BTreeMap<ClassName, String>,
    &'a mut BTreeMap<SchemaName, String>,
);

fn primary_spec<'a>(
    artifacts: &'a BTreeMap<CasesHash, CasesSpec>,
    table: &'a CaseTable,
    seat: &SeatRecord,
    debts: &[OpenDebt],
    focus: &[CaseId],
) -> Option<PrimarySpec<'a>> {
    let cid = debts
        .first()
        .map(OpenDebt::case_id)
        .or_else(|| match seat.binding() {
            SeatKey::Case { case_id } => Some(case_id),
            SeatKey::All | SeatKey::Field { .. } | SeatKey::Ancestor { .. } => None,
        })
        .or_else(|| focus.first());
    if let Some(id) = cid
        && let Some(rec) = table.cases.get(id)
        && let Some(spec) = artifacts.get(rec.snapshot.spec_version())
    {
        return Some((spec, Some(rec.snapshot.protocol())));
    }
    artifacts.values().next().map(|spec| (spec, None))
}

fn build_you(seat: &SeatRecord, guide: Option<String>) -> BriefYou {
    BriefYou {
        seat_id: seat.id().clone(),
        role: seat.role().clone(),
        binding: seat.binding().clone(),
        labels: seat
            .labels()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
        guide,
    }
}

fn build_owes(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    view: &SeatView,
    debts: &[OpenDebt],
    (validators, evaluators): Seams<'_>,
) -> Vec<BriefDebt> {
    let mut out = Vec::new();
    for debt in debts {
        if let Some(item) = build_brief_debt(
            (artifacts, table, view),
            debt,
            (validators, &mut *evaluators),
        ) {
            out.push(item);
        }
    }
    out
}

fn build_brief_debt(
    (artifacts, table, view): (Artifacts<'_>, &CaseTable, &SeatView),
    debt: &OpenDebt,
    seams: Seams<'_>,
) -> Option<BriefDebt> {
    let rec = table.cases.get(debt.case_id())?;
    let spec = artifacts.get(rec.snapshot.spec_version())?;
    let empty = DataMap::new();
    let visible = view.case_data().get(debt.case_id()).unwrap_or(&empty);
    let contract = answer_instructions(spec, debt);
    let contract_guide = contract_guide_for_debt(spec, debt, visible);
    let proto = spec.protocols().get(rec.snapshot.protocol());
    let debt_bound_guide =
        if let (Some(DebtReason::BoundReached { step, .. }), Some(p)) = (debt.reason(), proto) {
            p.step_by_name(step)
                .and_then(|s| bound_guide(p, s, visible))
        } else {
            None
        };
    let steps = if let (DebtSubject::State, None, Some(p)) = (debt.subject(), debt.reason(), proto)
    {
        matching_steps_for_debt((artifacts, spec, p), (table, rec, visible), debt, seams)
    } else {
        Vec::new()
    };
    let missing = steps
        .iter()
        .flat_map(|s| s.conditions.iter().filter(|c| !c.met).cloned())
        .collect();
    Some(BriefDebt {
        debt: debt.clone(),
        protocol: rec.snapshot.protocol().clone(),
        state: rec.snapshot.state().clone(),
        spec_version: rec.snapshot.spec_version().clone(),
        contract,
        contract_guide,
        bound_guide: debt_bound_guide,
        steps,
        missing,
    })
}

type BriefSpecCtx<'a> = (Artifacts<'a>, &'a CasesSpec, &'a ProtocolSpec, &'a StepSpec);

fn matching_steps_for_debt(
    (artifacts, spec, proto): (Artifacts<'_>, &CasesSpec, &ProtocolSpec),
    (table, rec, visible): (&CaseTable, &CaseRecord, &DataMap),
    debt: &OpenDebt,
    (validators, evaluators): Seams<'_>,
) -> Vec<BriefStep> {
    let key = (rec.snapshot.state().clone(), debt.role().clone());
    let Some(info) = proto.role_answer_shapes.get(&key) else {
        return Vec::new();
    };
    let mut names: BTreeSet<StepName> = BTreeSet::new();
    if let Some(vs) = debt.variants() {
        for v in vs {
            if let Some(step) = info.resolve_variant(Some(v.as_str())) {
                names.insert(step.clone());
            }
        }
    } else {
        for step in info.variant_steps().values() {
            names.insert(step.clone());
        }
        if let Some(step) = info.catch_all_step() {
            names.insert(step.clone());
        }
    }
    let mut out = Vec::new();
    for name in &names {
        if let Some(step) = proto.step_by_name(name) {
            out.push(build_brief_step(
                (artifacts, spec, proto, step),
                (table, rec, visible),
                (validators, &mut *evaluators),
            ));
        }
    }
    out
}

fn build_brief_step(
    ctx @ (_, _, proto, step): BriefSpecCtx<'_>,
    (table, rec, visible): (&CaseTable, &CaseRecord, &DataMap),
    seams: Seams<'_>,
) -> BriefStep {
    let conditions = step_conditions(ctx, (table, rec, visible), seams);
    BriefStep {
        name: step.name.clone(),
        to: step.to.clone(),
        guide: step_guide(step, visible),
        bound_guide: proto
            .resolve_bound(step)
            .and_then(|(_, b)| b.guide.as_ref())
            .map(|g| g.render_lenient(visible)),
        conditions,
    }
}

fn step_conditions(
    ctx @ (_, spec, _, step): BriefSpecCtx<'_>,
    (table, rec, visible): (&CaseTable, &CaseRecord, &DataMap),
    (validators, evaluators): Seams<'_>,
) -> Vec<BriefCondition> {
    let computed = eval_std_computed((validators, &mut *evaluators), spec, rec, &step.needs);
    let mut eval = PeerEval::Check(validators, evaluators);
    let mut out = Vec::new();
    for (idx, need) in step.needs.iter().enumerate() {
        if matches!(
            need,
            NeedSpec::Answer {
                seat_label: None,
                ..
            }
        ) && step.need_guide(&[idx]).is_none()
        {
            continue;
        }
        out.push(brief_condition(
            ctx,
            (table, rec, visible),
            (&[idx], need),
            (&computed, &mut eval),
        ));
    }
    out
}

fn brief_condition(
    (artifacts, spec, proto, step): BriefSpecCtx<'_>,
    (table, rec, visible): (&CaseTable, &CaseRecord, &DataMap),
    (path, need): (&[usize], &NeedSpec),
    (computed, eval): (&ComputedHolds, &mut PeerEval<'_>),
) -> BriefCondition {
    let met = match need {
        NeedSpec::Answer { .. } | NeedSpec::Authorization(_) | NeedSpec::Message { .. } => true,
        NeedSpec::Check { .. }
        | NeedSpec::Children { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. }
        | NeedSpec::BoundReached { .. }
        | NeedSpec::Any { .. } => {
            let mut used = UsedNeeds::default();
            let inputs = NeedInputs {
                computed: Some(computed),
                bound_eval: BoundEval::OrBlocked,
                ..NeedInputs::default()
            };
            eval_need(
                (artifacts, table),
                (proto, &step.from),
                need,
                (rec.snapshot.id(), inputs),
                (&mut used, eval),
            )
            .unwrap_or(false)
        }
    };
    BriefCondition {
        kind: need_kind_str(need),
        detail: need_detail(artifacts, table, need, (rec.snapshot.id(), visible)),
        met,
        guide: render_need_guide(spec, step, path, need, (rec.snapshot.id(), visible)),
    }
}

const fn need_kind_str(need: &NeedSpec) -> &'static str {
    match need {
        NeedSpec::Check { .. } => "check",
        NeedSpec::Answer { .. } => "answer",
        NeedSpec::Authorization(_) => "authorization",
        NeedSpec::Children { .. } => "children",
        NeedSpec::CasesEnded { .. } => "casesEnded",
        NeedSpec::Parent(_) => "parent",
        NeedSpec::Slot { .. } => "slot",
        NeedSpec::Message { .. } => "message",
        NeedSpec::BoundReached { .. } => "boundReached",
        NeedSpec::Any { .. } => "any",
    }
}

fn need_detail(
    artifacts: Artifacts<'_>,
    table: &CaseTable,
    need: &NeedSpec,
    (case_id, data): (&CaseId, &DataMap),
) -> String {
    match need {
        NeedSpec::Check {
            check,
            args,
            expect,
        } => {
            let resolved = resolve_args(args, case_id, data).map_or(0, |m| m.len());
            if *expect {
                format!("{check} ({resolved} args)")
            } else {
                format!("{check} failed ({resolved} args)")
            }
        }
        NeedSpec::Answer {
            shape, seat_label, ..
        } => seat_label.as_ref().map_or_else(
            || shape.as_str().to_owned(),
            |lbl| format!("{shape} (label {})", lbl.key()),
        ),
        NeedSpec::Authorization(target) => target
            .resolve_class(data)
            .map_or_else(|_| String::from("authorization"), |c| c.as_str().to_owned()),
        NeedSpec::Children {
            protocol,
            condition,
            ..
        } => format_children_detail(protocol.as_ref(), condition, "children"),
        NeedSpec::Message { message_kind, .. } => message_kind.as_str().to_owned(),
        NeedSpec::CasesEnded { field } => field.as_str().to_owned(),
        NeedSpec::Parent(p) => format!(
            "parent {} {} {}",
            p.parent_field(),
            p.op().as_str(),
            p.child_field()
        ),
        NeedSpec::Slot { slot } => format_slot_detail(artifacts, table, slot),
        NeedSpec::BoundReached { step } => step.as_str().to_owned(),
        NeedSpec::Any { of } => format!("any of {} conditions", of.len()),
    }
}

fn build_guide_set(
    (artifacts, table, view): (Artifacts<'_>, &CaseTable, &SeatView),
    (seat, focus): (&SeatRecord, &[CaseId]),
    primary_role: Option<String>,
    (validators, evaluators): Seams<'_>,
) -> BriefGuideSet {
    let mut cases = Vec::new();
    for cid in focus {
        if let Some(guide) = build_case_guide(
            (artifacts, table, view),
            (seat, cid),
            (validators, &mut *evaluators),
        ) {
            cases.push(guide);
        }
    }
    BriefGuideSet {
        role: primary_role,
        cases,
    }
}

fn build_case_guide(
    (artifacts, table, view): (Artifacts<'_>, &CaseTable, &SeatView),
    (seat, case_id): (&SeatRecord, &CaseId),
    (validators, evaluators): Seams<'_>,
) -> Option<BriefCaseGuide> {
    let rec = table.cases.get(case_id)?;
    let spec = artifacts.get(rec.snapshot.spec_version())?;
    let proto = spec.protocols().get(rec.snapshot.protocol())?;
    let empty = DataMap::new();
    let visible = view.case_data().get(case_id).unwrap_or(&empty);
    let mut steps_out = Vec::new();
    let mut conds_out = Vec::new();
    let mut classes_seen: BTreeMap<ClassName, String> = BTreeMap::new();
    let mut contracts_seen: BTreeMap<SchemaName, String> = BTreeMap::new();
    for step in proto
        .steps
        .iter()
        .filter(|s| &s.from == rec.snapshot.state())
    {
        if !step_involves_role(step, seat.role()) {
            continue;
        }
        collect_step_guides(
            (artifacts, spec, proto, step),
            (table, rec, visible),
            (&mut steps_out, &mut conds_out),
            (&mut classes_seen, &mut contracts_seen),
            (validators, &mut *evaluators),
        );
    }
    Some(BriefCaseGuide {
        case_id: case_id.clone(),
        protocol: rec.snapshot.protocol().clone(),
        state: rec.snapshot.state().clone(),
        spec_version: rec.snapshot.spec_version().clone(),
        role: role_guide(spec, seat.role()),
        protocol_guide: proto.guide.as_ref().map(|g| g.render_lenient(visible)),
        steps: steps_out,
        conditions: conds_out,
        classes: classes_seen
            .into_iter()
            .map(|(class, guide)| BriefClassGuide { class, guide })
            .collect(),
        contracts: contracts_seen
            .into_iter()
            .map(|(shape, guide)| BriefContractGuide { shape, guide })
            .collect(),
    })
}

fn step_involves_role(step: &StepSpec, role: &RoleName) -> bool {
    step.needs.iter().any(|n| match n {
        NeedSpec::Answer { roles, .. } => roles.contains(role),
        NeedSpec::Message { from_roles, .. } => from_roles.contains(role),
        NeedSpec::Any { of } => of.iter().any(|b| match b {
            NeedSpec::Answer { roles, .. } => roles.contains(role),
            NeedSpec::Message { from_roles, .. } => from_roles.contains(role),
            NeedSpec::Check { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. }
            | NeedSpec::BoundReached { .. }
            | NeedSpec::Any { .. } => false,
        }),
        NeedSpec::Check { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. }
        | NeedSpec::BoundReached { .. } => false,
    })
}

fn collect_step_guides(
    ctx @ (_, spec, _, step): BriefSpecCtx<'_>,
    (table, rec, visible): (&CaseTable, &CaseRecord, &DataMap),
    (steps_out, conds_out): GuideBuffers<'_>,
    (classes_seen, contracts_seen): GuideMaps<'_>,
    seams: Seams<'_>,
) {
    if let Some(guide) = step_guide(step, visible) {
        steps_out.push(BriefStepGuide {
            step: step.name.clone(),
            guide,
        });
    }
    for cond in step_conditions(ctx, (table, rec, visible), seams) {
        if let Some(guide) = cond.guide {
            conds_out.push(BriefConditionGuide {
                step: step.name.clone(),
                kind: cond.kind,
                detail: cond.detail,
                met: cond.met,
                guide,
            });
        }
    }
    if let Some(target) = step.authorization()
        && let Ok(class) = target.resolve_class(visible)
        && let Some(guide) = spec
            .classes()
            .get(&class)
            .and_then(|d| d.guide.as_ref())
            .map(|g| g.render_lenient(visible))
    {
        classes_seen.entry(class).or_insert(guide);
    }
    for need in &step.needs {
        if let NeedSpec::Answer { shape, .. } = need
            && let Some(schema) = spec.schemas().get(shape)
            && let Some(guide) = &schema.annotations.guide
        {
            contracts_seen
                .entry(shape.clone())
                .or_insert_with(|| guide.as_str().to_owned());
        }
    }
}

fn build_asked(table: &CaseTable, seat_id: &SeatId, focus: &[CaseId]) -> Vec<SeatMessage> {
    let focus_set: BTreeSet<&CaseId> = focus.iter().collect();
    compute_seat_messages(table, seat_id)
        .into_iter()
        .filter(|m| {
            matches!(m.delivery, SeatDelivery::Delivered { .. })
                && (focus_set.is_empty()
                    || focus_set.contains(&m.case_id)
                    || m.is_actionable_unread())
        })
        .collect()
}

fn build_parent_orders(
    table: &CaseTable,
    view: &SeatView,
    focus: &[CaseId],
) -> Vec<BriefParentOrder> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<&CaseId> = BTreeSet::new();
    for cid in focus {
        let Some(rec) = table.cases.get(cid) else {
            continue;
        };
        let Some(pid) = rec.snapshot.parent() else {
            continue;
        };
        let Some(parent_rec) = table.cases.get(pid) else {
            continue;
        };
        let Some(parent_data) = view.case_data().get(pid) else {
            continue;
        };
        if !seen.insert(pid) {
            continue;
        }
        out.push(BriefParentOrder {
            case_id: cid.clone(),
            parent_id: pid.clone(),
            protocol: parent_rec.snapshot.protocol().clone(),
            state: parent_rec.snapshot.state().clone(),
            data: parent_data.clone(),
        });
    }
    out
}

fn build_file_refs(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    view: &SeatView,
    focus: &[CaseId],
) -> Vec<BriefFileRef> {
    let mut out = Vec::new();
    for cid in focus {
        let Some(data) = view.case_data().get(cid) else {
            continue;
        };
        let fields = table.cases.get(cid).and_then(|rec| {
            let spec = artifacts.get(rec.snapshot.spec_version())?;
            let proto = spec.protocols().get(rec.snapshot.protocol())?;
            let TypeSchemaKind::Struct { fields, .. } =
                &spec.schemas().get(&proto.data_schema)?.kind
            else {
                return None;
            };
            Some((fields, spec.schemas()))
        });
        for (name, val) in data {
            let branded = fields.is_some_and(|(fs, schemas)| {
                fs.get(name)
                    .is_some_and(|f| schema_is_file(&f.schema, schemas))
            });
            if branded || is_file_field_name(name) {
                collect_paths(cid, name, val, &mut out);
            } else if let ExactJson::Object(obj) = val
                && obj.get("kind").and_then(ExactJson::as_str) == Some("file")
                && let Some(p) = obj.get("path").and_then(ExactJson::as_str)
            {
                out.push(BriefFileRef {
                    case_id: cid.clone(),
                    field: name.clone(),
                    path: p.to_owned(),
                });
            }
        }
    }
    out
}

fn schema_is_file(schema: &TypeSchema, schemas: &BTreeMap<SchemaName, TypeSchema>) -> bool {
    match &schema.kind {
        TypeSchemaKind::String { brand: Some(b), .. } => {
            matches!(b.as_str(), "File" | "FilePath" | "Path")
        }
        TypeSchemaKind::Array { item, .. } => schema_is_file(item, schemas),
        TypeSchemaKind::Ref(target) => schemas
            .get(target)
            .is_some_and(|s| schema_is_file(s, schemas)),
        TypeSchemaKind::String { brand: None, .. }
        | TypeSchemaKind::Number { .. }
        | TypeSchemaKind::Boolean { .. }
        | TypeSchemaKind::Literal(_)
        | TypeSchemaKind::Enum { .. }
        | TypeSchemaKind::Struct { .. }
        | TypeSchemaKind::Union { .. } => false,
    }
}

fn is_file_field_name(name: &str) -> bool {
    matches!(
        name,
        "file" | "files" | "path" | "paths" | "artifact" | "artifacts"
    )
}

fn collect_paths(cid: &CaseId, field: &str, val: &ExactJson, out: &mut Vec<BriefFileRef>) {
    match val {
        ExactJson::String(s) if !s.is_empty() => out.push(BriefFileRef {
            case_id: cid.clone(),
            field: field.to_owned(),
            path: s.clone(),
        }),
        ExactJson::Array(items) => {
            for item in items {
                collect_paths(cid, field, item, out);
            }
        }
        ExactJson::Object(obj) => {
            if let Some(p) = obj.get("path").and_then(ExactJson::as_str) {
                out.push(BriefFileRef {
                    case_id: cid.clone(),
                    field: field.to_owned(),
                    path: p.to_owned(),
                });
            }
        }
        ExactJson::String(_) | ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) => {}
    }
}

fn build_summaries(table: &CaseTable, view: &SeatView, focus: &[CaseId]) -> Vec<BriefCaseSummary> {
    let mut out = Vec::new();
    for cid in focus {
        let Some(rec) = table.cases.get(cid) else {
            continue;
        };
        let Some(visible) = view.case_data().get(cid) else {
            continue;
        };
        let filtered: DataMap = visible
            .iter()
            .filter(|(k, _)| is_summary_field(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let data = if filtered.is_empty() {
            visible.clone()
        } else {
            filtered
        };
        out.push(BriefCaseSummary {
            case_id: cid.clone(),
            protocol: rec.snapshot.protocol().clone(),
            state: rec.snapshot.state().clone(),
            phase: rec.snapshot.phase(),
            data,
        });
    }
    out
}

fn is_summary_field(name: &str) -> bool {
    matches!(
        name,
        "title" | "summary" | "doneWhen" | "notes" | "objective" | "goal" | "order"
    )
}
