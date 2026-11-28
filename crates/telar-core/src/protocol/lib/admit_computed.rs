use super::computed::SeatLabel;
use super::ids::{FieldName, RoleName};
use super::schema::FieldSchema;
use super::spec::{
    CasesSpec, EngineManagedFieldPolicy, ManagedFieldSource, ProtocolSpec, SpecProblem,
    SpecProblemKind,
};
use std::collections::BTreeMap;

fn refuse(problems: &mut Vec<SpecProblem>, path: &str, message: String, kind: SpecProblemKind) {
    problems.push(SpecProblem::new(path, message, kind));
}

pub(super) fn verify_seat_label(
    cases: &CasesSpec,
    roles: &[RoleName],
    label: &SeatLabel,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) {
    for role in roles {
        let Some(declared) = cases.role_seat_labels().get(role) else {
            continue;
        };
        let Some(admitted) = declared.values(label.key()) else {
            refuse(
                problems,
                &format!("{path}.key"),
                format!("role {role} does not admit label key {}", label.key()),
                SpecProblemKind::UnknownReference,
            );
            continue;
        };
        for value in label.values().difference(admitted) {
            refuse(
                problems,
                &format!("{path}.values"),
                format!("role {role} does not admit {} = {value}", label.key()),
                SpecProblemKind::UnknownReference,
            );
        }
    }
}

pub(super) fn verify_digest_of(
    proto: &ProtocolSpec,
    data: &BTreeMap<String, FieldSchema>,
    (field, policy): (&str, &EngineManagedFieldPolicy),
    problems: &mut Vec<SpecProblem>,
    fp: &str,
) {
    let ManagedFieldSource::DigestOf(source) = &policy.source else {
        return;
    };
    let sp = format!("{fp}.digestOf");
    if !data.contains_key(source.as_str()) {
        refuse(
            problems,
            &sp,
            format!("digestOf names unknown field {source:?}"),
            SpecProblemKind::UnknownReference,
        );
    } else if digest_source_is_derived(proto, field, source) {
        refuse(
            problems,
            &sp,
            format!("digestOf {source:?} must be a field the engine does not derive"),
            SpecProblemKind::SchemaViolation,
        );
    }
    if policy.allow_from_parent_effect {
        refuse(
            problems,
            &format!("{fp}.allowFromParentEffect"),
            "a digestOf field cannot allowFromParentEffect".to_owned(),
            SpecProblemKind::SchemaViolation,
        );
    }
}

fn digest_source_is_derived(proto: &ProtocolSpec, field: &str, source: &FieldName) -> bool {
    source.as_str() == field
        || proto
            .engine_managed_fields
            .get(source.as_str())
            .is_some_and(|p| {
                !matches!(
                    p.source,
                    ManagedFieldSource::Unsourced | ManagedFieldSource::Default(_)
                )
            })
}
