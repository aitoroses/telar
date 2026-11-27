use super::admit_wire::{
    RawAction, RawCheck, RawClass, RawMessage, RawProtocol, RawRoster, RawSpec, RawViewPolicy,
    convert_action, convert_check, convert_class, convert_message, convert_protocol,
    convert_seat_binding, convert_view_policy,
};
use super::ids::{
    ActionId, CasesHash, CheckId, ClassName, MessageKindName, ProtocolName, RoleName, RosterHash,
    SchemaName, SpecHash,
};
use super::jcs::{canonicalize_json, parse_strict_json, sha256_hex};
use super::json_schema::validate_json_schema;
use super::schema::decode_type_schema;
use super::spec::{
    CasesSpec, CasesSpecParts, InstallationSpec, RosterSpec, SpecProblem, SpecProblemKind,
    SpecVersion,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const SPEC_SCHEMA_JSON: &str = include_str!("../../../../../docs/design/telar.spec.v1.schema.json");

fn spec_schema_value() -> Result<Value, Vec<SpecProblem>> {
    parse_strict_json(SPEC_SCHEMA_JSON).map_err(|err| json_err(err.to_string()))
}

pub(super) fn admit_cases_json(raw: &str) -> Result<CasesSpec, Vec<SpecProblem>> {
    let value = parse_strict_json(raw).map_err(|err| json_err(err.to_string()))?;
    let Some(obj) = value.as_object() else {
        return Err(vec![SpecProblem::new(
            "",
            "expected cases spec object",
            SpecProblemKind::SchemaViolation,
        )]);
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
    let installed = admit_installation_value(&Value::Object(wrapped))?;
    Ok(installed.cases().clone())
}

pub(super) fn admit_installation_value(
    value: &Value,
) -> Result<InstallationSpec, Vec<SpecProblem>> {
    let schema = spec_schema_value()?;
    let shape_errs = validate_json_schema(&schema, &[], value);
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
    let (cases, roster) = build_spec(
        raw,
        canon_cases,
        cases_hash.clone(),
        canon_roster,
        roster_hash.clone(),
    )?;
    let version = SpecVersion {
        spec: spec_hash,
        cases: cases_hash,
        roster: roster_hash,
    };
    Ok(InstallationSpec::new(version, cases, roster))
}

type HashBundle = (String, CasesHash, String, RosterHash, SpecHash);
type BuiltSpec = (CasesSpec, RosterSpec);
type MapResult<K, V> = Result<BTreeMap<K, V>, Vec<SpecProblem>>;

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

struct RawCasesFields {
    name: String,
    governed_by: String,
    root: String,
    schemas: BTreeMap<String, Value>,
    classes: BTreeMap<String, RawClass>,
    roles: BTreeMap<String, RawViewPolicy>,
    checks: BTreeMap<String, RawCheck>,
    actions: BTreeMap<String, RawAction>,
    messages: BTreeMap<String, RawMessage>,
    protocols: BTreeMap<String, RawProtocol>,
}

fn build_spec(
    raw: RawSpec,
    canonical_cases_json: String,
    cases_hash: CasesHash,
    canonical_roster_json: String,
    roster_hash: RosterHash,
) -> Result<BuiltSpec, Vec<SpecProblem>> {
    let raw_roster = raw.roster;
    let parts = decode_cases_parts(
        RawCasesFields {
            name: raw.name,
            governed_by: raw.governed_by,
            root: raw.root,
            schemas: raw.schemas,
            classes: raw.classes,
            roles: raw.roles,
            checks: raw.checks,
            actions: raw.actions,
            messages: raw.messages,
            protocols: raw.protocols,
        },
        canonical_cases_json,
        cases_hash,
    )?;
    let cases = CasesSpec::from_parts(parts);
    let roster = decode_roster(raw_roster, canonical_roster_json, roster_hash)?;
    let mut problems = Vec::new();
    super::admit_verify::verify_semantics(&cases, &roster, &mut problems);
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok((cases, roster))
}

fn decode_map<K, V, RV, KE>(
    raw: BTreeMap<String, RV>,
    parse_key: impl Fn(String) -> Result<K, KE>,
    parse_val: impl Fn(RV) -> Result<V, String>,
) -> MapResult<K, V>
where
    K: Ord,
    KE: ToString,
{
    let mut out = BTreeMap::new();
    for (k, v) in raw {
        out.insert(
            parse_key(k).map_err(|e| decode_err(e.to_string()))?,
            parse_val(v).map_err(decode_err)?,
        );
    }
    Ok(out)
}

fn decode_cases_parts(
    raw: RawCasesFields,
    canonical_cases_json: String,
    cases_hash: CasesHash,
) -> Result<CasesSpecParts, Vec<SpecProblem>> {
    Ok(CasesSpecParts {
        name: raw.name,
        governed_by: ClassName::new(raw.governed_by).map_err(|e| decode_err(e.to_string()))?,
        schemas: decode_map(raw.schemas, SchemaName::new, |v| decode_type_schema(&v))?,
        roles: decode_map(raw.roles, RoleName::new, |v| convert_view_policy(&v))?,
        classes: decode_map(raw.classes, ClassName::new, convert_class)?,
        checks: decode_map(raw.checks, CheckId::new, convert_check)?,
        actions: decode_map(raw.actions, ActionId::new, convert_action)?,
        messages: decode_map(raw.messages, MessageKindName::new, convert_message)?,
        root: ProtocolName::new(raw.root).map_err(|e| decode_err(e.to_string()))?,
        protocols: decode_map(raw.protocols, ProtocolName::new, convert_protocol)?,
        canonical_cases_json,
        cases_hash,
    })
}

fn decode_roster(
    raw: RawRoster,
    canonical_roster_json: String,
    roster_hash: RosterHash,
) -> Result<RosterSpec, Vec<SpecProblem>> {
    let seating = decode_map(raw.seating, RoleName::new, convert_seat_binding)?;
    let mut grants = BTreeMap::new();
    for (k, v) in raw.grants {
        grants.insert(RoleName::new(k).map_err(|e| decode_err(e.to_string()))?, v);
    }
    Ok(RosterSpec {
        seating,
        caps: raw.caps,
        grants,
        canonical_roster_json,
        roster_hash,
    })
}
