use super::digest::fill_digests;
use super::{BatchAnswer, BatchMessage, join_display};
use crate::protocol::{
    ArgValue, AuthorizationTarget, BoundKey, BoundLimit, BoundSpec, CaseId, CasesSpec, CauseField,
    ClassName, DataMap, EffectSpec, ExactJson, MessageKindName, NonEmptyString, ProtocolName,
    ProtocolSpec, RecordDataSource, RecordMode, RoleName, SeatField, StepBound, StepName, StepSpec,
    ValidatorRegistry, validate_data_map,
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
}

pub(super) fn admit_external_open_data(
    proto: &ProtocolSpec,
    mut data: DataMap,
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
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
    for (field, policy) in &proto.engine_managed_fields {
        if let Some(default) = policy.default() {
            data.insert(field.clone(), default.clone());
        }
    }
    fill_digests(proto, &mut data).map_err(|e| OpenDataProblem::InvalidData(e.to_string()))?;
    let errs = validate_data_map(&proto.data_schema, &data, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(OpenDataProblem::InvalidData(join_display(errs)));
    }
    Ok(AdmittedCaseData(data))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AuthorizationProof {
    pub class: ClassName,
    pub by_seat: SeatId,
    pub by_role: RoleName,
    pub on_behalf_of: Option<RoleName>,
}

pub(super) fn is_role_available(availability: &BTreeMap<RoleName, bool>, role: &RoleName) -> bool {
    availability.get(role).copied().unwrap_or(true)
}

pub(super) fn authorize_seat(
    seat: EligibleSeat<'_>,
    class: &ClassName,
    availability: &BTreeMap<RoleName, bool>,
    spec: &CasesSpec,
) -> Result<AuthorizationProof, String> {
    let decl = spec
        .classes()
        .get(class)
        .ok_or_else(|| format!("unknown class {class}"))?;
    if decl.authorized_roles.contains(seat.role()) {
        return Ok(AuthorizationProof {
            class: class.clone(),
            by_seat: seat.id().clone(),
            by_role: seat.role().clone(),
            on_behalf_of: None,
        });
    }
    for delegation in &decl.delegated_when_away {
        if &delegation.role == seat.role() && !is_role_available(availability, &delegation.for_role)
        {
            return Ok(AuthorizationProof {
                class: class.clone(),
                by_seat: seat.id().clone(),
                by_role: seat.role().clone(),
                on_behalf_of: Some(delegation.for_role.clone()),
            });
        }
    }
    Err(format!(
        "role {} is not authorized for class {class}",
        seat.role()
    ))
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
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
) -> Result<AdmittedCaseData, OpenDataProblem> {
    for (field, policy) in &proto.engine_managed_fields {
        if data.contains_key(field) && !policy.allow_from_parent_effect {
            return Err(OpenDataProblem::ForbiddenField(field.clone()));
        }
        if !data.contains_key(field)
            && let Some(default) = policy.default()
        {
            data.insert(field.clone(), default.clone());
        }
    }
    fill_digests(proto, &mut data).map_err(|e| OpenDataProblem::InvalidData(e.to_string()))?;
    let errs = validate_data_map(&proto.data_schema, &data, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(OpenDataProblem::InvalidData(join_display(errs)));
    }
    Ok(AdmittedCaseData(data))
}

pub(super) fn resolve_auth_class(
    target: &AuthorizationTarget,
    data: &DataMap,
) -> Result<ClassName, String> {
    match target {
        AuthorizationTarget::Fixed(class) => Ok(class.clone()),
        AuthorizationTarget::FromCaseField {
            field,
            allowed_classes,
        } => {
            let raw = data
                .get(field)
                .and_then(ExactJson::as_str)
                .ok_or_else(|| format!("missing string class field {field:?}"))?;
            let class = ClassName::new(raw).map_err(|e| e.to_string())?;
            if !allowed_classes.contains(&class) {
                return Err(format!("class {class} is not in allowedClasses"));
            }
            Ok(class)
        }
    }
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
}

impl PendingEffect {
    pub(super) const fn owner_case_id(&self) -> &CaseId {
        match self {
            Self::RecordData { case_id, .. } | Self::EmitMessage { case_id, .. } => case_id,
            Self::OpenChild { parent_case_id, .. } => parent_case_id,
        }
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
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
) -> Result<Vec<PendingEffect>, String> {
    let ans = ctx.batch_answer;
    step.then
        .iter()
        .map(|effect| match effect {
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
                spec,
                validators,
            ),
            EffectSpec::EmitMessage {
                message_kind,
                to_role,
                payload_map,
            } => build_emit_message(
                step,
                ctx,
                (message_kind, to_role, payload_map),
                spec,
                validators,
            ),
            EffectSpec::CallAction { action, .. } => {
                Err(format!("unsupported action effect {action}"))
            }
        })
        .collect()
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
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
) -> Result<PendingEffect, String> {
    let child_proto = spec
        .protocols()
        .get(protocol)
        .ok_or_else(|| format!("unknown child protocol {protocol}"))?;
    let raw_data = eval_arg_map(data_map, case_data, answer)?;
    let admitted = admit_child_open_data(child_proto, raw_data, spec, validators)
        .map_err(|err| format!("{err:?}"))?
        .into_inner();
    let scope = scope_field
        .map(|sf| {
            let s = admitted
                .get(sf)
                .and_then(ExactJson::as_str)
                .ok_or_else(|| format!("missing child string scope field {sf:?}"))?;
            NonEmptyString::new(s).map_err(|e| e.to_string())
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
        rendered: decl.parsed_template.render(&payload)?,
        payload,
    })
}
