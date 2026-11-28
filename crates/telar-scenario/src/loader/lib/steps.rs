use super::types::{
    AwaitedCheckExpect, CountExpect, ResultExpect, ScenarioInput, ScenarioStep, StepExpect,
    TrailExpect, TrailScope, ValidationIssue, WorldExpect,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use telar_core::case::{CasePhase, CheckOutcome};
use telar_core::protocol::{
    CheckId, DataMap, ExactJson, InstallationSpec, JsonInteger, MessageKindName, NamespacedName,
    ProtocolName, RoleName, StateName,
};
use telar_core::world::TimestampMs;

type Obj = BTreeMap<String, ExactJson>;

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

    fn opt_case(&mut self, obj: &Obj, key: &str, path: &str) {
        if let Some(v) = obj.get(key) {
            self.check_case_alias(v, &join(path, key));
        }
    }

    fn opt_seat(&mut self, obj: &Obj, key: &str, path: &str) {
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
        (obj, key): (&'b Obj, &str),
        path: &str,
        parse: impl FnOnce(&'b str) -> Result<T, E>,
        has: impl FnOnce(&InstallationSpec, &T) -> bool,
    ) -> Option<T> {
        let fpath = join(path, key);
        let Ok(id) = parse(str_opt(obj, key).unwrap_or("")) else {
            self.issue(&fpath, "invalid identifier");
            return None;
        };
        if self.spec.is_some_and(|s| !has(s, &id)) {
            self.issue(&fpath, format!("unknown identifier {id}"));
            return None;
        }
        Some(id)
    }

    fn check_proto(&mut self, obj: &Obj, path: &str) -> Option<ProtocolName> {
        self.check_id((obj, "protocol"), path, ProtocolName::new, |s, n| {
            s.cases().protocols().contains_key(n)
        })
    }

    fn check_role(&mut self, obj: &Obj, key: &str, path: &str) {
        self.check_id((obj, key), path, RoleName::new, |s, r| {
            s.cases().roles().contains_key(r)
        });
    }

    fn parse_step(&mut self, raw: &ExactJson, path: &str) -> Option<ScenarioStep> {
        let obj = raw.as_object()?;
        let input = self.parse_input(obj.get("input")?, &join(path, "input"));
        let has_bind = self.record_binds(obj, path);
        let expect = obj_opt(obj, "expect").map(|m| self.parse_expect(m, &join(path, "expect")));
        Some(ScenarioStep {
            note: str_opt(obj, "note").map(ToOwned::to_owned),
            input: input?,
            has_bind,
            expect,
        })
    }

    fn record_binds(&mut self, obj: &Obj, path: &str) -> bool {
        let Some(map) = obj_opt(obj, "bind") else {
            return false;
        };
        let bpath = join(path, "bind");
        let entries: Vec<(&str, &Obj)> = map
            .iter()
            .filter_map(|(k, v)| Some((k.as_str(), v.as_object()?)))
            .collect();
        for &(alias, bobj) in &entries {
            let apath = join(&bpath, alias);
            match str_opt(bobj, "kind") {
                Some("case") => self.bind_case(alias, bobj, &apath),
                Some("seat") => self.bind(alias, None, &apath),
                _ => {}
            }
        }
        for &(alias, bobj) in &entries {
            let apath = join(&bpath, alias);
            match str_opt(bobj, "kind") {
                Some("case") => self.check_case_refs(bobj, &apath),
                Some("seat") => {
                    self.check_role(bobj, "role", &apath);
                    self.opt_case(bobj, "case", &apath);
                }
                _ => {}
            }
        }
        self.check_same_step_parent_cycles(&entries, &bpath);
        true
    }

    fn check_same_step_parent_cycles(&mut self, entries: &[(&str, &Obj)], bpath: &str) {
        let parents: BTreeMap<&str, &str> = entries
            .iter()
            .filter(|(_, bobj)| str_opt(bobj, "kind") == Some("case"))
            .filter_map(|&(alias, bobj)| {
                let parent = str_opt(bobj, "parent")?.strip_prefix('$')?;
                Some((alias, parent))
            })
            .collect();
        for (&alias, &parent) in &parents {
            let ppath = join(&join(bpath, alias), "parent");
            if parent == alias {
                self.issue(
                    &ppath,
                    format!("case binding {alias:?} cannot reference itself as parent"),
                );
            } else if reaches_self(alias, parent, &parents) {
                self.issue(
                    &ppath,
                    format!("cyclic same-step case parent reference involving {alias:?}"),
                );
            }
        }
    }

    fn bind_case(&mut self, alias: &str, bobj: &Obj, apath: &str) {
        if let Some(proto) = self.check_proto(bobj, apath) {
            self.bind(alias, Some(proto), apath);
        }
    }

    fn check_case_refs(&mut self, obj: &Obj, path: &str) {
        self.opt_case(obj, "parent", path);
        if obj.contains_key("forRole") {
            self.check_role(obj, "forRole", path);
        }
    }

    fn parse_input(&mut self, raw: &ExactJson, path: &str) -> Option<ScenarioInput> {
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
                if let Ok(kind) = NamespacedName::new(other) {
                    return Some(ScenarioInput::Extension {
                        kind,
                        payload: raw.to_value(),
                    });
                }
                self.check_deferred_input_refs(other, obj, path);
                Some(ScenarioInput::Unsupported {
                    kind: other.to_owned(),
                })
            }
        }
    }

    fn check_deferred_input_refs(&mut self, kind: &str, obj: &Obj, path: &str) {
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
                    self.check_id((obj, "messageKind"), path, MessageKindName::new, has_msg);
                }
            }
            _ => {}
        }
    }

    fn parse_open_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        let protocol = self.check_proto(obj, path);
        self.check_case_refs(obj, path);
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

    fn parse_world_event_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        let ev = obj_opt(obj, "event")?;
        if str_opt(ev, "kind") == Some("source") {
            return Some(ScenarioInput::Unsupported {
                kind: String::from("world-event(source)"),
            });
        }
        if str_opt(ev, "kind") != Some("check") {
            return None;
        }
        let check = self.check_id(
            (ev, "check"),
            &join(path, "event"),
            CheckId::new,
            |s, id| s.cases().checks().contains_key(id),
        )?;
        let ok = ev.get("ok").and_then(ExactJson::as_bool).unwrap_or(false);
        let outcome = if ok {
            CheckOutcome::Passed
        } else {
            CheckOutcome::Failed
        };
        Some(ScenarioInput::CheckEvent {
            check,
            args: extract_data_map(ev.get("args")),
            outcome,
            hint: str_opt(ev, "hint").map(ToOwned::to_owned),
        })
    }

    fn parse_clock_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        if let Some(raw_at) = str_opt(obj, "at") {
            if let Ok(ts) = TimestampMs::parse_iso_utc(raw_at) {
                return Some(ScenarioInput::ClockAt(ts));
            }
            self.issue(&join(path, "at"), "invalid UTC ISO-8601 timestamp");
            return None;
        }
        JsonInteger::from_exact(obj.get("advanceMs")?)
            .and_then(JsonInteger::to_u64)
            .map(ScenarioInput::ClockAdvanceMs)
            .or_else(|| {
                self.issue(
                    &join(path, "advanceMs"),
                    "advanceMs exceeds supported u64 range",
                );
                None
            })
    }

    fn parse_expect(&mut self, obj: &Obj, path: &str) -> StepExpect {
        let result = obj_opt(obj, "result").map(|m| ResultExpect {
            ok: m.get("ok").and_then(ExactJson::as_bool),
            code: str_opt(m, "code").map(ToOwned::to_owned),
            reason_contains: str_opt(m, "reasonContains").map(ToOwned::to_owned),
        });
        let states = self.map_case_expect(obj, "states", path, Self::parse_state_entry);
        let phases = self.map_case_expect(obj, "phases", path, |_, _, v, _| parse_phase(v));
        let data = self.map_case_expect(obj, "data", path, |ctx, _, v, p| {
            ctx.check_embedded_aliases(v, p);
            Some(v.to_value())
        });
        let trail = obj_opt(obj, "trail").map(|m| self.parse_trail(m, &join(path, "trail")));
        let world = obj_opt(obj, "world").map(|m| self.parse_world_expect(m, &join(path, "world")));
        let extensions = self.parse_extensions_expect(obj, path);
        let unsupported_fields = ["debts", "seatDebts", "views"]
            .into_iter()
            .filter(|k| obj.contains_key(*k))
            .collect();
        StepExpect {
            result,
            states,
            phases,
            data,
            trail,
            world,
            extensions,
            unsupported_fields,
        }
    }

    fn parse_extensions_expect(
        &mut self,
        obj: &Obj,
        path: &str,
    ) -> BTreeMap<NamespacedName, Value> {
        let mut out = BTreeMap::new();
        let Some(map) = obj_opt(obj, "extensions") else {
            return out;
        };
        let base = join(path, "extensions");
        for (raw_key, val) in map {
            let kpath = join(&base, raw_key);
            let Ok(key) = NamespacedName::new(raw_key) else {
                self.issue(&kpath, format!("invalid extension key {raw_key:?}"));
                continue;
            };
            self.check_embedded_aliases(val, &kpath);
            out.insert(key, val.to_value());
        }
        out
    }

    fn parse_state_entry(
        &mut self,
        proto: &ProtocolName,
        val: &ExactJson,
        apath: &str,
    ) -> Option<StateName> {
        let Some(st) = val.as_str().and_then(|s| StateName::new(s).ok()) else {
            self.issue(apath, "invalid state identifier");
            return None;
        };
        if self
            .spec
            .and_then(|s| s.cases().protocols().get(proto))
            .is_some_and(|p| !p.states.contains(&st))
        {
            self.issue(apath, format!("unknown state {st} for protocol {proto}"));
            return None;
        }
        Some(st)
    }

    fn map_case_expect<T>(
        &mut self,
        obj: &Obj,
        key: &str,
        path: &str,
        mut f: impl FnMut(&mut Self, &ProtocolName, &ExactJson, &str) -> Option<T>,
    ) -> BTreeMap<String, T> {
        let mut out = BTreeMap::new();
        let Some(map) = obj_opt(obj, key) else {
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

    fn parse_trail(&mut self, map: &Obj, path: &str) -> TrailExpect {
        let all = str_opt(map, "scope") == Some("all");
        TrailExpect {
            scope: if all {
                TrailScope::All
            } else {
                TrailScope::Step
            },
            contains: self.extract_matcher_vec(map, "contains", path),
            sequence: self.extract_matcher_vec(map, "sequence", path),
            counts: self.extract_counts(map, path),
            absent: self.extract_matcher_vec(map, "absent", path),
        }
    }

    fn extract_counts(&mut self, map: &Obj, path: &str) -> Vec<CountExpect> {
        let Some(arr) = arr_opt(map, "counts") else {
            return Vec::new();
        };
        arr.iter()
            .enumerate()
            .filter_map(|(i, item)| {
                let m = item.get("match")?;
                let cpath = format!("{path}.counts[{i}]");
                self.check_embedded_aliases(m, &join(&cpath, "match"));
                let eq = item
                    .get("equals")
                    .and_then(JsonInteger::from_exact)
                    .and_then(JsonInteger::to_usize);
                eq.map_or_else(
                    || {
                        self.issue(&join(&cpath, "equals"), "equals out of integer range");
                        None
                    },
                    |equals| {
                        Some(CountExpect {
                            matcher: m.to_value(),
                            equals,
                        })
                    },
                )
            })
            .collect()
    }

    fn extract_matcher_vec(&mut self, map: &Obj, key: &str, path: &str) -> Vec<Value> {
        let Some(arr) = arr_opt(map, key) else {
            return Vec::new();
        };
        arr.iter()
            .enumerate()
            .map(|(i, it)| {
                self.check_embedded_aliases(it, &format!("{path}.{key}[{i}]"));
                it.to_value()
            })
            .collect()
    }

    fn parse_world_expect(&mut self, map: &Obj, path: &str) -> WorldExpect {
        let awaited_checks = arr_opt(map, "awaitedChecks").map(|a| {
            a.iter()
                .enumerate()
                .filter_map(|(i, it)| {
                    let args = it.get("args")?;
                    self.check_embedded_aliases(args, &format!("{path}.awaitedChecks[{i}].args"));
                    let check = it.get("check")?.as_str()?.to_owned();
                    Some(AwaitedCheckExpect {
                        check,
                        args: args.to_value(),
                    })
                })
                .collect()
        });
        WorldExpect {
            awaited_checks,
            has_calls: map.contains_key("calls"),
        }
    }

    fn check_embedded_aliases(&mut self, value: &ExactJson, path: &str) {
        match value {
            ExactJson::String(text) => {
                if let Some(name) = text.strip_prefix('$')
                    && !self.aliases.contains_key(name)
                {
                    self.issue(path, format!("unbound alias {text:?}"));
                }
            }
            ExactJson::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    self.check_embedded_aliases(item, &format!("{path}[{i}]"));
                }
            }
            ExactJson::Object(map) => {
                for (k, v) in map
                    .iter()
                    .filter(|(k, _)| *k != "$absent" && *k != "$contains")
                {
                    self.check_embedded_aliases(v, &join(path, k));
                }
            }
            ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) => {}
        }
    }

    fn check_case_alias(&mut self, val: &ExactJson, path: &str) -> Option<String> {
        let text = val.as_str()?;
        if self.case_proto(text).is_none() {
            self.issue(path, format!("unbound case alias {text:?}"));
            return None;
        }
        Some(text.to_owned())
    }
}

