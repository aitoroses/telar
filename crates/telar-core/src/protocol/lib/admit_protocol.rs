use super::admit_computed::verify_seat_label;
use super::admit_verifier::{ArgMap, PinnedClassMap, RoleAccMap, StepCtx, Verifier};
use super::admit_verify::{check_role_exists, check_schema_exists};
use super::ids::{
    CheckId, FieldName, MessageKindName, ProtocolName, RoleName, StateName, StepName,
};
use super::schema::FieldSchema;
use super::spec::{CasesSpec, SpecProblem, SpecProblemKind};
use super::spec_protocol::{
    AuthorizationTarget, BoundKey, ChildFilter, ChildrenCondition, DisplaySectionSpec, EffectSpec,
    FinalStateName, NeedSpec, ParentNeed, ProtocolAdmission, ProtocolSpec, SectionArg, StepSpec,
    WithdrawSpec,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) fn verify_protocol(
    pname: &ProtocolName,
    proto: &ProtocolSpec,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) -> ProtocolAdmission {
    let ppath = format!("protocols.{pname}");
    verify_protocol_states(proto, &ppath, problems);
    check_schema_exists(
        cases,
        &proto.data_schema,
        &format!("{ppath}.data"),
        problems,
    );
    if let Some(od) = &proto.open_data {
        check_schema_exists(cases, od, &format!("{ppath}.openData"), problems);
    }
    verify_predecessor_protocol(proto, &ppath, cases, problems);
    for role in proto.role_views.keys() {
        check_role_exists(cases, role, &format!("{ppath}.roleViews.{role}"), problems);
    }
    for (i, child) in proto.children.iter().enumerate() {
        if !cases.protocols().contains_key(child) {
            problems.push(SpecProblem::new(
                &format!("{ppath}.children[{i}]"),
                format!("unknown child protocol {child}"),
                SpecProblemKind::UnknownReference,
            ));
        }
    }
    for (bname, bound) in &proto.bounds {
        check_role_exists(
            cases,
            &bound.on_limit,
            &format!("{ppath}.bounds.{bname}.onLimit"),
            problems,
        );
    }
    let shapes = verify_protocol_steps((pname, proto), &ppath, cases, problems);
    verify_protocol_graph(proto, &ppath, problems);
    shapes
}

fn verify_protocol_states(proto: &ProtocolSpec, ppath: &str, problems: &mut Vec<SpecProblem>) {
    if !proto.states.contains(&proto.start) {
        problems.push(SpecProblem::new(
            &format!("{ppath}.start"),
            format!("unknown start state {}", proto.start),
            SpecProblemKind::UnknownReference,
        ));
    }
    for (i, fs) in proto.final_states.iter().enumerate() {
        if !proto.states.contains(fs) {
            problems.push(SpecProblem::new(
                &format!("{ppath}.final[{i}]"),
                format!("unknown final state {fs}"),
                SpecProblemKind::UnknownReference,
            ));
        }
    }
    verify_standing_states(proto, ppath, problems);
    verify_protocol_slots(proto, ppath, problems);
}

fn verify_protocol_slots(proto: &ProtocolSpec, ppath: &str, problems: &mut Vec<SpecProblem>) {
    for (slot, states) in &proto.slots {
        let spath = format!("{ppath}.slots.{slot}");
        if states.is_empty() {
            problems.push(SpecProblem::new(
                &spath,
                format!("slot {slot} must list at least one state"),
                SpecProblemKind::SchemaViolation,
            ));
            continue;
        }
        let mut seen = BTreeSet::new();
        for (i, st) in states.iter().enumerate() {
            let path = format!("{spath}[{i}]");
            if !proto.states.contains(st) {
                problems.push(SpecProblem::new(
                    &path,
                    format!("unknown slot state {st}"),
                    SpecProblemKind::UnknownReference,
                ));
            } else if !seen.insert(st) {
                problems.push(SpecProblem::new(
                    &path,
                    format!("duplicate slot state {st}"),
                    SpecProblemKind::SchemaViolation,
                ));
            } else if proto.is_final(st) {
                problems.push(SpecProblem::new(
                    &path,
                    format!("slot state {st} cannot be final"),
                    SpecProblemKind::SchemaViolation,
                ));
            }
        }
    }
}

