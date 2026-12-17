use super::{
    DataMap, ExactJson, FieldPath, FieldProblem, FieldSchema, ProblemCode, TypeSchema,
    TypeSchemaKind, ValCtx, check_val, push_prob, run_validator,
};
use std::collections::BTreeMap;

pub(super) fn check_arr_val(
    ctx: ValCtx<'_>,
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &FieldPath<'_>,
    out: &mut Vec<FieldProblem>,
) {
    let TypeSchemaKind::Array { item, non_empty } = kind else {
        return;
    };
    let Some(arr) = value.as_array() else {
        push_prob(
            out,
            path,
            ProblemCode::WrongType,
            "expected array",
            "provide an array",
        );
        return;
    };
    if *non_empty && arr.is_empty() {
        push_prob(
            out,
            path,
            ProblemCode::TooShort,
            "expected non-empty array",
            "provide at least one item",
        );
    }
    for (idx, elem) in arr.iter().enumerate() {
        check_val(
            ctx.without_variants(),
            item,
            elem,
            &FieldPath::Index(path, idx),
            out,
        );
    }
}

pub(super) fn check_struct_val(
    ctx: ValCtx<'_>,
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &FieldPath<'_>,
    (union_tag, out): (Option<&str>, &mut Vec<FieldProblem>),
) {
    let TypeSchemaKind::Struct { fields, validator } = kind else {
        return;
    };
    let Some(obj) = value.as_object() else {
        push_prob(
            out,
            path,
            ProblemCode::WrongType,
            "expected object",
            "provide an object",
        );
        return;
    };
    check_fields(ctx, fields, obj, path, (union_tag, out));
    if let Some(vid) = validator {
        run_validator(ctx, vid, value, path, out);
    }
}

pub(super) fn check_fields(
    ctx: ValCtx<'_>,
    fields: &BTreeMap<String, FieldSchema>,
    obj: &DataMap,
    path: &FieldPath<'_>,
    (union_tag, out): (Option<&str>, &mut Vec<FieldProblem>),
) {
    for key in obj.keys() {
        if !fields.contains_key(key) && union_tag != Some(key.as_str()) {
            push_prob(
                out,
                &FieldPath::Field(path, key),
                ProblemCode::UnknownField,
                format!("unknown field {key:?}"),
                format!("remove unknown field {key:?}"),
            );
        }
    }
    let inner_ctx = ctx.without_variants();
    for (name, field) in fields {
        match obj.get(name) {
            Some(val) => check_val(
                inner_ctx,
                &field.schema,
                val,
                &FieldPath::Field(path, name),
                out,
            ),
            None if !field.optional => push_prob(
                out,
                &FieldPath::Field(path, name),
                ProblemCode::Missing,
                format!("missing field {name:?}"),
                format!("add required field {name:?}"),
            ),
            None => {}
        }
    }
}

fn allowed_union_variants<'a>(
    variants: &'a BTreeMap<String, TypeSchema>,
    allowed_variants: Option<&'a [String]>,
) -> Vec<&'a str> {
    allowed_variants.map_or_else(
        || variants.keys().map(String::as_str).collect(),
        |list| {
            let mut v: Vec<&str> = list
                .iter()
                .map(String::as_str)
                .filter(|name| variants.contains_key(*name))
                .collect();
            v.sort_unstable();
            v.dedup();
            v
        },
    )
}

pub(super) fn check_union_val(
    ctx: ValCtx<'_>,
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &FieldPath<'_>,
    out: &mut Vec<FieldProblem>,
) {
    let TypeSchemaKind::Union { tag, variants } = kind else {
        return;
    };
    let Some(obj) = value.as_object() else {
        push_prob(
            out,
            path,
            ProblemCode::WrongType,
            "expected union object",
            "provide an object",
        );
        return;
    };
    let allowed = || allowed_union_variants(variants, ctx.allowed_variants).join(", ");
    let Some(tag_val) = obj.get(tag).and_then(ExactJson::as_str) else {
        let allowed_str = allowed();
        push_prob(
            out,
            &FieldPath::Field(path, tag),
            ProblemCode::WrongVariant,
            format!("missing or non-string union tag {tag:?}"),
            format!("set {tag:?} to one of: {allowed_str}"),
        );
        return;
    };
    let Some(variant) = variants.get(tag_val).filter(|_| {
        ctx.allowed_variants
            .is_none_or(|names| names.iter().any(|name| name == tag_val))
    }) else {
        let allowed_str = allowed();
        push_prob(
            out,
            &FieldPath::Field(path, tag),
            ProblemCode::WrongVariant,
            format!("variant {tag_val:?} is not allowed; allowed: {allowed_str}"),
            format!("set {tag:?} to one of: {allowed_str}"),
        );
        return;
    };
    let resolved = if let TypeSchemaKind::Ref(target) = &variant.kind {
        ctx.schemas.get(target).unwrap_or(variant)
    } else {
        variant
    };
    if matches!(resolved.kind, TypeSchemaKind::Struct { .. }) {
        check_struct_val(ctx, &resolved.kind, value, path, (Some(tag.as_str()), out));
    } else {
        check_val(ctx.without_variants(), variant, value, path, out);
    }
}
