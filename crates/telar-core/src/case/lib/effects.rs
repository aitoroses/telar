use super::digest::fill_digests;
use super::{BatchAnswer, BatchMessage, CasePhase, CaseRecord, CaseTable, join_display};
use crate::protocol::{
    ActionId, ArgValue, Attempt, BoundKey, BoundLimit, BoundSpec, CaseId, CasesSpec, CauseField,
    ClassAuthority, ClassName, DataMap, EffectSpec, ExactJson, FactId, ManagedFieldSource,
    MessageKindName, NonEmptyString, ProtocolName, ProtocolSpec, RecordDataSource, RecordMode,
    RoleName, SeatField, StepBound, StepName, StepSpec, ValidatorRegistry, validate_data_map,
};
use crate::seat::{EligibleSeat, SeatId};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AdmittedCaseData(DataMap);

impl AdmittedCaseData {
    pub(super) fn into_inner(self) -> DataMap {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OpenDataProblem {
    ForbiddenField(String),
    InvalidData(String),
    UnknownCase(String),
    PredecessorNotClosed(String),
    PredecessorProtocolMismatch {
        case_id: String,
        expected: String,
        actual: String,
    },
    PredecessorFieldMissing {
        case_id: String,
        field: String,
    },
}

impl OpenDataProblem {
    pub(super) fn refusal(&self) -> (&'static str, String) {
        match self {
            Self::ForbiddenField(field) => (
                "FORBIDDEN_INITIAL_FIELD",
                format!("field {field:?} is engine-managed"),
            ),
            Self::InvalidData(message) => ("INVALID_CASE_DATA", message.clone()),
            Self::UnknownCase(case_id) => ("UNKNOWN_CASE", format!("unknown case {case_id}")),
            Self::PredecessorNotClosed(case_id) => (
                "PREDECESSOR_NOT_CLOSED",
                format!("predecessor {case_id} is not closed"),
            ),
            Self::PredecessorProtocolMismatch {
                case_id,
                expected,
                actual,
            } => (
                "PREDECESSOR_PROTOCOL_MISMATCH",
                format!("predecessor {case_id} runs {actual}, not {expected}"),
            ),
            Self::PredecessorFieldMissing { case_id, field } => (
                "PREDECESSOR_FIELD_MISSING",
                format!("predecessor {case_id} has no field {field:?}"),
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EffectProblem {
    ChildOpen(OpenDataProblem),
    Unjustified(String),
}

impl From<String> for EffectProblem {
    fn from(reason: String) -> Self {
        Self::Unjustified(reason)
    }
}

pub(super) fn admit_external_open_data(
    proto: &ProtocolSpec,
    mut data: DataMap,
    cases: &BTreeMap<CaseId, CaseRecord>,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<AdmittedCaseData, OpenDataProblem> {
    for field in proto.engine_managed_fields.keys() {
        if data.contains_key(field) {
            return Err(OpenDataProblem::ForbiddenField(field.clone()));
        }
    }
    if let Some(open_schema) = &proto.open_data {
        let errs = validate_data_map(open_schema, &data, spec.schemas(), validators);
        if !errs.is_empty() {
            return Err(OpenDataProblem::InvalidData(join_display(errs)));
        }
    }
    fill_managed_fields(proto, &mut data, cases)?;
    let errs = validate_data_map(&proto.data_schema, &data, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(OpenDataProblem::InvalidData(join_display(errs)));
    }
    Ok(AdmittedCaseData(data))
}

fn resolve_predecessor_for_open<'a>(
    proto: &ProtocolSpec,
    data: &DataMap,
    cases: &'a BTreeMap<CaseId, CaseRecord>,
) -> Result<Option<&'a CaseRecord>, OpenDataProblem> {
    let Some(expected_proto) = &proto.predecessor_protocol else {
        return Ok(None);
    };
    let Some(pf) = proto.predecessor_field.as_deref() else {
        return Ok(None);
    };
    let needs_pred = proto
        .engine_managed_fields
        .values()
        .any(|p| matches!(p.source, ManagedFieldSource::FromPredecessor(_)));
    let Some(raw_val) = data.get(pf) else {
        return if needs_pred {
            Err(OpenDataProblem::InvalidData(format!(
                "missing predecessor field {pf:?}"
            )))
        } else {
            Ok(None)
        };
    };
    let raw = raw_val
        .as_str()
        .ok_or_else(|| OpenDataProblem::InvalidData(format!("invalid predecessor field {pf:?}")))?;
    let pred_id = CaseId::new(raw)
        .map_err(|e| OpenDataProblem::InvalidData(format!("invalid predecessor {pf:?}: {e}")))?;
    let pred = cases
        .get(&pred_id)
        .ok_or_else(|| OpenDataProblem::UnknownCase(raw.to_owned()))?;
    if pred.snapshot.phase() != CasePhase::Closed {
        return Err(OpenDataProblem::PredecessorNotClosed(raw.to_owned()));
    }
    if pred.snapshot.protocol() != expected_proto {
        return Err(OpenDataProblem::PredecessorProtocolMismatch {
            case_id: raw.to_owned(),
            expected: expected_proto.as_str().to_owned(),
            actual: pred.snapshot.protocol().as_str().to_owned(),
        });
    }
    Ok(Some(pred))
}

fn fill_managed_fields(
    proto: &ProtocolSpec,
    data: &mut DataMap,
    cases: &BTreeMap<CaseId, CaseRecord>,
) -> Result<(), OpenDataProblem> {
    let pred = resolve_predecessor_for_open(proto, data, cases)?;
    for (field, policy) in &proto.engine_managed_fields {
        if data.contains_key(field) {
            continue;
        }
        let value = match &policy.source {
            ManagedFieldSource::Unsourced | ManagedFieldSource::DigestOf(_) => continue,
            ManagedFieldSource::Default(v) => v.clone(),
            ManagedFieldSource::ByField {
                field: key_field,
                values,
                default,
            } => data
                .get(key_field.as_str())
                .and_then(ExactJson::as_str)
                .and_then(|k| values.get(k))
                .unwrap_or(default)
                .clone(),
            ManagedFieldSource::FromPredecessor(src_field) => {
                let Some(target) = pred else {
                    return Err(OpenDataProblem::InvalidData(String::from(
                        "missing predecessor case",
                    )));
                };
                target
                    .snapshot
                    .data()
                    .get(src_field.as_str())
                    .cloned()
                    .ok_or_else(|| OpenDataProblem::PredecessorFieldMissing {
                        case_id: target.snapshot.id().as_str().to_owned(),
                        field: src_field.as_str().to_owned(),
                    })?
            }
        };
        data.insert(field.clone(), value);
    }
    fill_digests(proto, data).map_err(|e| OpenDataProblem::InvalidData(e.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AuthorizationProof {
    pub class: ClassName,
    pub by_seat: SeatId,
    pub by_role: RoleName,
    pub on_behalf_of: Option<RoleName>,
}

pub(super) fn authorize_seat(
    seat: EligibleSeat<'_>,
    class: &ClassName,
    table: &CaseTable,
    spec: &CasesSpec,
) -> Result<AuthorizationProof, String> {
    let decl = spec
        .classes()
        .get(class)
        .ok_or_else(|| format!("unknown class {class}"))?;
    let authority = decl
        .role_authority(seat.role(), |role| table.role_available(role))
        .ok_or_else(|| format!("role {} is not authorized for class {class}", seat.role()))?;
    Ok(AuthorizationProof {
        class: class.clone(),
        by_seat: seat.id().clone(),
        by_role: seat.role().clone(),
        on_behalf_of: match authority {
            ClassAuthority::Own => None,
            ClassAuthority::OnBehalfOf(role) => Some(role.clone()),
        },
    })
}

fn effective_limit(bspec: &BoundSpec, data: &DataMap) -> BoundLimit {
    if let Some(bf) = &bspec.by_field
        && let Some(ExactJson::String(val)) = data.get(&bf.field)
        && let Some(&lim) = bf.values.get(val)
    {
        return lim;
    }
    bspec.max
}

pub(super) fn resolve_effective_bounds(
    proto: &ProtocolSpec,
    data: &DataMap,
) -> BTreeMap<BoundKey, BoundLimit> {
    let mut out = BTreeMap::new();
    for (name, bspec) in &proto.bounds {
        out.insert(BoundKey::Shared(name.clone()), effective_limit(bspec, data));
    }
    for step in &proto.steps {
        if let Some(StepBound::Inline(bspec)) = &step.bound {
            out.insert(
                BoundKey::Inline(step.name.clone()),
                effective_limit(bspec, data),
            );
        }
    }
    out
}

pub(super) fn admit_child_open_data(
    proto: &ProtocolSpec,
    mut data: DataMap,
    cases: &BTreeMap<CaseId, CaseRecord>,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<AdmittedCaseData, OpenDataProblem> {
    for (field, policy) in &proto.engine_managed_fields {
        if data.contains_key(field) && !policy.allow_from_parent_effect {
            return Err(OpenDataProblem::ForbiddenField(field.clone()));
        }
    }
    fill_managed_fields(proto, &mut data, cases)?;
    let errs = validate_data_map(&proto.data_schema, &data, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(OpenDataProblem::InvalidData(join_display(errs)));
    }
    Ok(AdmittedCaseData(data))
}

pub(super) fn derive_step_effect_from_role(
    batch_answer: Option<&BatchAnswer>,
    batch_message: Option<&BatchMessage>,
    case_for_role: Option<&RoleName>,
) -> Option<RoleName> {
    batch_answer
        .map(|a| a.role.clone())
        .or_else(|| batch_message.and_then(|m| m.from_role.clone()))
        .or_else(|| case_for_role.cloned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::case) enum PendingEffect {
    RecordData {
        case_id: CaseId,
        field: String,
        mode: RecordMode,
        value: ExactJson,
    },
    OpenChild {
        parent_case_id: CaseId,
        parent_step: StepName,
        protocol: ProtocolName,
        for_role: RoleName,
        scope: Option<NonEmptyString>,
        data: DataMap,
    },
    EmitMessage {
        case_id: CaseId,
        step: StepName,
        from_role: Option<RoleName>,
        to_role: RoleName,
        message_kind: MessageKindName,
        payload: DataMap,
        rendered: String,
    },
    OpenForMiss {
        case_id: CaseId,
        message: FactId,
        attempt: Attempt,
        parent: Option<CaseId>,
        protocol: ProtocolName,
        for_role: RoleName,
        data: DataMap,
    },
    MissOpenRefused {
        case_id: CaseId,
        message: FactId,
        attempt: Attempt,
        code: NonEmptyString,
        problems: Vec<NonEmptyString>,
    },
    CallAction {
        case_id: CaseId,
        step: StepName,
        action: ActionId,
        args: DataMap,
    },
}

impl PendingEffect {
    pub(super) const fn owner_case_id(&self) -> &CaseId {
        match self {
            Self::RecordData { case_id, .. }
            | Self::EmitMessage { case_id, .. }
            | Self::OpenForMiss { case_id, .. }
            | Self::MissOpenRefused { case_id, .. }
            | Self::CallAction { case_id, .. } => case_id,
            Self::OpenChild { parent_case_id, .. } => parent_case_id,
        }
    }

    pub(super) fn tree_ended_refusal(&self) -> Option<Self> {
        let Self::OpenForMiss {
            case_id,
            message,
            attempt,
            parent: None,
            ..
        } = self
        else {
            return None;
        };
        let reason = format!(
            "case {case_id} and every case above it have ended, so the miss case has no open parent"
        );
        Some(Self::MissOpenRefused {
            case_id: case_id.clone(),
            message: message.clone(),
            attempt: *attempt,
            code: NonEmptyString::fallback_non_empty("CASE_TREE_ENDED", "OPEN_REFUSED"),
            problems: vec![NonEmptyString::fallback_non_empty(
                &reason,
                "CASE_TREE_ENDED",
            )],
        })
    }
}

pub(super) struct EffectContext<'a> {
    pub case_id: &'a CaseId,
    pub case_data: &'a DataMap,
    pub case_for_role: Option<&'a RoleName>,
    pub batch_answer: Option<&'a BatchAnswer>,
    pub batch_message: Option<&'a BatchMessage>,
}

pub(super) fn recompute_step_effects(
    step: &StepSpec,
    ctx: &EffectContext<'_>,
    cases: &BTreeMap<CaseId, CaseRecord>,
    seams: (&CasesSpec, &ValidatorRegistry),
) -> Result<Vec<PendingEffect>, EffectProblem> {
    step.then
        .iter()
        .map(|effect| recompute_one_effect(step, ctx, effect, cases, seams))
        .collect()
}

fn recompute_one_effect(
    step: &StepSpec,
    ctx: &EffectContext<'_>,
    effect: &EffectSpec,
    cases: &BTreeMap<CaseId, CaseRecord>,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<PendingEffect, EffectProblem> {
    let ans = ctx.batch_answer;
    match effect {
        EffectSpec::RecordData {
            mode,
            target_field,
            source,
        } => Ok(PendingEffect::RecordData {
            case_id: ctx.case_id.clone(),
            field: target_field.clone(),
            mode: *mode,
            value: eval_record_source(source, ctx.case_data, ans)?,
        }),
        EffectSpec::OpenChild {
            protocol,
            for_role,
            seat_scope_from_field,
            data_map,
        } => build_open_child(
            (ctx.case_id, &step.name),
            (
                protocol,
                for_role,
                seat_scope_from_field.as_deref(),
                data_map,
            ),
            (ctx.case_data, ans),
            cases,
            (spec, validators),
        ),
        EffectSpec::EmitMessage {
            message_kind,
            to_role,
            payload_map,
        } => Ok(build_emit_message(
            step,
            ctx,
            (message_kind, to_role, payload_map),
            spec,
            validators,
        )?),
        EffectSpec::CallAction { action, args } => Ok(build_call_action(
            step,
            ctx,
            (action, args),
            spec,
            validators,
        )?),
    }
}

fn eval_arg(
    arg: &ArgValue,
    data: &DataMap,
    ans: Option<&BatchAnswer>,
) -> Result<ExactJson, String> {
    let text = |value: &str| ExactJson::String(value.to_owned());
    let causal = || ans.ok_or_else(|| String::from("$seat and $cause need a causal answer"));
    match arg {
        ArgValue::Field(f) => data
            .get(f)
            .cloned()
            .ok_or_else(|| format!("missing case field {f:?}")),
        ArgValue::Answer(f) => ans
            .and_then(|a| a.payload.get(f))
            .cloned()
            .ok_or_else(|| format!("missing answer field {f:?}")),
        ArgValue::Literal(v) => Ok(v.clone()),
        ArgValue::Seat(SeatField::Id) => causal().map(|a| text(a.seat_id.as_str())),
        ArgValue::Seat(SeatField::Role) => causal().map(|a| text(a.role.as_str())),
        ArgValue::Cause(CauseField::Fact) => causal().map(|a| text(a.fact.as_str())),
    }
}

fn eval_arg_map(
    map: &BTreeMap<String, ArgValue>,
    data: &DataMap,
    ans: Option<&BatchAnswer>,
) -> Result<DataMap, String> {
    map.iter()
        .map(|(k, v)| Ok((k.clone(), eval_arg(v, data, ans)?)))
        .collect()
}

fn eval_record_source(
    source: &RecordDataSource,
    data: &DataMap,
    ans: Option<&BatchAnswer>,
) -> Result<ExactJson, String> {
    match source {
        RecordDataSource::FromAnswerField(f) => ans
            .and_then(|a| a.payload.get(f))
            .cloned()
            .ok_or_else(|| format!("missing answer field {f:?}")),
        RecordDataSource::Value(arg) => eval_arg(arg, data, ans),
        RecordDataSource::ValueMap(map) => Ok(ExactJson::Object(eval_arg_map(map, data, ans)?)),
    }
}

type ChildSpecTuple<'a> = (
    &'a ProtocolName,
    &'a RoleName,
    Option<&'a str>,
    &'a BTreeMap<String, ArgValue>,
);
type EmitSpecTuple<'a> = (
    &'a MessageKindName,
    &'a RoleName,
    &'a BTreeMap<String, ArgValue>,
);

fn build_open_child(
    (parent_case_id, parent_step): (&CaseId, &StepName),
    (protocol, for_role, scope_field, data_map): ChildSpecTuple<'_>,
    (case_data, answer): (&DataMap, Option<&BatchAnswer>),
    cases: &BTreeMap<CaseId, CaseRecord>,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<PendingEffect, EffectProblem> {
    let child_proto = spec
        .protocols()
        .get(protocol)
        .ok_or_else(|| format!("unknown child protocol {protocol}"))?;
    let raw_data = eval_arg_map(data_map, case_data, answer)?;
    let admitted = admit_child_open_data(child_proto, raw_data, cases, (spec, validators))
        .map_err(EffectProblem::ChildOpen)?
        .into_inner();
    let scope = scope_field
        .map(|sf| {
            let s = admitted
                .get(sf)
                .and_then(ExactJson::as_str)
                .ok_or_else(|| format!("missing child string scope field {sf:?}"))?;
            NonEmptyString::new(s).map_err(|e| EffectProblem::Unjustified(e.to_string()))
        })
        .transpose()?;
    Ok(PendingEffect::OpenChild {
        parent_case_id: parent_case_id.clone(),
        parent_step: parent_step.clone(),
        protocol: protocol.clone(),
        for_role: for_role.clone(),
        scope,
        data: admitted,
    })
}

fn build_emit_message(
    step: &StepSpec,
    ctx: &EffectContext<'_>,
    (kind, to_role, payload_map): EmitSpecTuple<'_>,
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
) -> Result<PendingEffect, String> {
    let decl = spec
        .messages()
        .get(kind)
        .ok_or_else(|| format!("unknown message kind {kind}"))?;
    let payload = eval_arg_map(payload_map, ctx.case_data, ctx.batch_answer)?;
    let errs = validate_data_map(&decl.payload_schema, &payload, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(join_display(errs));
    }
    Ok(PendingEffect::EmitMessage {
        case_id: ctx.case_id.clone(),
        step: step.name.clone(),
        from_role: derive_step_effect_from_role(
            ctx.batch_answer,
            ctx.batch_message,
            ctx.case_for_role,
        ),
        to_role: to_role.clone(),
        message_kind: kind.clone(),
        rendered: decl.parsed_template.render_with_validators(
            &payload,
            &decl.payload_schema,
            spec.schemas(),
            validators,
        )?,
        payload,
    })
}

fn build_call_action(
    step: &StepSpec,
    ctx: &EffectContext<'_>,
    (action, args): (&ActionId, &BTreeMap<String, ArgValue>),
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
) -> Result<PendingEffect, String> {
    let decl = spec
        .actions()
        .get(action)
        .ok_or_else(|| format!("unknown action {action}"))?;
    let evaluated = eval_arg_map(args, ctx.case_data, ctx.batch_answer)?;
    let errs = validate_data_map(&decl.input_schema, &evaluated, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(join_display(errs));
    }
    Ok(PendingEffect::CallAction {
        case_id: ctx.case_id.clone(),
        step: step.name.clone(),
        action: action.clone(),
        args: evaluated,
    })
}
