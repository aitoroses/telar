use super::ids::{ProtocolName, SchemaName};
use super::schema::{FieldSchema, TypeSchema, TypeSchemaKind};
use super::spec::{CasesSpec, SpecProblem, SpecProblemKind};
use super::spec_protocol::{DisplaySpec, NeedSpec, ProtocolSpec, StepBound, StepSpec};
use super::template::{GuideTemplate, ParsedTemplate, TemplateErrorKind};
use std::collections::{BTreeMap, BTreeSet};

type FieldMap = BTreeMap<String, FieldSchema>;

pub(super) fn verify_and_compile_guides(cases: &mut CasesSpec, problems: &mut Vec<SpecProblem>) {
    let schemas = cases.schemas().clone();
    let checks: BTreeMap<_, _> = cases
        .checks()
        .iter()
        .map(|(k, v)| (k.clone(), v.input_schema.clone()))
        .collect();
    let messages: BTreeMap<_, _> = cases
        .messages()
        .iter()
        .map(|(k, v)| (k.clone(), v.payload_schema.clone()))
        .collect();
    let roles: BTreeSet<_> = cases.roles().keys().cloned().collect();
    let empty = FieldMap::new();

    for (rname, guide) in cases.role_guides_mut() {
        compile_guide(guide, &empty, &format!("roles.{rname}.guide"), problems);
    }
    for (cname, decl) in cases.classes_mut() {
        if let Some(guide) = decl.guide.as_mut() {
            compile_guide(guide, &empty, &format!("classes.{cname}.guide"), problems);
        }
    }
    for (cid, decl) in cases.checks_mut() {
        let fields = struct_fields(&decl.input_schema, &schemas);
        if let Some(guide) = decl.guide.as_mut() {
            compile_guide(guide, &fields, &format!("checks.{cid}.guide"), problems);
        }
    }
    for (aid, decl) in cases.actions_mut() {
        let mut fields = struct_fields(&decl.input_schema, &schemas);
        fields.extend(struct_fields(&decl.output_schema, &schemas));
        if let Some(guide) = decl.guide.as_mut() {
            compile_guide(guide, &fields, &format!("actions.{aid}.guide"), problems);
        }
    }
    for (sname, schema) in &schemas {
        verify_schema_guides(schema, &format!("schemas.{sname}"), problems);
    }
    for (pname, proto) in cases.protocols_mut() {
        verify_protocol_guides(
            pname,
            proto,
            (&schemas, &checks, &messages, &roles),
            problems,
        );
    }
}

type Lookup<'a> = (
    &'a BTreeMap<SchemaName, TypeSchema>,
    &'a BTreeMap<super::ids::CheckId, SchemaName>,
    &'a BTreeMap<super::ids::MessageKindName, SchemaName>,
    &'a BTreeSet<super::ids::RoleName>,
);

fn verify_protocol_guides(
    pname: &ProtocolName,
    proto: &mut ProtocolSpec,
    (schemas, checks, messages, roles): Lookup<'_>,
    problems: &mut Vec<SpecProblem>,
) {
    let ppath = format!("protocols.{pname}");
    for role in proto.role_briefs.keys() {
        if !roles.contains(role) {
            problems.push(SpecProblem::new(
                &format!("{ppath}.roleBriefs.{role}"),
                format!("unknown role {role}"),
                SpecProblemKind::UnknownReference,
            ));
        }
    }
    let case_fields = struct_fields(&proto.data_schema, schemas);
    if let Some(display) = proto.display.as_mut() {
        verify_display_guides(display, &case_fields, &ppath, problems);
    }
    if let Some(guide) = proto.guide.as_mut() {
        let path = format!("{ppath}.guide");
        compile_guide(guide, &case_fields, &path, problems);
    }
    if let Some(withdraw) = proto.withdraw.as_mut()
        && let Some(guide) = withdraw.guide.as_mut()
    {
        let path = format!("{ppath}.withdraw.guide");
        compile_guide(guide, &case_fields, &path, problems);
    }
    for (bname, bound) in &mut proto.bounds {
        if let Some(guide) = bound.guide.as_mut() {
            let path = format!("{ppath}.bounds.{bname}.guide");
            compile_guide(guide, &case_fields, &path, problems);
        }
    }
    for (si, step) in proto.steps.iter_mut().enumerate() {
        let spath = format!("{ppath}.steps[{si}]");
        verify_step_guides(
            step,
            &spath,
            (&case_fields, schemas, checks, messages),
            problems,
        );
    }
}

fn verify_display_guides(
    display: &mut DisplaySpec,
    case_fields: &FieldMap,
    ppath: &str,
    problems: &mut Vec<SpecProblem>,
) {
    if let Some(title) = display.title.as_mut() {
        compile_guide(
            title,
            case_fields,
            &format!("{ppath}.display.title"),
            problems,
        );
    }
    if let Some(prompt) = display.prompt.as_mut() {
        compile_guide(
            prompt,
            case_fields,
            &format!("{ppath}.display.prompt"),
            problems,
        );
    }
    if let Some(link) = display.link.as_mut() {
        compile_guide(
            link,
            case_fields,
            &format!("{ppath}.display.link"),
            problems,
        );
    }
}

type StepLookup<'a> = (
    &'a FieldMap,
    &'a BTreeMap<SchemaName, TypeSchema>,
    &'a BTreeMap<super::ids::CheckId, SchemaName>,
    &'a BTreeMap<super::ids::MessageKindName, SchemaName>,
);

