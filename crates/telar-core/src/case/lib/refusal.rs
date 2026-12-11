use super::answer::resolve_debt_schema;
use super::engine_errors::EngineError;
use super::needs::{NeedInputs, PeerEval, UsedNeeds, children_need_met, eval_need};
use super::queries::OpenDebt;
use super::table_apply::resolve_args;
use super::{CaseRecord, CaseTable};
use crate::protocol::{
    ArgValue, CaseId, CasesHash, CasesSpec, ClassName, DataMap, ExactJson, NeedSpec, ProtocolSpec,
    RoleBinding, RoleName, SchemaName, StepSpec, TypeSchema, TypeSchemaKind, render_guide_str,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    code: &'static str,
    message: String,
    fix: String,
    guide: Option<String>,
}

impl Refusal {
    #[must_use]
    pub const fn new(
        code: &'static str,
        message: String,
        fix: String,
        guide: Option<String>,
    ) -> Self {
        Self {
            code,
            message,
            fix,
            guide,
        }
    }

    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.code
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    #[must_use]
    pub fn fix(&self) -> &str {
        &self.fix
    }

    #[must_use]
    pub fn guide(&self) -> Option<&str> {
        self.guide.as_deref()
    }
}

pub(super) fn error_fix(err: &EngineError) -> String {
    if let EngineError::InvalidAnswerShape { problems, .. } = err {
        return problems.iter().next().map_or_else(
            || String::from("provide a valid answer"),
            |p| p.fix.as_str().to_owned(),
        );
    }
    if let EngineError::WrongSeatLabel { key, .. } = err {
        return format!("submit from a seat holding label {key}");
    }
    if let EngineError::UnauthorizedClass { class, .. } = err {
        return format!("submit from a seat authorized for class {class}");
    }
    if let EngineError::MissingAuthorizationEvidence { detail, .. } = err {
        return format!(
            "cite a reference with kind {} at {} to exercise class {} on behalf of {}",
            detail.kinds.join(", "),
            detail.field,
            detail.class,
            detail.for_role,
        );
    }
    if let EngineError::BindingKindMismatch { role, binding } = err {
        return format!("bind {role} by {binding}");
    }
    if let EngineError::SeatKeyUnresolved { role, binding, .. } = err {
        return unresolved_key_fix(role, binding);
    }
    if let EngineError::AdoptionRefused { .. } = err {
        return String::from(
            "keep open cases' send hook and role bindings compatible, or wait for open cases on the older version to close",
        );
    }
    if let EngineError::CaseMoveRefused { .. } = err {
        return String::from(
            "move only cases that telar check lists as MOVE; a pinned case moves once its reason is gone",
        );
    }
    if let EngineError::InvalidEvidence { .. } = err {
        return String::from(
            "use evidence.durationMs (observers); work time is startedAt/endedAt; the host measures actions",
        );
    }
    if let Some(fix) = wait_withdraw_fix(err) {
        return fix.to_owned();
    }
    static_error_fix(err).to_owned()
}

fn unresolved_key_fix(role: &str, binding: &RoleBinding) -> String {
    match binding {
        RoleBinding::Field { field } => format!("the case needs field {field}"),
        RoleBinding::Ancestor { protocol } => format!("open the case under a {protocol} case"),
        RoleBinding::Case | RoleBinding::All => format!("bind {role} by {binding}"),
    }
}

const ONLY_DELIVERED: &str = "read or answer only messages delivered to this seat";
const FALLBACK_FIX: &str = "inspect the error details and retry once resolved";

const fn is_spec_input_error(err: &EngineError) -> bool {
    matches!(
        err,
        EngineError::UnknownProtocol { .. }
            | EngineError::UnknownRole { .. }
            | EngineError::UnknownCheck { .. }
            | EngineError::InvalidCheckArgs { .. }
            | EngineError::InvalidCaseData { .. }
            | EngineError::ForbiddenInitialField { .. }
            | EngineError::PredecessorNotClosed { .. }
            | EngineError::PredecessorProtocolMismatch { .. }
            | EngineError::PredecessorFieldMissing { .. }
            | EngineError::InvalidSeatBinding { .. }
            | EngineError::InvalidCancel { .. }
            | EngineError::ComputedCheckNotObservable { .. }
    )
}

