use super::types::{
    AwaitedCheckExpect, CountExpect, ResultExpect, ScenarioInput, ScenarioStep, StepExpect,
    TrailExpect, TrailScope, ValidationIssue, WorldExpect,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{CasePhase, CheckOutcome};
use telar_core::protocol::{CheckId, DataMap, InstallationSpec, ProtocolName, RoleName, StateName};
use telar_core::world::TimestampMs;

struct StepCtx<'a> {
    spec: Option<&'a InstallationSpec>,
    cases: BTreeMap<String, ProtocolName>,
    seats: BTreeSet<String>,
    issues: &'a mut Vec<ValidationIssue>,
}

impl<'a> StepCtx<'a> {
    const fn new(spec: Option<&'a InstallationSpec>, issues: &'a mut Vec<ValidationIssue>) -> Self {
        Self {
            spec,
            cases: BTreeMap::new(),
            seats: BTreeSet::new(),
            issues,
        }
    }

    fn issue(&mut self, path: &str, msg: impl Into<String>) {
        self.issues.push(ValidationIssue::new(path, msg));
    }

    fn check_new_alias(&mut self, alias: &str, path: &str) -> bool {
        if alias.starts_with('$') {
            self.issue(path, "alias name must not start with $");
            false
        } else if self.cases.contains_key(alias) || self.seats.contains(alias) {
            self.issue(path, format!("duplicate alias {alias:?}"));
            false
        } else {
            true
        }
    }

    fn bind_case(&mut self, alias: &str, protocol: ProtocolName, path: &str) {
        if self.check_new_alias(alias, path) {
            self.cases.insert(alias.to_owned(), protocol);
        }
    }

    fn bind_seat(&mut self, alias: &str, path: &str) {
        if self.check_new_alias(alias, path) {
            self.seats.insert(alias.to_owned());
        }
    }

    fn case_protocol(&self, raw_ref: &str) -> Option<&ProtocolName> {
        raw_ref
            .strip_prefix('$')
            .and_then(|name| self.cases.get(name))
    }

    fn has_any(&self, raw_ref: &str) -> bool {
        raw_ref
            .strip_prefix('$')
            .is_some_and(|name| self.cases.contains_key(name) || self.seats.contains(name))
    }

    fn parse_step(&mut self, raw: &Value, path: &str) -> Option<ScenarioStep> {
        let obj = raw.as_object()?;
        let note = obj
            .get("note")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let input = self.parse_input(obj.get("input")?, &join(path, "input"));
        let has_bind = self.record_binds(obj, path);
        let expect = obj
            .get("expect")
            .and_then(|val| self.parse_expect(val, &join(path, "expect")));
        Some(ScenarioStep {
            note,
            input: input?,
            has_bind,
            expect,
        })
    }

    fn record_binds(&mut self, obj: &Map<String, Value>, path: &str) -> bool {
        let Some(map) = obj.get("bind").and_then(Value::as_object) else {
            return false;
        };
        let bpath = join(path, "bind");
        for (alias, val) in map {
            let apath = join(&bpath, alias);
            let Some(bobj) = val.as_object() else {
                continue;
            };
            let kind = bobj.get("kind").and_then(Value::as_str);
            if kind == Some("case")
                && let Some(proto) = self.require_protocol(bobj, &apath)
            {
                self.bind_case(alias, proto, &apath);
            } else if kind == Some("seat") {
                self.check_role_ref(bobj, "role", &apath);
                self.bind_seat(alias, &apath);
            }
        }
        true
    }

    fn parse_input(&mut self, raw: &Value, path: &str) -> Option<ScenarioInput> {
        let obj = raw.as_object()?;
        let kind = obj.get("kind").and_then(Value::as_str)?;
        match kind {
            "open" => self.parse_open_input(obj, path),
            "world-event" => self.parse_world_event_input(obj, path),
            "clock" => self.parse_clock_input(obj, path),
            "cancel" => Some(ScenarioInput::Cancel {
                case_alias: self.check_case_alias(obj.get("case")?, &join(path, "case"))?,
                reason: obj.get("reason").and_then(Value::as_str)?.to_owned(),
            }),
            "bind-seat" => {
                if let Some(alias) = obj.get("as").and_then(Value::as_str) {
                    self.bind_seat(alias, &join(path, "as"));
                }
                Some(ScenarioInput::Unsupported {
                    kind: kind.to_owned(),
                })
            }
            other => Some(ScenarioInput::Unsupported {
                kind: other.to_owned(),
            }),
        }
    }

