use super::types::{
    AwaitedCheckExpect, CountExpect, DebtExpect, FieldProblemExpect, InstructionFieldExpect,
    InstructionsExpect, ResultExpect, RoleDebts, ScenarioInput, ScenarioSeatBinding, ScenarioStep,
    ScenarioWaitTarget, SeatDebtExpect, StepBind, StepExpect, TrailExpect, TrailScope,
    ValidationIssue, ViewExpect, WorldExpect,
};
use super::{SpecAdmissionCache, admit_spec_value};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::slice;
use telar_core::case::{CasePhase, CheckOutcome, RoleAvailability};
use telar_core::protocol::{
    Audience, CheckId, DataMap, ExactJson, InstallationSpec, JsonInteger, LabelKey, LabelValue,
    MessageKindName, NamespacedName, NonEmptyString, ProtocolName, RoleName, StateName,
    parse_exact_json,
};
use telar_core::seat::SeatLabels;
use telar_core::trail::Evidence;
use telar_core::world::TimestampMs;
use telar_powers::files::FilesPower;
use telar_std::host::{SourceInstance, parse_runner_report, parse_sources};

type Obj = BTreeMap<String, ExactJson>;
type SpecSource<'a> = (Option<&'a FilesPower>, &'a str);
type StepsFrom<'a> = (
    Option<&'a InstallationSpec>,
    SpecSource<'a>,
    Option<&'a Value>,
);

enum Alias {
    Case(ProtocolName),
    Seat,
    Message,
}

struct StepCtx<'a> {
    spec: Option<&'a InstallationSpec>,
    adopted: Vec<InstallationSpec>,
    source: SpecSource<'a>,
    cache: Option<&'a SpecAdmissionCache>,
    aliases: BTreeMap<String, Alias>,
    issues: &'a mut Vec<ValidationIssue>,
    live: bool,
    sources: Result<Vec<SourceInstance>, String>,
}

