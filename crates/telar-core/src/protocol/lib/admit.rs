use super::admit_sections::{
    KnownSymbols, admit_actions, admit_checks, admit_classes, admit_messages, admit_roles,
    admit_roster, parse_identifier_field, parse_steps, parse_view_policy, path_join,
    require_schema_ref, validate_protocol_children_state_refs,
};
use super::ids::{
    CasesHash, ClassName, ProtocolName, RoleName, RosterHash, SchemaName, SpecHash, StateName,
};
use super::jcs::{canonicalize_json, sha256_hex};
use super::schema::{TypeSchema, check_schema_refs, parse_type_schema, reject_unknown_keys};
use super::spec::{
    CasesSpec, CasesSpecParts, InstallationSpec, ProtocolSpec, SpecProblem, SpecProblemKind,
    SpecVersion,
};
use crate::seat::ViewPolicy;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const CASES_TOP_KEYS: &[&str] = &[
    "format",
    "profile",
    "name",
    "governedBy",
    "schemas",
    "classes",
    "roles",
    "checks",
    "actions",
    "messages",
    "root",
    "protocols",
];

const SPEC_TOP_KEYS: &[&str] = &[
    "format",
    "profile",
    "name",
    "governedBy",
    "schemas",
    "classes",
    "roles",
    "checks",
    "actions",
    "messages",
    "root",
    "protocols",
    "roster",
];

pub(super) fn admit_installation_value(
    value: &Value,
) -> Result<InstallationSpec, Vec<SpecProblem>> {
    let mut problems = Vec::new();
    let Some(obj) = value.as_object() else {
        return Err(vec![SpecProblem::schema("", "expected spec JSON object")]);
    };
    reject_unknown_keys(obj, SPEC_TOP_KEYS, "", &mut problems);
    let mut cases_map = obj.clone();
    let roster_val = cases_map.remove("roster");
    let cases_value = Value::Object(cases_map);
    let cases_res = admit_cases_object(&cases_value, &mut problems);
    let roster_res = match (&roster_val, &cases_res) {
        (Some(rv), Some(cases)) => admit_roster(rv, cases.roles(), &mut problems),
        (Some(rv), None) => {
            let empty = BTreeMap::new();
            admit_roster(rv, &empty, &mut problems)
        }
        (None, _) => {
            problems.push(SpecProblem::schema("roster", "missing required roster"));
            None
        }
    };
    if !problems.is_empty() {
        return Err(problems);
    }
    let Some(cases) = cases_res else {
        return Err(vec![SpecProblem::schema("", "spec admission failed")]);
    };
    let Some(roster) = roster_res else {
        return Err(vec![SpecProblem::schema(
            "roster",
            "roster admission failed",
        )]);
    };
    let Some(rv) = roster_val else {
        return Err(vec![SpecProblem::schema("roster", "missing roster")]);
    };
    let version = compute_spec_version(value, &rv, cases.cases_hash().clone())?;
    Ok(InstallationSpec::new(version, cases, roster))
}

pub(super) fn admit_cases_value(value: &Value) -> Result<CasesSpec, Vec<SpecProblem>> {
    let mut problems = Vec::new();
    let Some(obj) = value.as_object() else {
        return Err(vec![SpecProblem::schema("", "expected cases JSON object")]);
    };
    reject_unknown_keys(obj, CASES_TOP_KEYS, "", &mut problems);
    let cases_res = admit_cases_object(value, &mut problems);
    if !problems.is_empty() {
        return Err(problems);
    }
    cases_res.ok_or_else(|| vec![SpecProblem::schema("", "cases admission failed")])
}

fn compute_spec_version(
    full_spec: &Value,
    roster_val: &Value,
    cases_hash: CasesHash,
) -> Result<SpecVersion, Vec<SpecProblem>> {
    let roster_json = canonicalize_json(roster_val)
        .map_err(|e| vec![SpecProblem::schema("roster", e.to_string())])?;
    let spec_json =
        canonicalize_json(full_spec).map_err(|e| vec![SpecProblem::schema("", e.to_string())])?;
    let roster_hash = RosterHash::new(sha256_hex(&roster_json))
        .map_err(|e| vec![SpecProblem::schema("roster", e.to_string())])?;
    let spec_hash = SpecHash::new(sha256_hex(&spec_json))
        .map_err(|e| vec![SpecProblem::schema("", e.to_string())])?;
    Ok(SpecVersion::new(spec_hash, cases_hash, roster_hash))
}