fn has_msg(s: &InstallationSpec, id: &MessageKindName) -> bool {
    s.cases().messages().contains_key(id)
}

fn reaches_self(start: &str, first: &str, parents: &BTreeMap<&str, &str>) -> bool {
    let mut cur = first;
    let mut seen = BTreeSet::new();
    while seen.insert(cur) {
        if cur == start {
            return true;
        }
        let Some(&next) = parents.get(cur) else {
            return false;
        };
        cur = next;
    }
    false
}

fn parse_phase(val: &ExactJson) -> Option<CasePhase> {
    match val.as_str()? {
        "open" => Some(CasePhase::Open),
        "final-pending-effects" => Some(CasePhase::FinalPendingEffects),
        "closed" => Some(CasePhase::Closed),
        "cancelled" => Some(CasePhase::Cancelled),
        _ => None,
    }
}

fn str_opt<'a>(obj: &'a Obj, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(ExactJson::as_str)
}

fn obj_opt<'a>(obj: &'a Obj, key: &str) -> Option<&'a Obj> {
    obj.get(key).and_then(ExactJson::as_object)
}

fn arr_opt<'a>(obj: &'a Obj, key: &str) -> Option<&'a [ExactJson]> {
    obj.get(key).and_then(ExactJson::as_array)
}

pub(super) fn join(base: &str, seg: &str) -> String {
    if base.is_empty() {
        seg.to_owned()
    } else {
        format!("{base}.{seg}")
    }
}

pub(super) fn parse_steps(
    raw: &ExactJson,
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

fn extract_data_map(raw: Option<&ExactJson>) -> DataMap {
    raw.and_then(ExactJson::as_object)
        .map_or_default(|m| m.iter().map(|(k, v)| (k.clone(), v.to_value())).collect())
}