impl StepCtx<'_> {
    fn issue(&mut self, path: &str, msg: impl Into<String>) {
        self.issues.push(ValidationIssue::new(path, msg));
    }

    fn unknown(&self, has: impl Fn(&InstallationSpec) -> bool) -> bool {
        self.spec.is_some() && !self.spec.into_iter().chain(&self.adopted).any(has)
    }

    fn bind(&mut self, alias: &str, kind: Alias, path: &str) {
        if self.live {
            return;
        }
        if alias.starts_with('$') {
            self.issue(path, "alias name must not start with $");
        } else if self.aliases.contains_key(alias) {
            self.issue(path, format!("duplicate alias {alias:?}"));
        } else {
            self.aliases.insert(alias.to_owned(), kind);
        }
    }

    fn case_proto(&self, r: &str) -> Option<&ProtocolName> {
        match self.aliases.get(r.strip_prefix('$')?)? {
            Alias::Case(proto) => Some(proto),
            Alias::Seat | Alias::Message => None,
        }
    }

    fn is_seat_alias(&self, r: &str) -> bool {
        r.strip_prefix('$')
            .is_some_and(|n| matches!(self.aliases.get(n), Some(Alias::Seat)))
    }

    fn is_message_alias(&self, r: &str) -> bool {
        r.strip_prefix('$')
            .is_some_and(|n| matches!(self.aliases.get(n), Some(Alias::Message)))
    }

    fn opt_case(&mut self, obj: &Obj, key: &str, path: &str) -> Option<String> {
        obj.get(key)
            .and_then(|v| self.check_case_alias(v, &join(path, key)))
    }

    fn check_seat_alias(&mut self, obj: &Obj, key: &str, path: &str) -> Option<String> {
        let t = str_opt(obj, key)?;
        if self.live {
            return Some(format!("${t}"));
        }
        if !self.is_seat_alias(t) {
            self.issue(&join(path, key), format!("unbound seat alias {t:?}"));
            return None;
        }
        Some(t.to_owned())
    }

    fn check_message_alias(&mut self, obj: &Obj, key: &str, path: &str) -> Option<String> {
        let t = str_opt(obj, key)?;
        if self.live {
            return Some(format!("${t}"));
        }
        if !self.is_message_alias(t) {
            self.issue(&join(path, key), format!("unbound message alias {t:?}"));
            return None;
        }
        Some(t.to_owned())
    }

    fn check_id<'b, T: Display, E>(
        &mut self,
        (obj, key): (&'b Obj, &str),
        path: &str,
        parse: impl FnOnce(&'b str) -> Result<T, E>,
        has: impl Fn(&InstallationSpec, &T) -> bool,
    ) -> Option<T> {
        let fpath = join(path, key);
        let Ok(id) = parse(str_opt(obj, key).unwrap_or("")) else {
            self.issue(&fpath, "invalid identifier");
            return None;
        };
        if self.unknown(|s| has(s, &id)) {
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

    fn check_role(&mut self, obj: &Obj, key: &str, path: &str) -> Option<RoleName> {
        self.check_id((obj, key), path, RoleName::new, |s, r| {
            s.cases().roles().contains_key(r)
        })
    }

    fn check_msg_kind(&mut self, obj: &Obj, key: &str, path: &str) -> Option<MessageKindName> {
        self.check_id((obj, key), path, MessageKindName::new, |s, m| {
            s.cases().messages().contains_key(m)
        })
    }

    fn opt_non_empty(&mut self, obj: &Obj, key: &str, path: &str) -> Option<NonEmptyString> {
        let raw = str_opt(obj, key)?;
        NonEmptyString::new(raw).map_or_else(
            |_err| {
                self.issue(&join(path, key), "expected non-empty string");
                None
            },
            Some,
        )
    }

    fn parse_step(&mut self, raw: &ExactJson, path: &str) -> Option<ScenarioStep> {
        let obj = raw.as_object()?;
        let input = self.parse_input(obj.get("input")?, &join(path, "input"));
        let binds = self.parse_binds(obj, path);
        let expect = obj_opt(obj, "expect").map(|m| self.parse_expect(m, &join(path, "expect")));
        Some(ScenarioStep {
            note: str_opt(obj, "note").map(ToOwned::to_owned),
            input: input?,
            binds,
            expect,
        })
    }

    fn parse_binds(&mut self, obj: &Obj, path: &str) -> BTreeMap<String, StepBind> {
        let Some(map) = obj_opt(obj, "bind") else {
            return BTreeMap::new();
        };
        let bpath = join(path, "bind");
        let entries: Vec<(&str, &Obj)> = map
            .iter()
            .filter_map(|(k, v)| Some((k.as_str(), v.as_object()?)))
            .collect();
        let mut protos: BTreeMap<&str, ProtocolName> = BTreeMap::new();
        for &(alias, bobj) in &entries {
            self.register_bind_alias(alias, bobj, &join(&bpath, alias), &mut protos);
        }
        let mut out = BTreeMap::new();
        for &(alias, bobj) in &entries {
            let apath = join(&bpath, alias);
            if let Some(bind) = self.decode_step_bind(alias, bobj, &apath, &protos) {
                out.insert(alias.to_owned(), bind);
            }
        }
        self.check_same_step_parent_cycles(&entries, &bpath);
        out
    }

    fn register_bind_alias<'b>(
        &mut self,
        alias: &'b str,
        bobj: &Obj,
        apath: &str,
        protos: &mut BTreeMap<&'b str, ProtocolName>,
    ) {
        if str_opt(bobj, "kind") == Some("seat") {
            self.bind(alias, Alias::Seat, apath);
        } else if str_opt(bobj, "kind") == Some("message") {
            self.bind(alias, Alias::Message, apath);
        } else if str_opt(bobj, "kind") == Some("case")
            && let Some(proto) = self.check_proto(bobj, apath)
        {
            self.bind(alias, Alias::Case(proto.clone()), apath);
            protos.insert(alias, proto);
        }
    }

    fn decode_step_bind(
        &mut self,
        alias: &str,
        bobj: &Obj,
        apath: &str,
        protos: &BTreeMap<&str, ProtocolName>,
    ) -> Option<StepBind> {
        let index = parse_bind_index(bobj, apath, self.issues)?;
        match str_opt(bobj, "kind")? {
            "case" => {
                let parent = self.opt_case(bobj, "parent", apath);
                let for_role = bobj
                    .contains_key("forRole")
                    .then(|| self.check_role(bobj, "forRole", apath))
                    .flatten();
                let scope = self.opt_non_empty(bobj, "scope", apath);
                Some(StepBind::Case {
                    protocol: protos.get(alias)?.clone(),
                    parent,
                    for_role,
                    scope,
                    index,
                })
            }
            "seat" => {
                let role = self.check_role(bobj, "role", apath)?;
                let case = self.opt_case(bobj, "case", apath);
                let scope = self.opt_non_empty(bobj, "scope", apath);
                Some(StepBind::Seat {
                    role,
                    case,
                    scope,
                    index,
                })
            }
            "message" => {
                let kind = self.check_msg_kind(bobj, "messageKind", apath)?;
                let case = self.opt_case(bobj, "case", apath);
                Some(StepBind::Message { kind, case, index })
            }
            _ => None,
        }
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

    fn parse_input(&mut self, raw: &ExactJson, path: &str) -> Option<ScenarioInput> {
        let obj = raw.as_object()?;
        match str_opt(obj, "kind")? {
            "open" => self.parse_open_input(obj, path),
            "bind-seat" => self.parse_bind_seat_input(obj, path),
            "close-seat" => Some(ScenarioInput::CloseSeat {
                seat_alias: self.check_seat_alias(obj, "seat", path)?,
            }),
            "runner-report" => self.parse_runner_report_input(obj, path),
            "role-availability" => self.parse_role_avail_input(obj, path),
            "answer" => self.parse_answer_input(obj, path),
            "read" => {
                let seat_alias = self.check_seat_alias(obj, "seat", path);
                let message_alias = self.check_message_alias(obj, "message", path);
                Some(ScenarioInput::Read {
                    seat_alias: seat_alias?,
                    message_alias: message_alias?,
                })
            }
            "message" => self.parse_message_input(obj, path),
            "world-event" => self.parse_world_event_input(obj, path),
            "clock" => self.parse_clock_input(obj, path),
            "adopt" => self.parse_adopt_input(obj, path),
            "cancel" => Some(ScenarioInput::Cancel {
                case_alias: self.check_case_alias(obj.get("case")?, &join(path, "case"))?,
                reason: str_opt(obj, "reason")?.to_owned(),
            }),
            "wait" => self.parse_wait_input(obj, path),
            "withdraw" => self.parse_withdraw_input(obj, path),
            other => {
                if let Ok(kind) = NamespacedName::new(other) {
                    return Some(ScenarioInput::Extension {
                        kind,
                        payload: raw.to_value(),
                    });
                }
                Some(ScenarioInput::Unsupported {
                    kind: other.to_owned(),
                })
            }
        }
    }

    fn parse_open_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        let protocol = self.check_proto(obj, path);
        let parent = self.opt_case(obj, "parent", path);
        let for_role = obj
            .contains_key("forRole")
            .then(|| self.check_role(obj, "forRole", path))
            .flatten();
        let scope = self.opt_non_empty(obj, "scope", path);
        let alias = str_opt(obj, "as").map(ToOwned::to_owned);
        if let (Some(proto), Some(name)) = (&protocol, &alias) {
            self.bind(name, Alias::Case(proto.clone()), &join(path, "as"));
        }
        Some(ScenarioInput::Open {
            protocol: protocol?,
            parent,
            for_role,
            scope,
            data: extract_data_map(obj.get("data")),
            alias,
        })
    }

    fn parse_runner_report_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        let seat_alias = self.check_seat_alias(obj, "seat", path);
        let raw = obj.get("report").map(|r| r.to_value().to_string());
        let report = match raw.as_deref().map(parse_runner_report) {
            Some(Ok(report)) => Some(report),
            Some(Err(err)) => {
                self.issue(&join(path, "report"), err.to_string());
                None
            }
            None => None,
        };
        Some(ScenarioInput::RunnerReport {
            seat_alias: seat_alias?,
            report: report?,
        })
    }

    fn parse_bind_seat_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        let role = self.check_role(obj, "role", path);
        let binding = match str_opt(obj, "binding")? {
            "case" => self
                .opt_case(obj, "case", path)
                .map(|case_alias| ScenarioSeatBinding::Case { case_alias }),
            "all" => Some(ScenarioSeatBinding::All),
            "field" => {
                let field = self.opt_non_empty(obj, "field", path);
                let value = self.opt_non_empty(obj, "value", path);
                field
                    .zip(value)
                    .map(|(field, value)| ScenarioSeatBinding::Field { field, value })
            }
            "ancestor" => {
                let protocol = self.check_proto(obj, path);
                let case_alias = self.opt_case(obj, "case", path);
                protocol.zip(case_alias).map(|(protocol, case_alias)| {
                    ScenarioSeatBinding::Ancestor {
                        protocol,
                        case_alias,
                    }
                })
            }
            _ => None,
        };
        let alias = str_opt(obj, "as").unwrap_or_default().to_owned();
        self.bind(&alias, Alias::Seat, &join(path, "as"));
        let labels = self.parse_labels(obj, path);
        Some(ScenarioInput::BindSeat {
            role: role?,
            binding: binding?,
            labels,
            alias,
        })
    }

    fn parse_labels(&mut self, obj: &Obj, path: &str) -> SeatLabels {
        let mut labels = SeatLabels::new();
        for (key, value) in obj_opt(obj, "labels").into_iter().flatten() {
            let parsed = LabelKey::new(key)
                .ok()
                .zip(value.as_str().and_then(|v| LabelValue::new(v).ok()));
            match parsed {
                Some((k, v)) => {
                    labels.insert(k, v);
                }
                None => self.issue(
                    &join(&join(path, "labels"), key),
                    "expected a label key and a string value matching ^[a-z][a-z0-9-]*$",
                ),
            }
        }
        labels
    }

    fn parse_role_avail_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        let role = self.check_role(obj, "role", path)?;
        let avail = obj.get("available").and_then(ExactJson::as_bool)?;
        let available = if avail {
            RoleAvailability::Available
        } else {
            RoleAvailability::Away
        };
        let reason = self.opt_non_empty(obj, "reason", path);
        Some(ScenarioInput::RoleAvailability {
            role,
            available,
            reason,
        })
    }

    fn parse_adopt_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        if obj.contains_key("migration") {
            return Some(ScenarioInput::Unsupported {
                kind: String::from("adopt(migration)"),
            });
        }
        let raw = (obj.get("spec")?, join(path, "spec"));
        let spec = admit_spec_value((raw.0, &raw.1), self.source, self.cache, self.issues)?;
        self.adopted.push(spec.clone());
        Some(ScenarioInput::Adopt {
            spec: Box::new(spec),
        })
    }

    fn parse_wait_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        let case_alias = self.opt_case(obj, "case", path);
        let seat_alias = self.check_seat_alias(obj, "seat", path);
        let reason = self.opt_non_empty(obj, "reason", path);
        let raw_targets = arr_opt(obj, "targets")?;
        let mut targets = Vec::with_capacity(raw_targets.len());
        for (i, item) in raw_targets.iter().enumerate() {
            let tpath = format!("{path}.targets[{i}]");
            if let Some(target) = self.parse_wait_target(item, &tpath) {
                targets.push(target);
            }
        }
        Some(ScenarioInput::Wait {
            case_alias: case_alias?,
            seat_alias: seat_alias?,
            targets,
            reason,
        })
    }

    fn parse_wait_target(&mut self, item: &ExactJson, path: &str) -> Option<ScenarioWaitTarget> {
        let obj = item.as_object()?;
        match str_opt(obj, "kind")? {
            "case" => Some(ScenarioWaitTarget::Case {
                case_alias: self.opt_case(obj, "case", path)?,
            }),
            "check" => {
                let check = self.check_id((obj, "check"), path, CheckId::new, |s, id| {
                    s.cases().checks().contains_key(id)
                })?;
                Some(ScenarioWaitTarget::Check {
                    check,
                    args: extract_data_map(obj.get("args")),
                })
            }
            _ => None,
        }
    }

    fn parse_withdraw_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        let case_alias = self.opt_case(obj, "case", path);
        let seat_alias = self.check_seat_alias(obj, "seat", path);
        let reason = self.opt_non_empty(obj, "reason", path);
        Some(ScenarioInput::Withdraw {
            case_alias: case_alias?,
            seat_alias: seat_alias?,
            reason,
        })
    }

    fn parse_answer_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        let case_alias = self.opt_case(obj, "case", path);
        let seat_alias = self.check_seat_alias(obj, "seat", path);
        let message_alias = self.check_message_alias(obj, "message", path);
        Some(ScenarioInput::Answer {
            case_alias: case_alias?,
            seat_alias: seat_alias?,
            message_alias,
            payload: extract_data_map(obj.get("payload")),
        })
    }

    fn parse_message_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        let case_alias = self.opt_case(obj, "case", path);
        let seat_alias = self.check_seat_alias(obj, "seat", path);
        let to_role = self.check_role(obj, "toRole", path);
        let message_kind = self.check_msg_kind(obj, "messageKind", path);
        Some(ScenarioInput::Message {
            case_alias: case_alias?,
            seat_alias: seat_alias?,
            to_role: to_role?,
            message_kind: message_kind?,
            payload: extract_data_map(obj.get("payload")),
        })
    }

    fn parse_source_poll(&mut self, ev: &Obj, path: &str) -> Option<ScenarioInput> {
        let at = join(path, "instance");
        let name = str_opt(ev, "instance")?;
        let found = match &self.sources {
            Ok(list) => list
                .iter()
                .find(|inst| inst.name == name)
                .cloned()
                .ok_or_else(|| {
                    let known: Vec<&str> = list.iter().map(|inst| inst.name.as_str()).collect();
                    format!(
                        "config.sources names no instance {name:?}; configured: [{}]",
                        known.join(", ")
                    )
                }),
            Err(message) => Err(format!("config.sources: {message}")),
        };
        match found {
            Ok(instance) => Some(ScenarioInput::SourcePoll {
                instance: Box::new(instance),
            }),
            Err(message) => {
                self.issues
                    .push(ValidationIssue::coded(&at, "UNKNOWN_SOURCE", message));
                None
            }
        }
    }

    fn parse_world_event_input(&mut self, obj: &Obj, path: &str) -> Option<ScenarioInput> {
        let ev = obj_opt(obj, "event")?;
        if str_opt(ev, "kind") == Some("source") {
            return self.parse_source_poll(ev, &join(path, "event"));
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
        let evidence = self.check_evidence(ev, &join(path, "event")).ok()?;
        Some(ScenarioInput::CheckEvent {
            check,
            args: extract_data_map(ev.get("args")),
            outcome,
            hint: str_opt(ev, "hint").map(ToOwned::to_owned),
            evidence,
        })
    }

    fn check_evidence(&mut self, ev: &Obj, path: &str) -> Result<Option<Evidence>, ()> {
        let Some(raw) = ev.get("evidence") else {
            return Ok(None);
        };
        if ev.contains_key("hint") {
            self.issue(path, "a check event takes a hint or evidence, not both");
            return Err(());
        }
        Evidence::from_observer_wire_json(raw)
            .map(Some)
            .map_err(|err| self.issue(&join(path, "evidence"), err.to_string()))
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
        let result = obj_opt(obj, "result").map(parse_result_expect);
        let states = self.map_case_expect(obj, "states", path, Self::parse_state_entry);
        let phases = self.map_case_expect(obj, "phases", path, |_, _, v, _| parse_phase(v));
        let data = self.map_case_expect(obj, "data", path, |ctx, _, v, p| {
            ctx.check_embedded_aliases(v, p);
            Some(v.to_value())
        });
        let debts = self.parse_debts_expect(obj, path);
        let seat_debts = self.parse_seat_debts_expect(obj, path);
        let views = self.parse_views_expect(obj, path);
        let trail = obj_opt(obj, "trail").map(|m| self.parse_trail(m, &join(path, "trail")));
        let world = obj_opt(obj, "world").map(|m| self.parse_world_expect(m, &join(path, "world")));
        let extensions = self.parse_extensions_expect(obj, path);
        let unsupported_fields = Vec::new();
        StepExpect {
            result,
            states,
            phases,
            data,
            debts,
            seat_debts,
            views,
            trail,
            world,
            extensions,
            unsupported_fields,
        }
    }

    fn parse_debts_expect(&mut self, obj: &Obj, path: &str) -> BTreeMap<String, RoleDebts> {
        self.map_case_expect(obj, "debts", path, |ctx, _, val, apath| {
            val.as_object().map(|m| ctx.parse_case_debts_map(m, apath))
        })
    }

    fn parse_case_debts_map(&mut self, role_map: &Obj, apath: &str) -> RoleDebts {
        let mut out = BTreeMap::new();
        for (raw_role, raw_debt) in role_map {
            let rpath = join(apath, raw_role);
            let Ok(role) = RoleName::new(raw_role) else {
                self.issue(&rpath, "invalid role identifier");
                continue;
            };
            if self.unknown(|s| s.cases().roles().contains_key(&role)) {
                self.issue(&rpath, format!("unknown role {role}"));
                continue;
            }
            let each = raw_debt
                .as_array()
                .map_or_else(|| slice::from_ref(raw_debt), |items| items);
            let debts: Vec<DebtExpect> = each
                .iter()
                .filter_map(|d| self.parse_debt_expect(d.as_object()?, &rpath))
                .collect();
            if !debts.is_empty() {
                out.insert(role, debts);
            }
        }
        out
    }

    fn parse_debt_expect(&mut self, obj: &Obj, path: &str) -> Option<DebtExpect> {
        let message = self.check_message_alias(obj, "message", path);
        let variants = arr_opt(obj, "variants").map(|a| {
            a.iter()
                .filter_map(ExactJson::as_str)
                .map(ToOwned::to_owned)
                .collect()
        });
        let instructions = obj_opt(obj, "instructions").map(parse_instructions_expect);
        Some(DebtExpect {
            message,
            shape: str_opt(obj, "shape")?.to_owned(),
            scope: str_opt(obj, "scope").map(ToOwned::to_owned),
            variants,
            reason: str_opt(obj, "reason").map(ToOwned::to_owned),
            instructions,
        })
    }

    fn parse_seat_debts_expect(
        &mut self,
        obj: &Obj,
        path: &str,
    ) -> BTreeMap<String, Vec<SeatDebtExpect>> {
        let mut out = BTreeMap::new();
        let Some(map) = obj_opt(obj, "seatDebts") else {
            return out;
        };
        let base = join(path, "seatDebts");
        for (seat_ref, val) in map {
            let spath = join(&base, seat_ref);
            if !self.is_seat_alias(seat_ref) {
                self.issue(&spath, format!("unbound seat alias {seat_ref:?}"));
                continue;
            }
            if let Some(arr) = val.as_array() {
                let items = arr
                    .iter()
                    .enumerate()
                    .filter_map(|(i, it)| self.parse_one_seat_debt(it, &format!("{spath}[{i}]")))
                    .collect();
                out.insert(seat_ref.clone(), items);
            }
        }
        out
    }

    fn parse_one_seat_debt(&mut self, item: &ExactJson, path: &str) -> Option<SeatDebtExpect> {
        let obj = item.as_object()?;
        let case_alias = self.opt_case(obj, "case", path)?;
        Some(SeatDebtExpect {
            case_alias,
            shape: str_opt(obj, "shape")?.to_owned(),
            reason: str_opt(obj, "reason").map(ToOwned::to_owned),
        })
    }

    fn parse_views_expect(&mut self, obj: &Obj, path: &str) -> BTreeMap<String, ViewExpect> {
        let mut out = BTreeMap::new();
        let Some(map) = obj_opt(obj, "views") else {
            return out;
        };
        let base = join(path, "views");
        for (seat_ref, val) in map {
            let spath = join(&base, seat_ref);
            if !self.is_seat_alias(seat_ref) {
                self.issue(&spath, format!("unbound seat alias {seat_ref:?}"));
                continue;
            }
            if let Some(vobj) = val.as_object() {
                let view = self.parse_one_view(vobj, &spath);
                out.insert(seat_ref.clone(), view);
            }
        }
        out
    }

    fn parse_one_view(&mut self, vobj: &Obj, path: &str) -> ViewExpect {
        let visible_cases = arr_opt(vobj, "visibleCases").map(|a| {
            a.iter()
                .enumerate()
                .filter_map(|(i, v)| self.check_case_alias(v, &format!("{path}.visibleCases[{i}]")))
                .collect()
        });
        let hidden_cases = arr_opt(vobj, "hiddenCases").map(|a| {
            a.iter()
                .enumerate()
                .filter_map(|(i, v)| self.check_case_alias(v, &format!("{path}.hiddenCases[{i}]")))
                .collect()
        });
        let case_data = self.map_case_expect(vobj, "caseData", path, |ctx, _, v, p| {
            ctx.check_embedded_aliases(v, p);
            Some(v.to_value())
        });
        let guides = self.map_case_expect(vobj, "guides", path, |ctx, _, v, p| {
            let Some(items) = v.as_array() else {
                ctx.issue(p, "expected an array of step guides");
                return None;
            };
            Some(
                items
                    .iter()
                    .filter_map(ExactJson::as_str)
                    .map(ToOwned::to_owned)
                    .collect(),
            )
        });
        ViewExpect {
            visible_cases,
            hidden_cases,
            case_data,
            guides,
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
        let declared = |s: &InstallationSpec| s.cases().protocols().contains_key(proto);
        let has_state = |s: &InstallationSpec| {
            s.cases()
                .protocols()
                .get(proto)
                .is_some_and(|p| p.states.contains(&st))
        };
        if !self.unknown(declared) && self.unknown(has_state) {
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
        if self.live {
            return Some(format!("${text}"));
        }
        if self.case_proto(text).is_none() {
            self.issue(path, format!("unbound case alias {text:?}"));
            return None;
        }
        Some(text.to_owned())
    }
}

fn parse_result_expect(m: &Obj) -> ResultExpect {
    let fields = arr_opt(m, "fields").map(|arr| {
        arr.iter()
            .filter_map(|item| {
                let fobj = item.as_object()?;
                Some(FieldProblemExpect {
                    path: str_opt(fobj, "path")?.to_owned(),
                    code: str_opt(fobj, "code")?.to_owned(),
                    fix: str_opt(fobj, "fix").map(ToOwned::to_owned),
                })
            })
            .collect()
    });
    ResultExpect {
        ok: m.get("ok").and_then(ExactJson::as_bool),
        code: str_opt(m, "code").map(ToOwned::to_owned),
        reason_contains: str_opt(m, "reasonContains").map(ToOwned::to_owned),
        fields,
    }
}

fn parse_instructions_expect(obj: &Obj) -> InstructionsExpect {
    let fields = arr_opt(obj, "fields").map_or_else(Vec::new, |arr| {
        arr.iter()
            .filter_map(|item| {
                let fobj = item.as_object()?;
                let audience = str_opt(fobj, "audience").and_then(|s| match s {
                    "person" => Some(Audience::Person),
                    "agent" => Some(Audience::Agent),
                    _ => None,
                });
                Some(InstructionFieldExpect {
                    path: str_opt(fobj, "path")?.to_owned(),
                    description: str_opt(fobj, "description").map(ToOwned::to_owned),
                    kind: str_opt(fobj, "kind").map(ToOwned::to_owned),
                    required: fobj.get("required").and_then(ExactJson::as_bool),
                    audience,
                })
            })
            .collect()
    });
    InstructionsExpect { fields }
}

fn parse_bind_index(obj: &Obj, path: &str, issues: &mut Vec<ValidationIssue>) -> Option<i64> {
    let Some(raw) = obj.get("index") else {
        return Some(-1);
    };
    JsonInteger::from_exact(raw)
        .map(JsonInteger::as_i64)
        .or_else(|| {
            issues.push(ValidationIssue::new(
                &join(path, "index"),
                "index out of safe integer range",
            ));
            None
        })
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

fn config_sources(config: Option<&Value>) -> Result<Vec<SourceInstance>, String> {
    let Some(config) = config else {
        return Ok(Vec::new());
    };
    let exact = parse_exact_json(&config.to_string()).map_err(|e| e.to_string())?;
    parse_sources(exact.get("sources"))
}

pub(super) fn parse_steps(
    raw: &ExactJson,
    (spec, source, config): StepsFrom<'_>,
    cache: Option<&SpecAdmissionCache>,
    issues: &mut Vec<ValidationIssue>,
) -> (Vec<ScenarioStep>, BTreeSet<String>) {
    let Some(arr) = raw.as_array() else {
        return (Vec::new(), BTreeSet::new());
    };
    let mut ctx = StepCtx {
        spec,
        adopted: Vec::new(),
        source,
        cache,
        aliases: BTreeMap::new(),
        issues,
        live: false,
        sources: config_sources(config),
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
    let case_aliases = ctx
        .aliases
        .into_iter()
        .filter_map(|(k, v)| matches!(v, Alias::Case(_)).then_some(k))
        .collect();
    (out, case_aliases)
}

pub(super) fn parse_live_input(
    raw: &ExactJson,
    path: &str,
) -> Result<ScenarioInput, Vec<ValidationIssue>> {
    let mut issues = Vec::new();
    let mut ctx = StepCtx {
        spec: None,
        adopted: Vec::new(),
        source: (None, ""),
        cache: None,
        aliases: BTreeMap::new(),
        issues: &mut issues,
        live: true,
        sources: Ok(Vec::new()),
    };
    let parsed = ctx.parse_input(raw, path);
    let not_live = match &parsed {
        Some(ScenarioInput::Extension { kind, .. }) => Some(format!("{kind} is not a live input")),
        Some(ScenarioInput::Unsupported { kind }) => Some(format!("unsupported input {kind}")),
        Some(ScenarioInput::Adopt { .. }) => Some(String::from("adopt is not a live input")),
        Some(ScenarioInput::SourcePoll { .. }) => {
            Some(String::from("a source poll is not a live input"))
        }
        Some(_) | None => None,
    };
    if let Some(message) = not_live {
        issues.push(ValidationIssue::new(&join(path, "kind"), message));
    }
    match parsed {
        Some(input) if issues.is_empty() => Ok(input),
        Some(_) | None if issues.is_empty() => {
            Err(vec![ValidationIssue::new(path, "failed to decode input")])
        }
        Some(_) | None => Err(issues),
    }
}

pub(super) fn extract_data_map(raw: Option<&ExactJson>) -> DataMap {
    raw.and_then(ExactJson::as_object)
        .cloned()
        .unwrap_or_default()
}