fn admit_cases_object(cases_value: &Value, problems: &mut Vec<SpecProblem>) -> Option<CasesSpec> {
    let obj = cases_value.as_object()?;
    check_header(obj, problems);
    let name = parse_identifier_field(obj, "name", "", problems);
    let schemas = admit_schemas(obj, problems);
    check_schema_refs(&schemas, problems);
    let roles = admit_roles(obj, problems);
    let checks = admit_checks(obj, &schemas, problems);
    let classes = admit_classes(obj, &roles, &checks, problems);
    let actions = admit_actions(obj, &schemas, &classes, problems);
    let messages = admit_messages(obj, &schemas, problems);
    let governed_by = check_governed_by(obj, &classes, problems);
    let protocols = admit_protocols(
        obj,
        &ProtocolSymbols {
            schemas: &schemas,
            classes: &classes,
            roles: &roles,
            checks: &checks,
            actions: &actions,
            messages: &messages,
        },
        problems,
    );
    let root = check_root_protocol(obj, &protocols, problems);
    if !problems.is_empty() {
        return None;
    }
    let (canonical_cases_json, cases_hash) = hash_cases_value(cases_value, problems)?;
    Some(CasesSpec::from_parts(CasesSpecParts {
        name: name?,
        governed_by: governed_by?,
        schemas,
        classes,
        roles,
        checks,
        actions,
        messages,
        root: root?,
        protocols,
        canonical_cases_json,
        cases_hash,
    }))
}

fn hash_cases_value(
    cases_value: &Value,
    problems: &mut Vec<SpecProblem>,
) -> Option<(String, CasesHash)> {
    let canonical = match canonicalize_json(cases_value) {
        Ok(json) => json,
        Err(err) => {
            problems.push(SpecProblem::schema("", err.to_string()));
            return None;
        }
    };
    let Ok(hash) = CasesHash::new(sha256_hex(&canonical)) else {
        problems.push(SpecProblem::schema("", "failed to compute cases hash"));
        return None;
    };
    Some((canonical, hash))
}

fn check_header(obj: &Map<String, Value>, problems: &mut Vec<SpecProblem>) {
    if obj.get("format").and_then(Value::as_str) != Some("telar.spec/1") {
        problems.push(SpecProblem::schema(
            "format",
            "format must be \"telar.spec/1\"",
        ));
    }
    if let Some(profile) = obj.get("profile")
        && profile.as_str() != Some("m1")
    {
        problems.push(SpecProblem::schema("profile", "profile must be \"m1\""));
    }
}

fn check_governed_by(
    obj: &Map<String, Value>,
    classes: &BTreeMap<ClassName, super::spec::ClassDecl>,
    problems: &mut Vec<SpecProblem>,
) -> Option<ClassName> {
    let Some(raw) = obj.get("governedBy").and_then(Value::as_str) else {
        problems.push(SpecProblem::schema("governedBy", "missing governedBy"));
        return None;
    };
    let Ok(class) = ClassName::new(raw) else {
        problems.push(SpecProblem::schema(
            "governedBy",
            "invalid class identifier",
        ));
        return None;
    };
    if !classes.contains_key(&class) {
        problems.push(SpecProblem::new(
            "governedBy",
            format!("unknown class {class}"),
            SpecProblemKind::UnknownReference,
        ));
        return None;
    }
    Some(class)
}

