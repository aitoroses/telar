use super::admit_computed::{verify_digest_of, verify_seat_label};
use super::ids::{
    CheckId, ClassName, FieldName, MessageKindName, ProtocolName, RoleName, SchemaName, StateName,
    StepName,
};
use super::jcs::ExactJson;
use super::schema::{
    FieldSchema, TypeSchema, TypeSchemaKind, ValidatorRegistry, find_schema_ref_issues,
    validate_value,
};
use super::spec::{
    AdmittedRoleAnswerShape, ArgValue, AuthorizationTarget, BoundKey, CasesSpec, ChildFilter,
    ChildrenCondition, EffectSpec, EngineManagedFieldPolicy, ManagedFieldSource, MessageDecl,
    NeedSpec, ProtocolAdmission, ProtocolSpec, RecordDataSource, RecordMode, RoleAnswerShapeMap,
    RosterSpec, SpecProblem, SpecProblemKind, StepBound, StepSpec,
};
use super::template::ParsedTemplate;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const CASE_REF_BRAND: &str = "CaseRef";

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
    if cases
        .schemas()
        .keys()
        .any(|s| s.as_str() == "bound-resolution")
    {
        problems.push(SpecProblem::new(
            "schemas.bound-resolution",
            "schema \"bound-resolution\" is reserved",
            SpecProblemKind::SchemaViolation,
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
    super::admit_acks::verify_acks(cases, problems);
    super::admit_acks::add_miss_children(cases);
    let templates = verify_actions_and_messages(cases, problems);
    let mut admitted = BTreeMap::new();
    for (pname, proto) in cases.protocols() {
        admitted.insert(
            pname.clone(),
            verify_protocol(pname, proto, cases, problems),
        );
    }
    verify_roster(cases, roster, problems);
    super::admit_guides::verify_and_compile_guides(cases, problems);
    if problems.is_empty() {
        cases.set_parsed_templates(templates);
        cases.set_protocol_admission(admitted);
    }
}

pub(super) fn verify_new_installation_rules(cases: &CasesSpec, problems: &mut Vec<SpecProblem>) {
    super::admit_acks::verify_new_installation_acks(cases, problems);
    verify_new_installation_authorizations(cases, problems);
    for (pname, proto) in cases.protocols() {
        for (ri, remedy) in proto.steps.iter().enumerate() {
            let mut found = Vec::new();
            let path = format!("protocols.{pname}.steps[{ri}].needs");
            collect_bound_reached(&remedy.needs, &path, &mut found);
            problems.extend(found.into_iter().filter_map(|(target, path)| {
                let message = remedy_problem(proto, remedy, target)?;
                Some(SpecProblem::new(
                    &path,
                    message,
                    SpecProblemKind::SchemaViolation,
                ))
            }));
        }
    }
}

fn verify_new_installation_authorizations(cases: &CasesSpec, problems: &mut Vec<SpecProblem>) {
    for (pname, proto) in cases.protocols() {
        for (si, step) in proto.steps.iter().enumerate() {
            let Some(answer_roles) = step_answer_roles(&step.needs) else {
                continue;
            };
            let mut auths = Vec::new();
            let path = format!("protocols.{pname}.steps[{si}].needs");
            collect_auth_targets(&step.needs, &path, &mut auths);
            for (target, npath) in auths {
                check_step_auth_payable(
                    cases,
                    (&step.name, &answer_roles),
                    (target, &npath),
                    problems,
                );
            }
        }
    }
}

fn check_step_auth_payable(
    cases: &CasesSpec,
    (step, answer_roles): (&StepName, &BTreeSet<&RoleName>),
    (target, npath): (&AuthorizationTarget, &str),
    problems: &mut Vec<SpecProblem>,
) {
    let classes: Vec<(&ClassName, String)> = match target {
        AuthorizationTarget::Fixed(class) => vec![(class, format!("{npath}.class"))],
        AuthorizationTarget::FromCaseField {
            allowed_classes, ..
        } => allowed_classes
            .iter()
            .enumerate()
            .map(|(i, class)| (class, format!("{npath}.allowedClasses[{i}]")))
            .collect(),
    };
    for (class, cpath) in classes {
        let Some(decl) = cases.classes().get(class) else {
            continue;
        };
        if !answer_roles
            .iter()
            .any(|role| decl.role_authority(role, |_| false).is_some())
        {
            problems.push(SpecProblem::new(
                &cpath,
                format!(
                    "{}: step {step} cannot satisfy authorization class {class} from its answer roles",
                    SpecProblemKind::UnpayableAuthorization.code(),
                ),
                SpecProblemKind::UnpayableAuthorization,
            ));
        }
    }
}

enum RoleConstraint<'a> {
    Unrestricted,
    Only(BTreeSet<&'a RoleName>),
}

impl RoleConstraint<'_> {
    fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unrestricted, Self::Unrestricted | Self::Only(_))
            | (Self::Only(_), Self::Unrestricted) => Self::Unrestricted,
            (Self::Only(mut a), Self::Only(b)) => {
                a.extend(b);
                Self::Only(a)
            }
        }
    }

    fn intersect(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unrestricted, Self::Unrestricted) => Self::Unrestricted,
            (Self::Unrestricted, Self::Only(roles)) | (Self::Only(roles), Self::Unrestricted) => {
                Self::Only(roles)
            }
            (Self::Only(a), Self::Only(b)) => Self::Only(a.intersection(&b).copied().collect()),
        }
    }
}

