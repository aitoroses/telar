use super::types::{
    AwaitedCheckExpect, CountExpect, ResultExpect, ScenarioInput, ScenarioStep, StepExpect,
    TrailExpect, TrailScope, ValidationIssue, WorldExpect,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{CasePhase, CheckOutcome};
use telar_core::protocol::{
    CheckId, DataMap, InstallationSpec, MessageKindName, ProtocolName, RoleName, StateName,
    is_identifier,
};
use telar_core::world::TimestampMs;

pub(super) struct AliasTracker {
    cases: BTreeMap<String, ProtocolName>,
    seats: BTreeSet<String>,
}

impl AliasTracker {
    pub(super) const fn new() -> Self {
        Self {
            cases: BTreeMap::new(),
            seats: BTreeSet::new(),
        }
    }

    pub(super) fn bind_case(
        &mut self,
        alias: &str,
        protocol: ProtocolName,
        path: &str,
        issues: &mut Vec<ValidationIssue>,
    ) {
        if self.cases.contains_key(alias) || self.seats.contains(alias) {
            issues.push(ValidationIssue::new(
                path,
                format!("duplicate alias {alias:?}"),
            ));
            return;
        }
        self.cases.insert(alias.to_owned(), protocol);
    }

    pub(super) fn bind_seat(&mut self, alias: &str, path: &str, issues: &mut Vec<ValidationIssue>) {
        if self.cases.contains_key(alias) || self.seats.contains(alias) {
            issues.push(ValidationIssue::new(
                path,
                format!("duplicate alias {alias:?}"),
            ));
            return;
        }
        self.seats.insert(alias.to_owned());
    }

    pub(super) fn case_protocol(&self, raw_ref: &str) -> Option<&ProtocolName> {
        raw_ref
            .strip_prefix('$')
            .and_then(|name| self.cases.get(name))
    }

    pub(super) fn has_seat(&self, raw_ref: &str) -> bool {
        raw_ref
            .strip_prefix('$')
            .is_some_and(|name| self.seats.contains(name))
    }

    pub(super) fn has_any(&self, raw_ref: &str) -> bool {
        raw_ref
            .strip_prefix('$')
            .is_some_and(|name| self.cases.contains_key(name) || self.seats.contains(name))
    }
}

pub(super) fn join(base: &str, seg: &str) -> String {
    if base.is_empty() {
        seg.to_owned()
    } else {
        format!("{base}.{seg}")
    }
}

pub(super) fn check_unknown_keys(
    obj: &Map<String, Value>,
    allowed: &[&str],
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> bool {
    let mut ok = true;
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            issues.push(ValidationIssue::new(
                &join(path, key),
                format!("unknown field {key:?}"),
            ));
            ok = false;
        }
    }
    ok
}

pub(super) fn is_namespaced_kind(kind: &str) -> bool {
    match kind.split_once('.') {
        Some((ns, name)) => is_identifier(ns) && is_identifier(name),
        None => false,
    }
}

pub(super) fn parse_steps(
    raw: &Value,
    spec: Option<&InstallationSpec>,
    issues: &mut Vec<ValidationIssue>,
) -> Vec<ScenarioStep> {
    let Some(arr) = raw.as_array() else {
        issues.push(ValidationIssue::new("steps", "expected steps array"));
        return Vec::new();
    };
    if arr.is_empty() {
        issues.push(ValidationIssue::new("steps", "steps must not be empty"));
        return Vec::new();
    }
    let mut aliases = AliasTracker::new();
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let spath = format!("steps[{idx}]");
        if let Some(step) = parse_step(item, &spath, spec, &mut aliases, issues) {
            out.push(step);
        }
    }
    out
}