fn check_root_protocol(
    obj: &Map<String, Value>,
    protocols: &BTreeMap<ProtocolName, ProtocolSpec>,
    problems: &mut Vec<SpecProblem>,
) -> Option<ProtocolName> {
    let Some(raw) = obj.get("root").and_then(Value::as_str) else {
        problems.push(SpecProblem::schema("root", "missing root protocol"));
        return None;
    };
    let Ok(root) = ProtocolName::new(raw) else {
        problems.push(SpecProblem::schema("root", "invalid protocol identifier"));
        return None;
    };
    if !protocols.contains_key(&root) {
        problems.push(SpecProblem::new(
            "root",
            format!("unknown root protocol {root}"),
            SpecProblemKind::UnknownReference,
        ));
        return None;
    }
    Some(root)
}

fn admit_schemas(
    obj: &Map<String, Value>,
    problems: &mut Vec<SpecProblem>,
) -> BTreeMap<SchemaName, TypeSchema> {
    let mut out = BTreeMap::new();
    let Some(raw) = obj.get("schemas").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema("schemas", "expected schemas object"));
        return out;
    };
    for (name, val) in raw {
        let spath = format!("schemas.{name}");
        let Ok(schema_name) = SchemaName::new(name) else {
            problems.push(SpecProblem::schema(&spath, "invalid schema identifier"));
            continue;
        };
        if let Some(parsed) = parse_type_schema(val, &spath, problems) {
            out.insert(schema_name, parsed);
        }
    }
    out
}

struct ProtocolSymbols<'a> {
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
    classes: &'a BTreeMap<ClassName, super::spec::ClassDecl>,
    roles: &'a BTreeMap<RoleName, ViewPolicy>,
    checks: &'a BTreeMap<super::ids::CheckId, super::spec::CheckDecl>,
    actions: &'a BTreeMap<super::ids::ActionId, super::spec::ActionDecl>,
    messages: &'a BTreeMap<super::ids::MessageKindName, super::spec::MessageDecl>,
}

fn admit_protocols(
    obj: &Map<String, Value>,
    refs: &ProtocolSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> BTreeMap<ProtocolName, ProtocolSpec> {
    let mut out = BTreeMap::new();
    let Some(raw) = obj.get("protocols").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema(
            "protocols",
            "expected protocols object",
        ));
        return out;
    };
    if raw.is_empty() {
        problems.push(SpecProblem::schema(
            "protocols",
            "must declare at least one protocol",
        ));
        return out;
    }
    let protocol_names: BTreeSet<ProtocolName> = raw
        .keys()
        .filter_map(|k| ProtocolName::new(k).ok())
        .collect();
    let symbols = KnownSymbols {
        schemas: refs.schemas,
        classes: refs.classes,
        roles: refs.roles,
        checks: refs.checks,
        actions: refs.actions,
        messages: refs.messages,
        protocol_names: &protocol_names,
    };
    for (name, val) in raw {
        let ppath = format!("protocols.{name}");
        let Ok(proto_name) = ProtocolName::new(name) else {
            problems.push(SpecProblem::schema(&ppath, "invalid protocol identifier"));
            continue;
        };
        if let Some(proto) = admit_single_protocol(val, &ppath, &symbols, problems) {
            verify_protocol_graph(&proto, &ppath, problems);
            out.insert(proto_name, proto);
        }
    }
    validate_protocol_children_state_refs(&out, problems);
    out
}

const PROTOCOL_KEYS: &[&str] = &[
    "states",
    "start",
    "final",
    "data",
    "openData",
    "engineManagedFields",
    "predecessorField",
    "roleViews",
    "children",
    "steps",
];