const fn static_error_fix(err: &EngineError) -> &'static str {
    if is_spec_input_error(err) {
        return "check the spec and input data";
    }
    if matches!(
        err,
        EngineError::UnknownSeat { .. }
            | EngineError::SeatClosed { .. }
            | EngineError::SeatNotEligible { .. }
            | EngineError::BindingKindMismatch { .. }
            | EngineError::SeatKeyUnresolved { .. }
    ) {
        return "use an active seat eligible for this case";
    }
    if matches!(err, EngineError::WrongRole { .. }) {
        return "submit from a seat bound to the role that owes this debt";
    }
    if matches!(err, EngineError::BoundReached { .. }) {
        return "wait for the bound owner to resolve the bound";
    }
    if matches!(err, EngineError::OpenChildrenRemain { .. }) {
        return "wait for open child cases to end before answering";
    }
    if matches!(err, EngineError::UnsatisfiedNeed { .. }) {
        return "satisfy the step's unmet conditions before answering";
    }
    if matches!(
        err,
        EngineError::UnknownCase { .. } | EngineError::CaseNotOpen { .. }
    ) {
        return "check open cases in the trail before acting";
    }
    if matches!(err, EngineError::DebtNotOpen { .. }) {
        return "check current open debts before acting";
    }
    if matches!(err, EngineError::MessageNotDelivered { .. }) {
        return ONLY_DELIVERED;
    }
    if matches!(err, EngineError::InvalidMessage { .. }) {
        return "check the message kind and payload schema";
    }
    FALLBACK_FIX
}

const fn wait_withdraw_fix(err: &EngineError) -> Option<&'static str> {
    if matches!(err, EngineError::WaitCycle { .. }) {
        return Some("wait only on cases that do not already wait on this case");
    }
    if matches!(err, EngineError::InvalidWait { .. }) {
        return Some("wait only on open cases or observed checks not yet met");
    }
    if matches!(err, EngineError::WithdrawNotAllowed { .. }) {
        return Some("this protocol does not allow withdraw; use an allowed step instead");
    }
    if matches!(err, EngineError::WithdrawNotAllowedInState { .. }) {
        return Some("withdraw is only allowed in the states declared on the protocol");
    }
    None
}

pub(super) fn role_guide(spec: &CasesSpec, role: &RoleName) -> Option<String> {
    spec.role_guides()
        .get(role)
        .map(|g| g.render_lenient(&DataMap::new()))
}

pub(super) fn step_guide(step: &StepSpec, data: &DataMap) -> Option<String> {
    step.guide.as_ref().map(|g| g.render_lenient(data))
}

pub(super) fn bound_guide(proto: &ProtocolSpec, step: &StepSpec, data: &DataMap) -> Option<String> {
    proto
        .resolve_bound(step)
        .and_then(|(_, b)| b.guide.as_ref())
        .map(|g| g.render_lenient(data))
        .or_else(|| step_guide(step, data))
}

pub(super) fn seat_label_guide(step: &StepSpec, role: &RoleName, data: &DataMap) -> Option<String> {
    for (idx, need) in step.needs.iter().enumerate() {
        if let NeedSpec::Answer {
            roles,
            seat_label: Some(_),
            ..
        } = need
            && roles.contains(role)
            && let Some(guide) = step.need_guide(&[idx])
        {
            return Some(guide.render_lenient(data));
        }
    }
    step_guide(step, data)
}

pub(super) fn auth_guide(
    spec: &CasesSpec,
    step: &StepSpec,
    class: Option<&ClassName>,
    data: &DataMap,
) -> Option<String> {
    find_auth_need_guide(step, &step.needs, &[], data)
        .or_else(|| {
            class
                .and_then(|c| spec.classes().get(c))
                .and_then(|d| d.guide.as_ref())
                .map(|g| g.render_lenient(data))
        })
        .or_else(|| step_guide(step, data))
}