fn verify_standing_states(proto: &ProtocolSpec, ppath: &str, problems: &mut Vec<SpecProblem>) {
    let mut seen = BTreeSet::new();
    for (i, st) in proto.standing_states.iter().enumerate() {
        let path = format!("{ppath}.standing[{i}]");
        if !proto.states.contains(st) {
            problems.push(SpecProblem::new(
                &path,
                format!("unknown standing state {st}"),
                SpecProblemKind::UnknownReference,
            ));
        } else if !seen.insert(st) {
            problems.push(SpecProblem::new(
                &path,
                format!("duplicate standing state {st}"),
                SpecProblemKind::SchemaViolation,
            ));
        } else if proto.is_final(st) {
            problems.push(SpecProblem::new(
                &path,
                format!("standing state {st} cannot be final"),
                SpecProblemKind::SchemaViolation,
            ));
        }
    }
}

fn verify_predecessor_protocol(
    proto: &ProtocolSpec,
    ppath: &str,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) {
    let Some(pp) = &proto.predecessor_protocol else {
        return;
    };
    let path = format!("{ppath}.predecessorProtocol");
    if !cases.protocols().contains_key(pp) {
        problems.push(SpecProblem::new(
            &path,
            format!("unknown predecessor protocol {pp}"),
            SpecProblemKind::UnknownReference,
        ));
    }
    if proto.predecessor_field.is_none() {
        problems.push(SpecProblem::new(
            &path,
            "predecessorProtocol requires predecessorField",
            SpecProblemKind::SchemaViolation,
        ));
    }
}

struct NeedAcc<'a> {
    protocol: &'a ProtocolName,
    bounded: &'a BTreeSet<&'a StepName>,
    shapes: &'a mut RoleAccMap,
    linked: &'a mut BTreeSet<BoundKey>,
}