struct NeedAnswerInfo<'a> {
    constraint: RoleConstraint<'a>,
    declared: BTreeSet<&'a RoleName>,
    has_answer: bool,
}

fn step_answer_roles(needs: &[NeedSpec]) -> Option<BTreeSet<&RoleName>> {
    let mut constraint = RoleConstraint::Unrestricted;
    let mut declared = BTreeSet::new();
    let mut has_answer = false;
    for need in needs {
        let info = need_answer_info(need);
        has_answer |= info.has_answer;
        declared.extend(info.declared);
        constraint = constraint.intersect(info.constraint);
    }
    if !has_answer {
        return None;
    }
    Some(match constraint {
        RoleConstraint::Unrestricted => declared,
        RoleConstraint::Only(roles) => roles,
    })
}

fn need_answer_info(need: &NeedSpec) -> NeedAnswerInfo<'_> {
    match need {
        NeedSpec::Answer { roles, .. } => {
            let set: BTreeSet<&RoleName> = roles.iter().collect();
            NeedAnswerInfo {
                constraint: RoleConstraint::Only(set.clone()),
                declared: set,
                has_answer: true,
            }
        }
        NeedSpec::Any { of } => {
            let mut constraint = RoleConstraint::Only(BTreeSet::new());
            let mut declared = BTreeSet::new();
            let mut has_answer = false;
            for sub in of {
                let info = need_answer_info(sub);
                has_answer |= info.has_answer;
                declared.extend(info.declared);
                constraint = constraint.union(info.constraint);
            }
            NeedAnswerInfo {
                constraint,
                declared,
                has_answer,
            }
        }
        NeedSpec::Check { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. } => NeedAnswerInfo {
            constraint: RoleConstraint::Unrestricted,
            declared: BTreeSet::new(),
            has_answer: false,
        },
    }
}

