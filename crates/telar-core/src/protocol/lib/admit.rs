use super::admit_wire::{RawSpec, convert_raw_spec};
use super::ids::{CasesHash, RosterHash, SpecHash};
use super::jcs::{canonicalize_json, parse_strict_json, sha256_hex};
use super::json_schema::validate_json_schema;
use super::spec::{CasesSpec, InstallationSpec, SpecProblem, SpecProblemKind, SpecVersion};
use serde_json::{Map, Value, json};
use std::sync::OnceLock;

const SPEC_SCHEMA_JSON: &str = include_str!("../../../../../docs/design/telar.spec.v1.schema.json");
static SPEC_SCHEMA: OnceLock<Value> = OnceLock::new();

pub fn spec_schema_value() -> Result<&'static Value, String> {
    if let Some(val) = SPEC_SCHEMA.get() {
        return Ok(val);
    }
    let parsed = parse_strict_json(SPEC_SCHEMA_JSON).map_err(|err| err.to_string())?;
    Ok(SPEC_SCHEMA.get_or_init(|| parsed))
}

pub(super) fn admit_cases_json(raw: &str) -> Result<CasesSpec, Vec<SpecProblem>> {
    let value = parse_strict_json(raw).map_err(|err| json_err(err.to_string()))?;
    let Some(obj) = value.as_object() else {
        return Err(decode_err(String::from("expected cases spec object")));
    };
    if obj.contains_key("roster") {
        return Err(vec![SpecProblem::new(
            "roster",
            "cases artifact must not contain roster",
            SpecProblemKind::SchemaViolation,
        )]);
    }
    let mut wrapped = obj.clone();
    wrapped.insert(
        String::from("roster"),
        json!({ "seating": {}, "caps": {}, "grants": {} }),
    );
    Ok(admit_installation_value(&Value::Object(wrapped))?
        .cases()
        .clone())
}

pub(super) fn admit_installation_value(
    value: &Value,
) -> Result<InstallationSpec, Vec<SpecProblem>> {
    let schema = spec_schema_value().map_err(json_err)?;
    let shape_errs = validate_json_schema(schema, &[], value);
    if !shape_errs.is_empty() {
        return Err(shape_errs
            .into_iter()
            .map(|e| SpecProblem::new(&e.path, e.message, SpecProblemKind::SchemaViolation))
            .collect());
    }
    let raw: RawSpec =
        serde_json::from_value(value.clone()).map_err(|err| decode_err(err.to_string()))?;
    let Some(root_obj) = value.as_object() else {
        return Err(decode_err(String::from("expected spec object")));
    };
    let (canon_cases, cases_hash, canon_roster, roster_hash, spec_hash) =
        compute_hashes(root_obj, value)?;
    let (cases, roster) = convert_raw_spec(
        raw,
        canon_cases,
        cases_hash.clone(),
        canon_roster,
        roster_hash.clone(),
    )?;
    Ok(InstallationSpec::new(
        SpecVersion {
            spec: spec_hash,
            cases: cases_hash,
            roster: roster_hash,
        },
        cases,
        roster,
    ))
}

type HashBundle = (String, CasesHash, String, RosterHash, SpecHash);

fn compute_hashes(
    root_obj: &Map<String, Value>,
    full: &Value,
) -> Result<HashBundle, Vec<SpecProblem>> {
    let mut cases_map = root_obj.clone();
    let roster_val = cases_map.remove("roster").ok_or_else(|| {
        vec![SpecProblem::new(
            "roster",
            "missing roster",
            SpecProblemKind::SchemaViolation,
        )]
    })?;
    let canon_cases =
        canonicalize_json(&Value::Object(cases_map)).map_err(|e| json_err(e.to_string()))?;
    let canon_roster = canonicalize_json(&roster_val).map_err(|e| json_err(e.to_string()))?;
    let canon_spec = canonicalize_json(full).map_err(|e| json_err(e.to_string()))?;
    let cases_hash =
        CasesHash::new(sha256_hex(&canon_cases)).map_err(|e| json_err(e.to_string()))?;
    let roster_hash =
        RosterHash::new(sha256_hex(&canon_roster)).map_err(|e| json_err(e.to_string()))?;
    let spec_hash = SpecHash::new(sha256_hex(&canon_spec)).map_err(|e| json_err(e.to_string()))?;
    Ok((
        canon_cases,
        cases_hash,
        canon_roster,
        roster_hash,
        spec_hash,
    ))
}

fn json_err(msg: String) -> Vec<SpecProblem> {
    vec![SpecProblem::new("", msg, SpecProblemKind::InvalidJson)]
}

fn decode_err(msg: String) -> Vec<SpecProblem> {
    vec![SpecProblem::new("", msg, SpecProblemKind::SchemaViolation)]
}