fn verify_step_guides(
    step: &mut StepSpec,
    spath: &str,
    (case_fields, schemas, checks, messages): StepLookup<'_>,
    problems: &mut Vec<SpecProblem>,
) {
    if let Some(guide) = step.guide.as_mut() {
        compile_guide(guide, case_fields, &format!("{spath}.guide"), problems);
    }
    if let Some(StepBound::Inline(bound)) = step.bound.as_mut()
        && let Some(guide) = bound.guide.as_mut()
    {
        compile_guide(
            guide,
            case_fields,
            &format!("{spath}.bound.guide"),
            problems,
        );
    }
    let needs = step.needs.clone();
    for (ni, need) in needs.iter().enumerate() {
        verify_need_guides(
            need,
            (
                &mut step.need_guides,
                &[ni],
                &format!("{spath}.needs[{ni}]"),
            ),
            (case_fields, schemas, checks, messages),
            problems,
        );
    }
}

type NeedGuideMap = BTreeMap<Vec<usize>, GuideTemplate>;

fn verify_need_guides(
    need: &NeedSpec,
    (guides, idx, npath): (&mut NeedGuideMap, &[usize], &str),
    lookup @ (case_fields, schemas, checks, messages): StepLookup<'_>,
    problems: &mut Vec<SpecProblem>,
) {
    if let Some(guide) = guides.get_mut(idx) {
        let fields = need_fields(need, case_fields, schemas, checks, messages);
        compile_guide(guide, &fields, &format!("{npath}.guide"), problems);
    }
    if let NeedSpec::Any { of } = need {
        for (bi, sub) in of.iter().enumerate() {
            let mut next = idx.to_vec();
            next.push(bi);
            verify_need_guides(
                sub,
                (guides, &next, &format!("{npath}.of[{bi}]")),
                lookup,
                problems,
            );
        }
    }
}

fn need_fields(
    need: &NeedSpec,
    case_fields: &FieldMap,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    checks: &BTreeMap<super::ids::CheckId, SchemaName>,
    messages: &BTreeMap<super::ids::MessageKindName, SchemaName>,
) -> FieldMap {
    let mut fields = case_fields.clone();
    match need {
        NeedSpec::Check { check, .. } => {
            if let Some(input) = checks.get(check) {
                fields.extend(struct_fields(input, schemas));
            }
        }
        NeedSpec::Message { message_kind, .. } => {
            if let Some(payload) = messages.get(message_kind) {
                fields.extend(struct_fields(payload, schemas));
            }
        }
        NeedSpec::Any { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. }
        | NeedSpec::BoundReached { .. } => {}
    }
    fields
}

fn verify_schema_guides(schema: &TypeSchema, path: &str, problems: &mut Vec<SpecProblem>) {
    if let Some(raw) = &schema.annotations.guide {
        let fields = match &schema.kind {
            TypeSchemaKind::Struct { fields, .. } => fields.clone(),
            TypeSchemaKind::String { .. }
            | TypeSchemaKind::Number { .. }
            | TypeSchemaKind::Boolean { .. }
            | TypeSchemaKind::Literal(_)
            | TypeSchemaKind::Enum { .. }
            | TypeSchemaKind::Array { .. }
            | TypeSchemaKind::Union { .. }
            | TypeSchemaKind::Ref(_) => FieldMap::new(),
        };
        let mut tmpl = GuideTemplate::unparsed(raw.as_str().to_owned());
        compile_guide(&mut tmpl, &fields, &format!("{path}.guide"), problems);
    }
    match &schema.kind {
        TypeSchemaKind::Struct { fields, .. } => {
            for (fname, field) in fields {
                verify_schema_guides(
                    &field.schema,
                    &format!("{path}.fields.{fname}.schema"),
                    problems,
                );
            }
        }
        TypeSchemaKind::Union { variants, .. } => {
            for (vname, variant) in variants {
                verify_schema_guides(variant, &format!("{path}.variants.{vname}"), problems);
            }
        }
        TypeSchemaKind::Array { item, .. } => {
            verify_schema_guides(item, &format!("{path}.item"), problems);
        }
        TypeSchemaKind::String { .. }
        | TypeSchemaKind::Number { .. }
        | TypeSchemaKind::Boolean { .. }
        | TypeSchemaKind::Literal(_)
        | TypeSchemaKind::Enum { .. }
        | TypeSchemaKind::Ref(_) => {}
    }
}

fn compile_guide(
    guide: &mut GuideTemplate,
    fields: &FieldMap,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) {
    match ParsedTemplate::parse_guide(guide.raw(), fields) {
        Ok(parsed) => guide.set_parsed(parsed),
        Err((TemplateErrorKind::UnknownField, msg)) => {
            problems.push(SpecProblem::new(
                path,
                msg,
                SpecProblemKind::UnknownReference,
            ));
        }
        Err((TemplateErrorKind::Syntax, msg)) => {
            problems.push(SpecProblem::new(
                path,
                msg,
                SpecProblemKind::SchemaViolation,
            ));
        }
    }
}

fn struct_fields(name: &SchemaName, schemas: &BTreeMap<SchemaName, TypeSchema>) -> FieldMap {
    let Some(mut cur) = schemas.get(name) else {
        return FieldMap::new();
    };
    let mut seen = BTreeSet::new();
    while let TypeSchemaKind::Ref(target) = &cur.kind {
        if !seen.insert(target) {
            return FieldMap::new();
        }
        let Some(next) = schemas.get(target) else {
            return FieldMap::new();
        };
        cur = next;
    }
    match &cur.kind {
        TypeSchemaKind::Struct { fields, .. } => fields.clone(),
        TypeSchemaKind::String { .. }
        | TypeSchemaKind::Number { .. }
        | TypeSchemaKind::Boolean { .. }
        | TypeSchemaKind::Literal(_)
        | TypeSchemaKind::Enum { .. }
        | TypeSchemaKind::Array { .. }
        | TypeSchemaKind::Union { .. }
        | TypeSchemaKind::Ref(_) => FieldMap::new(),
    }
}
