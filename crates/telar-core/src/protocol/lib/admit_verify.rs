use super::ids::{MessageKindName, ProtocolName, RoleName, SchemaName, StateName, StepName};
use super::schema::{TypeSchema, find_schema_ref_issues};
use super::spec::{
    AuthorizationTarget, CasesSpec, ChildrenCondition, EffectSpec, MessageDecl, NeedSpec,
    ProtocolSpec, RosterSpec, SpecProblem, SpecProblemKind, StepBound, StepSpec,
};
use super::template::ParsedTemplate;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) fn verify_semantics(
    cases: &mut CasesSpec,
    roster: &RosterSpec,
    problems: &mut Vec<SpecProblem>,
) {
    for err in find_schema_ref_issues(cases.schemas()) {
        problems.push(SpecProblem::new(
            &err.path,
            err.message,
            SpecProblemKind::UnknownReference,
        ));
    }
    if !cases.classes().contains_key(cases.governed_by()) {
        problems.push(SpecProblem::new(
            "governedBy",
            format!("unknown class {}", cases.governed_by()),
            SpecProblemKind::UnknownReference,
        ));
    }
    if !cases.protocols().contains_key(cases.root()) {
        problems.push(SpecProblem::new(
            "root",
            format!("unknown root protocol {}", cases.root()),
            SpecProblemKind::UnknownReference,
        ));
    }
    verify_classes_and_checks(cases, problems);
    let templates = verify_actions_and_messages(cases, problems);
    for (pname, proto) in cases.protocols() {
        verify_protocol(pname, proto, cases, problems);
    }
    for role in roster.seating.keys() {
        check_role_exists(cases, role, &format!("roster.seating.{role}"), problems);
    }
    if problems.is_empty() {
        cases.set_parsed_templates(templates);
    }
}

fn verify_classes_and_checks(cases: &CasesSpec, problems: &mut Vec<SpecProblem>) {
    for (cname, c) in cases.classes() {
        for (i, r) in c.authorized_roles.iter().enumerate() {
            check_role_exists(
                cases,
                r,
                &format!("classes.{cname}.authorizedRoles[{i}]"),
                problems,
            );
        }
        for (i, d) in c.delegated_when_away.iter().enumerate() {
            check_role_exists(
                cases,
                &d.role,
                &format!("classes.{cname}.delegatedWhenAway[{i}].role"),
                problems,
            );
            check_role_exists(
                cases,
                &d.for_role,
                &format!("classes.{cname}.delegatedWhenAway[{i}].forRole"),
                problems,
            );
        }
        for (i, chk) in c.requires.iter().enumerate() {
            if !cases.checks().contains_key(chk) {
                problems.push(SpecProblem::new(
                    &format!("classes.{cname}.requires[{i}]"),
                    format!("unknown check {chk}"),
                    SpecProblemKind::UnknownReference,
                ));
            }
        }
    }
    for (cid, chk) in cases.checks() {
        check_schema_exists(
            cases,
            &chk.input_schema,
            &format!("checks.{cid}.input"),
            problems,
        );
    }
}

fn verify_actions_and_messages(
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) -> BTreeMap<MessageKindName, ParsedTemplate> {
    for (aid, act) in cases.actions() {
        check_schema_exists(
            cases,
            &act.input_schema,
            &format!("actions.{aid}.input"),
            problems,
        );
        check_schema_exists(
            cases,
            &act.output_schema,
            &format!("actions.{aid}.output"),
            problems,
        );
        if let Some(c) = &act.class
            && !cases.classes().contains_key(c)
        {
            problems.push(SpecProblem::new(
                &format!("actions.{aid}.class"),
                format!("unknown class {c}"),
                SpecProblemKind::UnknownReference,
            ));
        }
        for (field, target) in [("revert", &act.revert), ("release", &act.release)] {
            if let Some(id) = target
                && !cases.actions().contains_key(id)
            {
                problems.push(SpecProblem::new(
                    &format!("actions.{aid}.{field}"),
                    format!("unknown action {id}"),
                    SpecProblemKind::UnknownReference,
                ));
            }
        }
    }
    let mut out = BTreeMap::new();
    for (mid, msg) in cases.messages() {
        check_schema_exists(
            cases,
            &msg.payload_schema,
            &format!("messages.{mid}.payload"),
            problems,
        );
        if let Some(p) = compile_message_template(mid, msg, cases.schemas(), problems) {
            out.insert(mid.clone(), p);
        }
    }
    out
}

fn compile_message_template(
    mid: &MessageKindName,
    msg: &MessageDecl,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    problems: &mut Vec<SpecProblem>,
) -> Option<ParsedTemplate> {
    let mut cur = schemas.get(&msg.payload_schema)?;
    let mut seen = BTreeSet::new();
    while let TypeSchema::Ref(name) = cur {
        if !seen.insert(name) {
            return None;
        }
        cur = schemas.get(name)?;
    }
    let TypeSchema::Struct { fields, .. } = cur else {
        problems.push(SpecProblem::new(
            &format!("messages.{mid}.payload"),
            "message payload must be struct",
            SpecProblemKind::SchemaViolation,
        ));
        return None;
    };
    match ParsedTemplate::parse(&msg.template, fields) {
        Ok(parsed) => Some(parsed),
        Err(err) => {
            problems.push(SpecProblem::new(
                &format!("messages.{mid}.template"),
                err,
                SpecProblemKind::SchemaViolation,
            ));
            None
        }
    }
}

