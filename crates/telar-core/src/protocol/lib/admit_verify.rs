use super::ids::{
    ClassName, MessageKindName, ProtocolName, RoleName, SchemaName, StateName, StepName,
};
use super::schema::{
    FieldSchema, TypeSchema, ValidatorRegistry, find_schema_ref_issues, validate_value,
};
use super::spec::{
    AdmittedRoleAnswerShape, ArgValue, AuthorizationTarget, CasesSpec, ChildrenCondition,
    EffectSpec, MessageDecl, NeedSpec, ProtocolSpec, RecordDataSource, RecordMode,
    RoleAnswerShapeMap, RosterSpec, SpecProblem, SpecProblemKind, StepBound, StepSpec,
};
use super::template::ParsedTemplate;
use serde_json::Value;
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
    let templates = verify_actions_and_messages(cases, problems);
    let mut role_shapes = BTreeMap::new();
    for (pname, proto) in cases.protocols() {
        role_shapes.insert(
            pname.clone(),
            verify_protocol(pname, proto, cases, problems),
        );
    }
    for role in roster.seating.keys() {
        check_role_exists(cases, role, &format!("roster.seating.{role}"), problems);
    }
    if problems.is_empty() {
        cases.finalize_t5a(templates, role_shapes);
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
        if let Some(p) = Verifier::new(cases, problems).compile_template(mid, msg) {
            out.insert(mid.clone(), p);
        }
    }
    out
}

fn verify_protocol(
    pname: &ProtocolName,
    proto: &ProtocolSpec,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) -> RoleAnswerShapeMap {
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
    let shapes = verify_protocol_steps(proto, &ppath, cases, problems);
    verify_protocol_graph(proto, &ppath, problems);
    shapes
}

