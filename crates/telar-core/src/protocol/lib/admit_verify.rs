use super::grants::{GITHUB_TOKEN_SECRET_REF, NetworkGrantDecl};
use super::ids::{ClassName, MessageKindName, RoleName, SchemaName, StepName};
use super::jcs::ExactJson;
use super::schema::{TypeSchema, TypeSchemaKind, find_schema_ref_issues};
use super::spec::{
    CasesSpec, EvidenceDelegationDecl, RosterSpec, SpecProblem, SpecProblemKind, is_blank,
    trim_blank,
};
use super::spec_protocol::{AuthorizationTarget, MessageDecl, NeedSpec, ProtocolSpec, StepSpec};
use super::template::ParsedTemplate;
use std::collections::{BTreeMap, BTreeSet};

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
            super::admit_protocol::verify_protocol(pname, proto, cases, problems),
        );
    }
    verify_role_protocol_briefs(cases, problems);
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
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. }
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
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. }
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
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. }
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
        verify_evidence_delegations(
            cases,
            cname,
            &c.authorized_roles,
            &c.delegated_with_evidence,
            problems,
        );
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
    verify_checks(cases, problems);
}

fn verify_checks(cases: &CasesSpec, problems: &mut Vec<SpecProblem>) {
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

fn verify_evidence_delegations(
    cases: &CasesSpec,
    cname: &ClassName,
    authorized_roles: &[RoleName],
    decls: &[EvidenceDelegationDecl],
    problems: &mut Vec<SpecProblem>,
) {
    let mut seen_roles = BTreeSet::new();
    for (i, d) in decls.iter().enumerate() {
        let base = format!("classes.{cname}.delegatedWithEvidence[{i}]");
        check_role_exists(cases, &d.role, &format!("{base}.role"), problems);
        check_role_exists(cases, &d.for_role, &format!("{base}.forRole"), problems);
        if !seen_roles.insert(&d.role) {
            problems.push(SpecProblem::new(
                &format!("{base}.role"),
                format!("duplicate delegatedWithEvidence entry for role {}", d.role),
                SpecProblemKind::SchemaViolation,
            ));
        }
        if d.role == d.for_role {
            problems.push(SpecProblem::new(
                &format!("{base}.forRole"),
                "delegation role and forRole must differ",
                SpecProblemKind::SchemaViolation,
            ));
        } else if !authorized_roles.contains(&d.for_role) {
            problems.push(SpecProblem::new(
                &format!("{base}.forRole"),
                format!("forRole {} must be listed in authorizedRoles", d.for_role),
                SpecProblemKind::SchemaViolation,
            ));
        }
        verify_evidence_path_and_kinds(&base, d, problems);
    }
}

fn verify_evidence_path_and_kinds(
    base: &str,
    d: &EvidenceDelegationDecl,
    problems: &mut Vec<SpecProblem>,
) {
    let invalid_field = d
        .field
        .as_str()
        .split(['.', '/'])
        .any(|seg| is_blank(seg) || trim_blank(seg) != seg);
    if invalid_field {
        problems.push(SpecProblem::new(
            &format!("{base}.field"),
            format!("invalid evidence field path {:?}", d.field.as_str()),
            SpecProblemKind::SchemaViolation,
        ));
    }
    if d.kinds.is_empty() {
        problems.push(SpecProblem::new(
            &format!("{base}.kinds"),
            "delegatedWithEvidence.kinds must not be empty",
            SpecProblemKind::SchemaViolation,
        ));
    }
    for (ki, kind) in d.kinds.iter().enumerate() {
        if is_blank(kind.as_str()) {
            problems.push(SpecProblem::new(
                &format!("{base}.kinds[{ki}]"),
                "delegatedWithEvidence kind must not be blank",
                SpecProblemKind::SchemaViolation,
            ));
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

fn verify_role_protocol_briefs(cases: &CasesSpec, problems: &mut Vec<SpecProblem>) {
    for (role, by_proto) in cases.role_protocol_briefs() {
        for (pname, brief) in by_proto {
            let base = format!("roles.{role}.brief.{pname}");
            let Some(proto) = cases.protocols().get(pname) else {
                problems.push(SpecProblem::new(
                    &base,
                    format!("unknown protocol {pname}"),
                    SpecProblemKind::UnknownReference,
                ));
                continue;
            };
            let data = resolve_struct_field_map(cases.schemas(), &proto.data_schema);
            verify_child_reply(cases, proto, brief, &base, problems);
            super::admit_protocol::verify_display_fields_and_sections(
                &brief.fields,
                &brief.sections,
                data,
                &base,
                problems,
            );
        }
    }
}

fn verify_child_reply(
    cases: &CasesSpec,
    proto: &ProtocolSpec,
    brief: &super::spec_protocol::RoleProtocolBriefSpec,
    base: &str,
    problems: &mut Vec<SpecProblem>,
) {
    let Some(reply) = &brief.child_reply else {
        return;
    };
    if brief
        .fields
        .iter()
        .any(|field| field.as_str() == "childReply")
    {
        problems.push(SpecProblem::new(
            &format!("{base}.childReply"),
            "childReply conflicts with a brief field".to_owned(),
            SpecProblemKind::SchemaViolation,
        ));
    }
    let data = resolve_struct_field_map(cases.schemas(), &proto.data_schema);
    let mut invalid = |key: &str, message: &str| {
        problems.push(SpecProblem::new(
            &format!("{base}.childReply.{key}"),
            message.to_owned(),
            SpecProblemKind::UnknownReference,
        ));
    };
    let Some(child) = cases
        .protocols()
        .get(&reply.protocol)
        .filter(|_| proto.children.contains(&reply.protocol))
    else {
        invalid("protocol", "expected a direct child protocol");
        return;
    };
    if !child.final_states.contains(&reply.state) {
        invalid("state", "expected a final child state");
    }
    if !data.is_some_and(|fields| fields.contains_key(reply.parent_field.as_str())) {
        invalid("parentField", "unknown parent field");
    }
    let source = resolve_struct_field_map(cases.schemas(), &child.data_schema);
    for (key, field) in [
        ("childField", &reply.child_field),
        ("recipientField", &reply.recipient_field),
        ("field", &reply.field),
    ] {
        if !source.is_some_and(|fields| fields.contains_key(field.as_str())) {
            invalid(key, "unknown child field");
        }
    }
}

fn resolve_struct_field_map<'a>(
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
    name: &SchemaName,
) -> Option<&'a BTreeMap<String, super::schema::FieldSchema>> {
    let mut cur = schemas.get(name)?;
    let mut seen = BTreeSet::new();
    while let TypeSchemaKind::Ref(next) = &cur.kind {
        if !seen.insert(next) {
            return None;
        }
        cur = schemas.get(next)?;
    }
    match &cur.kind {
        TypeSchemaKind::Struct { fields, .. } => Some(fields),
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

fn verify_roster(cases: &CasesSpec, roster: &RosterSpec, problems: &mut Vec<SpecProblem>) {
    for role in roster.seating.keys() {
        check_role_exists(cases, role, &format!("roster.seating.{role}"), problems);
    }
    let declared_slots: BTreeSet<_> = cases
        .protocols()
        .values()
        .flat_map(|p| p.slots.keys())
        .collect();
    for slot in roster.slots.keys() {
        if !declared_slots.contains(slot) {
            problems.push(SpecProblem::new(
                &format!("roster.slots.{slot}"),
                format!("unknown slot {slot}"),
                SpecProblemKind::UnknownReference,
            ));
        }
    }
    verify_github_token_grant_owners(cases, roster, problems);
    problems.extend(super::admit_bindings::verify_bindings(
        cases,
        &roster.bindings,
    ));
}

fn grantee_owns_observer_or_action(cases: &CasesSpec, grantee: &str) -> bool {
    let owns_observer = cases.checks().values().any(|chk| {
        chk.observe
            .as_ref()
            .and_then(|obs| obs.observer.as_str().split_once('/'))
            .is_some_and(|(ns, _)| ns == grantee)
    });
    let owns_action = cases.actions().keys().any(|aid| {
        aid.as_str()
            .split_once('/')
            .is_some_and(|(ns, _)| ns == grantee)
    });
    owns_observer || owns_action
}

fn verify_github_token_grant_owners(
    cases: &CasesSpec,
    roster: &RosterSpec,
    problems: &mut Vec<SpecProblem>,
) {
    for (grantee, grants) in &roster.grants {
        if grantee_owns_observer_or_action(cases, grantee) {
            continue;
        }
        push_unowned_github_token_problems(grantee, &grants.network, problems);
    }
}

fn push_unowned_github_token_problems(
    grantee: &str,
    network: &[NetworkGrantDecl],
    problems: &mut Vec<SpecProblem>,
) {
    for (ni, net) in network.iter().enumerate() {
        for (si, secret) in net.secrets.iter().enumerate() {
            if secret == GITHUB_TOKEN_SECRET_REF {
                problems.push(SpecProblem::new(
                    &format!("roster.grants.{grantee}.network[{ni}].secrets[{si}]"),
                    format!(
                        "secret reference {GITHUB_TOKEN_SECRET_REF:?} requires grantee {grantee:?} to own at least one declared observer or action"
                    ),
                    SpecProblemKind::SchemaViolation,
                ));
            }
        }
    }
}

pub(super) fn check_role_exists(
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

pub(super) fn check_schema_exists(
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
