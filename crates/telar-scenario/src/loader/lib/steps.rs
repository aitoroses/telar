use super::types::{
    AwaitedCheckExpect, CountExpect, ResultExpect, ScenarioInput, ScenarioStep, StepExpect,
    TrailExpect, TrailScope, ValidationIssue, WorldExpect,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt::Display;
use telar_core::case::{CasePhase, CheckOutcome};
use telar_core::protocol::{
    CheckId, DataMap, InstallationSpec, ProtocolName, RoleName, StateName, json_integer_u64,
};
use telar_core::world::TimestampMs;

struct StepCtx<'a> {
    spec: Option<&'a InstallationSpec>,
    aliases: BTreeMap<String, Option<ProtocolName>>,
    issues: &'a mut Vec<ValidationIssue>,
}

impl StepCtx<'_> {
    fn issue(&mut self, path: &str, msg: impl Into<String>) {
        self.issues.push(ValidationIssue::new(path, msg));
    }

    fn bind(&mut self, alias: &str, proto: Option<ProtocolName>, path: &str) {
        if alias.starts_with('$') {
            self.issue(path, "alias name must not start with $");
        } else if self.aliases.contains_key(alias) {
            self.issue(path, format!("duplicate alias {alias:?}"));
        } else {
            self.aliases.insert(alias.to_owned(), proto);
        }
    }

    fn case_proto(&self, r: &str) -> Option<&ProtocolName> {
        r.strip_prefix('$')
            .and_then(|n| self.aliases.get(n)?.as_ref())
    }

    fn opt_case(&mut self, obj: &Map<String, Value>, key: &str, path: &str) {
        if let Some(v) = obj.get(key) {
            self.check_case_alias(v, &join(path, key));
        }
    }

    fn opt_seat(&mut self, obj: &Map<String, Value>, key: &str, path: &str) {
        if let Some(t) = str_opt(obj, key)
            && !t
                .strip_prefix('$')
                .is_some_and(|n| matches!(self.aliases.get(n), Some(None)))
        {
            self.issue(&join(path, key), format!("unbound seat alias {t:?}"));
        }
    }

    fn check_id<'b, T: Display, E>(
        &mut self,
        raw: &'b str,
        fpath: &str,
        parse: impl FnOnce(&'b str) -> Result<T, E>,
        has: impl FnOnce(&InstallationSpec, &T) -> bool,
    ) -> Option<T> {
        let Ok(id) = parse(raw) else {
            self.issue(fpath, "invalid identifier");
            return None;
        };
        if self.spec.is_some_and(|s| !has(s, &id)) {
            self.issue(fpath, format!("unknown identifier {id}"));
            return None;
        }
        Some(id)
    }

    fn check_proto(&mut self, obj: &Map<String, Value>, path: &str) -> Option<ProtocolName> {
        let raw = str_opt(obj, "protocol").unwrap_or("");
        self.check_id(raw, &join(path, "protocol"), ProtocolName::new, |s, n| {
            s.cases().protocols().contains_key(n)
        })
    }

    fn check_role(&mut self, obj: &Map<String, Value>, key: &str, path: &str) {
        let raw = str_opt(obj, key).unwrap_or("");
        self.check_id(raw, &join(path, key), RoleName::new, |s, r| {
            s.cases().roles().contains_key(r)
        });
    }

    fn parse_step(&mut self, raw: &Value, path: &str) -> Option<ScenarioStep> {
        let obj = raw.as_object()?;
        let input = self.parse_input(obj.get("input")?, &join(path, "input"));
        let has_bind = self.record_binds(obj, path);
        let expect = obj
            .get("expect")
            .and_then(|v| self.parse_expect(v, &join(path, "expect")));
        Some(ScenarioStep {
            note: str_opt(obj, "note").map(ToOwned::to_owned),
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
            if let Some(bobj) = val.as_object() {
                self.record_one_bind(alias, bobj, &join(&bpath, alias));
            }
        }
        true
    }

    fn record_one_bind(&mut self, alias: &str, bobj: &Map<String, Value>, apath: &str) {
        match str_opt(bobj, "kind") {
            Some("case") => {
                self.opt_case(bobj, "parent", apath);
                if bobj.contains_key("forRole") {
                    self.check_role(bobj, "forRole", apath);
                }
                if let Some(proto) = self.check_proto(bobj, apath) {
                    self.bind(alias, Some(proto), apath);
                }
            }
            Some("seat") => {
                self.check_role(bobj, "role", apath);
                self.opt_case(bobj, "case", apath);
                self.bind(alias, None, apath);
            }
            _ => {}
        }
    }

    fn parse_input(&mut self, raw: &Value, path: &str) -> Option<ScenarioInput> {
        let obj = raw.as_object()?;
        match str_opt(obj, "kind")? {
            "open" => self.parse_open_input(obj, path),
            "world-event" => self.parse_world_event_input(obj, path),
            "clock" => self.parse_clock_input(obj, path),
            "cancel" => Some(ScenarioInput::Cancel {
                case_alias: self.check_case_alias(obj.get("case")?, &join(path, "case"))?,
                reason: str_opt(obj, "reason")?.to_owned(),
            }),
            other => {
                self.check_deferred_input_refs(other, obj, path);
                Some(ScenarioInput::Unsupported {
                    kind: other.to_owned(),
                })
            }
        }
    }

    fn check_deferred_input_refs(&mut self, kind: &str, obj: &Map<String, Value>, path: &str) {
        match kind {
            "bind-seat" => {
                self.check_role(obj, "role", path);
                self.opt_case(obj, "case", path);
                if let Some(alias) = str_opt(obj, "as") {
                    self.bind(alias, None, &join(path, "as"));
                }
            }
            "close-seat" => self.opt_seat(obj, "seat", path),
            "role-availability" => self.check_role(obj, "role", path),
            "message" | "answer" => {
                self.opt_case(obj, "case", path);
                self.opt_seat(obj, "seat", path);
                if kind == "message" {
                    self.check_role(obj, "toRole", path);
                }
            }
            _ => {}
        }
    }

    fn parse_open_input(&mut self, obj: &Map<String, Value>, path: &str) -> Option<ScenarioInput> {
        let protocol = self.check_proto(obj, path);
        self.opt_case(obj, "parent", path);
        if obj.contains_key("forRole") {
            self.check_role(obj, "forRole", path);
        }
        let alias = str_opt(obj, "as").map(ToOwned::to_owned);
        if let (Some(proto), Some(name)) = (&protocol, &alias) {
            self.bind(name, Some(proto.clone()), &join(path, "as"));
        }
        let unsup = ["parent", "forRole", "scope"]
            .into_iter()
            .filter(|k| obj.contains_key(*k))
            .collect();
        Some(ScenarioInput::Open {
            protocol: protocol?,
            data: extract_data_map(obj.get("data")),
            alias,
            unsupported_fields: unsup,
        })
    }

    fn parse_world_event_input(
        &mut self,
        obj: &Map<String, Value>,
        path: &str,
    ) -> Option<ScenarioInput> {
        let ev = obj.get("event").and_then(Value::as_object)?;
        match str_opt(ev, "kind") {
            Some("check") => {
                let raw = str_opt(ev, "check").unwrap_or("");
                let fpath = join(&join(path, "event"), "check");
                let check = self.check_id(raw, &fpath, CheckId::new, |s, id| {
                    s.cases().checks().contains_key(id)
                })?;
                let ok = ev.get("ok").and_then(Value::as_bool).unwrap_or(false);
                Some(ScenarioInput::CheckEvent {
                    check,
                    args: extract_data_map(ev.get("args")),
                    outcome: if ok {
                        CheckOutcome::Passed
                    } else {
                        CheckOutcome::Failed
                    },
                    hint: str_opt(ev, "hint").map(ToOwned::to_owned),
                })
            }
            Some("source") => Some(ScenarioInput::Unsupported {
                kind: String::from("world-event(source)"),
            }),
            _ => None,
        }
    }

    fn parse_clock_input(&mut self, obj: &Map<String, Value>, path: &str) -> Option<ScenarioInput> {
        if let Some(raw_at) = str_opt(obj, "at") {
            if let Ok(ts) = TimestampMs::parse_iso_utc(raw_at) {
                return Some(ScenarioInput::ClockAt(ts));
            }
            self.issue(&join(path, "at"), "invalid UTC ISO-8601 timestamp");
            return None;
        }
        if let Some(ms) = json_integer_u64(obj.get("advanceMs")?) {
            return Some(ScenarioInput::ClockAdvanceMs(ms));
        }
        self.issue(
            &join(path, "advanceMs"),
            "advanceMs exceeds supported u64 range",
        );
        None
    }

    fn parse_expect(&mut self, raw: &Value, path: &str) -> Option<StepExpect> {
        let obj = raw.as_object()?;
        let result = obj
            .get("result")
            .and_then(Value::as_object)
            .map(|m| ResultExpect {
                ok: m.get("ok").and_then(Value::as_bool),
                code: str_opt(m, "code").map(ToOwned::to_owned),
                reason_contains: str_opt(m, "reasonContains").map(ToOwned::to_owned),
            });
        let states = self.map_case_expect(obj, "states", path, Self::parse_state_entry);
        let phases = self.map_case_expect(obj, "phases", path, |_, _, v, _| parse_phase(v));
        let data = self.map_case_expect(obj, "data", path, |ctx, _, v, p| {
            ctx.check_embedded_aliases(v, p);
            Some(v.clone())
        });
        let trail = obj
            .get("trail")
            .and_then(Value::as_object)
            .map(|m| self.parse_trail(m, &join(path, "trail")));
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

    fn parse_state_entry(
        &mut self,
        proto: &ProtocolName,
        val: &Value,
        apath: &str,
    ) -> Option<StateName> {
        let Some(st) = val.as_str().and_then(|s| StateName::new(s).ok()) else {
            self.issue(apath, "invalid state identifier");
            return None;
        };
        let bad = self
            .spec
            .and_then(|s| s.cases().protocols().get(proto))
            .is_some_and(|p| !p.states.contains(&st));
        if bad {
            self.issue(apath, format!("unknown state {st} for protocol {proto}"));
            return None;
        }
        Some(st)
    }

    fn map_case_expect<T>(
        &mut self,
        obj: &Map<String, Value>,
        key: &str,
        path: &str,
        mut f: impl FnMut(&mut Self, &ProtocolName, &Value, &str) -> Option<T>,
    ) -> BTreeMap<String, T> {
        let mut out = BTreeMap::new();
        let Some(map) = obj.get(key).and_then(Value::as_object) else {
            return out;
        };
        let base = join(path, key);
        for (alias_ref, val) in map {
            let apath = join(&base, alias_ref);
            let Some(proto) = self.case_proto(alias_ref).cloned() else {
                self.issue(&apath, format!("unbound case alias {alias_ref:?}"));
                continue;
            };
            if let Some(parsed) = f(self, &proto, val, &apath) {
                out.insert(alias_ref.clone(), parsed);
            }
        }
        out
    }

    fn parse_trail(&mut self, map: &Map<String, Value>, path: &str) -> TrailExpect {
        let scope = if str_opt(map, "scope") == Some("all") {
            TrailScope::All
        } else {
            TrailScope::Step
        };
        TrailExpect {
            scope,
            contains: self.extract_matcher_vec(map, "contains", path),
            sequence: self.extract_matcher_vec(map, "sequence", path),
            counts: self.extract_counts(map, path),
            absent: self.extract_matcher_vec(map, "absent", path),
        }
    }

    fn extract_counts(&mut self, map: &Map<String, Value>, path: &str) -> Vec<CountExpect> {
        let Some(arr) = map.get("counts").and_then(Value::as_array) else {
            return Vec::new();
        };
        let mut counts = Vec::new();
        for (i, item) in arr.iter().enumerate() {
            let Some(m) = item.get("match") else { continue };
            let cpath = format!("{path}.counts[{i}]");
            self.check_embedded_aliases(m, &join(&cpath, "match"));
            if let Some(equals) = item
                .get("equals")
                .and_then(json_integer_u64)
                .and_then(|n| usize::try_from(n).ok())
            {
                counts.push(CountExpect {
                    matcher: m.clone(),
                    equals,
                });
            } else {
                self.issue(
                    &join(&cpath, "equals"),
                    "equals exceeds supported integer range",
                );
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
        let Some(arr) = map.get(key).and_then(Value::as_array) else {
            return Vec::new();
        };
        arr.iter()
            .enumerate()
            .map(|(i, it)| {
                self.check_embedded_aliases(it, &format!("{path}.{key}[{i}]"));
                it.clone()
            })
            .collect()
    }

    fn parse_world_expect(&mut self, map: &Map<String, Value>, path: &str) -> WorldExpect {
        let awaited_checks = map.get("awaitedChecks").and_then(Value::as_array).map(|a| {
            a.iter()
                .enumerate()
                .filter_map(|(i, it)| {
                    let args = it.get("args")?;
                    self.check_embedded_aliases(args, &format!("{path}.awaitedChecks[{i}].args"));
                    let check = it.get("check")?.as_str()?.to_owned();
                    Some(AwaitedCheckExpect {
                        check,
                        args: args.clone(),
                    })
                })
                .collect()
        });
        WorldExpect {
            awaited_checks,
            has_calls: map.contains_key("calls"),
        }
    }

    fn check_embedded_aliases(&mut self, value: &Value, path: &str) {
        match value {
            Value::String(text) if text.starts_with('$') => {
                if !text
                    .strip_prefix('$')
                    .is_some_and(|n| self.aliases.contains_key(n))
                {
                    self.issue(path, format!("unbound alias {text:?}"));
                }
            }
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    self.check_embedded_aliases(item, &format!("{path}[{i}]"));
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
        if self.case_proto(text).is_none() {
            self.issue(path, format!("unbound case alias {text:?}"));
            return None;
        }
        Some(text.to_owned())
    }
}

fn parse_phase(val: &Value) -> Option<CasePhase> {
    match val.as_str() {
        Some("open") => Some(CasePhase::Open),
        Some("final-pending-effects") => Some(CasePhase::FinalPendingEffects),
        Some("closed") => Some(CasePhase::Closed),
        Some("cancelled") => Some(CasePhase::Cancelled),
        _ => None,
    }
}

fn str_opt<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str)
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
    let mut ctx = StepCtx {
        spec,
        aliases: BTreeMap::new(),
        issues,
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let spath = format!("steps[{idx}]");
        let before = ctx.issues.len();
        if let Some(step) = ctx.parse_step(item, &spath) {
            out.push(step);
        } else if ctx.issues.len() == before {
            ctx.issue(&spath, "failed to decode scenario step");
        }
    }
    out
}

fn extract_data_map(raw: Option<&Value>) -> DataMap {
    raw.and_then(Value::as_object)
        .map_or_default(|map| map.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}
