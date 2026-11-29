use super::admit_verify::{FieldMap, Verifier};
use super::ids::{CaseId, FactId, MessageKindName, ProtocolName};
use super::jcs::ExactJson;
use super::schema::{ValidatorRegistry, validate_value};
use super::spec::{
    AckDecl, CasesSpec, ManagedFieldSource, MessageField, MissAction, MissArg, SpecProblem,
    SpecProblemKind,
};
use std::collections::BTreeMap;

fn has_schema_ack(cases: &CasesSpec) -> bool {
    cases
        .schemas()
        .keys()
        .any(|s| s.as_str() == AckDecl::BUILTIN_SHAPE)
}

fn uses_builtin_ack(cases: &CasesSpec) -> bool {
    let is_builtin = |ack: &AckDecl| matches!(ack, AckDecl::Answer { shape, .. } if shape.as_str() == AckDecl::BUILTIN_SHAPE);
    cases.messages().values().any(|m| is_builtin(&m.ack))
        || cases
            .protocols()
            .values()
            .flat_map(|p| p.acks.values())
            .any(is_builtin)
}

pub(super) fn verify_acks(cases: &CasesSpec, problems: &mut Vec<SpecProblem>) {
    let mut v = Verifier::new(cases, problems);
    if has_schema_ack(cases) && uses_builtin_ack(cases) {
        v.viol("schemas.ack", "schema \"ack\" is reserved");
    }
    for (kind, msg) in cases.messages() {
        verify_ack(&mut v, &msg.ack, (kind, &format!("messages.{kind}.ack")));
    }
    for (pname, proto) in cases.protocols() {
        for (kind, ack) in &proto.acks {
            let path = format!("protocols.{pname}.acks.{kind}");
            if !cases.messages().contains_key(kind) {
                v.unknown(&path, format!("unknown message kind {kind}"));
            }
            verify_ack(&mut v, ack, (kind, &path));
        }
    }
}

pub(super) fn verify_new_installation_acks(cases: &CasesSpec, problems: &mut Vec<SpecProblem>) {
    if has_schema_ack(cases) && !uses_builtin_ack(cases) {
        problems.push(SpecProblem::new(
            "schemas.ack",
            "schema \"ack\" is reserved",
            SpecProblemKind::SchemaViolation,
        ));
    }
}

fn verify_ack(v: &mut Verifier<'_, '_>, ack: &AckDecl, (kind, path): (&MessageKindName, &str)) {
    let on_miss = match ack {
        AckDecl::None => return,
        AckDecl::Read { on_miss, .. } => on_miss,
        AckDecl::Answer { shape, on_miss, .. } => {
            if shape.as_str() != AckDecl::BUILTIN_SHAPE && !v.cases.schemas().contains_key(shape) {
                v.unknown(&format!("{path}.shape"), format!("unknown schema {shape}"));
            }
            on_miss
        }
    };
    for (i, action) in on_miss.iter().enumerate() {
        if let MissAction::Open {
            protocol,
            for_role,
            data_map,
        } = action
        {
            let apath = format!("{path}.onMiss[{i}]");
            if !v.cases.roles().contains_key(for_role) {
                v.unknown(
                    &format!("{apath}.forRole"),
                    format!("unknown role {for_role}"),
                );
            }
            verify_open_map(v, (protocol, kind), data_map, &apath);
        }
    }
}

fn verify_open_map(
    v: &mut Verifier<'_, '_>,
    (protocol, kind): (&ProtocolName, &MessageKindName),
    map: &BTreeMap<String, MissArg>,
    apath: &str,
) {
    let Some(target) = v.cases.protocols().get(protocol) else {
        return v.unknown(
            &format!("{apath}.protocol"),
            format!("unknown protocol {protocol}"),
        );
    };
    let dp = format!("{apath}.dataMap");
    let managed = &target.engine_managed_fields;
    let from_effect = |k: &str| managed.get(k).is_some_and(|p| p.allow_from_parent_effect);
    let open_schema = target.open_data.as_ref().unwrap_or(&target.data_schema);
    let (Some(open_fields), Some(data_fields)) = (
        v.struct_fields(open_schema),
        v.struct_fields(&target.data_schema),
    ) else {
        return;
    };
    for k in map.keys() {
        let caller = open_fields.contains_key(k) && !managed.contains_key(k);
        if !caller && !from_effect(k) {
            v.unknown(
                &format!("{dp}.{k}"),
                format!("{k:?} is not open data of {protocol}"),
            );
        }
    }
    verify_open_values(v, data_fields, (map, kind), &dp);
    for (f, fs) in data_fields {
        let filled = managed
            .get(f)
            .is_some_and(|p| p.source != ManagedFieldSource::Unsourced);
        let req = !fs.optional || open_fields.get(f).is_some_and(|o| !o.optional);
        if req && !filled && !map.contains_key(f) {
            v.viol(&dp, format!("missing open data field {f:?}"));
        }
    }
}

fn verify_open_values(
    v: &mut Verifier<'_, '_>,
    fields: &FieldMap,
    (map, kind): (&BTreeMap<String, MissArg>, &MessageKindName),
    dp: &str,
) {
    let registry = ValidatorRegistry::new();
    for (k, arg) in map {
        let Some(field) = fields.get(k) else {
            continue;
        };
        let misfit = arg_samples(v.cases, arg, kind)
            .into_iter()
            .find_map(|sample| {
                let schemas = v.cases.schemas();
                validate_value(&field.schema, &sample, schemas, &registry)
                    .into_iter()
                    .next()
            });
        if let Some(err) = misfit {
            v.viol(
                &format!("{dp}.{k}"),
                format!("value does not fit field {k:?}: {err}"),
            );
        }
    }
}

fn arg_samples(cases: &CasesSpec, arg: &MissArg, kind: &MessageKindName) -> Vec<ExactJson> {
    let text = |value: &str| ExactJson::String(value.to_owned());
    match arg {
        MissArg::Literal(value) => vec![value.clone()],
        MissArg::Message(MessageField::Id) => vec![text(FactId::from_counter(1).as_str())],
        MissArg::Message(MessageField::Case) => vec![text(CaseId::from_counter(1).as_str())],
        MissArg::Message(MessageField::Kind) => vec![text(kind.as_str())],
        MissArg::Message(MessageField::ToRole) => cases
            .roles()
            .keys()
            .map(|role| text(role.as_str()))
            .collect(),
    }
}