fn admit_single_protocol(
    raw: &Value,
    path: &str,
    symbols: &KnownSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<ProtocolSpec> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected protocol object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(obj, PROTOCOL_KEYS, path, problems);
    let states = parse_states(obj, path, problems)?;
    let state_set: BTreeSet<StateName> = states.iter().cloned().collect();
    let start = parse_start_state(obj, path, &state_set, problems);
    let final_states = parse_final_states(obj, path, &state_set, problems);
    let final_set: BTreeSet<StateName> = final_states
        .as_ref()
        .map_or_default(|fs| fs.iter().cloned().collect());
    let data_schema = require_schema_ref(obj, "data", path, symbols.schemas, problems);
    let open_data = parse_optional_schema_ref(obj, "openData", path, symbols.schemas, problems);
    let engine_managed_fields = parse_engine_managed_fields(obj, path, problems);
    let predecessor_field = parse_predecessor_field(obj, path, problems).ok();
    let role_views = parse_role_views(obj, path, symbols.roles, problems);
    let children = parse_children_list(obj, path, symbols.protocol_names, problems);
    let steps = parse_protocol_steps(
        obj,
        path,
        &super::admit_sections::StepsInput {
            state_set: &state_set,
            final_set: &final_set,
            symbols,
        },
        problems,
    );
    if !keys_ok {
        return None;
    }
    Some(ProtocolSpec {
        states,
        start: start?,
        final_states: final_states?,
        data_schema: data_schema?,
        open_data: open_data.ok()?,
        engine_managed_fields: engine_managed_fields?,
        predecessor_field: predecessor_field?,
        role_views: role_views?,
        children: children?,
        steps: steps?,
    })
}

fn parse_optional_schema_ref(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    problems: &mut Vec<SpecProblem>,
) -> Result<Option<SchemaName>, ()> {
    if !obj.contains_key(key) {
        return Ok(None);
    }
    require_schema_ref(obj, key, path, schemas, problems)
        .map(Some)
        .ok_or(())
}

