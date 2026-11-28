use super::admit_wire::{RawSpec, convert_raw_spec};
use super::ids::{CasesHash, RosterHash, SpecHash};
use super::jcs::{ExactJson, JsonNumber, canonicalize_json, parse_exact_json, sha256_hex};
use super::json_schema::{cmp_exact_number, join_path, validate_json_schema};
use super::spec::{CasesSpec, InstallationSpec, SpecProblem, SpecProblemKind, SpecVersion};
use core::cmp::Ordering;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

const SPEC_SCHEMA_JSON: &str = include_str!("../../../../../docs/design/telar.spec.v1.schema.json");
static SPEC_SCHEMA: OnceLock<ExactJson> = OnceLock::new();

pub fn spec_schema_value() -> Result<&'static ExactJson, String> {
    if let Some(val) = SPEC_SCHEMA.get() {
        return Ok(val);
    }
    let parsed = parse_exact_json(SPEC_SCHEMA_JSON).map_err(|err| err.to_string())?;
    Ok(SPEC_SCHEMA.get_or_init(|| parsed))
}

pub(super) fn admit_cases_json(raw: &str) -> Result<CasesSpec, Vec<SpecProblem>> {
    let exact = parse_exact_json(raw).map_err(|err| {
        vec![SpecProblem::new(
            err.path(),
            err.detail(),
            SpecProblemKind::InvalidJson,
        )]
    })?;
    let Some(obj) = exact.as_object() else {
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
    let empty = || ExactJson::Object(BTreeMap::new());
    let roster = BTreeMap::from([
        (String::from("seating"), empty()),
        (String::from("caps"), empty()),
        (String::from("grants"), empty()),
    ]);
    wrapped.insert(String::from("roster"), ExactJson::Object(roster));
    let full = ExactJson::Object(wrapped);
    Ok(admit_installation_exact(&full, &full.to_value())?
        .cases()
        .clone())
}

pub(super) fn admit_installation_exact(
    exact: &ExactJson,
    value: &Value,
) -> Result<InstallationSpec, Vec<SpecProblem>> {
    let schema = spec_schema_value().map_err(json_err)?;
    let shape_errs = validate_json_schema(schema, &[], exact);
    if !shape_errs.is_empty() {
        return Err(shape_errs
            .into_iter()
            .map(|e| SpecProblem::new(&e.path, e.message, SpecProblemKind::SchemaViolation))
            .collect());
    }
    let mut num_errs = Vec::new();
    for (key, val) in exact.as_object().into_iter().flatten() {
        if key != "roster" {
            check_canonical_numbers_at(val, key, &mut num_errs);
        }
    }
    if !num_errs.is_empty() {
        return Err(num_errs);
    }
    let raw: RawSpec =
        serde_json::from_value(value.clone()).map_err(|err| decode_err(err.to_string()))?;
    let Some(root_obj) = value.as_object() else {
        return Err(decode_err(String::from("expected spec object")));
    };
    let (canon_cases, cases_hash, canon_roster, roster_hash, spec) =
        compute_hashes(root_obj, value)?;
    let hashes = (
        canon_cases,
        cases_hash.clone(),
        canon_roster,
        roster_hash.clone(),
    );
    let (mut cases, roster) = convert_raw_spec(raw, exact, hashes)?;
    let mut problems = Vec::new();
    super::admit_verify::verify_semantics(&mut cases, &roster, &mut problems);
    if !problems.is_empty() {
        return Err(problems);
    }
    let ver = SpecVersion {
        spec,
        cases: cases_hash,
        roster: roster_hash,
    };
    Ok(InstallationSpec::new(ver, cases, roster))
}

type HashBundle = (String, CasesHash, String, RosterHash, SpecHash);
type CanonRes<T> = Result<(String, T), Vec<SpecProblem>>;

fn canon_hash<T, E: ToString>(
    val: &Value,
    wrap: impl FnOnce(String) -> Result<T, E>,
) -> CanonRes<T> {
    let canon = canonicalize_json(val).map_err(|e| json_err(e.to_string()))?;
    let hash = wrap(sha256_hex(&canon)).map_err(|e| json_err(e.to_string()))?;
    Ok((canon, hash))
}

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
    let (canon_cases, cases_hash) = canon_hash(&Value::Object(cases_map), CasesHash::new)?;
    let (canon_roster, roster_hash) = canon_hash(&roster_val, RosterHash::new)?;
    let (_, spec_hash) = canon_hash(full, SpecHash::new)?;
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

fn check_canonical_numbers_at(node: &ExactJson, path: &str, problems: &mut Vec<SpecProblem>) {
    match node {
        ExactJson::Number(num) if !round_trips_canonical(num) => {
            let msg = format!("number {} is not exact in canonical JSON", num.as_str());
            problems.push(SpecProblem::new(
                path,
                msg,
                SpecProblemKind::SchemaViolation,
            ));
        }
        ExactJson::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                check_canonical_numbers_at(item, &format!("{path}[{i}]"), problems);
            }
        }
        ExactJson::Object(map) => {
            for (key, val) in map {
                check_canonical_numbers_at(val, &join_path(path, key), problems);
            }
        }
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::String(_) | ExactJson::Number(_) => {}
    }
}

fn round_trips_canonical(num: &JsonNumber) -> bool {
    canonicalize_json(&Value::Number(num.to_serde_number()))
        .ok()
        .and_then(|canon| JsonNumber::parse(&canon).ok())
        .is_some_and(|stored| cmp_exact_number(num, &stored) == Ordering::Equal)
}
