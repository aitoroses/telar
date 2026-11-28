use super::join_display;
use crate::protocol::{
    BoundKey, BoundLimit, BoundSpec, CasesSpec, ClassName, DataMap, ProtocolSpec, RoleName,
    StepBound, ValidatorRegistry, validate_data_map,
};
use crate::seat::{EligibleSeat, SeatId};
use serde_json::Value;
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
        if let Some(default) = &policy.default {
            data.insert(field.clone(), default.clone());
        }
    }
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
        && let Some(Value::String(val)) = data.get(&bf.field)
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
