use telar_core::protocol::{Sha256Hex, parse_exact_json, validate_json_schema_with_patterns};

const SCHEMA: &str = include_str!("../../../../../docs/design/telar.lock.v1.schema.json");
const SHA256: &str = "^[0-9a-f]{64}$";

pub(super) fn validate_lock_document(raw: &str) -> Result<(), String> {
    let schema = parse_exact_json(SCHEMA).map_err(|err| err.to_string())?;
    let document = parse_exact_json(raw).map_err(|err| err.to_string())?;
    let sha256 = |value: &str| Sha256Hex::new(value).is_ok();
    let errors = validate_json_schema_with_patterns(&schema, &[], &[(SHA256, sha256)], &document);
    if let Some(first) = errors.first() {
        return Err(format!("{}: {}", first.path, first.message));
    }
    Ok(())
}