    fn parse_open_input(&mut self, obj: &Map<String, Value>, path: &str) -> Option<ScenarioInput> {
        let protocol = self.require_protocol(obj, path);
        let mut unsupported_fields = Vec::new();
        if let Some(parent) = obj.get("parent") {
            unsupported_fields.push("parent");
            self.check_case_alias(parent, &join(path, "parent"));
        }
        if obj.contains_key("forRole") {
            unsupported_fields.push("forRole");
            self.check_role_ref(obj, "forRole", path);
        }
        if obj.contains_key("scope") {
            unsupported_fields.push("scope");
        }
        let alias = obj.get("as").and_then(Value::as_str).map(ToOwned::to_owned);
        if let (Some(proto), Some(name)) = (&protocol, &alias) {
            self.bind_case(name, proto.clone(), &join(path, "as"));
        }
        Some(ScenarioInput::Open {
            protocol: protocol?,
            data: extract_data_map(obj.get("data")),
            alias,
            unsupported_fields,
        })
    }

    fn parse_world_event_input(
        &mut self,
        obj: &Map<String, Value>,
        path: &str,
    ) -> Option<ScenarioInput> {
        let epath = join(path, "event");
        let ev = obj.get("event").and_then(Value::as_object)?;
        match ev.get("kind").and_then(Value::as_str) {
            Some("check") => {
                let check = self.check_check_id(ev, &epath)?;
                let outcome = if ev.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                    CheckOutcome::Passed
                } else {
                    CheckOutcome::Failed
                };
                Some(ScenarioInput::CheckEvent {
                    check,
                    args: extract_data_map(ev.get("args")),
                    outcome,
                    hint: ev
                        .get("hint")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                })
            }
            Some("source") => Some(ScenarioInput::Unsupported {
                kind: String::from("world-event(source)"),
            }),
            _ => None,
        }
    }

    fn parse_clock_input(&mut self, obj: &Map<String, Value>, path: &str) -> Option<ScenarioInput> {
        if let Some(raw_at) = obj.get("at").and_then(Value::as_str) {
            return TimestampMs::parse_iso_utc(raw_at).map_or_else(
                |_err| {
                    self.issue(&join(path, "at"), "invalid UTC ISO-8601 timestamp");
                    None
                },
                |ts| Some(ScenarioInput::ClockAt(ts)),
            );
        }
        obj.get("advanceMs")
            .and_then(Value::as_u64)
            .map(ScenarioInput::ClockAdvanceMs)
    }

    fn parse_expect(&mut self, raw: &Value, path: &str) -> Option<StepExpect> {
        let obj = raw.as_object()?;
        let result = obj
            .get("result")
            .and_then(Value::as_object)
            .map(|m| ResultExpect {
                ok: m.get("ok").and_then(Value::as_bool),
                code: m.get("code").and_then(Value::as_str).map(ToOwned::to_owned),
                reason_contains: m
                    .get("reasonContains")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
            });
        let states = self.parse_states_expect(obj, path);
        let phases = self.parse_phases_expect(obj, path);
        let data = self.parse_data_expect(obj, path);
        let trail = obj
            .get("trail")
            .and_then(Value::as_object)
            .map(|m| self.parse_trail_expect(m, &join(path, "trail")));
        let world = obj
            .get("world")
            .and_then(Value::as_object)
            .map(|m| self.parse_world_expect(m, &join(path, "world")));
        let unsupported_fields = ["debts", "seatDebts", "views", "extensions"]
            .into_iter()
            .filter(|k| obj.contains_key(*k))
            .collect();
        Some(StepExpect {
            result,
            states,
            phases,
            data,
            trail,
            world,
            unsupported_fields,
        })
    }

    fn parse_states_expect(
        &mut self,
        obj: &Map<String, Value>,
        path: &str,
    ) -> BTreeMap<String, StateName> {
        let mut out = BTreeMap::new();
        let Some(map) = obj.get("states").and_then(Value::as_object) else {
            return out;
        };
        let spath = join(path, "states");
        for (alias_ref, val) in map {
            let apath = join(&spath, alias_ref);
            let Some(proto_name) = self.case_protocol(alias_ref).cloned() else {
                self.issue(&apath, format!("unbound case alias {alias_ref:?}"));
                continue;
            };
            let Some(state) = val.as_str().and_then(|s| StateName::new(s).ok()) else {
                self.issue(&apath, "invalid state identifier");
                continue;
            };
            if let Some(s) = self.spec
                && let Some(proto) = s.cases().protocols().get(&proto_name)
                && !proto.states.contains(&state)
            {
                self.issue(
                    &apath,
                    format!("unknown state {state} for protocol {proto_name}"),
                );
                continue;
            }
            out.insert(alias_ref.clone(), state);
        }
        out
    }

    fn parse_phases_expect(
        &mut self,
        obj: &Map<String, Value>,
        path: &str,
    ) -> BTreeMap<String, CasePhase> {
        let mut out = BTreeMap::new();
        let Some(map) = obj.get("phases").and_then(Value::as_object) else {
            return out;
        };
        let ppath = join(path, "phases");
        for (alias_ref, val) in map {
            let apath = join(&ppath, alias_ref);
            if self.case_protocol(alias_ref).is_none() {
                self.issue(&apath, format!("unbound case alias {alias_ref:?}"));
                continue;
            }
            let phase = match val.as_str() {
                Some("open") => CasePhase::Open,
                Some("final-pending-effects") => CasePhase::FinalPendingEffects,
                Some("closed") => CasePhase::Closed,
                Some("cancelled") => CasePhase::Cancelled,
                _ => continue,
            };
            out.insert(alias_ref.clone(), phase);
        }
        out
    }

    fn parse_data_expect(
        &mut self,
        obj: &Map<String, Value>,
        path: &str,
    ) -> BTreeMap<String, Value> {
        let mut out = BTreeMap::new();
        let Some(map) = obj.get("data").and_then(Value::as_object) else {
            return out;
        };
        let dpath = join(path, "data");
        for (alias_ref, val) in map {
            let apath = join(&dpath, alias_ref);
            if self.case_protocol(alias_ref).is_none() {
                self.issue(&apath, format!("unbound case alias {alias_ref:?}"));
                continue;
            }
            self.check_embedded_aliases(val, &apath);
            out.insert(alias_ref.clone(), val.clone());
        }
        out
    }

    fn parse_trail_expect(&mut self, map: &Map<String, Value>, path: &str) -> TrailExpect {
        let scope = match map.get("scope").and_then(Value::as_str) {
            Some("all") => TrailScope::All,
            _ => TrailScope::Step,
        };
        let contains = self.extract_matcher_vec(map, "contains", path);
        let sequence = self.extract_matcher_vec(map, "sequence", path);
        let absent = self.extract_matcher_vec(map, "absent", path);
        let counts = self.extract_counts(map, path);
        TrailExpect {
            scope,
            contains,
            sequence,
            counts,
            absent,
        }
    }

    fn extract_counts(&mut self, map: &Map<String, Value>, path: &str) -> Vec<CountExpect> {
        let Some(arr) = map.get("counts").and_then(Value::as_array) else {
            return Vec::new();
        };
        let mut counts = Vec::new();
        for (idx, item) in arr.iter().enumerate() {
            if let (Some(matcher), Some(equals)) = (
                item.get("match"),
                item.get("equals")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok()),
            ) {
                self.check_embedded_aliases(matcher, &format!("{path}.counts[{idx}].match"));
                counts.push(CountExpect {
                    matcher: matcher.clone(),
                    equals,
                });
            }
        }
        counts
    }

    fn extract_matcher_vec(
        &mut self,
        map: &Map<String, Value>,
        key: &str,
        path: &str,
    ) -> Vec<Value> {
        let mut out = Vec::new();
        if let Some(arr) = map.get(key).and_then(Value::as_array) {
            for (idx, item) in arr.iter().enumerate() {
                self.check_embedded_aliases(item, &format!("{path}.{key}[{idx}]"));
                out.push(item.clone());
            }
        }
        out
    }

    fn parse_world_expect(&mut self, map: &Map<String, Value>, path: &str) -> WorldExpect {
        let has_calls = map.contains_key("calls");
        let awaited_checks = map
            .get("awaitedChecks")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .enumerate()
                    .filter_map(|(idx, item)| {
                        let args = item.get("args")?;
                        self.check_embedded_aliases(
                            args,
                            &format!("{path}.awaitedChecks[{idx}].args"),
                        );
                        Some(AwaitedCheckExpect {
                            check: item.get("check")?.as_str()?.to_owned(),
                            args: args.clone(),
                        })
                    })
                    .collect()
            });
        WorldExpect {
            awaited_checks,
            has_calls,
        }
    }

    fn check_embedded_aliases(&mut self, value: &Value, path: &str) {
        match value {
            Value::String(text) if text.starts_with('$') => {
                if !self.has_any(text) {
                    self.issue(path, format!("unbound alias {text:?}"));
                }
            }
            Value::Array(items) => {
                for (idx, item) in items.iter().enumerate() {
                    self.check_embedded_aliases(item, &format!("{path}[{idx}]"));
                }
            }
            Value::Object(map) => {
                for (k, v) in map
                    .iter()
                    .filter(|(k, _)| *k != "$absent" && *k != "$contains")
                {
                    self.check_embedded_aliases(v, &join(path, k));
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }

    fn check_case_alias(&mut self, val: &Value, path: &str) -> Option<String> {
        let text = val.as_str()?;
        if self.case_protocol(text).is_none() {
            self.issue(path, format!("unbound case alias {text:?}"));
            return None;
        }
        Some(text.to_owned())
    }

    fn require_protocol(&mut self, obj: &Map<String, Value>, path: &str) -> Option<ProtocolName> {
        let ppath = join(path, "protocol");
        let Ok(name) = ProtocolName::new(obj.get("protocol").and_then(Value::as_str).unwrap_or(""))
        else {
            self.issue(&ppath, "invalid protocol identifier");
            return None;
        };
        if let Some(s) = self.spec
            && !s.cases().protocols().contains_key(&name)
        {
            self.issue(&ppath, format!("unknown protocol {name}"));
            return None;
        }
        Some(name)
    }

    fn check_check_id(&mut self, ev: &Map<String, Value>, path: &str) -> Option<CheckId> {
        let cpath = join(path, "check");
        let Ok(id) = CheckId::new(ev.get("check").and_then(Value::as_str).unwrap_or("")) else {
            self.issue(&cpath, "invalid check id");
            return None;
        };
        if let Some(s) = self.spec
            && !s.cases().checks().contains_key(&id)
        {
            self.issue(&cpath, format!("unknown check {id}"));
            return None;
        }
        Some(id)
    }

    fn check_role_ref(&mut self, obj: &Map<String, Value>, key: &str, path: &str) {
        let rpath = join(path, key);
        let Ok(role) = RoleName::new(obj.get(key).and_then(Value::as_str).unwrap_or("")) else {
            self.issue(&rpath, "invalid role identifier");
            return;
        };
        if let Some(s) = self.spec
            && !s.cases().roles().contains_key(&role)
        {
            self.issue(&rpath, format!("unknown role {role}"));
        }
    }
}

pub(super) fn join(base: &str, seg: &str) -> String {
    if base.is_empty() {
        seg.to_owned()
    } else {
        format!("{base}.{seg}")
    }
}

pub(super) fn parse_steps(
    raw: &Value,
    spec: Option<&InstallationSpec>,
    issues: &mut Vec<ValidationIssue>,
) -> Vec<ScenarioStep> {
    let Some(arr) = raw.as_array() else {
        return Vec::new();
    };
    let mut ctx = StepCtx::new(spec, issues);
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        if let Some(step) = ctx.parse_step(item, &format!("steps[{idx}]")) {
            out.push(step);
        }
    }
    out
}

fn extract_data_map(raw: Option<&Value>) -> DataMap {
    raw.and_then(Value::as_object)
        .map_or_default(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}
