use super::computed::{CheckKind, SeatLabel};
use super::ids::{CheckId, FieldName, RoleName, StateName};
use super::schema::FieldSchema;
use super::spec::{
    CasesSpec, CheckDecl, EngineManagedFieldPolicy, ManagedFieldSource, NeedSpec, ProtocolSpec,
    SpecProblem, SpecProblemKind,
};
use std::collections::{BTreeMap, BTreeSet};

fn is_computed_need(need: &NeedSpec, checks: &BTreeMap<CheckId, CheckDecl>) -> bool {
    match need {
        NeedSpec::Check { check, .. } => checks
            .get(check)
            .is_some_and(|decl| matches!(decl.kind, CheckKind::Computed(_))),
        NeedSpec::Any { of } => !of.is_empty() && of.iter().all(|b| is_computed_need(b, checks)),
        NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. } => false,
    }
}

pub(super) fn deciding_states(
    proto: &ProtocolSpec,
    checks: &BTreeMap<CheckId, CheckDecl>,
) -> BTreeSet<StateName> {
    proto
        .states
        .iter()
        .filter(|state| !proto.is_final(state))
        .filter(|state| {
            let mut exits = proto.steps.iter().filter(|s| &s.from == *state).peekable();
            exits.peek().is_some()
                && exits.all(|s| {
                    !s.needs.is_empty() && s.needs.iter().all(|n| is_computed_need(n, checks))
                })
        })
        .cloned()
        .collect()
}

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

#[cfg(test)]
mod tests {
    use super::deciding_states;
    use crate::protocol::{StateName, StoredInstallationSpec};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"d","schemas":{"d":{"kind":"struct","fields":{}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"}},"checks":{"c":{"input":"d","evaluator":"telar.std/compare/1"},"w":{"input":"d"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["a","b","c","e"],"start":"a","final":["e"],"data":"d","children":[],"steps":[{"name":"ab","from":"a","to":"b","needs":[{"kind":"check","check":"c","args":{}}],"then":[]},{"name":"bc","from":"b","to":"c","needs":[{"kind":"check","check":"c","args":{}},{"kind":"check","check":"w","args":{}}],"then":[]},{"name":"ce","from":"c","to":"e","needs":[],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    #[test]
    fn entering_a_sink_state_does_not_fail() {
        let spec = StoredInstallationSpec::from_json_str(SPEC)
            .unwrap()
            .admit()
            .unwrap();
        let cases = spec.cases();
        let mut sunk = cases.protocols().values().next().unwrap().clone();
        sunk.states.push(StateName::new("sink").unwrap());
        let deciding = deciding_states(&sunk, cases.checks());
        assert_eq!(
            deciding.iter().map(StateName::as_str).collect::<Vec<_>>(),
            ["a"]
        );
    }
}
