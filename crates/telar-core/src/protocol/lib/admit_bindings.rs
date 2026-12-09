use super::ids::{ClassName, FieldName, ProtocolName, RoleName, SchemaName};
use super::schema::{TypeSchema, TypeSchemaKind};
use super::spec::{CasesSpec, RoleBinding, SpecProblem, SpecProblemKind};
use super::spec_protocol::{
    AuthorizationTarget, EffectSpec, NeedSpec, ProtocolSpec, StepBound, ViewKind,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[must_use]
pub fn verify_bindings(
    cases: &CasesSpec,
    bindings: &BTreeMap<RoleName, RoleBinding>,
) -> Vec<SpecProblem> {
    verify_bindings_inner(cases, bindings, None)
}

#[must_use]
pub fn verify_bindings_for_protocols(
    cases: &CasesSpec,
    bindings: &BTreeMap<RoleName, RoleBinding>,
    protocols: &BTreeSet<ProtocolName>,
) -> Vec<SpecProblem> {
    verify_bindings_inner(cases, bindings, Some(protocols))
}

fn verify_bindings_inner(
    cases: &CasesSpec,
    bindings: &BTreeMap<RoleName, RoleBinding>,
    scope: Option<&BTreeSet<ProtocolName>>,
) -> Vec<SpecProblem> {
    let mut problems = Vec::new();
    for (role, binding) in bindings {
        let path = format!("roster.bindings.{role}");
        let Some(view) = cases.roles().get(role) else {
            problems.push(SpecProblem::new(
                &path,
                format!("unknown role {role}; fix: declare role {role}, or remove its binding"),
                SpecProblemKind::UnknownReference,
            ));
            continue;
        };
        let owing = owing_protocols(cases, role, scope);
        if scope.is_some() && owing.is_empty() {
            continue;
        }
        match binding {
            RoleBinding::Case => {}
            RoleBinding::All => {
                if view.kind() != ViewKind::All {
                    problems.push(SpecProblem::new(
                        &path,
                        format!("role {role} is bound by all but its view is not all; fix: give {role} view all, or bind it by case, field or ancestor"),
                        SpecProblemKind::BindingAllNeedsAllView,
                    ));
                }
            }
            RoleBinding::Field { field } => {
                verify_field(cases, (role, field), &owing, &mut problems);
            }
            RoleBinding::Ancestor { protocol } => {
                verify_ancestor(cases, (role, protocol), &owing, &mut problems);
            }
        }
    }
    problems
}

fn owing_protocols(
    cases: &CasesSpec,
    role: &RoleName,
    scope: Option<&BTreeSet<ProtocolName>>,
) -> BTreeSet<ProtocolName> {
    let authorizing: BTreeSet<&ClassName> = cases
        .classes()
        .iter()
        .filter(|(_, decl)| {
            decl.authorized_roles.contains(role)
                || decl.delegated_when_away.iter().any(|d| &d.role == role)
        })
        .map(|(name, _)| name)
        .collect();
    cases
        .protocols()
        .iter()
        .filter(|(name, _)| scope.is_none_or(|allowed| allowed.contains(*name)))
        .filter(|(_, proto)| owes_in(proto, role, &authorizing))
        .map(|(name, _)| name.clone())
        .collect()
}

fn owes_in(proto: &ProtocolSpec, role: &RoleName, authorizing: &BTreeSet<&ClassName>) -> bool {
    let bounds = proto.bounds.values().any(|b| &b.on_limit == role);
    bounds
        || proto.steps.iter().any(|step| {
            let inline = matches!(&step.bound, Some(StepBound::Inline(b)) if &b.on_limit == role);
            let emits = step
                .then
                .iter()
                .any(|e| matches!(e, EffectSpec::EmitMessage { to_role, .. } if to_role == role));
            inline || emits || step.needs.iter().any(|n| need_names(n, role, authorizing))
        })
}

fn need_names(need: &NeedSpec, role: &RoleName, authorizing: &BTreeSet<&ClassName>) -> bool {
    match need {
        NeedSpec::Answer { roles, .. } => roles.contains(role),
        NeedSpec::Message { from_roles, .. } => from_roles.contains(role),
        NeedSpec::Any { of } => of.iter().any(|n| need_names(n, role, authorizing)),
        NeedSpec::Authorization(AuthorizationTarget::Fixed(class)) => authorizing.contains(class),
        NeedSpec::Authorization(AuthorizationTarget::FromCaseField {
            allowed_classes, ..
        }) => allowed_classes.iter().any(|c| authorizing.contains(c)),
        NeedSpec::Check { .. }
        | NeedSpec::Children { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. }
        | NeedSpec::BoundReached { .. } => false,
    }
}

fn verify_field(
    cases: &CasesSpec,
    (role, field): (&RoleName, &FieldName),
    owing: &BTreeSet<ProtocolName>,
    problems: &mut Vec<SpecProblem>,
) {
    for name in owing {
        let Some(proto) = cases.protocols().get(name) else {
            continue;
        };
        if !is_required_string(cases, &proto.data_schema, field) {
            problems.push(SpecProblem::new(
                &format!("roster.bindings.{role}.field"),
                format!("{field} is not a required string field of protocol {name}, where {role} owes; fix: add {field} as a required string to protocols.{name}.data, or bind {role} by another key"),
                SpecProblemKind::BindingFieldNotRequiredString,
            ));
        }
        for path in writes_of(proto, field) {
            problems.push(SpecProblem::new(
                &format!("protocols.{name}.{path}"),
                format!("{field} is the seat key of {role} and is written after open; fix: keep {field} fixed at open, and write another field"),
                SpecProblemKind::BindingFieldWritten,
            ));
        }
    }
}

fn is_required_string(cases: &CasesSpec, data: &SchemaName, field: &FieldName) -> bool {
    let Some(TypeSchemaKind::Struct { fields, .. }) = resolve(cases, cases.schemas().get(data))
    else {
        return false;
    };
    fields.get(field.as_str()).is_some_and(|f| {
        !f.optional
            && matches!(
                resolve(cases, Some(&f.schema)),
                Some(TypeSchemaKind::String { .. })
            )
    })
}

fn resolve<'a>(cases: &'a CasesSpec, schema: Option<&'a TypeSchema>) -> Option<&'a TypeSchemaKind> {
    let mut cur = schema?;
    let mut seen = BTreeSet::new();
    while let TypeSchemaKind::Ref(name) = &cur.kind {
        if !seen.insert(name) {
            return None;
        }
        cur = cases.schemas().get(name)?;
    }
    Some(&cur.kind)
}

fn writes_of(proto: &ProtocolSpec, field: &FieldName) -> Vec<String> {
    let managed = proto
        .engine_managed_fields
        .contains_key(field.as_str())
        .then(|| format!("engineManagedFields.{field}"));
    let written = |e: &EffectSpec| matches!(e, EffectSpec::RecordData { target_field, .. } if target_field == field.as_str());
    let effects = proto.steps.iter().flat_map(|step| {
        let at = step
            .then
            .iter()
            .enumerate()
            .filter(move |(_, e)| written(e));
        at.map(move |(i, _)| format!("steps.{}.then[{i}]", step.name))
    });
    managed.into_iter().chain(effects).collect()
}

fn verify_ancestor(
    cases: &CasesSpec,
    (role, ancestor): (&RoleName, &ProtocolName),
    owing: &BTreeSet<ProtocolName>,
    problems: &mut Vec<SpecProblem>,
) {
    let path = format!("roster.bindings.{role}.protocol");
    if !cases.protocols().contains_key(ancestor) {
        problems.push(SpecProblem::new(
            &path,
            format!("unknown protocol {ancestor}; fix: name a protocol of this spec"),
            SpecProblemKind::UnknownReference,
        ));
        return;
    }
    let roots = root_openable(cases);
    let reached = reach_avoiding(cases, &roots, ancestor);
    for q in owing.iter().filter(|q| *q != ancestor) {
        if roots.contains(q) {
            problems.push(SpecProblem::new(
                &path,
                format!("protocol {q}, where {role} owes, can open as a root, so it has no {ancestor} above it; fix: make {q} a child of {ancestor}, or bind {role} by field"),
                SpecProblemKind::BindingAncestorRoot,
            ));
        } else if let Some(route) = reached.get(q) {
            problems.push(SpecProblem::new(
                &path,
                format!("protocol {q}, where {role} owes, opens without {ancestor} above it: {route}; fix: open {q} only under {ancestor}, or bind {role} by field"),
                SpecProblemKind::BindingAncestorNotAbove,
            ));
        }
    }
}

fn root_openable(cases: &CasesSpec) -> BTreeSet<ProtocolName> {
    let children: BTreeSet<&ProtocolName> = cases
        .protocols()
        .values()
        .flat_map(|p| p.children.iter())
        .collect();
    cases
        .protocols()
        .keys()
        .filter(|name| *name == cases.root() || !children.contains(name))
        .cloned()
        .collect()
}

fn reach_avoiding(
    cases: &CasesSpec,
    roots: &BTreeSet<ProtocolName>,
    avoid: &ProtocolName,
) -> BTreeMap<ProtocolName, String> {
    let mut reached: BTreeMap<ProtocolName, String> = BTreeMap::new();
    let mut queue: VecDeque<ProtocolName> = VecDeque::new();
    for root in roots.iter().filter(|r| *r != avoid) {
        reached.insert(root.clone(), root.as_str().to_owned());
        queue.push_back(root.clone());
    }
    while let Some(cur) = queue.pop_front() {
        let route = reached.get(&cur).cloned().unwrap_or_default();
        let children = cases.protocols().get(&cur).map(|p| p.children.as_slice());
        for child in children.unwrap_or_default() {
            if child != avoid && !reached.contains_key(child) {
                reached.insert(child.clone(), format!("{route} -> {child}"));
                queue.push_back(child.clone());
            }
        }
    }
    reached
}