fn parse_engine_managed_fields(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<BTreeMap<String, Value>> {
    let Some(raw) = obj.get("engineManagedFields") else {
        return Some(BTreeMap::new());
    };
    let epath = path_join(path, "engineManagedFields");
    let Some(map) = raw.as_object() else {
        problems.push(SpecProblem::schema(&epath, "expected object"));
        return None;
    };
    let mut out = BTreeMap::new();
    let mut all_ok = true;
    for (field, val) in map {
        let fpath = path_join(&epath, field);
        let Some(entry) = val.as_object() else {
            problems.push(SpecProblem::schema(&fpath, "expected field policy object"));
            all_ok = false;
            continue;
        };
        let keys_ok = reject_unknown_keys(
            entry,
            &["default", "allowFromParentEffect"],
            &fpath,
            problems,
        );
        let flag_ok = entry
            .get("allowFromParentEffect")
            .is_none_or(Value::is_boolean);
        if !flag_ok {
            problems.push(SpecProblem::schema(
                &path_join(&fpath, "allowFromParentEffect"),
                "expected boolean",
            ));
        }
        if keys_ok && flag_ok {
            out.insert(field.clone(), val.clone());
        } else {
            all_ok = false;
        }
    }
    all_ok.then_some(out)
}

fn parse_protocol_steps(
    obj: &Map<String, Value>,
    path: &str,
    input: &super::admit_sections::StepsInput<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<Vec<super::spec::StepSpec>> {
    let spath = path_join(path, "steps");
    let Some(val) = obj.get("steps") else {
        problems.push(SpecProblem::schema(&spath, "missing steps"));
        return None;
    };
    parse_steps(val, &spath, input, problems)
}

fn parse_states(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<Vec<StateName>> {
    let spath = path_join(path, "states");
    let Some(arr) = obj.get("states").and_then(Value::as_array) else {
        problems.push(SpecProblem::schema(&spath, "expected states array"));
        return None;
    };
    if arr.len() < 2 {
        problems.push(SpecProblem::schema(
            &spath,
            "protocol requires at least 2 states",
        ));
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{spath}[{idx}]");
        let Some(state) = item.as_str().and_then(|s| StateName::new(s).ok()) else {
            problems.push(SpecProblem::schema(&ipath, "invalid state identifier"));
            continue;
        };
        if !seen.insert(state.clone()) {
            problems.push(SpecProblem::schema(
                &ipath,
                format!("duplicate state {state}"),
            ));
            continue;
        }
        out.push(state);
    }
    (out.len() == arr.len()).then_some(out)
}

fn parse_start_state(
    obj: &Map<String, Value>,
    path: &str,
    state_set: &BTreeSet<StateName>,
    problems: &mut Vec<SpecProblem>,
) -> Option<StateName> {
    let spath = path_join(path, "start");
    let Some(state) = obj
        .get("start")
        .and_then(Value::as_str)
        .and_then(|s| StateName::new(s).ok())
    else {
        problems.push(SpecProblem::schema(&spath, "invalid start state"));
        return None;
    };
    if !state_set.contains(&state) {
        problems.push(SpecProblem::new(
            &spath,
            format!("start state {state} not in states"),
            SpecProblemKind::UnknownReference,
        ));
        return None;
    }
    Some(state)
}

fn parse_final_states(
    obj: &Map<String, Value>,
    path: &str,
    state_set: &BTreeSet<StateName>,
    problems: &mut Vec<SpecProblem>,
) -> Option<Vec<StateName>> {
    let fpath = path_join(path, "final");
    let Some(arr) = obj.get("final").and_then(Value::as_array) else {
        problems.push(SpecProblem::schema(&fpath, "expected final states array"));
        return None;
    };
    if arr.is_empty() {
        problems.push(SpecProblem::schema(
            &fpath,
            "final must have at least 1 state",
        ));
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{fpath}[{idx}]");
        let Some(state) = item.as_str().and_then(|s| StateName::new(s).ok()) else {
            problems.push(SpecProblem::schema(&ipath, "invalid state identifier"));
            continue;
        };
        if !state_set.contains(&state) {
            problems.push(SpecProblem::new(
                &ipath,
                format!("final state {state} not in states"),
                SpecProblemKind::UnknownReference,
            ));
            continue;
        }
        if !seen.insert(state.clone()) {
            problems.push(SpecProblem::schema(
                &ipath,
                format!("duplicate final state {state}"),
            ));
            continue;
        }
        out.push(state);
    }
    (out.len() == arr.len()).then_some(out)
}

fn parse_predecessor_field(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Result<Option<String>, ()> {
    let Some(raw) = obj.get("predecessorField") else {
        return Ok(None);
    };
    match raw.as_str() {
        Some(s) if !s.is_empty() => Ok(Some(s.to_owned())),
        _ => {
            problems.push(SpecProblem::schema(
                &path_join(path, "predecessorField"),
                "expected non-empty string",
            ));
            Err(())
        }
    }
}

fn parse_role_views(
    obj: &Map<String, Value>,
    path: &str,
    roles: &BTreeMap<RoleName, ViewPolicy>,
    problems: &mut Vec<SpecProblem>,
) -> Option<BTreeMap<RoleName, ViewPolicy>> {
    let Some(raw) = obj.get("roleViews") else {
        return Some(BTreeMap::new());
    };
    let rpath = path_join(path, "roleViews");
    let Some(map) = raw.as_object() else {
        problems.push(SpecProblem::schema(&rpath, "expected roleViews object"));
        return None;
    };
    let mut out = BTreeMap::new();
    let mut all_ok = true;
    for (name, val) in map {
        let vpath = path_join(&rpath, name);
        let Ok(role) = RoleName::new(name) else {
            problems.push(SpecProblem::schema(&vpath, "invalid role identifier"));
            all_ok = false;
            continue;
        };
        if !roles.contains_key(&role) {
            problems.push(SpecProblem::new(
                &vpath,
                format!("unknown role {role}"),
                SpecProblemKind::UnknownReference,
            ));
            all_ok = false;
            continue;
        }
        match parse_view_policy(val, &vpath, problems) {
            Some(policy) => {
                out.insert(role, policy);
            }
            None => all_ok = false,
        }
    }
    all_ok.then_some(out)
}

fn parse_children_list(
    obj: &Map<String, Value>,
    path: &str,
    protocol_names: &BTreeSet<ProtocolName>,
    problems: &mut Vec<SpecProblem>,
) -> Option<Vec<ProtocolName>> {
    let cpath = path_join(path, "children");
    let Some(arr) = obj.get("children").and_then(Value::as_array) else {
        problems.push(SpecProblem::schema(&cpath, "expected children array"));
        return None;
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{cpath}[{idx}]");
        let Some(name) = item.as_str().and_then(|s| ProtocolName::new(s).ok()) else {
            problems.push(SpecProblem::schema(&ipath, "invalid protocol identifier"));
            continue;
        };
        if !protocol_names.contains(&name) {
            problems.push(SpecProblem::new(
                &ipath,
                format!("unknown child protocol {name}"),
                SpecProblemKind::UnknownReference,
            ));
            continue;
        }
        if !seen.insert(name.clone()) {
            problems.push(SpecProblem::schema(
                &ipath,
                format!("duplicate child {name}"),
            ));
            continue;
        }
        out.push(name);
    }
    (out.len() == arr.len()).then_some(out)
}

fn verify_protocol_graph(proto: &ProtocolSpec, path: &str, problems: &mut Vec<SpecProblem>) {
    let reachable_from_start = bfs_forward(proto);
    let can_reach_final = bfs_backward(proto);
    for state in &proto.states {
        if !proto.is_final(state) && !reachable_from_start.contains(state) {
            problems.push(SpecProblem::new(
                &path_join(path, "states"),
                format!("state {state} is not reachable from start"),
                SpecProblemKind::UnreachableState,
            ));
        }
        if !proto.is_final(state) && !can_reach_final.contains(state) {
            problems.push(SpecProblem::new(
                &path_join(path, "states"),
                format!("state {state} cannot reach any final state"),
                SpecProblemKind::DeadState,
            ));
        }
    }
    check_unbounded_cycles(proto, path, problems);
}

fn bfs_forward(proto: &ProtocolSpec) -> BTreeSet<StateName> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    visited.insert(proto.start.clone());
    queue.push_back(proto.start.clone());
    while let Some(curr) = queue.pop_front() {
        for step in &proto.steps {
            if step.from == curr && visited.insert(step.to.clone()) {
                queue.push_back(step.to.clone());
            }
        }
    }
    visited
}

fn bfs_backward(proto: &ProtocolSpec) -> BTreeSet<StateName> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    for fin in &proto.final_states {
        if visited.insert(fin.clone()) {
            queue.push_back(fin.clone());
        }
    }
    while let Some(curr) = queue.pop_front() {
        for step in &proto.steps {
            if step.to == curr && visited.insert(step.from.clone()) {
                queue.push_back(step.from.clone());
            }
        }
    }
    visited
}

fn check_unbounded_cycles(proto: &ProtocolSpec, path: &str, problems: &mut Vec<SpecProblem>) {
    let mut indegree: BTreeMap<StateName, usize> =
        proto.states.iter().map(|s| (s.clone(), 0_usize)).collect();
    let mut adj: BTreeMap<StateName, Vec<StateName>> = BTreeMap::new();
    for step in &proto.steps {
        if step.bound.is_none() {
            adj.entry(step.from.clone())
                .or_default()
                .push(step.to.clone());
            if let Some(deg) = indegree.get_mut(&step.to) {
                *deg = deg.saturating_add(1);
            }
        }
    }
    let mut queue: VecDeque<StateName> = indegree
        .iter()
        .filter(|&(_s, &deg)| deg == 0)
        .map(|(s, _deg)| s.clone())
        .collect();
    let mut popped = 0_usize;
    while let Some(node) = queue.pop_front() {
        popped = popped.saturating_add(1);
        decrement_neighbors(&node, &adj, &mut indegree, &mut queue);
    }
    if popped < proto.states.len() {
        problems.push(SpecProblem::new(
            &path_join(path, "steps"),
            "protocol contains a directed cycle without a bound",
            SpecProblemKind::UnboundedCycle,
        ));
    }
}

fn decrement_neighbors(
    node: &StateName,
    adj: &BTreeMap<StateName, Vec<StateName>>,
    indegree: &mut BTreeMap<StateName, usize>,
    queue: &mut VecDeque<StateName>,
) {
    let Some(neighbors) = adj.get(node) else {
        return;
    };
    for next in neighbors {
        let Some(deg) = indegree.get_mut(next) else {
            continue;
        };
        *deg = deg.saturating_sub(1);
        if *deg == 0 {
            queue.push_back(next.clone());
        }
    }
}
