use super::admit_wire::{RawSpec, convert_raw_spec};
use super::ids::{CasesHash, RosterHash, SpecHash};
use super::jcs::{
    ExactJson, canonicalize_exact, canonicalize_exact_object_excluding, parse_exact_json,
    sha256_hex,
};
use super::json_schema::validate_json_schema;
use super::rules::RulesSpec;
use super::spec::{CasesSpec, InstallationSpec, SpecProblem, SpecProblemKind, SpecVersion};
use serde::Deserialize as _;
use serde_json::Value;
use std::borrow::Cow;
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
        (Cow::Borrowed(exact), Cow::Borrowed(value))
    };
    let shape_errs = validate_json_schema(schema, &[], &checked_exact);
    if !shape_errs.is_empty() {
        return Err(shape_errs
            .into_iter()
            .map(|e| SpecProblem::new(&e.path, e.message, SpecProblemKind::SchemaViolation))
            .collect());
    }
    let raw =
        RawSpec::deserialize(checked_value.as_ref()).map_err(|err| decode_err(err.to_string()))?;
    let Some(root_obj) = exact.as_object() else {
        return Err(decode_err(String::from("expected spec object")));
    };
    let (canon_cases, cases_hash, canon_roster, roster_hash, spec) =
        compute_hashes(root_obj, exact)?;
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

fn strip_legacy_exact(exact: &ExactJson) -> Cow<'_, ExactJson> {
    let Some(obj) = exact.as_object() else {
        return Cow::Borrowed(exact);
    };
    if !obj.contains_key("governedBy") {
        return Cow::Borrowed(exact);
    }
    let mut cleaned = obj.clone();
    cleaned.remove("governedBy");
    Cow::Owned(ExactJson::Object(cleaned))
}

fn strip_legacy_value(value: &Value) -> Cow<'_, Value> {
    let Some(obj) = value.as_object() else {
        return Cow::Borrowed(value);
    };
    if !obj.contains_key("governedBy") {
        return Cow::Borrowed(value);
    }
    let mut cleaned = obj.clone();
    cleaned.remove("governedBy");
    Cow::Owned(Value::Object(cleaned))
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

fn canon_hash_str<T, E: ToString>(
    canon: String,
    wrap: impl FnOnce(String) -> Result<T, E>,
) -> CanonRes<T> {
    let hash = wrap(sha256_hex(&canon)).map_err(|e| json_err(e.to_string()))?;
    Ok((canon, hash))
}

fn compute_hashes(
    root_obj: &BTreeMap<String, ExactJson>,
    full: &ExactJson,
) -> Result<HashBundle, Vec<SpecProblem>> {
    let roster_val = root_obj.get("roster").ok_or_else(|| {
        vec![SpecProblem::new(
            "roster",
            "missing roster",
            SpecProblemKind::SchemaViolation,
        )]
    })?;
    let cases_canon = canonicalize_exact_object_excluding(root_obj, &["rules", "roster"])
        .map_err(|e| json_err(e.to_string()))?;
    let (canon_cases, cases_hash) = canon_hash_str(cases_canon, CasesHash::new)?;
    let roster_canon = canonicalize_exact(roster_val).map_err(|e| json_err(e.to_string()))?;
    let (canon_roster, roster_hash) = canon_hash_str(roster_canon, RosterHash::new)?;
    let full_canon = canonicalize_exact(full).map_err(|e| json_err(e.to_string()))?;
    let (_, spec_hash) = canon_hash_str(full_canon, SpecHash::new)?;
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