fn verify_protocol_steps(
    (pname, proto): (&ProtocolName, &ProtocolSpec),
    ppath: &str,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) -> ProtocolAdmission {
    let mut seen = BTreeSet::new();
    let bounded: BTreeSet<&StepName> = proto
        .steps
        .iter()
        .filter(|s| s.bound.is_some())
        .map(|s| &s.name)
        .collect();
    let pinned = collect_pinned(proto);
    let data = Verifier::new(cases, problems).verify_proto_data(proto, ppath);
    let mut shapes = RoleAccMap::new();
    let mut linked = BTreeSet::new();
    for (idx, step) in proto.steps.iter().enumerate() {
        let spath = format!("{ppath}.steps[{idx}]");
        verify_step_endpoints(proto, step, &spath, &mut seen, problems);
        let ctx = StepCtx::new((pname, proto), data, &pinned, step);
        let mut v = Verifier::new(cases, problems);
        if let Some(target) = &step.order {
            for field in [target.as_str(), "reason", "position"] {
                v.verify_ans_field(&ctx, field, &format!("{spath}.order"));
            }
        }
        v.verify_step_bound(&ctx, step.bound.as_ref(), &spath);
        let mut acc = NeedAcc {
            protocol: pname,
            bounded: &bounded,
            shapes: &mut shapes,
            linked: &mut linked,
        };
        verify_step_clauses(&mut v, &ctx, step, &spath, &mut acc);
    }
    verify_protocol_display_and_withdraw((pname, proto), ppath, (data, &pinned), cases, problems);
    (
        Verifier::new(cases, problems).finalize_shapes(shapes),
        linked,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NeedPos {
    TopLevel,
    InsideAny,
}

fn verify_step_clauses(
    v: &mut Verifier<'_, '_>,
    ctx: &StepCtx<'_>,
    step: &StepSpec,
    spath: &str,
    acc: &mut NeedAcc<'_>,
) {
    for (ni, need) in step.needs.iter().enumerate() {
        let npath = format!("{spath}.needs[{ni}]");
        verify_need(v, ctx, need, (&npath, NeedPos::TopLevel), acc);
    }
    for (ei, eff) in step.then.iter().enumerate() {
        verify_effect(v, ctx, ei, eff, &format!("{spath}.then[{ei}]"));
    }
}

type DataFields<'a> = Option<&'a BTreeMap<String, FieldSchema>>;

fn verify_protocol_display_and_withdraw(
    (pname, proto): (&ProtocolName, &ProtocolSpec),
    ppath: &str,
    (data, pinned): (DataFields<'_>, &PinnedClassMap<'_>),
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) {
    if let Some(display) = &proto.display {
        verify_display_fields_and_sections(
            &display.fields,
            &display.sections,
            data,
            &format!("{ppath}.display"),
            problems,
        );
    }
    if let Some(withdraw) = &proto.withdraw {
        let ctx = StepCtx::for_withdraw((pname, proto), data, pinned);
        verify_withdraw(
            withdraw,
            &ctx,
            &format!("{ppath}.withdraw"),
            cases,
            problems,
        );
    }
}

pub(super) fn verify_display_fields_and_sections(
    fields: &[FieldName],
    sections: &[DisplaySectionSpec],
    data: Option<&BTreeMap<String, FieldSchema>>,
    base_path: &str,
    problems: &mut Vec<SpecProblem>,
) {
    let mut seen = BTreeSet::new();
    for (i, field) in fields.iter().enumerate() {
        let path = format!("{base_path}.fields[{i}]");
        if !seen.insert(field) {
            problems.push(SpecProblem::new(
                &path,
                format!("duplicate display field {field:?}"),
                SpecProblemKind::SchemaViolation,
            ));
        } else if data.is_some_and(|df| !df.contains_key(field.as_str())) {
            problems.push(SpecProblem::new(
                &path,
                format!("unknown data field {field:?}"),
                SpecProblemKind::UnknownReference,
            ));
        }
    }
    for (i, sec) in sections.iter().enumerate() {
        verify_display_section(sec, data, &format!("{base_path}.sections[{i}]"), problems);
    }
}

fn verify_display_section(
    sec: &DisplaySectionSpec,
    data: Option<&BTreeMap<String, FieldSchema>>,
    spath: &str,
    problems: &mut Vec<SpecProblem>,
) {
    for (arg_name, arg) in &sec.args {
        if let SectionArg::Field(field) = arg
            && data.is_some_and(|df| !df.contains_key(field.as_str()))
        {
            problems.push(SpecProblem::new(
                &format!("{spath}.args.{arg_name}"),
                format!("unknown data field {field:?}"),
                SpecProblemKind::UnknownReference,
            ));
        }
    }
    if let Some(show) = &sec.show {
        verify_section_show(show, &format!("{spath}.show"), problems);
    }
}

fn verify_section_show(show: &[String], path: &str, problems: &mut Vec<SpecProblem>) {
    if show.is_empty() || show.len() > 4 {
        problems.push(SpecProblem::new(
            path,
            "section show must list between 1 and 4 columns",
            SpecProblemKind::SchemaViolation,
        ));
    }
    let mut seen = BTreeSet::new();
    for (i, col) in show.iter().enumerate() {
        let cpath = format!("{path}[{i}]");
        if col.is_empty() {
            problems.push(SpecProblem::new(
                &cpath,
                "section show column must be non-empty",
                SpecProblemKind::SchemaViolation,
            ));
        } else if !seen.insert(col) {
            problems.push(SpecProblem::new(
                &cpath,
                format!("duplicate section show column {col:?}"),
                SpecProblemKind::SchemaViolation,
            ));
        }
    }
}

fn verify_withdraw(
    withdraw: &WithdrawSpec,
    ctx: &StepCtx<'_>,
    wpath: &str,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) {
    let mut seen_roles = BTreeSet::new();
    for (i, role) in withdraw.roles.iter().enumerate() {
        let rpath = format!("{wpath}.roles[{i}]");
        check_role_exists(cases, role, &rpath, problems);
        if !seen_roles.insert(role) {
            problems.push(SpecProblem::new(
                &rpath,
                format!("duplicate withdraw role {role}"),
                SpecProblemKind::SchemaViolation,
            ));
        }
    }
    if let Some(states) = &withdraw.states {
        verify_withdraw_states(ctx.proto, states, wpath, problems);
    }
    let mut v = Verifier::new(cases, problems);
    for (ei, eff) in withdraw.then.iter().enumerate() {
        let epath = format!("{wpath}.then[{ei}]");
        match eff {
            EffectSpec::OpenChild { .. } => {
                v.viol(&epath, "withdraw.then does not allow open-child");
            }
            EffectSpec::CancelChildren { .. } => {
                v.viol(&epath, "withdraw.then does not allow cancel-children");
            }
            EffectSpec::RecordData { .. }
            | EffectSpec::EmitMessage { .. }
            | EffectSpec::CallAction { .. } => verify_effect(&mut v, ctx, ei, eff, &epath),
        }
    }
}

fn verify_withdraw_states(
    proto: &ProtocolSpec,
    states: &[StateName],
    wpath: &str,
    problems: &mut Vec<SpecProblem>,
) {
    if states.is_empty() {
        problems.push(SpecProblem::new(
            &format!("{wpath}.states"),
            "withdraw states must not be empty when present",
            SpecProblemKind::SchemaViolation,
        ));
        return;
    }
    let mut seen = BTreeSet::new();
    for (i, st) in states.iter().enumerate() {
        let spath = format!("{wpath}.states[{i}]");
        if !proto.states.contains(st) {
            problems.push(SpecProblem::new(
                &spath,
                format!("unknown withdraw state {st}"),
                SpecProblemKind::UnknownReference,
            ));
        } else if !seen.insert(st) {
            problems.push(SpecProblem::new(
                &spath,
                format!("duplicate withdraw state {st}"),
                SpecProblemKind::SchemaViolation,
            ));
        } else if proto.is_final(st) {
            problems.push(SpecProblem::new(
                &spath,
                format!("withdraw state {st} cannot be final"),
                SpecProblemKind::SchemaViolation,
            ));
        }
    }
}

fn verify_step_endpoints<'a>(
    proto: &ProtocolSpec,
    step: &'a StepSpec,
    spath: &str,
    seen: &mut BTreeSet<&'a StepName>,
    problems: &mut Vec<SpecProblem>,
) {
    if !seen.insert(&step.name) {
        problems.push(SpecProblem::new(
            &format!("{spath}.name"),
            format!("duplicate step name {}", step.name),
            SpecProblemKind::SchemaViolation,
        ));
    }
    if !proto.states.contains(&step.from) {
        problems.push(SpecProblem::new(
            &format!("{spath}.from"),
            format!("unknown state {}", step.from),
            SpecProblemKind::UnknownReference,
        ));
    } else if proto.is_final(&step.from) {
        problems.push(SpecProblem::new(
            &format!("{spath}.from"),
            format!("final state {} cannot have outgoing step", step.from),
            SpecProblemKind::InvalidGraph,
        ));
    }
    if !proto.states.contains(&step.to) {
        problems.push(SpecProblem::new(
            &format!("{spath}.to"),
            format!("unknown state {}", step.to),
            SpecProblemKind::UnknownReference,
        ));
    }
}

fn verify_need(
    v: &mut Verifier<'_, '_>,
    ctx: &StepCtx<'_>,
    need: &NeedSpec,
    (path, pos): (&str, NeedPos),
    acc: &mut NeedAcc<'_>,
) {
    match need {
        NeedSpec::Check { check, args, .. } => {
            verify_check_need(v, ctx, (check, args), (path, pos));
        }
        NeedSpec::Any { of } => {
            for (i, sub) in of.iter().enumerate() {
                let sp = format!("{path}.of[{i}]");
                verify_need(v, ctx, sub, (&sp, NeedPos::InsideAny), acc);
            }
        }
        NeedSpec::Answer {
            roles,
            shape,
            variants,
            seat_label,
        } => {
            v.record_ans(ctx, (roles, shape, variants.as_deref()), path, acc.shapes);
            if let Some(label) = seat_label {
                let lp = format!("{path}.seatLabel");
                verify_seat_label(v.cases, roles, label, &lp, v.problems);
            }
        }
        NeedSpec::Authorization(target) => {
            verify_auth_target(target, path, v.cases, v.problems);
            v.verify_auth_pinned(ctx, target, path);
        }
        NeedSpec::Children {
            protocol,
            condition,
            filter,
            ..
        } => verify_children(
            v,
            ctx,
            (protocol.as_ref(), condition, filter.as_ref()),
            path,
        ),
        NeedSpec::Message {
            message_kind,
            from_roles,
        } => verify_message_need(message_kind, from_roles, path, v.cases, v.problems),
        NeedSpec::BoundReached { step } => verify_bound_reached_need(v, ctx, step, path, acc),
        NeedSpec::CasesEnded { field } => v.verify_cases_ended(ctx, field, path),
        NeedSpec::Parent(need) => verify_parent_need(v, (ctx, acc.protocol), need, path),
        NeedSpec::Slot { slot } => {
            if !ctx.proto.slots.contains_key(slot) {
                v.unknown(&format!("{path}.slot"), format!("unknown slot {slot}"));
            }
        }
    }
}

fn verify_bound_reached_need(
    v: &mut Verifier<'_, '_>,
    ctx: &StepCtx<'_>,
    step: &StepName,
    path: &str,
    acc: &mut NeedAcc<'_>,
) {
    if acc.bounded.contains(step) {
        acc.linked
            .extend(ctx.proto.step_by_name(step).and_then(StepSpec::bound_key));
    } else {
        let message = format!("bound-reached step {step} has no bound");
        v.unknown(&format!("{path}.step"), message);
    }
}

fn verify_parent_need(
    v: &mut Verifier<'_, '_>,
    (ctx, pname): (&StepCtx<'_>, &ProtocolName),
    need: &ParentNeed,
    np: &str,
) {
    let cf = need.child_field().as_str();
    if ctx.data.is_some_and(|df| !df.contains_key(cf)) {
        v.unknown(
            &format!("{np}.childField"),
            format!("unknown child field {cf:?}"),
        );
    }
    let cases = v.cases;
    let parents: Vec<_> = (cases.protocols().iter())
        .filter(|(_, p)| p.children.contains(pname))
        .collect();
    if parents.is_empty() {
        v.unknown(
            np,
            format!("parent need requires a protocol that opens {pname} as a child"),
        );
    }
    let pf = need.parent_field().as_str();
    for (parent, pp) in parents {
        if v.struct_fields(&pp.data_schema)
            .is_some_and(|fields| !fields.contains_key(pf))
        {
            let path = format!("{np}.parentField");
            v.unknown(&path, format!("unknown parent field {pf:?} on {parent}"));
        }
    }
}

fn verify_check_need(
    v: &mut Verifier<'_, '_>,
    ctx: &StepCtx<'_>,
    (check, args): (&CheckId, &ArgMap),
    (path, pos): (&str, NeedPos),
) {
    match v.cases.checks().get(check) {
        None => v.unknown(&format!("{path}.check"), format!("unknown check {check}")),
        Some(decl) if decl.advisory && pos == NeedPos::InsideAny => v.viol(
            &format!("{path}.check"),
            format!("advisory check {check} cannot appear inside any"),
        ),
        Some(_) => {}
    }
    for (k, a) in args {
        v.verify_check_arg(ctx, a, &format!("{path}.args.{k}"));
    }
}

fn verify_message_need(
    message_kind: &MessageKindName,
    from_roles: &[RoleName],
    path: &str,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) {
    if !cases.messages().contains_key(message_kind) {
        problems.push(SpecProblem::new(
            &format!("{path}.messageKind"),
            format!("unknown message {message_kind}"),
            SpecProblemKind::UnknownReference,
        ));
    }
    for (i, r) in from_roles.iter().enumerate() {
        check_role_exists(cases, r, &format!("{path}.fromRoles[{i}]"), problems);
    }
}

fn verify_auth_target(
    target: &AuthorizationTarget,
    path: &str,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) {
    match target {
        AuthorizationTarget::Fixed(c) if !cases.classes().contains_key(c) => {
            problems.push(SpecProblem::new(
                &format!("{path}.class"),
                format!("unknown class {c}"),
                SpecProblemKind::UnknownReference,
            ));
        }
        AuthorizationTarget::FromCaseField {
            allowed_classes, ..
        } => {
            for (i, c) in allowed_classes.iter().enumerate() {
                if !cases.classes().contains_key(c) {
                    problems.push(SpecProblem::new(
                        &format!("{path}.allowedClasses[{i}]"),
                        format!("unknown class {c}"),
                        SpecProblemKind::UnknownReference,
                    ));
                }
            }
        }
        AuthorizationTarget::Fixed(_) => {}
    }
}

type ChildrenNeedRef<'a> = (
    Option<&'a ProtocolName>,
    &'a ChildrenCondition,
    Option<&'a ChildFilter>,
);

fn verify_children(
    v: &mut Verifier<'_, '_>,
    ctx: &StepCtx<'_>,
    (p, c, filter): ChildrenNeedRef<'_>,
    np: &str,
) {
    v.verify_replacements(ctx, c, np);
    if let Some(f) = filter {
        verify_children_filter(v, ctx, p, f, np);
    }
    if let Some(p) = p {
        check_children_protocol_ref(p, c, np, v.cases, v.problems);
        if v.cases.protocols().contains_key(p) && !ctx.proto.children.contains(p) {
            v.unknown(&format!("{np}.protocol"), format!("{p} not in children"));
        }
        return;
    }
    verify_any_child_cond(v, ctx, c, &format!("{np}.state"));
}

fn verify_any_child_cond(
    v: &mut Verifier<'_, '_>,
    ctx: &StepCtx<'_>,
    c: &ChildrenCondition,
    sp: &str,
) {
    match c {
        ChildrenCondition::Ended => {}
        ChildrenCondition::State(st) => {
            if ctx.proto.children.is_empty() {
                v.unknown(sp, format!("state {st} requires children"));
            }
            for child in &ctx.proto.children {
                check_child_state(v, child, st, sp);
            }
        }
        ChildrenCondition::EndedIn(states, _) => {
            verify_any_child_finals(v, ctx, states, "ended-in", sp);
        }
        ChildrenCondition::AnyEndedIn(states) => {
            verify_any_child_finals(v, ctx, states, "any-ended-in", sp);
        }
    }
}

fn verify_any_child_finals(
    v: &mut Verifier<'_, '_>,
    ctx: &StepCtx<'_>,
    states: &[FinalStateName],
    label: &str,
    sp: &str,
) {
    if ctx.proto.children.is_empty() {
        for fs in states {
            v.unknown(sp, format!("{label} state {fs} requires children"));
        }
    }
    for child in &ctx.proto.children {
        for fs in states {
            check_child_final(v, child, fs.as_state(), sp);
        }
    }
}

fn check_child_state(v: &mut Verifier<'_, '_>, child: &ProtocolName, st: &StateName, sp: &str) {
    if v.cases
        .protocols()
        .get(child)
        .is_some_and(|cp| !cp.states.contains(st))
    {
        v.unknown(sp, format!("unknown state {st} on {child}"));
    }
}

fn check_child_final(v: &mut Verifier<'_, '_>, child: &ProtocolName, st: &StateName, sp: &str) {
    let Some(cp) = v.cases.protocols().get(child) else {
        return;
    };
    if !cp.states.contains(st) {
        v.unknown(sp, format!("unknown state {st} on {child}"));
    } else if !cp.is_final(st) {
        v.viol(sp, format!("state {st} is not final on {child}"));
    }
}

fn verify_children_filter(
    v: &mut Verifier<'_, '_>,
    ctx: &StepCtx<'_>,
    p: Option<&ProtocolName>,
    f: &ChildFilter,
    np: &str,
) {
    let pf = f.parent_field().as_str();
    if ctx.data.is_some_and(|df| !df.contains_key(pf)) {
        v.unknown(
            &format!("{np}.where.parentField"),
            format!("unknown parent field {pf:?}"),
        );
    }
    let cf = f.child_field().as_str();
    let cp_path = format!("{np}.where.childField");
    if let Some(p) = p {
        if let Some(cp) = v.cases.protocols().get(p)
            && v.struct_fields(&cp.data_schema)
                .is_some_and(|fields| !fields.contains_key(cf))
        {
            v.unknown(&cp_path, format!("unknown child field {cf:?} on {p}"));
        }
        return;
    }
    if ctx.proto.children.is_empty() {
        v.unknown(&cp_path, "where filter requires children");
    }
    for child in &ctx.proto.children {
        if let Some(cp) = v.cases.protocols().get(child)
            && v.struct_fields(&cp.data_schema)
                .is_some_and(|fields| !fields.contains_key(cf))
        {
            v.unknown(&cp_path, format!("unknown child field {cf:?} on {child}"));
        }
    }
}

fn check_children_protocol_ref(
    p: &ProtocolName,
    condition: &ChildrenCondition,
    path: &str,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) {
    let Some(cp) = cases.protocols().get(p) else {
        problems.push(SpecProblem::new(
            &format!("{path}.protocol"),
            format!("unknown protocol {p}"),
            SpecProblemKind::UnknownReference,
        ));
        return;
    };
    match condition {
        ChildrenCondition::State(st) if !cp.states.contains(st) => {
            problems.push(SpecProblem::new(
                &format!("{path}.state"),
                format!("unknown state {st} on protocol {p}"),
                SpecProblemKind::UnknownReference,
            ));
        }
        ChildrenCondition::EndedIn(states, _) | ChildrenCondition::AnyEndedIn(states) => {
            check_protocol_final_states(p, cp, states, path, problems);
        }
        ChildrenCondition::Ended | ChildrenCondition::State(_) => {}
    }
}

fn check_protocol_final_states(
    p: &ProtocolName,
    cp: &ProtocolSpec,
    states: &[FinalStateName],
    path: &str,
    problems: &mut Vec<SpecProblem>,
) {
    for (i, fs) in states.iter().enumerate() {
        let sp = if states.len() == 1 {
            format!("{path}.state")
        } else {
            format!("{path}.states[{i}]")
        };
        if !cp.states.contains(fs.as_state()) {
            problems.push(SpecProblem::new(
                &sp,
                format!("unknown state {fs} on protocol {p}"),
                SpecProblemKind::UnknownReference,
            ));
        } else if !cp.is_final(fs.as_state()) {
            problems.push(SpecProblem::new(
                &sp,
                format!("state {fs} is not final on protocol {p}"),
                SpecProblemKind::SchemaViolation,
            ));
        }
    }
}

fn verify_effect(
    v: &mut Verifier<'_, '_>,
    ctx: &StepCtx<'_>,
    index: usize,
    eff: &EffectSpec,
    p: &str,
) {
    match eff {
        EffectSpec::RecordData {
            mode,
            target_field,
            source,
        } => v.verify_record(ctx, (*mode, target_field), source, p),
        EffectSpec::OpenChild {
            protocol,
            under,
            for_role,
            seat_scope_from_field,
            data_map,
        } => {
            check_role_exists(v.cases, for_role, &format!("{p}.forRole"), v.problems);
            v.verify_child(
                ctx,
                (protocol, under.as_ref(), seat_scope_from_field.as_deref()),
                data_map,
                p,
            );
        }
        EffectSpec::EmitMessage {
            message_kind,
            to_role,
            payload_map,
        } => {
            check_role_exists(v.cases, to_role, &format!("{p}.toRole"), v.problems);
            v.verify_emit(ctx, message_kind, payload_map, p);
        }
        EffectSpec::CallAction { action, args } => {
            if !v.cases.actions().contains_key(action) {
                v.unknown(&format!("{p}.action"), format!("unknown action {action}"));
            }
            v.verify_args(ctx, args, &format!("{p}.args"));
        }
        EffectSpec::CancelChildren { reason } => {
            v.verify_cancel_children(ctx, index, reason, p);
        }
    }
}

fn bfs_reach<'a>(
    seeds: impl IntoIterator<Item = &'a StateName>,
    adj: &BTreeMap<&'a StateName, Vec<&'a StateName>>,
) -> BTreeSet<&'a StateName> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for s in seeds {
        if visited.insert(s) {
            queue.push_back(s);
        }
    }
    while let Some(node) = queue.pop_front() {
        for next in adj.get(node).into_iter().flatten() {
            if visited.insert(*next) {
                queue.push_back(*next);
            }
        }
    }
    visited
}

