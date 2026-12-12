use telar_core::protocol::{
    CaseId, ExactJson, FieldProblem, JsonPointer, NonEmptyString, ProblemCode, ValidatorId,
    ValidatorRegistry, ValueValidator,
};

fn issue_ref(value: &str) -> bool {
    let Some((owner, rest)) = value.split_once('/') else {
        return false;
    };
    let Some((repo, number)) = rest.split_once('#') else {
        return false;
    };
    !owner.is_empty()
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        && !matches!(repo, "" | "." | "..")
        && repo
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
        && !number.is_empty()
        && !number.starts_with('0')
        && number.bytes().all(|c| c.is_ascii_digit())
}

fn work_target(value: &str) -> bool {
    value.strip_prefix("group:").is_some_and(issue_ref)
        || value
            .strip_prefix("case:")
            .is_some_and(|id| CaseId::new(id).is_ok())
}

struct ReferenceValidator {
    id: ValidatorId,
    valid: fn(&str) -> bool,
    message: NonEmptyString,
    fix: NonEmptyString,
}

impl ValueValidator for ReferenceValidator {
    fn check(&self, value: &ExactJson, at: &JsonPointer) -> Vec<FieldProblem> {
        let code = match value.as_str() {
            Some(text) if (self.valid)(text) => return Vec::new(),
            Some(_) => ProblemCode::Validator(self.id.clone()),
            None => ProblemCode::WrongType,
        };
        vec![FieldProblem::new(
            at.clone(),
            code,
            self.message.clone(),
            self.fix.clone(),
        )]
    }
}

pub fn register_validators(registry: &mut ValidatorRegistry) {
    let mut register = |name: &str, valid: fn(&str) -> bool, message: &str, fix: &str| {
        if let (Ok(id), Ok(message), Ok(fix)) = (
            ValidatorId::new(name),
            NonEmptyString::new(message),
            NonEmptyString::new(fix),
        ) {
            registry.register(
                name,
                Box::new(ReferenceValidator {
                    id,
                    valid,
                    message,
                    fix,
                }),
            );
        }
    };
    register(
        "telar.std/issue-ref/1",
        issue_ref,
        "Expected a repository-qualified issue reference",
        "Use owner/repo#number with a positive issue number, such as example/project#1",
    );
    register(
        "telar.std/work-target/1",
        work_target,
        "Expected a case or repository-qualified group target",
        "Use case:c-000009 or group:example/project#1",
    );
}