fn find_auth_need_guide(
    step: &StepSpec,
    needs: &[NeedSpec],
    prefix: &[usize],
    data: &DataMap,
) -> Option<String> {
    for (idx, need) in needs.iter().enumerate() {
        let mut path = prefix.to_vec();
        path.push(idx);
        match need {
            NeedSpec::Authorization(_) => {
                if let Some(g) = step.need_guide(&path) {
                    return Some(g.render_lenient(data));
                }
            }
            NeedSpec::Any { of } => {
                if let Some(found) = find_auth_need_guide(step, of, &path, data) {
                    return Some(found);
                }
            }
            NeedSpec::Check { .. }
            | NeedSpec::Answer { .. }
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
    None
}

pub(super) fn children_guide(
    step: &StepSpec,
    table: &CaseTable,
    rec: &CaseRecord,
) -> Option<String> {
    let data = rec.snapshot.data();
    for (idx, need) in step.needs.iter().enumerate() {
        if let NeedSpec::Children {
            protocol,
            condition,
            filter,
            allow_empty,
        } = need
            && !children_need_met(
                table,
                rec,
                (protocol.as_ref(), condition, filter.as_ref(), *allow_empty),
            )
            && let Some(g) = step.need_guide(&[idx])
        {
            return Some(g.render_lenient(data));
        }
    }
    step_guide(step, data)
}

pub(super) fn render_need_guide(
    spec: &CasesSpec,
    step: &StepSpec,
    path: &[usize],
    need: &NeedSpec,
    (case_id, data): (&CaseId, &DataMap),
) -> Option<String> {
    match need {
        NeedSpec::Check { check, args, .. } => {
            let merged = merged_check_data(args, case_id, data);
            step.need_guide(path)
                .map(|g| g.render_lenient(&merged))
                .or_else(|| {
                    spec.checks()
                        .get(check)
                        .and_then(|decl| decl.guide.as_ref())
                        .map(|g| g.render_lenient(&merged))
                })
        }
        NeedSpec::Authorization(target) => step
            .need_guide(path)
            .map(|g| g.render_lenient(data))
            .or_else(|| {
                target
                    .resolve_class(data)
                    .ok()
                    .and_then(|c| spec.classes().get(&c))
                    .and_then(|d| d.guide.as_ref())
                    .map(|g| g.render_lenient(data))
            }),
        NeedSpec::Any { of } => step
            .need_guide(path)
            .map(|g| g.render_lenient(data))
            .or_else(|| {
                of.iter().enumerate().find_map(|(bi, branch)| {
                    let mut child = path.to_vec();
                    child.push(bi);
                    render_need_guide(spec, step, &child, branch, (case_id, data))
                })
            }),
        NeedSpec::Answer { .. }
        | NeedSpec::Children { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. } => step.need_guide(path).map(|g| g.render_lenient(data)),
    }
}

fn merged_check_data(
    args: &BTreeMap<String, ArgValue>,
    case_id: &CaseId,
    data: &DataMap,
) -> DataMap {
    let mut merged = data.clone();
    if let Some(resolved) = resolve_args(args, case_id, data) {
        merged.extend(resolved);
    }
    merged
}

pub(super) fn unmet_need_guide(
    (artifacts, spec): (&BTreeMap<CasesHash, CasesSpec>, &CasesSpec),
    (proto, step): (&ProtocolSpec, &StepSpec),
    table: &CaseTable,
    rec: &CaseRecord,
    (inputs, eval): (NeedInputs<'_>, &mut PeerEval<'_>),
) -> Option<String> {
    let case_id = rec.snapshot.id();
    let data = rec.snapshot.data();
    let mut used = UsedNeeds::default();
    for (idx, need) in step.needs.iter().enumerate() {
        let met = eval_need(
            (artifacts, table),
            (proto, &step.from),
            need,
            (case_id, inputs),
            (&mut used, eval),
        )
        .unwrap_or(false);
        if !met {
            if let Some(g) = render_need_guide(spec, step, &[idx], need, (case_id, data)) {
                return Some(g);
            }
            return step_guide(step, data);
        }
    }
    step_guide(step, data)
}

pub(super) fn attach_step_guide(
    (artifacts, spec): (&BTreeMap<CasesHash, CasesSpec>, &CasesSpec),
    (proto, step): (&ProtocolSpec, &StepSpec),
    (table, rec): (&CaseTable, &CaseRecord),
    inputs: (NeedInputs<'_>, &mut PeerEval<'_>),
    err: EngineError,
) -> EngineError {
    let data = rec.snapshot.data();
    if let EngineError::BoundReached {
        step: s,
        limit,
        entries,
        guide,
    } = err
    {
        return EngineError::BoundReached {
            step: s,
            limit,
            entries,
            guide: guide.or_else(|| bound_guide(proto, step, data)),
        };
    }
    if let EngineError::UnauthorizedClass { class, role, guide } = err {
        let resolved = ClassName::new(&class).ok();
        let g = guide.or_else(|| auth_guide(spec, step, resolved.as_ref(), data));
        return EngineError::UnauthorizedClass {
            class,
            role,
            guide: g,
        };
    }
    if let EngineError::MissingAuthorizationEvidence { detail, guide } = err {
        let resolved = ClassName::new(&detail.class).ok();
        let g = guide.or_else(|| auth_guide(spec, step, resolved.as_ref(), data));
        return EngineError::MissingAuthorizationEvidence { detail, guide: g };
    }
    if let EngineError::OpenChildrenRemain { case_id, guide } = err {
        return EngineError::OpenChildrenRemain {
            case_id,
            guide: guide.or_else(|| children_guide(step, table, rec)),
        };
    }
    if let EngineError::UnsatisfiedNeed { reason, guide } = err {
        return EngineError::UnsatisfiedNeed {
            reason,
            guide: guide
                .or_else(|| unmet_need_guide((artifacts, spec), (proto, step), table, rec, inputs)),
        };
    }
    err
}

pub(super) fn answer_shape_guide(
    spec: &CasesSpec,
    debt: &OpenDebt,
    payload: &DataMap,
    fallback_step: Option<(&StepSpec, &DataMap)>,
) -> Option<String> {
    let root = resolve_debt_schema(spec, debt.shape())?;
    schema_guide_for_payload(&root, spec.schemas(), payload)
        .or_else(|| fallback_step.and_then(|(s, d)| step_guide(s, d)))
}

pub(super) fn contract_guide_for_debt(
    spec: &CasesSpec,
    debt: &OpenDebt,
    case_data: &DataMap,
) -> Option<String> {
    let root = resolve_debt_schema(spec, debt.shape())?;
    let variants = debt.variants();
    if let Some(single) = variants.and_then(|vs| (vs.len() == 1).then(|| vs.first()).flatten())
        && let Some(guide) = variant_schema_guide(&root, spec.schemas(), single)
    {
        return Some(render_guide_str(guide, case_data));
    }
    resolve_schema_guide(&root, spec.schemas()).map(|g| render_guide_str(g, case_data))
}

fn schema_guide_for_payload(
    schema: &TypeSchema,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    payload: &DataMap,
) -> Option<String> {
    let resolved = deref_schema(schema, schemas);
    if let TypeSchemaKind::Union { tag, variants } = &resolved.kind
        && let Some(tag_val) = payload.get(tag).and_then(ExactJson::as_str)
        && let Some(variant) = variants.get(tag_val)
        && let Some(g) = resolve_schema_guide(variant, schemas)
    {
        return Some(render_guide_str(g, payload));
    }
    resolve_schema_guide(schema, schemas).map(|g| render_guide_str(g, payload))
}

fn variant_schema_guide<'a>(
    schema: &'a TypeSchema,
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
    variant: &str,
) -> Option<&'a str> {
    let resolved = deref_schema(schema, schemas);
    if let TypeSchemaKind::Union { variants, .. } = &resolved.kind
        && let Some(v) = variants.get(variant)
    {
        return resolve_schema_guide(v, schemas);
    }
    None
}

fn deref_schema<'a>(
    mut schema: &'a TypeSchema,
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
) -> &'a TypeSchema {
    for _ in 0..schemas.len().saturating_add(1) {
        if let TypeSchemaKind::Ref(target) = &schema.kind
            && let Some(next) = schemas.get(target)
        {
            schema = next;
            continue;
        }
        break;
    }
    schema
}

fn resolve_schema_guide<'a>(
    mut schema: &'a TypeSchema,
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
) -> Option<&'a str> {
    for _ in 0..schemas.len().saturating_add(1) {
        if let Some(g) = &schema.annotations.guide {
            return Some(g.as_str());
        }
        if let TypeSchemaKind::Ref(target) = &schema.kind
            && let Some(next) = schemas.get(target)
        {
            schema = next;
            continue;
        }
        break;
    }
    None
}