fn verify_protocol_reachability(
    proto: &ProtocolSpec,
    ppath: &str,
    problems: &mut Vec<SpecProblem>,
) {
    let state_set: BTreeSet<&StateName> = proto.states.iter().collect();
    let mut fwd: BTreeMap<&StateName, Vec<&StateName>> = BTreeMap::new();
    let mut rev: BTreeMap<&StateName, Vec<&StateName>> = BTreeMap::new();
    for step in &proto.steps {
        if state_set.contains(&step.from) && state_set.contains(&step.to) {
            fwd.entry(&step.from).or_default().push(&step.to);
            rev.entry(&step.to).or_default().push(&step.from);
        }
    }
    let start_seed = state_set.contains(&proto.start).then_some(&proto.start);
    let forward = bfs_reach(start_seed, &fwd);
    let final_seeds = proto.final_states.iter().filter(|s| state_set.contains(*s));
    let reverse = bfs_reach(final_seeds, &rev);
    for (idx, state) in proto.states.iter().enumerate() {
        if proto.is_final(state) {
            continue;
        }
        let spath = format!("{ppath}.states[{idx}]");
        if !forward.contains(state) {
            problems.push(SpecProblem::new(
                &spath,
                format!(
                    "non-final state {state} is unreachable from start {}",
                    proto.start
                ),
                SpecProblemKind::InvalidGraph,
            ));
        }
        if !reverse.contains(state) {
            problems.push(SpecProblem::new(
                &spath,
                format!("non-final state {state} cannot reach any final state"),
                SpecProblemKind::InvalidGraph,
            ));
        }
    }
}