fn collect_auth_targets<'a>(
    needs: &'a [NeedSpec],
    path: &str,
    out: &mut Vec<(&'a AuthorizationTarget, String)>,
) {
    for (ni, need) in needs.iter().enumerate() {
        match need {
            NeedSpec::Authorization(target) => out.push((target, format!("{path}[{ni}]"))),
            NeedSpec::Any { of } => collect_auth_targets(of, &format!("{path}[{ni}].of"), out),
            NeedSpec::Check { .. }
            | NeedSpec::Answer { .. }
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

fn remedy_problem(proto: &ProtocolSpec, remedy: &StepSpec, target: &StepName) -> Option<String> {
    let (key, bspec) = proto
        .step_by_name(target)
        .and_then(|s| proto.resolve_bound(s))?;
    if remedy.bound_key() == Some(key) {
        return Some(format!(
            "bound-reached step must not spend the bound of {target} it resolves"
        ));
    }
    let on_limit = &bspec.on_limit;
    let payable = remedy
        .answer_needs()
        .iter()
        .any(|(r, _, _)| r.contains(on_limit));
    (!payable).then(|| format!("bound-reached step must be payable by onLimit role {on_limit}"))
}

fn collect_bound_reached<'a>(
    needs: &'a [NeedSpec],
    path: &str,
    out: &mut Vec<(&'a StepName, String)>,
) {
    for (ni, need) in needs.iter().enumerate() {
        match need {
            NeedSpec::BoundReached { step } => out.push((step, format!("{path}[{ni}]"))),
            NeedSpec::Any { of } => collect_bound_reached(of, &format!("{path}[{ni}].of"), out),
            NeedSpec::Check { .. }
            | NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Message { .. } => {}
        }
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
        if let Some(obs) = &chk.observe {
            verify_check_observe_params(
                cases,
                &chk.input_schema,
                &obs.params,
                &format!("checks.{cid}.observe.params"),
                problems,
            );
        }
    }
}

fn verify_check_observe_params(
    cases: &CasesSpec,
    input_schema: &SchemaName,
    params: &BTreeMap<String, ExactJson>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) {
    let fields = resolve_struct_fields(cases.schemas(), input_schema);
    for (key, val) in params {
        verify_observe_value(val, fields.as_ref(), &format!("{path}.{key}"), problems);
    }
}

fn resolve_struct_fields(
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    name: &SchemaName,
) -> Option<BTreeSet<String>> {
    let mut cur = schemas.get(name)?;
    let mut seen = BTreeSet::new();
    while let TypeSchemaKind::Ref(next) = &cur.kind {
        if !seen.insert(next) {
            return None;
        }
        cur = schemas.get(next)?;
    }
    match &cur.kind {
        TypeSchemaKind::Struct { fields, .. } => Some(fields.keys().cloned().collect()),
        TypeSchemaKind::String { .. }
        | TypeSchemaKind::Number { .. }
        | TypeSchemaKind::Boolean { .. }
        | TypeSchemaKind::Literal(_)
        | TypeSchemaKind::Enum { .. }
        | TypeSchemaKind::Array { .. }
        | TypeSchemaKind::Union { .. }
        | TypeSchemaKind::Ref(_) => None,
    }
}

fn verify_observe_value(
    value: &ExactJson,
    fields: Option<&BTreeSet<String>>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) {
    match value {
        ExactJson::Object(map) => {
            if let Some(target) = map.get("$check").and_then(ExactJson::as_str) {
                if let Some(allowed) = fields
                    && !allowed.contains(target)
                {
                    problems.push(SpecProblem::new(
                        &format!("{path}.$check"),
                        format!("unknown check input field {target}"),
                        SpecProblemKind::UnknownReference,
                    ));
                }
                return;
            }
            for (key, val) in map {
                verify_observe_value(val, fields, &format!("{path}.{key}"), problems);
            }
        }
        ExactJson::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                verify_observe_value(item, fields, &format!("{path}[{idx}]"), problems);
            }
        }
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::String(_) => {}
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
    while let TypeSchemaKind::Ref(name) = &cur.kind {
        if !seen.insert(name) {
            return None;
        }
        cur = schemas.get(name)?;
    }
    let TypeSchemaKind::Struct { fields, .. } = &cur.kind else {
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
    let shapes = verify_protocol_steps(proto, &ppath, cases, problems);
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
    bounded: &'a BTreeSet<&'a StepName>,
    shapes: &'a mut RoleAccMap,
    linked: &'a mut BTreeSet<BoundKey>,
}

fn verify_protocol_steps(
    proto: &ProtocolSpec,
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
        let ctx = StepCtx::new(proto, data, &pinned, step);
        let mut v = Verifier::new(cases, problems);
        v.verify_step_bound(&ctx, step.bound.as_ref(), &spath);
        let mut acc = NeedAcc {
            bounded: &bounded,
            shapes: &mut shapes,
            linked: &mut linked,
        };
        for (ni, need) in step.needs.iter().enumerate() {
            verify_need(
                &mut v,
                &ctx,
                need,
                &format!("{spath}.needs[{ni}]"),
                &mut acc,
            );
        }
        for (ei, eff) in step.then.iter().enumerate() {
            verify_effect(&mut v, &ctx, eff, &format!("{spath}.then[{ei}]"));
        }
    }
    (
        Verifier::new(cases, problems).finalize_shapes(shapes),
        linked,
    )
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
    path: &str,
    acc: &mut NeedAcc<'_>,
) {
    match need {
        NeedSpec::Check { check, args } => verify_check_need(v, ctx, (check, args), path),
        NeedSpec::Any { of } => {
            for (i, sub) in of.iter().enumerate() {
                verify_need(v, ctx, sub, &format!("{path}.of[{i}]"), acc);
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
        } => v.verify_children(ctx, (protocol.as_ref(), condition, filter.as_ref()), path),
        NeedSpec::Message {
            message_kind,
            from_roles,
        } => verify_message_need(message_kind, from_roles, path, v.cases, v.problems),
        NeedSpec::BoundReached { step } if !acc.bounded.contains(step) => {
            v.unknown(
                &format!("{path}.step"),
                format!("bound-reached step {step} has no bound"),
            );
        }
        NeedSpec::BoundReached { step } => {
            acc.linked
                .extend(ctx.proto.step_by_name(step).and_then(StepSpec::bound_key));
        }
        NeedSpec::CasesEnded { field } => v.verify_cases_ended(ctx, field, path),
    }
}

fn verify_check_need(
    v: &mut Verifier<'_, '_>,
    ctx: &StepCtx<'_>,
    (check, args): (&CheckId, &ArgMap),
    path: &str,
) {
    if !v.cases.checks().contains_key(check) {
        v.unknown(&format!("{path}.check"), format!("unknown check {check}"));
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
        ChildrenCondition::EndedIn(fs) if !cp.states.contains(fs.as_state()) => {
            problems.push(SpecProblem::new(
                &format!("{path}.state"),
                format!("unknown state {fs} on protocol {p}"),
                SpecProblemKind::UnknownReference,
            ));
        }
        ChildrenCondition::EndedIn(fs) if !cp.is_final(fs.as_state()) => {
            problems.push(SpecProblem::new(
                &format!("{path}.state"),
                format!("state {fs} is not final on protocol {p}"),
                SpecProblemKind::SchemaViolation,
            ));
        }
        ChildrenCondition::Ended | ChildrenCondition::State(_) | ChildrenCondition::EndedIn(_) => {}
    }
}

fn verify_effect(v: &mut Verifier<'_, '_>, ctx: &StepCtx<'_>, eff: &EffectSpec, p: &str) {
    match eff {
        EffectSpec::RecordData {
            mode,
            target_field,
            source,
        } => v.verify_record(ctx, (*mode, target_field), source, p),
        EffectSpec::OpenChild {
            protocol,
            for_role,
            seat_scope_from_field,
            data_map,
        } => {
            check_role_exists(v.cases, for_role, &format!("{p}.forRole"), v.problems);
            v.verify_child(
                ctx,
                (protocol, seat_scope_from_field.as_deref()),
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

fn verify_roster(cases: &CasesSpec, roster: &RosterSpec, problems: &mut Vec<SpecProblem>) {
    for role in roster.seating.keys() {
        check_role_exists(cases, role, &format!("roster.seating.{role}"), problems);
    }
    problems.extend(super::admit_bindings::verify_bindings(
        cases,
        &roster.bindings,
    ));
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

type AnsRef<'a> = (&'a SchemaName, Option<&'a [String]>);
pub(super) type FieldMap = BTreeMap<String, FieldSchema>;
type ArgMap = BTreeMap<String, ArgValue>;
type RoleAccMap = BTreeMap<(StateName, RoleName), RoleShapeAcc>;
type PinnedClassMap<'a> = BTreeMap<&'a str, BTreeSet<&'a ClassName>>;
type AnsParts<'a> = (&'a [RoleName], &'a SchemaName, Option<&'a [String]>);
type ChildrenNeedRef<'a> = (
    Option<&'a ProtocolName>,
    &'a ChildrenCondition,
    Option<&'a ChildFilter>,
);

#[derive(Clone, Copy)]
enum StrKind {
    Strict,
    OrEnum,
}

struct RoleShapeAcc {
    shape: SchemaName,
    variant_steps: BTreeMap<String, StepName>,
    catch_all: Option<StepName>,
}

struct StepCtx<'a> {
    proto: &'a ProtocolSpec,
    data: Option<&'a FieldMap>,
    pinned: &'a PinnedClassMap<'a>,
    answer: Option<AnsRef<'a>>,
    step_name: &'a StepName,
    step_from: &'a StateName,
}

impl<'a> StepCtx<'a> {
    fn new(
        p: &'a ProtocolSpec,
        d: Option<&'a FieldMap>,
        pin: &'a PinnedClassMap<'a>,
        s: &'a StepSpec,
    ) -> Self {
        let answer = s.needs.iter().find_map(|n| {
            if let NeedSpec::Answer {
                shape, variants, ..
            } = n
            {
                Some((shape, variants.as_deref()))
            } else {
                None
            }
        });
        Self {
            proto: p,
            data: d,
            pinned: pin,
            answer,
            step_name: &s.name,
            step_from: &s.from,
        }
    }
}

pub(super) struct Verifier<'a, 'b> {
    pub(super) cases: &'a CasesSpec,
    problems: &'b mut Vec<SpecProblem>,
}

impl<'a, 'b> Verifier<'a, 'b> {
    pub(super) const fn new(cases: &'a CasesSpec, problems: &'b mut Vec<SpecProblem>) -> Self {
        Self { cases, problems }
    }
    fn err(&mut self, p: &str, m: impl Into<String>, k: SpecProblemKind) {
        self.problems.push(SpecProblem::new(p, m, k));
    }
    pub(super) fn unknown(&mut self, p: &str, m: impl Into<String>) {
        self.err(p, m, SpecProblemKind::UnknownReference);
    }
    pub(super) fn viol(&mut self, p: &str, m: impl Into<String>) {
        self.err(p, m, SpecProblemKind::SchemaViolation);
    }
    fn ambig(&mut self, p: &str, m: impl Into<String>) {
        self.err(p, m, SpecProblemKind::AmbiguousRoleDebtShape);
    }
    fn resolve(&self, mut cur: &'a TypeSchema) -> Option<&'a TypeSchema> {
        let mut seen = BTreeSet::new();
        while let TypeSchemaKind::Ref(name) = &cur.kind {
            if !seen.insert(name) {
                return None;
            }
            cur = self.cases.schemas().get(name)?;
        }
        Some(cur)
    }
    fn resolve_name(&self, name: &SchemaName) -> Option<&'a TypeSchema> {
        self.cases.schemas().get(name).and_then(|s| self.resolve(s))
    }
    pub(super) fn struct_fields(&self, name: &SchemaName) -> Option<&'a FieldMap> {
        if let TypeSchemaKind::Struct { fields, .. } = &self.resolve_name(name)?.kind {
            Some(fields)
        } else {
            None
        }
    }
    fn check_str(&mut self, data: &FieldMap, f: &str, p: &str, kind: StrKind) {
        let Some(fs) = data.get(f) else {
            return self.unknown(p, format!("unknown field {f:?}"));
        };
        let ok = matches!(
            (self.resolve(&fs.schema).map(|s| &s.kind), kind),
            (Some(TypeSchemaKind::String { .. }), _)
                | (Some(TypeSchemaKind::Enum { .. }), StrKind::OrEnum)
        );
        if !ok {
            self.viol(p, format!("field {f:?} must resolve to string"));
        }
    }
    fn verify_step_bound(&mut self, ctx: &StepCtx<'_>, bound: Option<&StepBound>, sp: &str) {
        if let Some(StepBound::Inline(b)) = bound {
            check_role_exists(
                self.cases,
                &b.on_limit,
                &format!("{sp}.bound.onLimit"),
                self.problems,
            );
            if let (Some(df), Some(bf)) = (ctx.data, &b.by_field) {
                self.check_str(
                    df,
                    &bf.field,
                    &format!("{sp}.bound.byField.field"),
                    StrKind::OrEnum,
                );
            }
        } else if let Some(StepBound::Shared(n)) = bound
            && !ctx.proto.bounds.contains_key(n)
        {
            self.unknown(
                &format!("{sp}.bound.ref"),
                format!("unknown shared bound {n}"),
            );
        }
    }
    fn verify_proto_data(&mut self, proto: &ProtocolSpec, pp: &str) -> Option<&'a FieldMap> {
        let Some(data) = self.struct_fields(&proto.data_schema) else {
            if self.cases.schemas().contains_key(&proto.data_schema) {
                self.viol(&format!("{pp}.data"), "protocol data must be struct");
            }
            return None;
        };
        if let Some(od) = &proto.open_data {
            self.verify_open_data(proto, od, data, &format!("{pp}.openData"));
        }
        let reg = ValidatorRegistry::new();
        for (f, pol) in &proto.engine_managed_fields {
            let fp = format!("{pp}.engineManagedFields.{f}");
            let Some(fs) = data.get(f) else {
                self.unknown(&fp, format!("unknown engineManagedField {f:?}"));
                continue;
            };
            self.verify_managed_field(proto, data, (f, fs, pol, &reg), &fp);
        }
        if let Some(pred) = &proto.predecessor_field {
            self.check_str(
                data,
                pred,
                &format!("{pp}.predecessorField"),
                StrKind::Strict,
            );
        }
        for (bn, b) in &proto.bounds {
            if let Some(bf) = &b.by_field {
                self.check_str(
                    data,
                    &bf.field,
                    &format!("{pp}.bounds.{bn}.byField.field"),
                    StrKind::OrEnum,
                );
            }
        }
        Some(data)
    }
    fn verify_managed_field(
        &mut self,
        proto: &ProtocolSpec,
        data: &FieldMap,
        (field, fs, pol, reg): (
            &str,
            &FieldSchema,
            &EngineManagedFieldPolicy,
            &ValidatorRegistry,
        ),
        fp: &str,
    ) {
        match &pol.source {
            ManagedFieldSource::Unsourced => {}
            ManagedFieldSource::Default(v) => {
                self.check_managed_val(fs, v, reg, &format!("{fp}.default"));
            }
            ManagedFieldSource::ByField {
                field,
                values,
                default,
            } => {
                if pol.allow_from_parent_effect {
                    self.viol(
                        &format!("{fp}.allowFromParentEffect"),
                        "byField cannot allowFromParentEffect",
                    );
                }
                let fpath = format!("{fp}.byField.field");
                self.check_str(data, field.as_str(), &fpath, StrKind::OrEnum);
                if proto.engine_managed_fields.contains_key(field.as_str()) {
                    self.viol(&fpath, "byField.field cannot be engine-managed");
                }
                self.check_managed_val(fs, default, reg, &format!("{fp}.default"));
                for (k, v) in values {
                    self.check_managed_val(fs, v, reg, &format!("{fp}.byField.values.{k}"));
                }
            }
            ManagedFieldSource::FromPredecessor(pred_field) => {
                if pol.allow_from_parent_effect {
                    self.viol(
                        &format!("{fp}.allowFromParentEffect"),
                        "fromPredecessor cannot allowFromParentEffect",
                    );
                }
                self.verify_from_predecessor(proto, fs, pred_field.as_str(), fp);
            }
            ManagedFieldSource::DigestOf(_) => {
                verify_digest_of(proto, data, (field, pol), self.problems, fp);
                self.check_str(data, field, fp, StrKind::Strict);
            }
        }
    }
    fn check_managed_val(
        &mut self,
        fs: &FieldSchema,
        v: &ExactJson,
        reg: &ValidatorRegistry,
        path: &str,
    ) {
        if let Some(e) = validate_value(&fs.schema, v, self.cases.schemas(), reg).first() {
            self.viol(path, format!("invalid managed value: {e}"));
        }
    }
    fn verify_from_predecessor(
        &mut self,
        proto: &ProtocolSpec,
        fs: &FieldSchema,
        pred_field: &str,
        fp: &str,
    ) {
        let ppath = format!("{fp}.fromPredecessor");
        if proto.predecessor_field.is_none() {
            return self.viol(&ppath, "fromPredecessor requires predecessorField");
        }
        let Some(pred_proto_name) = &proto.predecessor_protocol else {
            return self.viol(&ppath, "fromPredecessor requires predecessorProtocol");
        };
        let Some(pred_proto) = self.cases.protocols().get(pred_proto_name) else {
            return;
        };
        let Some(pred_fields) = self.struct_fields(&pred_proto.data_schema) else {
            return;
        };
        let Some(pred_fs) = pred_fields.get(pred_field) else {
            return self.unknown(
                &ppath,
                format!("unknown field {pred_field:?} on {pred_proto_name}"),
            );
        };
        if !self.schemas_equal(&pred_fs.schema, &fs.schema) {
            self.viol(
                &ppath,
                format!("type mismatch with {pred_proto_name}.{pred_field}"),
            );
        }
    }
    fn schemas_equal(&self, a: &'a TypeSchema, b: &'a TypeSchema) -> bool {
        let (Some(ra), Some(rb)) = (self.resolve(a), self.resolve(b)) else {
            return false;
        };
        match (&ra.kind, &rb.kind) {
            (
                TypeSchemaKind::Array {
                    item: ia,
                    non_empty: na,
                },
                TypeSchemaKind::Array {
                    item: ib,
                    non_empty: nb,
                },
            ) => na == nb && self.schemas_equal(ia, ib),
            (
                TypeSchemaKind::Struct {
                    fields: fa,
                    validator: va,
                },
                TypeSchemaKind::Struct {
                    fields: fb,
                    validator: vb,
                },
            ) => va == vb && self.field_maps_equal(fa, fb),
            (
                TypeSchemaKind::Union {
                    tag: ta,
                    variants: va,
                },
                TypeSchemaKind::Union {
                    tag: tb,
                    variants: vb,
                },
            ) => ta == tb && self.schema_maps_equal(va, vb),
            (l, r) => l == r,
        }
    }
    fn field_maps_equal(&self, fa: &'a FieldMap, fb: &'a FieldMap) -> bool {
        fa.len() == fb.len()
            && fa.iter().all(|(k, fsa)| {
                fb.get(k).is_some_and(|fsb| {
                    fsa.optional == fsb.optional && self.schemas_equal(&fsa.schema, &fsb.schema)
                })
            })
    }
    fn schema_maps_equal(
        &self,
        va: &'a BTreeMap<String, TypeSchema>,
        vb: &'a BTreeMap<String, TypeSchema>,
    ) -> bool {
        va.len() == vb.len()
            && va
                .iter()
                .all(|(k, sa)| vb.get(k).is_some_and(|sb| self.schemas_equal(sa, sb)))
    }
    fn verify_open_data(
        &mut self,
        proto: &ProtocolSpec,
        od: &SchemaName,
        data: &FieldMap,
        p: &str,
    ) {
        let Some(od_fields) = self.struct_fields(od) else {
            if self.cases.schemas().contains_key(od) {
                self.viol(p, format!("openData {od} must be struct"));
            }
            return;
        };
        for f in od_fields.keys() {
            if !data.contains_key(f) {
                self.unknown(p, format!("openData field {f:?} not in data"));
            }
            if proto.engine_managed_fields.contains_key(f) {
                self.viol(p, format!("openData {f:?} overlaps managed"));
            }
        }
    }
    fn verify_auth_pinned(&mut self, ctx: &StepCtx<'_>, target: &AuthorizationTarget, np: &str) {
        let AuthorizationTarget::FromCaseField { field: f, .. } = target else {
            return;
        };
        let fp = format!("{np}.classFromCaseField");
        if let Some(df) = ctx.data {
            self.check_str(df, f, &fp, StrKind::OrEnum);
        }
        let Some(pol) = ctx.proto.engine_managed_fields.get(f) else {
            return self.viol(&fp, format!("{f:?} must be in engineManagedFields"));
        };
        if pol.allow_from_parent_effect {
            self.viol(&fp, format!("{f:?} cannot allowFromParentEffect"));
        }
    }
    fn verify_cases_ended(&mut self, ctx: &StepCtx<'_>, field: &FieldName, np: &str) {
        let Some(data) = ctx.data else {
            return;
        };
        let is_refs = data
            .get(field.as_str())
            .is_some_and(|fs| self.is_case_ref_array(&fs.schema));
        if !is_refs {
            self.err(
                &format!("{np}.field"),
                format!(
                    "{}: field {name:?} is absent or not a CaseRef[] in this protocol's data (fix: declare {name:?} in the data schema as an array of strings branded {CASE_REF_BRAND:?}, or name a field that is)",
                    SpecProblemKind::CasesEndedFieldNotCaseRefs.code(),
                    name = field.as_str(),
                ),
                SpecProblemKind::CasesEndedFieldNotCaseRefs,
            );
        }
    }
    fn is_case_ref_array(&self, schema: &'a TypeSchema) -> bool {
        let Some(TypeSchemaKind::Array { item, .. }) = self.resolve(schema).map(|s| &s.kind) else {
            return false;
        };
        matches!(
            self.resolve(item).map(|s| &s.kind),
            Some(TypeSchemaKind::String { brand: Some(b), .. }) if b == CASE_REF_BRAND
        )
    }
    fn verify_children(
        &mut self,
        ctx: &StepCtx<'_>,
        (p, c, filter): ChildrenNeedRef<'_>,
        np: &str,
    ) {
        if let Some(f) = filter {
            self.verify_children_filter(ctx, p, f, np);
        }
        if let Some(p) = p {
            check_children_protocol_ref(p, c, np, self.cases, self.problems);
            if self.cases.protocols().contains_key(p) && !ctx.proto.children.contains(p) {
                self.unknown(&format!("{np}.protocol"), format!("{p} not in children"));
            }
            return;
        }
        self.verify_any_child_cond(ctx, c, &format!("{np}.state"));
    }
    fn verify_any_child_cond(&mut self, ctx: &StepCtx<'_>, c: &ChildrenCondition, sp: &str) {
        match c {
            ChildrenCondition::Ended => {}
            ChildrenCondition::State(st) => {
                if ctx.proto.children.is_empty() {
                    self.unknown(sp, format!("state {st} requires children"));
                }
                for child in &ctx.proto.children {
                    self.check_child_state(child, st, sp);
                }
            }
            ChildrenCondition::EndedIn(fs) => {
                if ctx.proto.children.is_empty() {
                    self.unknown(sp, format!("ended-in state {fs} requires children"));
                }
                for child in &ctx.proto.children {
                    self.check_child_final(child, fs.as_state(), sp);
                }
            }
        }
    }
    fn check_child_state(&mut self, child: &ProtocolName, st: &StateName, sp: &str) {
        if self
            .cases
            .protocols()
            .get(child)
            .is_some_and(|cp| !cp.states.contains(st))
        {
            self.unknown(sp, format!("unknown state {st} on {child}"));
        }
    }
    fn check_child_final(&mut self, child: &ProtocolName, st: &StateName, sp: &str) {
        let Some(cp) = self.cases.protocols().get(child) else {
            return;
        };
        if !cp.states.contains(st) {
            self.unknown(sp, format!("unknown state {st} on {child}"));
        } else if !cp.is_final(st) {
            self.viol(sp, format!("state {st} is not final on {child}"));
        }
    }
    fn verify_children_filter(
        &mut self,
        ctx: &StepCtx<'_>,
        p: Option<&ProtocolName>,
        f: &ChildFilter,
        np: &str,
    ) {
        let pf = f.parent_field().as_str();
        if ctx.data.is_some_and(|df| !df.contains_key(pf)) {
            self.unknown(
                &format!("{np}.where.parentField"),
                format!("unknown parent field {pf:?}"),
            );
        }
        let cf = f.child_field().as_str();
        let cp_path = format!("{np}.where.childField");
        if let Some(p) = p {
            if let Some(cp) = self.cases.protocols().get(p)
                && self
                    .struct_fields(&cp.data_schema)
                    .is_some_and(|fields| !fields.contains_key(cf))
            {
                self.unknown(&cp_path, format!("unknown child field {cf:?} on {p}"));
            }
            return;
        }
        if ctx.proto.children.is_empty() {
            self.unknown(&cp_path, "where filter requires children");
        }
        for child in &ctx.proto.children {
            if let Some(cp) = self.cases.protocols().get(child)
                && self
                    .struct_fields(&cp.data_schema)
                    .is_some_and(|fields| !fields.contains_key(cf))
            {
                self.unknown(&cp_path, format!("unknown child field {cf:?} on {child}"));
            }
        }
    }
    fn record_ans(
        &mut self,
        ctx: &StepCtx<'_>,
        (roles, shape, vars): AnsParts<'_>,
        np: &str,
        sh: &mut RoleAccMap,
    ) {
        for (i, r) in roles.iter().enumerate() {
            check_role_exists(self.cases, r, &format!("{np}.roles[{i}]"), self.problems);
        }
        check_schema_exists(self.cases, shape, &format!("{np}.shape"), self.problems);
        self.verify_variants(shape, vars, np);
        for role in roles {
            let key = (ctx.step_from.clone(), role.clone());
            let acc = sh.entry(key.clone()).or_insert_with(|| RoleShapeAcc {
                shape: shape.clone(),
                variant_steps: BTreeMap::new(),
                catch_all: None,
            });
            let label = format!("({}, {})", key.0, key.1);
            if &acc.shape == shape {
                self.record_role_vars(acc, (&label, ctx.step_name), vars, np);
            } else {
                self.ambig(&format!("{np}.shape"), format!("ambiguous shape {label}"));
            }
        }
    }
    fn verify_variants(&mut self, shape: &SchemaName, vars: Option<&[String]>, np: &str) {
        let Some(list) = vars else { return };
        let Some(res) = self.resolve_name(shape) else {
            return;
        };
        let TypeSchemaKind::Union { variants: uv, .. } = &res.kind else {
            return self.viol(
                &format!("{np}.variants"),
                format!("variants need union {shape}"),
            );
        };
        for (vi, v) in list.iter().enumerate() {
            if !uv.contains_key(v) {
                self.unknown(
                    &format!("{np}.variants[{vi}]"),
                    format!("unknown variant {v:?}"),
                );
            }
        }
    }
    fn record_role_vars(
        &mut self,
        acc: &mut RoleShapeAcc,
        (lbl, step): (&str, &StepName),
        vars: Option<&[String]>,
        np: &str,
    ) {
        let Some(list) = vars else {
            if acc.catch_all.is_some() || !acc.variant_steps.is_empty() {
                self.ambig(np, format!("ambiguous step {lbl}"));
            } else {
                acc.catch_all = Some(step.clone());
            }
            return;
        };
        if acc.catch_all.is_some() {
            return self.ambig(np, format!("ambiguous variants {lbl}"));
        }
        let vp = format!("{np}.variants");
        for v in list {
            if acc.variant_steps.insert(v.clone(), step.clone()).is_some() {
                self.ambig(&vp, format!("duplicate variant {v:?}"));
            }
        }
    }
    fn finalize_shapes(&self, shapes: RoleAccMap) -> RoleAnswerShapeMap {
        shapes
            .into_iter()
            .map(|(k, a)| {
                let tag = if let Some(TypeSchemaKind::Union { tag, .. }) =
                    self.resolve_name(&a.shape).map(|s| &s.kind)
                {
                    Some(tag.clone())
                } else {
                    None
                };
                (
                    k,
                    AdmittedRoleAnswerShape::new(a.shape, tag, a.variant_steps, a.catch_all),
                )
            })
            .collect()
    }
    fn verify_record(
        &mut self,
        ctx: &StepCtx<'_>,
        (mode, t): (RecordMode, &str),
        src: &RecordDataSource,
        ep: &str,
    ) {
        if let Some(allow) = ctx.pinned.get(t)
            && !(mode == RecordMode::Set
                && matches!(src, RecordDataSource::Value(ArgValue::Literal(ExactJson::String(s))) if allow.iter().any(|c| c.as_str() == s)))
        {
            self.viol(ep, format!("record-data to {t:?} requires literal class"));
        }
        if let Some(ManagedFieldSource::DigestOf(_)) = ctx
            .proto
            .engine_managed_fields
            .get(t)
            .map(|policy| &policy.source)
        {
            self.viol(ep, format!("record-data cannot write digestOf field {t:?}"));
        }
        let Some(df) = ctx.data else { return };
        let tp = format!("{ep}.targetField");
        let Some(tf) = df.get(t) else {
            return self.unknown(&tp, format!("unknown targetField {t:?}"));
        };
        let elem = if mode == RecordMode::Append {
            if let Some(TypeSchemaKind::Array { item, .. }) =
                self.resolve(&tf.schema).map(|s| &s.kind)
            {
                Some(item.as_ref())
            } else {
                self.viol(&tp, format!("{t:?} must be array"));
                None
            }
        } else {
            Some(&tf.schema)
        };
        match src {
            RecordDataSource::FromAnswerField(f) => {
                self.verify_ans_field(ctx, f, &format!("{ep}.fromAnswerField"));
            }
            RecordDataSource::Value(arg) => self.verify_arg(ctx, arg, &format!("{ep}.value")),
            RecordDataSource::ValueMap(map) => {
                let vp = format!("{ep}.valueMap");
                self.verify_args(ctx, map, &vp);
                if let Some(TypeSchemaKind::Struct { fields, .. }) =
                    elem.and_then(|s| self.resolve(s)).map(|s| &s.kind)
                {
                    self.verify_map_struct(map, fields, &vp);
                }
            }
        }
    }
    fn verify_emit(&mut self, ctx: &StepCtx<'_>, k: &MessageKindName, map: &ArgMap, p: &str) {
        let pp = format!("{p}.payloadMap");
        self.verify_args(ctx, map, &pp);
        let Some(m) = self.cases.messages().get(k) else {
            return self.unknown(&format!("{p}.messageKind"), format!("unknown message {k}"));
        };
        if let Some(f) = self.struct_fields(&m.payload_schema) {
            self.verify_map_struct(map, f, &pp);
        }
    }
    fn verify_child(
        &mut self,
        ctx: &StepCtx<'_>,
        (child, sf): (&ProtocolName, Option<&str>),
        map: &ArgMap,
        ep: &str,
    ) {
        let dp = format!("{ep}.dataMap");
        self.verify_args(ctx, map, &dp);
        let Some(cp) = self.cases.protocols().get(child) else {
            return self.unknown(
                &format!("{ep}.protocol"),
                format!("unknown protocol {child}"),
            );
        };
        if !ctx.proto.children.contains(child) {
            self.unknown(
                &format!("{ep}.protocol"),
                format!("{child} not in children"),
            );
        }
        let Some(cf) = self.struct_fields(&cp.data_schema) else {
            return;
        };
        let m = &cp.engine_managed_fields;
        for k in map.keys() {
            if !cf.contains_key(k) {
                self.unknown(&format!("{dp}.{k}"), format!("unknown child field {k:?}"));
            }
            if m.get(k).is_some_and(|p| !p.allow_from_parent_effect) {
                self.viol(
                    &format!("{dp}.{k}"),
                    format!("managed field {k:?} forbids open-child"),
                );
            }
        }
        for (f, fs) in cf {
            if !fs.optional
                && !map.contains_key(f)
                && m.get(f)
                    .is_none_or(|p| p.source == ManagedFieldSource::Unsourced)
            {
                self.viol(&dp, format!("missing child field {f:?}"));
            }
        }
        if let Some(sf) = sf {
            let sp = format!("{ep}.seatScopeFromField");
            self.check_str(cf, sf, &sp, StrKind::OrEnum);
            if !map.contains_key(sf) {
                self.viol(&sp, format!("{sf:?} must be in dataMap"));
            }
        }
    }
    fn verify_args(&mut self, ctx: &StepCtx<'_>, map: &ArgMap, base: &str) {
        for (k, arg) in map {
            self.verify_arg(ctx, arg, &format!("{base}.{k}"));
        }
    }
    fn verify_arg(&mut self, ctx: &StepCtx<'_>, arg: &ArgValue, p: &str) {
        match arg {
            ArgValue::Field(f) if ctx.data.is_some_and(|d| !d.contains_key(f)) => {
                self.unknown(p, format!("unknown $field {f:?}"));
            }
            ArgValue::Answer(f) => self.verify_ans_field(ctx, f, p),
            ArgValue::Seat(_) | ArgValue::Cause(_) if ctx.answer.is_none() => {
                self.viol(p, "$seat and $cause require answer need");
            }
            ArgValue::Field(_) | ArgValue::Literal(_) | ArgValue::Seat(_) | ArgValue::Cause(_) => {}
        }
    }
    fn verify_check_arg(&mut self, ctx: &StepCtx<'_>, arg: &ArgValue, p: &str) {
        match arg {
            ArgValue::Field(_) => self.verify_arg(ctx, arg, p),
            ArgValue::Seat(_) | ArgValue::Cause(_) => {
                self.viol(p, "$seat and $cause are not allowed in check args");
            }
            ArgValue::Answer(_) | ArgValue::Literal(_) => {}
        }
    }
    fn verify_map_struct(&mut self, map: &ArgMap, fields: &FieldMap, p: &str) {
        for k in map.keys() {
            if !fields.contains_key(k) {
                self.unknown(&format!("{p}.{k}"), format!("unknown field {k:?}"));
            }
        }
        for (f, fs) in fields {
            if !fs.optional && !map.contains_key(f) {
                self.viol(p, format!("missing required field {f:?}"));
            }
        }
    }
    fn verify_ans_field(&mut self, ctx: &StepCtx<'_>, field: &str, p: &str) {
        let Some((shape, vars)) = ctx.answer else {
            return self.viol(p, format!("$answer {field:?} requires answer need"));
        };
        let Some(res) = self.resolve_name(shape) else {
            return;
        };
        if let TypeSchemaKind::Struct { fields, .. } = &res.kind {
            if !fields.contains_key(field) {
                self.unknown(p, format!("unknown answer field {field:?} on {shape}"));
            }
            return;
        }
        let TypeSchemaKind::Union { variants: uv, .. } = &res.kind else {
            return;
        };
        let sel: Vec<&str> = vars.map_or_else(
            || uv.keys().map(String::as_str).collect(),
            |l| l.iter().map(String::as_str).collect(),
        );
        for v in sel {
            if let Some(TypeSchemaKind::Struct { fields, .. }) =
                uv.get(v).and_then(|s| self.resolve(s)).map(|s| &s.kind)
                && !fields.contains_key(field)
            {
                self.unknown(p, format!("unknown answer field {field:?} on variant {v}"));
            }
        }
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
