use super::admit_wire::{RawSpec, convert_raw_spec};
use super::ids::{CasesHash, RosterHash, SpecHash};
use super::jcs::{ExactJson, canonicalize_json, parse_exact_json, sha256_hex};
use super::json_schema::validate_json_schema;
use super::rules::RulesSpec;
use super::spec::{CasesSpec, InstallationSpec, SpecProblem, SpecProblemKind, SpecVersion};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Admit {
    Installation,
    PinnedArtifact,
}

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
    let ExactJson::Object(mut obj) = parse_exact_json(raw).map_err(|err| {
        vec![SpecProblem::new(
            err.path(),
            err.detail(),
            SpecProblemKind::InvalidJson,
        )]
    })?
    else {
        return Err(decode_err(String::from("expected cases spec object")));
    };
    if obj.contains_key("roster") {
        return Err(vec![SpecProblem::new(
            "roster",
            "cases artifact must not contain roster",
            SpecProblemKind::SchemaViolation,
        )]);
    }
    let rules = obj.remove("rules");
    let mut exact = ExactJson::Object(obj);
    let canon_cases = exact.to_json_string();
    let cases_hash =
        CasesHash::new(sha256_hex(&canon_cases)).map_err(|e| json_err(e.to_string()))?;
    if let ExactJson::Object(map) = &mut exact {
        if let Some(r) = rules {
            map.insert(String::from("rules"), r);
        }
        map.remove("governedBy");
        map.insert(String::from("roster"), empty_roster_json());
    }
    let errs = validate_json_schema(spec_schema_value().map_err(json_err)?, &[], &exact);
    if !errs.is_empty() {
        return Err(errs
            .into_iter()
            .map(|e| SpecProblem::new(&e.path, e.message, SpecProblemKind::SchemaViolation))
            .collect());
    }
    let parsed: RawSpec = serde_json::from_str(raw).map_err(|e| decode_err(e.to_string()))?;
    let zero = RosterHash::new("0".repeat(64)).map_err(|e| json_err(e.to_string()))?;
    let (mut cases, roster) = convert_raw_spec(
        parsed,
        &exact,
        (canon_cases, cases_hash, String::new(), zero),
    )?;
    let mut problems = Vec::new();
    super::admit_verify::verify_semantics(&mut cases, &roster, &mut problems);
    if problems.is_empty() {
        Ok(cases)
    } else {
        Err(problems)
    }
}

fn empty_roster_json() -> ExactJson {
    let empty = || ExactJson::Object(BTreeMap::new());
    ExactJson::Object(BTreeMap::from([
        (String::from("seating"), empty()),
        (String::from("caps"), empty()),
        (String::from("grants"), empty()),
    ]))
}

pub(super) fn admit_installation_exact(
    exact: &ExactJson,
    value: &Value,
    admit: Admit,
) -> Result<InstallationSpec, Vec<SpecProblem>> {
    let schema = spec_schema_value().map_err(json_err)?;
    let (checked_exact, checked_value) = if admit == Admit::PinnedArtifact {
        (strip_legacy_exact(exact), strip_legacy_value(value))
    } else {
        (exact.clone(), value.clone())
    };
    let shape_errs = validate_json_schema(schema, &[], &checked_exact);
    if !shape_errs.is_empty() {
        return Err(shape_errs
            .into_iter()
            .map(|e| SpecProblem::new(&e.path, e.message, SpecProblemKind::SchemaViolation))
            .collect());
    }
    let raw: RawSpec =
        serde_json::from_value(checked_value).map_err(|err| decode_err(err.to_string()))?;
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
    if admit == Admit::Installation {
        super::admit_verify::verify_new_installation_rules(&cases, &mut problems);
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let rules = admit_rules(exact)?;
    let ver = SpecVersion {
        spec,
        cases: cases_hash,
        roster: roster_hash,
    };
    Ok(InstallationSpec::new(ver, (cases, roster, rules)))
}

fn strip_legacy_exact(exact: &ExactJson) -> ExactJson {
    let Some(obj) = exact.as_object() else {
        return exact.clone();
    };
    if !obj.contains_key("governedBy") {
        return exact.clone();
    }
    let mut cleaned = obj.clone();
    cleaned.remove("governedBy");
    ExactJson::Object(cleaned)
}

fn strip_legacy_value(value: &Value) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };
    if !obj.contains_key("governedBy") {
        return value.clone();
    }
    let mut cleaned = obj.clone();
    cleaned.remove("governedBy");
    Value::Object(cleaned)
}

fn admit_rules(exact: &ExactJson) -> Result<RulesSpec, Vec<SpecProblem>> {
    let Some(rules) = exact.get("rules") else {
        return Ok(RulesSpec::default());
    };
    let data = rules.as_object().cloned().ok_or_else(|| {
        vec![SpecProblem::new(
            "rules",
            "rules must be a JSON object",
            SpecProblemKind::SchemaViolation,
        )]
    })?;
    RulesSpec::from_data(data).map_err(|err| json_err(err.to_string()))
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
    cases_map.remove("rules");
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
