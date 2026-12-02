use telar_core::protocol::{
    ExactJson, FieldProblem, JsonPointer, NonEmptyString, ProblemCode, ValidatorId,
    ValidatorRegistry, ValueValidator,
};
use telar_core::world::TimestampMs;

pub const ISO_UTC_VALIDATOR_ID: &str = "telar.std/iso-utc/1";

const INVALID_MESSAGE: &str =
    "must be a valid UTC ISO-8601 timestamp ending in Z (for example 2026-12-02T14:00:00Z)";
const INVALID_FIX: &str =
    "provide a valid UTC ISO-8601 timestamp ending in Z (for example 2026-12-02T14:00:00Z)";

#[must_use]
pub fn check_iso_utc_str(text: &str, at: &JsonPointer) -> Vec<FieldProblem> {
    if TimestampMs::parse_iso_utc(text).is_ok() {
        return Vec::new();
    }
    let Ok(vid) = ValidatorId::new(ISO_UTC_VALIDATOR_ID) else {
        return Vec::new();
    };
    let Ok(message) = NonEmptyString::new(INVALID_MESSAGE) else {
        return Vec::new();
    };
    let Ok(fix) = NonEmptyString::new(INVALID_FIX) else {
        return Vec::new();
    };
    vec![FieldProblem::new(
        at.clone(),
        ProblemCode::Validator(vid),
        message,
        fix,
    )]
}

#[derive(Debug, Default, Clone, Copy)]
pub struct IsoUtcValidator;

impl ValueValidator for IsoUtcValidator {
    fn check(&self, value: &ExactJson, at: &JsonPointer) -> Vec<FieldProblem> {
        let Some(text) = value.as_str() else {
            let Ok(message) = NonEmptyString::new("expected string for UTC ISO-8601 timestamp")
            else {
                return Vec::new();
            };
            let Ok(fix) = NonEmptyString::new(INVALID_FIX) else {
                return Vec::new();
            };
            return vec![FieldProblem::new(
                at.clone(),
                ProblemCode::WrongType,
                message,
                fix,
            )];
        };
        check_iso_utc_str(text, at)
    }
}

pub fn register_validators(registry: &mut ValidatorRegistry) {
    registry.register(ISO_UTC_VALIDATOR_ID, Box::new(IsoUtcValidator));
}