fn verify_protocol(
    pname: &ProtocolName,
    proto: &ProtocolSpec,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) {
    let ppath = format!("protocols.{pname}");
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
    check_schema_exists(
        cases,
        &proto.data_schema,
        &format!("{ppath}.data"),
        problems,
    );
    if let Some(od) = &proto.open_data {
        check_schema_exists(cases, od, &format!("{ppath}.openData"), problems);
    }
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
    verify_protocol_steps(proto, &ppath, cases, problems);
    verify_protocol_graph(proto, &ppath, problems);
}

fn verify_protocol_steps(
    proto: &ProtocolSpec,
    ppath: &str,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) {
    let mut seen = BTreeSet::new();
    let bounded: BTreeSet<&StepName> = proto
        .steps
        .iter()
        .filter(|s| s.bound.is_some())
        .map(|s| &s.name)
        .collect();
    for (idx, step) in proto.steps.iter().enumerate() {
        let spath = format!("{ppath}.steps[{idx}]");
        verify_step_endpoints(proto, step, &spath, &mut seen, problems);
        match &step.bound {
            Some(StepBound::Inline(bound)) => {
                check_role_exists(
                    cases,
                    &bound.on_limit,
                    &format!("{spath}.bound.onLimit"),
                    problems,
                );
            }
            Some(StepBound::Shared(name)) if !proto.bounds.contains_key(name) => {
                problems.push(SpecProblem::new(
                    &format!("{spath}.bound.ref"),
                    format!("unknown shared bound {name}"),
                    SpecProblemKind::UnknownReference,
                ));
            }
            Some(StepBound::Shared(_)) | None => {}
        }
        for (ni, need) in step.needs.iter().enumerate() {
            verify_need(
                need,
                &format!("{spath}.needs[{ni}]"),
                &bounded,
                cases,
                problems,
            );
        }
        for (ei, eff) in step.then.iter().enumerate() {
            verify_effect(eff, &format!("{spath}.then[{ei}]"), cases, problems);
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
    need: &NeedSpec,
    path: &str,
    bounded: &BTreeSet<&StepName>,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) {
    match need {
        NeedSpec::Check { check, .. } if !cases.checks().contains_key(check) => {
            problems.push(SpecProblem::new(
                &format!("{path}.check"),
                format!("unknown check {check}"),
                SpecProblemKind::UnknownReference,
            ));
        }
        NeedSpec::Any { of } => {
            for (i, sub) in of.iter().enumerate() {
                verify_need(sub, &format!("{path}.of[{i}]"), bounded, cases, problems);
            }
        }
        NeedSpec::Answer { roles, shape, .. } => {
            for (i, r) in roles.iter().enumerate() {
                check_role_exists(cases, r, &format!("{path}.roles[{i}]"), problems);
            }
            check_schema_exists(cases, shape, &format!("{path}.shape"), problems);
        }
        NeedSpec::Authorization(target) => verify_auth_target(target, path, cases, problems),
        NeedSpec::Children {
            protocol: Some(p),
            condition,
            ..
        } => check_children_protocol_ref(p, condition, path, cases, problems),
        NeedSpec::Message {
            message_kind,
            from_roles,
        } => verify_message_need(message_kind, from_roles, path, cases, problems),
        NeedSpec::BoundReached { step } if !bounded.contains(step) => {
            problems.push(SpecProblem::new(
                &format!("{path}.step"),
                format!("bound-reached step {step} has no bound"),
                SpecProblemKind::UnknownReference,
            ));
        }
        NeedSpec::Check { .. }
        | NeedSpec::Children { protocol: None, .. }
        | NeedSpec::BoundReached { .. } => {}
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
    if let ChildrenCondition::State(st) = condition
        && !cp.states.contains(st)
    {
        problems.push(SpecProblem::new(
            &format!("{path}.state"),
            format!("unknown state {st} on protocol {p}"),
            SpecProblemKind::UnknownReference,
        ));
    }
}

fn verify_effect(eff: &EffectSpec, path: &str, cases: &CasesSpec, problems: &mut Vec<SpecProblem>) {
    match eff {
        EffectSpec::RecordData { .. } => {}
        EffectSpec::OpenChild {
            protocol, for_role, ..
        } => {
            if !cases.protocols().contains_key(protocol) {
                problems.push(SpecProblem::new(
                    &format!("{path}.protocol"),
                    format!("unknown protocol {protocol}"),
                    SpecProblemKind::UnknownReference,
                ));
            }
            check_role_exists(cases, for_role, &format!("{path}.forRole"), problems);
        }
        EffectSpec::EmitMessage {
            message_kind,
            to_role,
            ..
        } => {
            if !cases.messages().contains_key(message_kind) {
                problems.push(SpecProblem::new(
                    &format!("{path}.messageKind"),
                    format!("unknown message {message_kind}"),
                    SpecProblemKind::UnknownReference,
                ));
            }
            check_role_exists(cases, to_role, &format!("{path}.toRole"), problems);
        }
        EffectSpec::CallAction { action, .. } => {
            if !cases.actions().contains_key(action) {
                problems.push(SpecProblem::new(
                    &format!("{path}.action"),
                    format!("unknown action {action}"),
                    SpecProblemKind::UnknownReference,
                ));
            }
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

fn check_role_exists(
    cases: &CasesSpec,
    role: &RoleName,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) {
    if !cases.roles().contains_key(role) {
        problems.push(SpecProblem::new(
            path,
            format!("unknown role {role}"),
            SpecProblemKind::UnknownReference,
        ));
    }
}

fn check_schema_exists(
    cases: &CasesSpec,
    schema: &SchemaName,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) {
    if !cases.schemas().contains_key(schema) {
        problems.push(SpecProblem::new(
            path,
            format!("unknown schema {schema}"),
            SpecProblemKind::UnknownReference,
        ));
    }
}
