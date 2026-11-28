use super::queries::OpenDebt;
use crate::protocol::{
    CaseId, CasesSpec, DataMap, ExactJson, FieldProblem, FieldProblems, FieldSchema, Instructions,
    JsonPointer, LiteralValue, NonEmptyString, ProblemCode, RoleName, SchemaName, TypeAnnotations,
    TypeSchema, TypeSchemaKind, ValidatorRegistry, build_instructions, check_value_problems,
};
use crate::trail::AnswerShape;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedAnswer {
    case_id: CaseId,
    role: RoleName,
    shape: AnswerShape,
    payload: DataMap,
}

impl AdmittedAnswer {
    #[must_use]
    pub const fn case_id(&self) -> &CaseId {
        &self.case_id
    }

    #[must_use]
    pub const fn role(&self) -> &RoleName {
        &self.role
    }

    #[must_use]
    pub const fn shape(&self) -> &AnswerShape {
        &self.shape
    }

    #[must_use]
    pub const fn payload(&self) -> &DataMap {
        &self.payload
    }

    pub(super) fn into_parts(self) -> (CaseId, RoleName, AnswerShape, DataMap) {
        (self.case_id, self.role, self.shape, self.payload)
    }
}

pub fn check_answer(
    spec: &CasesSpec,
    debt: &OpenDebt,
    payload: &DataMap,
    validators: &ValidatorRegistry,
) -> Result<AdmittedAnswer, FieldProblems> {
    check_answer_owned(spec, debt, payload.clone(), validators)
}

pub(super) fn check_answer_owned(
    spec: &CasesSpec,
    debt: &OpenDebt,
    payload: DataMap,
    validators: &ValidatorRegistry,
) -> Result<AdmittedAnswer, FieldProblems> {
    let root = resolve_debt_schema(spec, &debt.shape).ok_or_else(|| {
        let msg = NonEmptyString::fallback_non_empty(
            &format!("unknown answer schema {}", debt.shape.as_str()),
            "unknown schema",
        );
        let fix = NonEmptyString::fallback_non_empty(
            "declare the answer schema in spec.schemas",
            "fix schema",
        );
        FieldProblems::single(FieldProblem::new(
            JsonPointer::root(),
            ProblemCode::WrongType,
            msg,
            fix,
        ))
    })?;
    let problems = check_value_problems(
        &root,
        &ExactJson::Object(payload.clone()),
        spec.schemas(),
        validators,
        debt.variants.as_deref(),
    );
    if let Some(errs) = FieldProblems::from_vec(problems) {
        return Err(errs);
    }
    Ok(AdmittedAnswer {
        case_id: debt.case_id.clone(),
        role: debt.role.clone(),
        shape: debt.shape.clone(),
        payload,
    })
}

#[must_use]
pub fn answer_instructions(spec: &CasesSpec, debt: &OpenDebt) -> Instructions {
    answer_instructions_with_variants(spec, debt, debt.variants.as_deref())
}

#[must_use]
pub fn answer_instructions_for_variant(
    spec: &CasesSpec,
    debt: &OpenDebt,
    variant: &str,
) -> Option<Instructions> {
    let full = answer_instructions(spec, debt);
    full.variants.iter().any(|v| v == variant).then(|| {
        let only = [variant.to_owned()];
        answer_instructions_with_variants(spec, debt, Some(&only))
    })
}

fn answer_instructions_with_variants(
    spec: &CasesSpec,
    debt: &OpenDebt,
    allowed_variants: Option<&[String]>,
) -> Instructions {
    let shape =
        SchemaName::new(debt.shape.as_str()).unwrap_or_else(|_| SchemaName::bound_resolution());
    let Some(root) = resolve_debt_schema(spec, &debt.shape) else {
        return Instructions {
            shape,
            variants: Vec::new(),
            fields: Vec::new(),
        };
    };
    build_instructions(shape, &root, spec.schemas(), allowed_variants)
}

fn resolve_debt_schema(spec: &CasesSpec, shape: &AnswerShape) -> Option<TypeSchema> {
    shape.as_schema().map_or_else(
        || Some(bound_resolution_schema()),
        |name| spec.schemas().get(name).cloned(),
    )
}

fn bound_variant(tag: &str, field: &str, desc: &str) -> TypeSchema {
    let tag_lit = TypeSchema::new(TypeSchemaKind::Literal(LiteralValue::String(
        tag.to_owned(),
    )));
    let text = TypeSchema::with_annotations(
        TypeSchemaKind::String {
            brand: None,
            non_empty: true,
            max_length: None,
            validator: None,
        },
        TypeAnnotations {
            description: NonEmptyString::new(desc).ok(),
            examples: Vec::new(),
            audience: None,
        },
    );
    let req = |schema| FieldSchema {
        schema,
        optional: false,
    };
    TypeSchema::new(TypeSchemaKind::Struct {
        fields: BTreeMap::from([
            (String::from("_tag"), req(tag_lit)),
            (field.to_owned(), req(text)),
        ]),
        validator: None,
    })
}

fn bound_resolution_schema() -> TypeSchema {
    TypeSchema::new(TypeSchemaKind::Union {
        tag: String::from("_tag"),
        variants: BTreeMap::from([
            (
                String::from("Hold"),
                bound_variant("Hold", "rationale", "Why the case continues on hold"),
            ),
            (
                String::from("Abort"),
                bound_variant("Abort", "reason", "Why the case is aborted"),
            ),
        ]),
    })
}
