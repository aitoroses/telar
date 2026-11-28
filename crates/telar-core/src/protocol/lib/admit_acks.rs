use super::admit_verify::Verifier;
use super::ids::ProtocolName;
use super::spec::{AckDecl, CasesSpec, ManagedFieldSource, MissAction, MissArg, SpecProblem};
use std::collections::BTreeMap;

pub(super) fn verify_acks(cases: &CasesSpec, problems: &mut Vec<SpecProblem>) {
    let mut v = Verifier::new(cases, problems);
    if cases
        .schemas()
        .keys()
        .any(|s| s.as_str() == AckDecl::BUILTIN_SHAPE)
    {
        v.viol("schemas.ack", "schema \"ack\" is reserved");
    }
    for (kind, msg) in cases.messages() {
        verify_ack(&mut v, &msg.ack, &format!("messages.{kind}.ack"));
    }
    for (pname, proto) in cases.protocols() {
        for (kind, ack) in &proto.acks {
            let path = format!("protocols.{pname}.acks.{kind}");
            if !cases.messages().contains_key(kind) {
                v.unknown(&path, format!("unknown message kind {kind}"));
            }
            verify_ack(&mut v, ack, &path);
        }
    }
}

fn verify_ack(v: &mut Verifier<'_, '_>, ack: &AckDecl, path: &str) {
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
    for (i, action) in on_miss.actions().iter().enumerate() {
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
            verify_open_map(v, protocol, data_map, &apath);
        }
    }
}

fn verify_open_map(
    v: &mut Verifier<'_, '_>,
    protocol: &ProtocolName,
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
    let schema = target.open_data.as_ref().unwrap_or(&target.data_schema);
    let Some(fields) = v.struct_fields(schema) else {
        return;
    };
    for k in map.keys() {
        let caller = fields.contains_key(k) && !managed.contains_key(k);
        if !caller && !from_effect(k) {
            v.unknown(
                &format!("{dp}.{k}"),
                format!("{k:?} is not open data of {protocol}"),
            );
        }
    }
    for (f, fs) in fields {
        let filled = managed
            .get(f)
            .is_some_and(|p| p.source != ManagedFieldSource::Unsourced);
        if !fs.optional && !filled && !map.contains_key(f) {
            v.viol(&dp, format!("missing open data field {f:?}"));
        }
    }
}