fn parse_step(
    raw: &Value,
    path: &str,
    spec: Option<&InstallationSpec>,
    aliases: &mut AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Option<ScenarioStep> {
    let Some(obj) = raw.as_object() else {
        issues.push(ValidationIssue::new(path, "expected step object"));
        return None;
    };
    let keys_ok = check_unknown_keys(obj, &["note", "input", "bind", "expect"], path, issues);
    let note = parse_optional_string(obj, "note", path, issues);
    let ipath = join(path, "input");
    let input = if let Some(raw_in) = obj.get("input") {
        parse_input(raw_in, &ipath, spec, aliases, issues)
    } else {
        issues.push(ValidationIssue::new(&ipath, "missing input"));
        None
    };
    let has_bind = parse_step_bind(obj, path, spec, aliases, issues);
    let expect = obj.get("expect").map_or(Ok(None), |val| {
        parse_expect(val, &join(path, "expect"), spec, aliases, issues)
            .map(Some)
            .ok_or(())
    });
    if !keys_ok {
        return None;
    }
    Some(ScenarioStep {
        note: note.ok()?,
        input: input?,
        has_bind,
        expect: expect.ok()?,
    })
}

fn parse_step_bind(
    obj: &Map<String, Value>,
    path: &str,
    spec: Option<&InstallationSpec>,
    aliases: &mut AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> bool {
    let Some(raw) = obj.get("bind") else {
        return false;
    };
    let bpath = join(path, "bind");
    let Some(map) = raw.as_object() else {
        issues.push(ValidationIssue::new(&bpath, "expected bind object"));
        return true;
    };
    for (alias, val) in map {
        let apath = join(&bpath, alias);
        parse_single_binding((alias, val, &apath), spec, aliases, issues);
    }
    true
}

fn parse_single_binding(
    binding: (&str, &Value, &str),
    spec: Option<&InstallationSpec>,
    aliases: &mut AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) {
    let (alias, raw, path) = binding;
    let Some(obj) = raw.as_object() else {
        issues.push(ValidationIssue::new(path, "expected binding object"));
        return;
    };
    match obj.get("kind").and_then(Value::as_str) {
        Some("case") => {
            check_unknown_keys(
                obj,
                &["kind", "protocol", "parent", "forRole", "scope", "index"],
                path,
                issues,
            );
            if let Some(proto) = require_protocol(obj, "protocol", path, spec, issues) {
                aliases.bind_case(alias, proto, path, issues);
            }
        }
        Some("seat") => {
            check_unknown_keys(
                obj,
                &["kind", "role", "case", "scope", "index"],
                path,
                issues,
            );
            require_role(obj, "role", path, spec, issues);
            aliases.bind_seat(alias, path, issues);
        }
        _ => issues.push(ValidationIssue::new(
            &join(path, "kind"),
            "binding kind must be case or seat",
        )),
    }
}

fn parse_input(
    raw: &Value,
    path: &str,
    spec: Option<&InstallationSpec>,
    aliases: &mut AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Option<ScenarioInput> {
    let Some(obj) = raw.as_object() else {
        issues.push(ValidationIssue::new(path, "expected input object"));
        return None;
    };
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        issues.push(ValidationIssue::new(&join(path, "kind"), "missing kind"));
        return None;
    };
    match kind {
        "open" => parse_open_input(obj, path, spec, aliases, issues),
        "world-event" => parse_world_event_input(obj, path, spec, issues),
        "clock" => parse_clock_input(obj, path, issues),
        "cancel" => parse_cancel_input(obj, path, aliases, issues),
        "bind-seat" | "close-seat" | "role-availability" | "message" | "answer" | "adopt" => {
            validate_deferred_core_input((kind, path), obj, spec, aliases, issues);
            Some(ScenarioInput::Unsupported {
                kind: kind.to_owned(),
            })
        }
        other if is_namespaced_kind(other) => Some(ScenarioInput::Unsupported {
            kind: other.to_owned(),
        }),
        other => {
            issues.push(ValidationIssue::new(
                &join(path, "kind"),
                format!("unknown input kind {other:?}"),
            ));
            None
        }
    }
}

const OPEN_INPUT_KEYS: &[&str] = &[
    "kind", "protocol", "parent", "forRole", "scope", "data", "as",
];

fn parse_open_input(
    obj: &Map<String, Value>,
    path: &str,
    spec: Option<&InstallationSpec>,
    aliases: &mut AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Option<ScenarioInput> {
    let keys_ok = check_unknown_keys(obj, OPEN_INPUT_KEYS, path, issues);
    let protocol = require_protocol(obj, "protocol", path, spec, issues);
    let mut unsupported_fields = Vec::new();
    if let Some(parent) = obj.get("parent") {
        unsupported_fields.push("parent");
        check_case_alias_val(parent, &join(path, "parent"), aliases, issues);
    }
    if obj.contains_key("forRole") {
        unsupported_fields.push("forRole");
        require_role(obj, "forRole", path, spec, issues);
    }
    if let Some(scope) = obj.get("scope") {
        unsupported_fields.push("scope");
        if scope.as_str().is_none_or(str::is_empty) {
            issues.push(ValidationIssue::new(
                &join(path, "scope"),
                "expected non-empty string",
            ));
        }
    }
    let data = parse_optional_data_map(obj, "data", path, issues);
    let alias = parse_optional_alias(obj, "as", path, issues);
    if let (Some(proto), Ok(Some(name))) = (&protocol, &alias) {
        aliases.bind_case(name, proto.clone(), &join(path, "as"), issues);
    }
    if !keys_ok {
        return None;
    }
    Some(ScenarioInput::Open {
        protocol: protocol?,
        data: data?,
        alias: alias.ok()?,
        unsupported_fields,
    })
}

fn parse_world_event_input(
    obj: &Map<String, Value>,
    path: &str,
    spec: Option<&InstallationSpec>,
    issues: &mut Vec<ValidationIssue>,
) -> Option<ScenarioInput> {
    let keys_ok = check_unknown_keys(obj, &["kind", "event"], path, issues);
    let epath = join(path, "event");
    let Some(ev) = obj.get("event").and_then(Value::as_object) else {
        issues.push(ValidationIssue::new(&epath, "expected event object"));
        return None;
    };
    match ev.get("kind").and_then(Value::as_str) {
        Some("check") => parse_check_event(ev, &epath, spec, issues).filter(|_| keys_ok),
        Some("source") => {
            check_unknown_keys(ev, &["kind", "source", "name", "payload"], &epath, issues);
            require_non_empty(ev, "source", &epath, issues);
            require_non_empty(ev, "name", &epath, issues);
            if ev.get("payload").and_then(Value::as_object).is_none() {
                issues.push(ValidationIssue::new(
                    &join(&epath, "payload"),
                    "expected object",
                ));
            }
            keys_ok.then(|| ScenarioInput::Unsupported {
                kind: String::from("world-event(source)"),
            })
        }
        _ => {
            issues.push(ValidationIssue::new(
                &join(&epath, "kind"),
                "event.kind must be check or source",
            ));
            None
        }
    }
}

fn parse_check_event(
    ev: &Map<String, Value>,
    path: &str,
    spec: Option<&InstallationSpec>,
    issues: &mut Vec<ValidationIssue>,
) -> Option<ScenarioInput> {
    let keys_ok = check_unknown_keys(ev, &["kind", "check", "args", "ok", "hint"], path, issues);
    let check = parse_check_id(ev, path, spec, issues);
    let args = parse_required_data_map(ev, "args", path, issues);
    let ok = ev.get("ok").and_then(Value::as_bool).map_or_else(
        || {
            issues.push(ValidationIssue::new(&join(path, "ok"), "expected boolean"));
            None
        },
        Some,
    );
    let hint = parse_optional_string(ev, "hint", path, issues);
    if !keys_ok {
        return None;
    }
    Some(ScenarioInput::CheckEvent {
        check: check?,
        args: args?,
        outcome: if ok? {
            CheckOutcome::Passed
        } else {
            CheckOutcome::Failed
        },
        hint: hint.ok()?,
    })
}

fn parse_check_id(
    ev: &Map<String, Value>,
    path: &str,
    spec: Option<&InstallationSpec>,
    issues: &mut Vec<ValidationIssue>,
) -> Option<CheckId> {
    let cpath = join(path, "check");
    let Some(id) = ev
        .get("check")
        .and_then(Value::as_str)
        .and_then(|s| CheckId::new(s).ok())
    else {
        issues.push(ValidationIssue::new(&cpath, "invalid check id"));
        return None;
    };
    if let Some(s) = spec
        && !s.cases().checks().contains_key(&id)
    {
        issues.push(ValidationIssue::new(&cpath, format!("unknown check {id}")));
        return None;
    }
    Some(id)
}

fn parse_clock_input(
    obj: &Map<String, Value>,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Option<ScenarioInput> {
    let keys_ok = check_unknown_keys(obj, &["kind", "at", "advanceMs"], path, issues);
    let has_at = obj.contains_key("at");
    let has_adv = obj.contains_key("advanceMs");
    if has_at == has_adv {
        issues.push(ValidationIssue::new(
            path,
            "clock input requires exactly one of at or advanceMs",
        ));
        return None;
    }
    if let Some(raw_at) = obj.get("at") {
        let apath = join(path, "at");
        let ts = raw_at
            .as_str()
            .and_then(|s| TimestampMs::parse_iso_utc(s).ok())
            .map_or_else(
                || {
                    issues.push(ValidationIssue::new(
                        &apath,
                        "invalid UTC ISO-8601 timestamp",
                    ));
                    None
                },
                Some,
            );
        return keys_ok.then_some(ScenarioInput::ClockAt(ts?));
    }
    let mpath = join(path, "advanceMs");
    let ms = obj.get("advanceMs").and_then(Value::as_u64).map_or_else(
        || {
            issues.push(ValidationIssue::new(
                &mpath,
                "expected non-negative integer",
            ));
            None
        },
        Some,
    );
    keys_ok.then_some(ScenarioInput::ClockAdvanceMs(ms?))
}

fn parse_cancel_input(
    obj: &Map<String, Value>,
    path: &str,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Option<ScenarioInput> {
    let keys_ok = check_unknown_keys(obj, &["kind", "case", "reason"], path, issues);
    let cpath = join(path, "case");
    let case_alias = if let Some(val) = obj.get("case") {
        check_case_alias_val(val, &cpath, aliases, issues)
    } else {
        issues.push(ValidationIssue::new(&cpath, "missing case alias"));
        None
    };
    let reason = require_non_empty(obj, "reason", path, issues);
    if !keys_ok {
        return None;
    }
    Some(ScenarioInput::Cancel {
        case_alias: case_alias?,
        reason: reason?,
    })
}

fn validate_deferred_core_input(
    kind_and_path: (&str, &str),
    obj: &Map<String, Value>,
    spec: Option<&InstallationSpec>,
    aliases: &mut AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) {
    let (kind, path) = kind_and_path;
    match kind {
        "bind-seat" => validate_bind_seat_input(obj, path, spec, aliases, issues),
        "close-seat" => {
            check_unknown_keys(obj, &["kind", "seat"], path, issues);
            check_seat_alias_field(obj, "seat", path, aliases, issues);
        }
        "role-availability" => {
            check_unknown_keys(obj, &["kind", "role", "available", "reason"], path, issues);
            require_role(obj, "role", path, spec, issues);
            if obj.get("available").and_then(Value::as_bool).is_none() {
                issues.push(ValidationIssue::new(
                    &join(path, "available"),
                    "expected boolean",
                ));
            }
        }
        "message" => validate_message_input(obj, path, spec, aliases, issues),
        "answer" => {
            check_unknown_keys(obj, &["kind", "case", "seat", "payload"], path, issues);
            require_case_alias_field(obj, "case", path, aliases, issues);
            check_seat_alias_field(obj, "seat", path, aliases, issues);
            if obj.get("payload").and_then(Value::as_object).is_none() {
                issues.push(ValidationIssue::new(
                    &join(path, "payload"),
                    "expected object",
                ));
            }
        }
        "adopt" => {
            check_unknown_keys(obj, &["kind", "spec", "migration"], path, issues);
            if !obj.contains_key("spec") {
                issues.push(ValidationIssue::new(&join(path, "spec"), "missing spec"));
            }
        }
        _ => {}
    }
}

fn validate_bind_seat_input(
    obj: &Map<String, Value>,
    path: &str,
    spec: Option<&InstallationSpec>,
    aliases: &mut AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) {
    require_role(obj, "role", path, spec, issues);
    match obj.get("binding").and_then(Value::as_str) {
        Some("case") => {
            check_unknown_keys(
                obj,
                &["kind", "binding", "role", "case", "as"],
                path,
                issues,
            );
            require_case_alias_field(obj, "case", path, aliases, issues);
        }
        Some("scope") => {
            check_unknown_keys(
                obj,
                &["kind", "binding", "role", "scope", "as"],
                path,
                issues,
            );
            require_non_empty(obj, "scope", path, issues);
        }
        Some("all") => {
            check_unknown_keys(obj, &["kind", "binding", "role", "as"], path, issues);
        }
        _ => issues.push(ValidationIssue::new(
            &join(path, "binding"),
            "binding must be case, scope, or all",
        )),
    }
    if let Some(alias) = require_non_empty(obj, "as", path, issues) {
        aliases.bind_seat(&alias, &join(path, "as"), issues);
    }
}

fn require_case_alias_field(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) {
    let fpath = join(path, key);
    if let Some(c) = obj.get(key) {
        check_case_alias_val(c, &fpath, aliases, issues);
    } else {
        issues.push(ValidationIssue::new(&fpath, format!("missing {key}")));
    }
}

fn validate_message_input(
    obj: &Map<String, Value>,
    path: &str,
    spec: Option<&InstallationSpec>,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) {
    check_unknown_keys(
        obj,
        &["kind", "case", "seat", "toRole", "messageKind", "payload"],
        path,
        issues,
    );
    if let Some(c) = obj.get("case") {
        check_case_alias_val(c, &join(path, "case"), aliases, issues);
    } else {
        issues.push(ValidationIssue::new(&join(path, "case"), "missing case"));
    }
    check_seat_alias_field(obj, "seat", path, aliases, issues);
    require_role(obj, "toRole", path, spec, issues);
    let mpath = join(path, "messageKind");
    match obj
        .get("messageKind")
        .and_then(Value::as_str)
        .and_then(|s| MessageKindName::new(s).ok())
    {
        Some(mk) => {
            if let Some(s) = spec
                && !s.cases().messages().contains_key(&mk)
            {
                issues.push(ValidationIssue::new(
                    &mpath,
                    format!("unknown messageKind {mk}"),
                ));
            }
        }
        None => issues.push(ValidationIssue::new(&mpath, "invalid messageKind")),
    }
    if obj.get("payload").and_then(Value::as_object).is_none() {
        issues.push(ValidationIssue::new(
            &join(path, "payload"),
            "expected object",
        ));
    }
}

const EXPECT_KEYS: &[&str] = &[
    "result",
    "states",
    "phases",
    "data",
    "debts",
    "seatDebts",
    "views",
    "trail",
    "world",
    "extensions",
];

fn parse_expect(
    raw: &Value,
    path: &str,
    spec: Option<&InstallationSpec>,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Option<StepExpect> {
    let Some(obj) = raw.as_object() else {
        issues.push(ValidationIssue::new(path, "expected expect object"));
        return None;
    };
    let keys_ok = check_unknown_keys(obj, EXPECT_KEYS, path, issues);
    let result = parse_result_expect(obj, path, issues);
    let states = parse_states_expect(obj, path, spec, aliases, issues);
    let phases = parse_phases_expect(obj, path, aliases, issues);
    let data = parse_data_expect(obj, path, aliases, issues);
    let trail = parse_trail_expect(obj, path, aliases, issues);
    let world = parse_world_expect(obj, path, issues);
    let mut unsupported_fields = Vec::new();
    for key in ["debts", "seatDebts", "views", "extensions"] {
        if obj.contains_key(key) {
            unsupported_fields.push(key);
        }
    }
    if !keys_ok {
        return None;
    }
    Some(StepExpect {
        result: result.ok()?,
        states: states?,
        phases: phases?,
        data: data?,
        trail: trail.ok()?,
        world: world.ok()?,
        unsupported_fields,
    })
}

fn parse_result_expect(
    obj: &Map<String, Value>,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Result<Option<ResultExpect>, ()> {
    let Some(raw) = obj.get("result") else {
        return Ok(None);
    };
    let rpath = join(path, "result");
    let Some(map) = raw.as_object() else {
        issues.push(ValidationIssue::new(&rpath, "expected result object"));
        return Err(());
    };
    let keys_ok = check_unknown_keys(map, &["ok", "code", "reasonContains"], &rpath, issues);
    let ok = parse_optional_bool(map, "ok", &rpath, issues);
    let code = parse_optional_non_empty_string(map, "code", &rpath, issues);
    let reason_contains = parse_optional_string(map, "reasonContains", &rpath, issues);
    if !keys_ok {
        return Err(());
    }
    Ok(Some(ResultExpect {
        ok: ok?,
        code: code?,
        reason_contains: reason_contains?,
    }))
}

fn parse_optional_bool(
    map: &Map<String, Value>,
    key: &str,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Result<Option<bool>, ()> {
    match map.get(key) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => {
            issues.push(ValidationIssue::new(&join(path, key), "expected boolean"));
            Err(())
        }
    }
}

fn parse_optional_string(
    map: &Map<String, Value>,
    key: &str,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Result<Option<String>, ()> {
    match map.get(key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => {
            issues.push(ValidationIssue::new(&join(path, key), "expected string"));
            Err(())
        }
    }
}

fn parse_optional_non_empty_string(
    map: &Map<String, Value>,
    key: &str,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Result<Option<String>, ()> {
    match map.get(key) {
        None => Ok(None),
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        Some(_) => {
            issues.push(ValidationIssue::new(
                &join(path, key),
                "expected non-empty string",
            ));
            Err(())
        }
    }
}

fn parse_states_expect(
    obj: &Map<String, Value>,
    path: &str,
    spec: Option<&InstallationSpec>,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Option<BTreeMap<String, StateName>> {
    let Some(raw) = obj.get("states") else {
        return Some(BTreeMap::new());
    };
    let spath = join(path, "states");
    let Some(map) = raw.as_object() else {
        issues.push(ValidationIssue::new(&spath, "expected states object"));
        return None;
    };
    let mut out = BTreeMap::new();
    let mut all_ok = true;
    for (alias_ref, val) in map {
        let apath = join(&spath, alias_ref);
        let Some(proto_name) = aliases.case_protocol(alias_ref) else {
            issues.push(ValidationIssue::new(
                &apath,
                format!("unbound case alias {alias_ref:?}"),
            ));
            all_ok = false;
            continue;
        };
        let Some(state) = val.as_str().and_then(|s| StateName::new(s).ok()) else {
            issues.push(ValidationIssue::new(&apath, "invalid state identifier"));
            all_ok = false;
            continue;
        };
        if let Some(s) = spec
            && let Some(proto) = s.cases().protocols().get(proto_name)
            && !proto.states.contains(&state)
        {
            issues.push(ValidationIssue::new(
                &apath,
                format!("unknown state {state} for protocol {proto_name}"),
            ));
            all_ok = false;
            continue;
        }
        out.insert(alias_ref.clone(), state);
    }
    all_ok.then_some(out)
}

fn parse_phases_expect(
    obj: &Map<String, Value>,
    path: &str,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Option<BTreeMap<String, CasePhase>> {
    let Some(raw) = obj.get("phases") else {
        return Some(BTreeMap::new());
    };
    let ppath = join(path, "phases");
    let Some(map) = raw.as_object() else {
        issues.push(ValidationIssue::new(&ppath, "expected phases object"));
        return None;
    };
    let mut out = BTreeMap::new();
    let mut all_ok = true;
    for (alias_ref, val) in map {
        let apath = join(&ppath, alias_ref);
        if aliases.case_protocol(alias_ref).is_none() {
            issues.push(ValidationIssue::new(
                &apath,
                format!("unbound case alias {alias_ref:?}"),
            ));
            all_ok = false;
            continue;
        }
        let phase = match val.as_str() {
            Some("open") => Some(CasePhase::Open),
            Some("final-pending-effects") => Some(CasePhase::FinalPendingEffects),
            Some("closed") => Some(CasePhase::Closed),
            Some("cancelled") => Some(CasePhase::Cancelled),
            _ => {
                issues.push(ValidationIssue::new(
                    &apath,
                    "phase must be open, final-pending-effects, closed, or cancelled",
                ));
                None
            }
        };
        if let Some(p) = phase {
            out.insert(alias_ref.clone(), p);
        } else {
            all_ok = false;
        }
    }
    all_ok.then_some(out)
}

fn parse_data_expect(
    obj: &Map<String, Value>,
    path: &str,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Option<BTreeMap<String, Value>> {
    let Some(raw) = obj.get("data") else {
        return Some(BTreeMap::new());
    };
    let dpath = join(path, "data");
    let Some(map) = raw.as_object() else {
        issues.push(ValidationIssue::new(&dpath, "expected data object"));
        return None;
    };
    let mut out = BTreeMap::new();
    let mut all_ok = true;
    for (alias_ref, val) in map {
        let apath = join(&dpath, alias_ref);
        if aliases.case_protocol(alias_ref).is_none() {
            issues.push(ValidationIssue::new(
                &apath,
                format!("unbound case alias {alias_ref:?}"),
            ));
            all_ok = false;
            continue;
        }
        if !val.is_object() {
            issues.push(ValidationIssue::new(&apath, "expected object"));
            all_ok = false;
            continue;
        }
        check_embedded_aliases(val, &apath, aliases, issues);
        out.insert(alias_ref.clone(), val.clone());
    }
    all_ok.then_some(out)
}

fn parse_trail_expect(
    obj: &Map<String, Value>,
    path: &str,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Result<Option<TrailExpect>, ()> {
    let Some(raw) = obj.get("trail") else {
        return Ok(None);
    };
    let tpath = join(path, "trail");
    let Some(map) = raw.as_object() else {
        issues.push(ValidationIssue::new(&tpath, "expected trail object"));
        return Err(());
    };
    let keys_ok = check_unknown_keys(
        map,
        &["scope", "contains", "sequence", "counts", "absent"],
        &tpath,
        issues,
    );
    let scope = match map.get("scope") {
        None => Ok(TrailScope::Step),
        Some(Value::String(s)) if s == "step" => Ok(TrailScope::Step),
        Some(Value::String(s)) if s == "all" => Ok(TrailScope::All),
        Some(_) => {
            issues.push(ValidationIssue::new(
                &join(&tpath, "scope"),
                "scope must be step or all",
            ));
            Err(())
        }
    };
    let contains = parse_object_array(map, "contains", &tpath, aliases, issues).ok_or(());
    let sequence = parse_object_array(map, "sequence", &tpath, aliases, issues).ok_or(());
    let counts = parse_counts_array(map, &tpath, aliases, issues).ok_or(());
    let absent = parse_object_array(map, "absent", &tpath, aliases, issues).ok_or(());
    if !keys_ok {
        return Err(());
    }
    Ok(Some(TrailExpect {
        scope: scope?,
        contains: contains?,
        sequence: sequence?,
        counts: counts?,
        absent: absent?,
    }))
}

fn parse_object_array(
    map: &Map<String, Value>,
    key: &str,
    path: &str,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Option<Vec<Value>> {
    let Some(raw) = map.get(key) else {
        return Some(Vec::new());
    };
    let apath = join(path, key);
    let Some(arr) = raw.as_array() else {
        issues.push(ValidationIssue::new(&apath, "expected array"));
        return None;
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{apath}[{idx}]");
        if !item.is_object() {
            issues.push(ValidationIssue::new(&ipath, "expected object"));
            continue;
        }
        check_embedded_aliases(item, &ipath, aliases, issues);
        out.push(item.clone());
    }
    (out.len() == arr.len()).then_some(out)
}

fn parse_counts_array(
    map: &Map<String, Value>,
    path: &str,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Option<Vec<CountExpect>> {
    let Some(raw) = map.get("counts") else {
        return Some(Vec::new());
    };
    let cpath = join(path, "counts");
    let Some(arr) = raw.as_array() else {
        issues.push(ValidationIssue::new(&cpath, "expected array"));
        return None;
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{cpath}[{idx}]");
        let Some(entry) = item.as_object() else {
            issues.push(ValidationIssue::new(&ipath, "expected object"));
            continue;
        };
        let ok = check_unknown_keys(entry, &["match", "equals"], &ipath, issues);
        let matcher = entry.get("match").filter(|v| v.is_object()).cloned();
        if let Some(ref m) = matcher {
            check_embedded_aliases(m, &join(&ipath, "match"), aliases, issues);
        } else {
            issues.push(ValidationIssue::new(
                &join(&ipath, "match"),
                "expected object",
            ));
        }
        let equals = entry
            .get("equals")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok());
        if equals.is_none() {
            issues.push(ValidationIssue::new(
                &join(&ipath, "equals"),
                "expected non-negative integer",
            ));
        }
        if ok && let (Some(matcher), Some(equals)) = (matcher, equals) {
            out.push(CountExpect { matcher, equals });
        }
    }
    (out.len() == arr.len()).then_some(out)
}

fn parse_world_expect(
    obj: &Map<String, Value>,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Result<Option<WorldExpect>, ()> {
    let Some(raw) = obj.get("world") else {
        return Ok(None);
    };
    let wpath = join(path, "world");
    let Some(map) = raw.as_object() else {
        issues.push(ValidationIssue::new(&wpath, "expected world expect object"));
        return Err(());
    };
    let keys_ok = check_unknown_keys(map, &["awaitedChecks", "calls"], &wpath, issues);
    let has_calls = map.contains_key("calls");
    let awaited = parse_awaited_checks_expect(map, &wpath, issues);
    if !keys_ok {
        return Err(());
    }
    Ok(Some(WorldExpect {
        awaited_checks: awaited?,
        has_calls,
    }))
}

fn parse_awaited_checks_expect(
    map: &Map<String, Value>,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Result<Option<Vec<AwaitedCheckExpect>>, ()> {
    let Some(raw) = map.get("awaitedChecks") else {
        return Ok(None);
    };
    let apath = join(path, "awaitedChecks");
    let Some(arr) = raw.as_array() else {
        issues.push(ValidationIssue::new(&apath, "expected array"));
        return Err(());
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{apath}[{idx}]");
        let Some(entry) = item.as_object() else {
            issues.push(ValidationIssue::new(&ipath, "expected object"));
            continue;
        };
        let ok = check_unknown_keys(entry, &["check", "args"], &ipath, issues);
        let check = require_non_empty(entry, "check", &ipath, issues);
        let args = entry.get("args").filter(|v| v.is_object()).cloned();
        if args.is_none() {
            issues.push(ValidationIssue::new(
                &join(&ipath, "args"),
                "expected object",
            ));
        }
        if ok && let (Some(check), Some(args)) = (check, args) {
            out.push(AwaitedCheckExpect { check, args });
        }
    }
    if out.len() == arr.len() {
        Ok(Some(out))
    } else {
        Err(())
    }
}

fn check_embedded_aliases(
    value: &Value,
    path: &str,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) {
    match value {
        Value::String(text) if text.starts_with('$') => {
            if !aliases.has_any(text) {
                issues.push(ValidationIssue::new(
                    path,
                    format!("unbound alias {text:?}"),
                ));
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                check_embedded_aliases(item, &format!("{path}[{idx}]"), aliases, issues);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if k != "$absent" && k != "$contains" {
                    check_embedded_aliases(v, &join(path, k), aliases, issues);
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn check_case_alias_val(
    val: &Value,
    path: &str,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) -> Option<String> {
    let Some(text) = val.as_str() else {
        issues.push(ValidationIssue::new(path, "expected $alias string"));
        return None;
    };
    if aliases.case_protocol(text).is_none() {
        issues.push(ValidationIssue::new(
            path,
            format!("unbound case alias {text:?}"),
        ));
        return None;
    }
    Some(text.to_owned())
}

fn check_seat_alias_field(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    aliases: &AliasTracker,
    issues: &mut Vec<ValidationIssue>,
) {
    let spath = join(path, key);
    let Some(text) = obj.get(key).and_then(Value::as_str) else {
        issues.push(ValidationIssue::new(&spath, "expected $seat alias string"));
        return;
    };
    if !aliases.has_seat(text) {
        issues.push(ValidationIssue::new(
            &spath,
            format!("unbound seat alias {text:?}"),
        ));
    }
}

fn require_protocol(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    spec: Option<&InstallationSpec>,
    issues: &mut Vec<ValidationIssue>,
) -> Option<ProtocolName> {
    let ppath = join(path, key);
    let Some(name) = obj
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| ProtocolName::new(s).ok())
    else {
        issues.push(ValidationIssue::new(&ppath, "invalid protocol identifier"));
        return None;
    };
    if let Some(s) = spec
        && !s.cases().protocols().contains_key(&name)
    {
        issues.push(ValidationIssue::new(
            &ppath,
            format!("unknown protocol {name}"),
        ));
        return None;
    }
    Some(name)
}

fn require_role(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    spec: Option<&InstallationSpec>,
    issues: &mut Vec<ValidationIssue>,
) {
    let rpath = join(path, key);
    let Some(role) = obj
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| RoleName::new(s).ok())
    else {
        issues.push(ValidationIssue::new(&rpath, "invalid role identifier"));
        return;
    };
    if let Some(s) = spec
        && !s.cases().roles().contains_key(&role)
    {
        issues.push(ValidationIssue::new(&rpath, format!("unknown role {role}")));
    }
}

fn require_non_empty(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Option<String> {
    let fpath = join(path, key);
    match obj.get(key).and_then(Value::as_str) {
        Some(s) if !s.is_empty() => Some(s.to_owned()),
        _ => {
            issues.push(ValidationIssue::new(&fpath, "expected non-empty string"));
            None
        }
    }
}

fn parse_optional_alias(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Result<Option<String>, ()> {
    let Some(raw) = obj.get(key) else {
        return Ok(None);
    };
    let apath = join(path, key);
    match raw.as_str() {
        Some(s) if !s.is_empty() && !s.starts_with('$') => Ok(Some(s.to_owned())),
        _ => {
            issues.push(ValidationIssue::new(
                &apath,
                "expected non-empty alias name without leading $",
            ));
            Err(())
        }
    }
}

fn parse_optional_data_map(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Option<DataMap> {
    let Some(raw) = obj.get(key) else {
        return Some(BTreeMap::new());
    };
    let dpath = join(path, key);
    let Some(map) = raw.as_object() else {
        issues.push(ValidationIssue::new(&dpath, "expected object"));
        return None;
    };
    Some(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

fn parse_required_data_map(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    issues: &mut Vec<ValidationIssue>,
) -> Option<DataMap> {
    let dpath = join(path, key);
    let Some(map) = obj.get(key).and_then(Value::as_object) else {
        issues.push(ValidationIssue::new(&dpath, "expected object"));
        return None;
    };
    Some(map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}