fn verify_protocol_graph(proto: &ProtocolSpec, ppath: &str, problems: &mut Vec<SpecProblem>) {
    verify_protocol_reachability(proto, ppath, problems);
    let mut indeg: BTreeMap<&StateName, usize> = proto.states.iter().map(|s| (s, 0)).collect();
    let mut adj: BTreeMap<&StateName, Vec<&StateName>> = BTreeMap::new();
    for step in &proto.steps {
        if step.bound.is_none() {
            adj.entry(&step.from).or_default().push(&step.to);
            if let Some(d) = indeg.get_mut(&step.to) {
                *d = d.saturating_add(1);
            }
        }
    }
    let mut queue: VecDeque<&StateName> = indeg
        .iter()
        .filter_map(|(s, d)| (*d == 0).then_some(*s))
        .collect();
    let mut visited = 0_usize;
    while let Some(node) = queue.pop_front() {
        visited = visited.saturating_add(1);
        for next in adj.get(node).into_iter().flatten() {
            let Some(d) = indeg.get_mut(next) else {
                continue;
            };
            *d = d.saturating_sub(1);
            if *d == 0 {
                queue.push_back(next);
            }
        }
    }
    if visited != proto.states.len() {
        problems.push(SpecProblem::new(
            &format!("{ppath}.steps"),
            "protocol contains a directed cycle without a bound",
            SpecProblemKind::UnboundedCycle,
        ));
    }
}

fn collect_pinned(proto: &ProtocolSpec) -> PinnedClassMap<'_> {
    fn walk<'a>(needs: &'a [NeedSpec], out: &mut PinnedClassMap<'a>) {
        for need in needs {
            if let NeedSpec::Authorization(AuthorizationTarget::FromCaseField {
                field,
                allowed_classes,
            }) = need
            {
                out.entry(field.as_str())
                    .or_default()
                    .extend(allowed_classes);
            } else if let NeedSpec::Any { of } = need {
                walk(of, out);
            }
        }
    }
    let mut out = PinnedClassMap::new();
    for s in &proto.steps {
        walk(&s.needs, &mut out);
    }
    out
}