fn verify_protocol_steps(
    proto: &ProtocolSpec,
    ppath: &str,
    cases: &CasesSpec,
    problems: &mut Vec<SpecProblem>,
) -> RoleAnswerShapeMap {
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
    for (idx, step) in proto.steps.iter().enumerate() {
        let sp = format!("{ppath}.steps[{idx}]");
        verify_step_endpoints(proto, step, &sp, &mut seen, problems);
        match &step.bound {
            Some(StepBound::Inline(b)) => {
                check_role_exists(cases, &b.on_limit, &format!("{sp}.bound.onLimit"), problems);
                if let (Some(df), Some(bf)) = (data, &b.by_field) {
                    let p = format!("{sp}.bound.byField.field");
                    Verifier::new(cases, problems).check_str(df, &bf.field, &p, StrKind::OrEnum);
                }
            }
            Some(StepBound::Shared(n)) if !proto.bounds.contains_key(n) => {
                let p = format!("{sp}.bound.ref");
                Verifier::new(cases, problems).unknown(&p, format!("unknown shared bound {n}"));
            }
            Some(StepBound::Shared(_)) | None => {}
        }
        let ctx = StepCtx::new(proto, data, &pinned, step);
        let mut v = Verifier::new(cases, problems);
        for (ni, n) in step.needs.iter().enumerate() {
            verify_need(
                &mut v,
                &ctx,
                n,
                &format!("{sp}.needs[{ni}]"),
                (&bounded, &mut shapes),
            );
        }
        for (ei, e) in step.then.iter().enumerate() {
            verify_effect(&mut v, &ctx, e, &format!("{sp}.then[{ei}]"));
        }
    }
    Verifier::new(cases, problems).finalize_shapes(shapes)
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
    (bounded, sh): (&BTreeSet<&StepName>, &mut RoleAccMap),
) {
    match need {
        NeedSpec::Check { check, args } => {
            if !v.cases.checks().contains_key(check) {
                v.unknown(&format!("{path}.check"), format!("unknown check {check}"));
            }
            for (k, a) in args.iter().filter(|(_, a)| matches!(a, ArgValue::Field(_))) {
                v.verify_arg(ctx, a, &format!("{path}.args.{k}"));
            }
        }
        NeedSpec::Any { of } => {
            for (i, sub) in of.iter().enumerate() {
                verify_need(v, ctx, sub, &format!("{path}.of[{i}]"), (bounded, sh));
            }
        }
        NeedSpec::Answer {
            roles,
            shape,
            variants,
        } => {
            v.record_ans(ctx, (roles, shape, variants.as_deref()), path, sh);
        }
        NeedSpec::Authorization(target) => {
            verify_auth_target(target, path, v.cases, v.problems);
            v.verify_auth_pinned(ctx, target, path);
        }
        NeedSpec::Children {
            protocol,
            condition,
            ..
        } => {
            v.verify_children(ctx, protocol.as_ref(), condition, path);
        }
        NeedSpec::Message {
            message_kind,
            from_roles,
        } => {
            verify_message_need(message_kind, from_roles, path, v.cases, v.problems);
        }
        NeedSpec::BoundReached { step } if !bounded.contains(step) => {
            v.unknown(
                &format!("{path}.step"),
                format!("bound-reached step {step} has no bound"),
            );
        }
        NeedSpec::BoundReached { .. } => {}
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

fn verify_effect(v: &mut Verifier<'_, '_>, ctx: &StepCtx<'_>, eff: &EffectSpec, p: &str) {
    match eff {
        EffectSpec::RecordData {
            mode,
            target_field,
            source,
        } => {
            v.verify_record(ctx, (*mode, target_field), source, p);
        }
        EffectSpec::OpenChild {
            protocol,
            for_role,
            seat_scope_from_field,
            data_map,
        } => {
            if !v.cases.protocols().contains_key(protocol) {
                v.unknown(
                    &format!("{p}.protocol"),
                    format!("unknown protocol {protocol}"),
                );
            }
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
            if !v.cases.messages().contains_key(message_kind) {
                v.unknown(
                    &format!("{p}.messageKind"),
                    format!("unknown message {message_kind}"),
                );
            }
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
type FieldMap = BTreeMap<String, FieldSchema>;
type ArgMap = BTreeMap<String, ArgValue>;
type RoleAccMap = BTreeMap<(StateName, RoleName), RoleShapeAcc>;
type PinnedClassMap<'a> = BTreeMap<&'a str, BTreeSet<&'a ClassName>>;
type AnsParts<'a> = (&'a [RoleName], &'a SchemaName, Option<&'a [String]>);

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
        let answer = s.needs.iter().find_map(|n| match n {
            NeedSpec::Answer {
                shape, variants, ..
            } => Some((shape, variants.as_deref())),
            NeedSpec::Check { .. }
            | NeedSpec::Any { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => None,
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

struct Verifier<'a, 'b> {
    cases: &'a CasesSpec,
    problems: &'b mut Vec<SpecProblem>,
}

impl<'a, 'b> Verifier<'a, 'b> {
    const fn new(cases: &'a CasesSpec, problems: &'b mut Vec<SpecProblem>) -> Self {
        Self { cases, problems }
    }
    fn unknown(&mut self, p: &str, m: impl Into<String>) {
        self.problems
            .push(SpecProblem::new(p, m, SpecProblemKind::UnknownReference));
    }
    fn viol(&mut self, p: &str, m: impl Into<String>) {
        self.problems
            .push(SpecProblem::new(p, m, SpecProblemKind::SchemaViolation));
    }
    fn ambig(&mut self, p: &str, m: impl Into<String>) {
        self.problems.push(SpecProblem::new(
            p,
            m,
            SpecProblemKind::AmbiguousRoleDebtShape,
        ));
    }
    fn resolve(&self, mut cur: &'a TypeSchema) -> Option<&'a TypeSchema> {
        let mut seen = BTreeSet::new();
        while let TypeSchema::Ref(name) = cur {
            if !seen.insert(name) {
                return None;
            }
            cur = self.cases.schemas().get(name)?;
        }
        Some(cur)
    }
    fn struct_fields(&self, name: &SchemaName) -> Option<&'a FieldMap> {
        let r = self
            .cases
            .schemas()
            .get(name)
            .and_then(|s| self.resolve(s))?;
        if let TypeSchema::Struct { fields, .. } = r {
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
            (self.resolve(&fs.schema), kind),
            (Some(TypeSchema::String { .. }), _) | (Some(TypeSchema::Enum { .. }), StrKind::OrEnum)
        );
        if !ok {
            self.viol(p, format!("field {f:?} must resolve to string"));
        }
    }
    fn compile_template(
        &mut self,
        mid: &MessageKindName,
        m: &MessageDecl,
    ) -> Option<ParsedTemplate> {
        let Some(fields) = self.struct_fields(&m.payload_schema) else {
            if self.cases.schemas().contains_key(&m.payload_schema) {
                self.viol(&format!("messages.{mid}.payload"), "payload must be struct");
            }
            return None;
        };
        ParsedTemplate::parse(&m.template, fields)
            .map_err(|e| self.viol(&format!("messages.{mid}.template"), e))
            .ok()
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
            if let Some(v) = &pol.default
                && let Some(e) = validate_value(&fs.schema, v, self.cases.schemas(), &reg).first()
            {
                self.viol(&format!("{fp}.default"), format!("invalid default: {e}"));
            }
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
                let p = format!("{pp}.bounds.{bn}.byField.field");
                self.check_str(data, &bf.field, &p, StrKind::OrEnum);
            }
        }
        Some(data)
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
        let AuthorizationTarget::FromCaseField {
            field: f,
            allowed_classes: allow,
        } = target
        else {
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
        if let Some(def) = &pol.default
            && !def
                .as_str()
                .is_some_and(|s| allow.iter().any(|c| c.as_str() == s))
        {
            self.viol(&fp, format!("{f:?} default must be an allowed class"));
        }
    }
    fn verify_children(
        &mut self,
        ctx: &StepCtx<'_>,
        p: Option<&ProtocolName>,
        c: &ChildrenCondition,
        np: &str,
    ) {
        if let Some(p) = p {
            check_children_protocol_ref(p, c, np, self.cases, self.problems);
            if self.cases.protocols().contains_key(p) && !ctx.proto.children.contains(p) {
                self.unknown(&format!("{np}.protocol"), format!("{p} not in children"));
            }
            return;
        }
        let ChildrenCondition::State(st) = c else {
            return;
        };
        let sp = format!("{np}.state");
        if ctx.proto.children.is_empty() {
            self.unknown(&sp, format!("state {st} requires children"));
        }
        for child in &ctx.proto.children {
            if self
                .cases
                .protocols()
                .get(child)
                .is_some_and(|cp| !cp.states.contains(st))
            {
                self.unknown(&sp, format!("unknown state {st} on {child}"));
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
        let Some(res) = self
            .cases
            .schemas()
            .get(shape)
            .and_then(|s| self.resolve(s))
        else {
            return;
        };
        let TypeSchema::Union { variants: uv, .. } = res else {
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
        match vars {
            Some(_) if acc.catch_all.is_some() => {
                self.ambig(np, format!("ambiguous variants {lbl}"));
            }
            Some(list) => self.insert_vars(acc, list, step, &format!("{np}.variants")),
            None if acc.catch_all.is_some() || !acc.variant_steps.is_empty() => {
                self.ambig(np, format!("ambiguous step {lbl}"));
            }
            None => acc.catch_all = Some(step.clone()),
        }
    }
    fn insert_vars(&mut self, acc: &mut RoleShapeAcc, list: &[String], step: &StepName, vp: &str) {
        for v in list {
            if acc.variant_steps.insert(v.clone(), step.clone()).is_some() {
                self.ambig(vp, format!("duplicate variant {v:?}"));
            }
        }
    }
    fn finalize_shapes(&self, shapes: RoleAccMap) -> RoleAnswerShapeMap {
        shapes
            .into_iter()
            .map(|(k, a)| {
                let r = self
                    .cases
                    .schemas()
                    .get(&a.shape)
                    .and_then(|s| self.resolve(s));
                let tag = if let Some(TypeSchema::Union { tag, .. }) = r {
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
    fn verify_emit(&mut self, ctx: &StepCtx<'_>, kind: &MessageKindName, map: &ArgMap, ep: &str) {
        let pp = format!("{ep}.payloadMap");
        self.verify_args(ctx, map, &pp);
        if let Some(f) = self
            .cases
            .messages()
            .get(kind)
            .and_then(|m| self.struct_fields(&m.payload_schema))
        {
            self.verify_map_struct(map, f, &pp);
        }
    }
    fn verify_record(
        &mut self,
        ctx: &StepCtx<'_>,
        (mode, t): (RecordMode, &str),
        src: &RecordDataSource,
        ep: &str,
    ) {
        if let Some(allow) = ctx.pinned.get(t) {
            let ok = mode == RecordMode::Set
                && matches!(src, RecordDataSource::Value(ArgValue::Literal(Value::String(s))) if allow.iter().any(|c| c.as_str() == s));
            if !ok {
                self.viol(ep, format!("record-data to {t:?} requires literal class"));
            }
        }
        let Some(df) = ctx.data else { return };
        let tp = format!("{ep}.targetField");
        let Some(tf) = df.get(t) else {
            return self.unknown(&tp, format!("unknown targetField {t:?}"));
        };
        let elem = if mode == RecordMode::Append {
            if let Some(TypeSchema::Array { item, .. }) = self.resolve(&tf.schema) {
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
                if let Some(TypeSchema::Struct { fields, .. }) = elem.and_then(|s| self.resolve(s))
                {
                    self.verify_map_struct(map, fields, &vp);
                }
            }
        }
    }
    fn verify_child(
        &mut self,
        ctx: &StepCtx<'_>,
        (child, sf): (&ProtocolName, Option<&str>),
        map: &ArgMap,
        ep: &str,
    ) {
        if self.cases.protocols().contains_key(child) && !ctx.proto.children.contains(child) {
            self.unknown(
                &format!("{ep}.protocol"),
                format!("{child} not in children"),
            );
        }
        let dp = format!("{ep}.dataMap");
        self.verify_args(ctx, map, &dp);
        let Some((cp, cf)) = self
            .cases
            .protocols()
            .get(child)
            .and_then(|cp| Some((cp, self.struct_fields(&cp.data_schema)?)))
        else {
            return;
        };
        let m = &cp.engine_managed_fields;
        for k in map.keys() {
            let kp = format!("{dp}.{k}");
            if !cf.contains_key(k) {
                self.unknown(&kp, format!("unknown child field {k:?}"));
            }
            if m.get(k).is_some_and(|p| !p.allow_from_parent_effect) {
                self.viol(&kp, format!("managed field {k:?} forbids open-child"));
            }
        }
        for (f, fs) in cf {
            if !fs.optional && !map.contains_key(f) && m.get(f).is_none_or(|p| p.default.is_none())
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
            ArgValue::Field(_) | ArgValue::Literal(_) => {}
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
        let Some(res) = self
            .cases
            .schemas()
            .get(shape)
            .and_then(|s| self.resolve(s))
        else {
            return;
        };
        if let TypeSchema::Struct { fields, .. } = res {
            if !fields.contains_key(field) {
                self.unknown(p, format!("unknown answer field {field:?} on {shape}"));
            }
        } else if let TypeSchema::Union { variants: uv, .. } = res {
            self.verify_union_field(uv, vars, field, p);
        }
    }
    fn verify_union_field(
        &mut self,
        uv: &'a BTreeMap<String, TypeSchema>,
        vars: Option<&[String]>,
        f: &str,
        p: &str,
    ) {
        let sel: Vec<&str> = vars.map_or_else(
            || uv.keys().map(String::as_str).collect(),
            |l| l.iter().map(String::as_str).collect(),
        );
        for v in sel {
            if let Some(TypeSchema::Struct { fields, .. }) = uv.get(v).and_then(|s| self.resolve(s))
                && !fields.contains_key(f)
            {
                self.unknown(p, format!("unknown answer field {f:?} on variant {v}"));
            }
        }
    }
}

fn collect_pinned(proto: &ProtocolSpec) -> PinnedClassMap<'_> {
    fn walk<'a>(needs: &'a [NeedSpec], out: &mut PinnedClassMap<'a>) {
        for need in needs {
            match need {
                NeedSpec::Authorization(AuthorizationTarget::FromCaseField {
                    field,
                    allowed_classes,
                }) => {
                    out.entry(field.as_str())
                        .or_default()
                        .extend(allowed_classes);
                }
                NeedSpec::Any { of } => walk(of, out),
                NeedSpec::Check { .. }
                | NeedSpec::Answer { .. }
                | NeedSpec::Authorization(AuthorizationTarget::Fixed(_))
                | NeedSpec::Children { .. }
                | NeedSpec::Message { .. }
                | NeedSpec::BoundReached { .. } => {}
            }
        }
    }
    let mut out = PinnedClassMap::new();
    for s in &proto.steps {
        walk(&s.needs, &mut out);
    }
    out
}
