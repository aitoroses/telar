#[cfg(test)]
mod tests {
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{Entry, Seq, StoredEntry, StoredSpecArtifact, TrailStore};
    use telar_core::world::TimestampMs;

    use serde_json::{Value, json};
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, VecDeque};
    use std::mem::take;
    use std::rc::Rc;
    use telar_core::case::ReadScope;
    use telar_core::case::{
        AdmittedAnswer, CheckOutcome, DebtSubject, DebtSubject::State, Engine, EngineError,
        OpenCaseRequest, OpenDebt, ReplayError, ReplayedWorld, RoleAvailability,
        SendMessageRequest, answer_instructions, replay_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, EvaluatorId, ExactJson, FactId, FieldProblem, InstallationSpec,
        JsonInteger, JsonPointer, MessageKindName, NamespacedName, NonEmptyString, ProblemCode,
        ProtocolName, RoleName, ValidatorId, ValidatorRegistry, ValueValidator, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{
        Attempt, ExtensionObservation, ExtensionPoint, Fact, InputDigest, MissActionKind,
        OpenOrigin, StepIndex, StoredProvenance,
    };
    use telar_core::world::{
        CheckEvaluator, Evaluation, EvaluatorError, GateError, ManualClock, SendGate, SendInput,
        SendVerdict,
    };

    fn cmd(tag: &str) -> Value {
        json!({"kind": "answer", "roles": ["writer"], "shape": "cmd", "variants": [tag]})
    }

    fn spawn() -> Value {
        json!({"kind": "open-child", "protocol": "kid", "forRole": "writer", "dataMap": {"head": {"$field": "head"}}})
    }

    fn read_message(on_miss: &Value) -> Value {
        let ack = json!({"kind": "read", "within": 1000, "onMiss": on_miss});
        json!({"payload": "note", "template": "{{text}}", "ack": ack})
    }

    fn answer_message(shape: &str, on_miss: &Value) -> Value {
        let ack = json!({"kind": "answer", "shape": shape, "within": 1000, "onMiss": on_miss});
        json!({"payload": "note", "template": "{{text}}", "ack": ack})
    }

    fn open_misses() -> (Value, Value) {
        let esc = |note| json!({"kind": "open", "protocol": "esc", "forRole": "lead", "dataMap": {"message": {"$message": "id"}, "kind": {"$message": "kind"}, "toRole": {"$message": "toRole"}, "case": {"$message": "case"}, "note": {"$literal": note}}});
        let linked = json!({"kind": "open", "protocol": "linked", "forRole": "lead", "dataMap": {"head": {"$message": "id"}}});
        let lead_ends =
            json!({"kind": "answer", "roles": ["lead"], "shape": "cmd", "variants": ["End"]});
        let redeliver = json!({"kind": "redeliver"});
        let messages = json!({"late": read_message(&json!([esc("late")])),
            "twice": read_message(&json!([esc("first"), linked])),
            "ask": answer_message("ack", &json!([redeliver, redeliver])),
            "tally": answer_message("cmd", &json!([redeliver])),
            "urgent": answer_message("ack", &json!([esc("first"), esc("second")]))});
        let protocols = json!({
            "esc": {"states": ["open", "triaged", "done"], "start": "open", "final": ["done"], "data": "escalation", "children": [], "steps": [
                {"name": "triage", "from": "open", "to": "triaged", "needs": [], "then": []},
                {"name": "settle", "from": "triaged", "to": "done", "needs": [cmd("End")], "then": []}]},
            "linked": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "node", "children": [], "steps": [
                {"name": "tick", "from": "open", "to": "open", "bound": {"max": 1, "onLimit": "lead"}, "needs": [cmd("Tick")], "then": []},
                {"name": "escalate", "from": "open", "to": "done", "needs": [{"kind": "bound-reached", "step": "tick"}, lead_ends], "then": []}]},
            "auto": {"states": ["start", "waiting", "done"], "start": "start", "final": ["done"], "data": "node", "children": ["kid"], "steps": [
                {"name": "spawn", "from": "start", "to": "waiting", "needs": [], "then": [spawn()]},
                {"name": "finish", "from": "waiting", "to": "done", "needs": [cmd("End")], "then": []}]}});
        (messages, protocols)
    }

    fn extend(into: &mut Value, from: &Value) {
        let (Some(into), Some(from)) = (into.as_object_mut(), from.as_object()) else {
            panic!("only objects merge");
        };
        into.extend(from.clone());
    }

    fn spec() -> InstallationSpec {
        spec_with(|_| {})
    }

    fn spec_with(change: impl FnOnce(&mut Value)) -> InstallationSpec {
        InstallationSpec::from_json(&raw_spec(change).to_string()).unwrap()
    }

    fn raw_spec(change: impl FnOnce(&mut Value)) -> Value {
        let redeliver = json!({"kind": "redeliver"});
        let field = json!({"schema": {"kind": "ref", "schema": "str"}});
        let tag = json!({"kind": "struct", "fields": {}});
        let emit = |kind| json!({"kind": "emit-message", "messageKind": kind, "toRole": "lead", "payloadMap": {"text": {"$literal": "hi"}}});
        let check =
            |name| json!({"kind": "check", "check": name, "args": {"head": {"$field": "head"}}});
        let cite = json!({"kind": "record-data", "mode": "set", "targetField": "cause", "value": {"$cause": "fact"}});
        let mut raw = json!({
            "format": "telar.spec/1", "name": "t9a-2b", "governedBy": "ops", "hooks": {"send": "guild.send"},
            "schemas": {"str": {"kind": "string", "nonEmpty": true},
                "note": {"kind": "struct", "fields": {"text": field}}, "node": {"kind": "struct", "fields": {"head": field}},
                "vetted": {"kind": "struct", "fields": {"head": field, "cause": {"schema": {"kind": "ref", "schema": "str"}, "optional": true}}},
                "escalation": {"kind": "struct", "fields": {"message": field, "kind": field, "toRole": field, "case": field, "note": field}},
                "cmd": {"kind": "union", "tag": "_tag", "variants": {"Tick": tag, "End": tag, "Rush": tag, "Late": tag, "Ask": tag}}},
            "classes": {"ops": {"authorizedRoles": ["writer"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "writer": {"view": "all"}, "guest": {"view": "all"}},
            "checks": {"world.ready": {"input": "node"}, "guild.probe": {"input": "node", "evaluator": "guild.probe"}},
            "actions": {},
            "messages": {"brief": read_message(&json!([redeliver, redeliver])), "once": read_message(&json!([redeliver])),
                "quiet": {"payload": "note", "template": "{{text}}", "ack": {"kind": "none"}}},
            "root": "work",
            "protocols": {
                "work": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "node", "children": [], "steps": [
                    {"name": "tick", "from": "open", "to": "open", "bound": {"max": 1, "onLimit": "lead"}, "needs": [cmd("Tick")], "then": []},
                    {"name": "end", "from": "open", "to": "done", "needs": [cmd("End")], "then": [emit("quiet")]},
                    {"name": "rush", "from": "open", "to": "done", "needs": [cmd("Rush")], "then": [emit("brief")]},
                    {"name": "late", "from": "open", "to": "done", "needs": [cmd("Late")], "then": [emit("late")]},
                    {"name": "ask", "from": "open", "to": "done", "needs": [cmd("Ask")], "then": [emit("ask")]}]},
                "listen": {"states": ["waiting", "done"], "start": "waiting", "final": ["done"], "data": "node", "children": [], "steps": [
                    {"name": "go", "from": "waiting", "to": "done", "needs": [check("world.ready"), check("guild.probe")], "then": []}]},
                "watch": {"states": ["waiting", "done"], "start": "waiting", "final": ["done"], "data": "node", "children": [], "steps": [
                    {"name": "go", "from": "waiting", "to": "done", "needs": [check("world.ready")], "then": []}]},
                "vet": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "vetted", "children": ["kid"], "steps": [
                    {"name": "pass", "from": "open", "to": "open", "bound": {"max": 9, "onLimit": "lead"}, "needs": [cmd("End"), check("guild.probe")], "then": [cite, spawn()]},
                    {"name": "done", "from": "open", "to": "done", "needs": [cmd("Rush")], "then": []}]},
                "kid": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "node", "children": [], "steps": [
                    {"name": "end", "from": "open", "to": "done", "needs": [cmd("End")], "then": []}]}},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "writer": {"by": "all"}},
                "caps": {}, "grants": {}}
        });
        let (messages, protocols) = open_misses();
        extend(&mut raw["messages"], &messages);
        extend(&mut raw["protocols"], &protocols);
        change(&mut raw);
        raw
    }

    struct Gate(Rc<RefCell<VecDeque<bool>>>);

    impl SendGate for Gate {
        fn decide(
            &mut self,
            _: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            let reason = NonEmptyString::new("held").map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?;
            Ok(match self.0.borrow_mut().pop_front() {
                Some(false) => SendVerdict::Deny { reason },
                Some(true) | None => SendVerdict::Allow,
            })
        }
    }

    #[derive(Debug)]
    struct Plugin(Rc<Cell<usize>>);

    impl CheckEvaluator for Plugin {
        fn evaluate(
            &mut self,
            _: &EvaluatorId,
            args: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            self.0.set(self.0.get().saturating_add(1));
            let approved = *args == data("head", "ok");
            Ok(if approved {
                Evaluation::pass(None)
            } else {
                Evaluation::fail(None)
            })
        }
    }

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    type Spare = Rc<RefCell<VecDeque<bool>>>;

    struct World {
        eng: Eng,
        plugin: Rc<Cell<usize>>,
        spare: Spare,
        case: CaseId,
        lead: SeatId,
        writer: SeatId,
        validators: fn() -> ValidatorRegistry,
    }

    fn data(key: &str, value: &str) -> DataMap {
        let value = parse_exact_json(&json!(value).to_string()).unwrap();
        BTreeMap::from([(key.to_owned(), value)])
    }

    fn at(ms: i64) -> ManualClock {
        ManualClock::new(TimestampMs::new(ms))
    }

    type Seams = (Box<dyn CheckEvaluator>, Option<Box<dyn SendGate>>);

    fn world(verdicts: &[bool], seats: usize) -> World {
        world_with(verdicts, seats, spec())
    }

    fn world_with(verdicts: &[bool], seats: usize, spec: InstallationSpec) -> World {
        world_validated((verdicts, seats), spec, ValidatorRegistry::new)
    }

    fn world_validated(
        (verdicts, seats): (&[bool], usize),
        spec: InstallationSpec,
        registry: fn() -> ValidatorRegistry,
    ) -> World {
        let plugin = Rc::new(Cell::new(0));
        let gate = Gate(Rc::new(RefCell::new(verdicts.iter().copied().collect())));
        let hooks: Seams = (Box::new(Plugin(Rc::clone(&plugin))), Some(Box::new(gate)));
        let (store, validators) = (MemoryTrailStore::default(), registry());
        let mut eng = Engine::new(spec, store, at(100), validators, hooks).unwrap();
        let case = eng
            .open_case(&ProtocolName::new("work").unwrap(), data("head", "w"))
            .unwrap()
            .case_id;
        let roles = ["writer", "lead", "lead"].into_iter().take(seats);
        let mut bound = roles.map(|role| {
            let role = RoleName::new(role).unwrap();
            eng.bind_seat(role, SeatKey::All).unwrap().seat_id
        });
        let writer = bound.next().unwrap();
        let lead = bound.next().unwrap_or_else(|| SeatId::from_counter(2));
        bound.for_each(drop);
        World {
            eng,
            plugin,
            spare: Rc::new(RefCell::new([false; 8].into())),
            case,
            lead,
            writer,
            validators: registry,
        }
    }

    impl World {
        fn tick(&mut self, ms: i64) -> Vec<Entry> {
            self.eng.clock_mut().set(TimestampMs::new(ms));
            self.eng.advance_clock().unwrap()
        }

        fn request(&self, kind: &str) -> SendMessageRequest {
            SendMessageRequest {
                case_id: self.case.clone(),
                seat_id: self.writer.clone(),
                to_role: RoleName::new("lead").unwrap(),
                message_kind: MessageKindName::new(kind).unwrap(),
                payload: data("text", "hi"),
            }
        }

        fn send(&mut self, kind: &str) -> Vec<Entry> {
            self.eng.send_message(self.request(kind)).unwrap()
        }

        fn message(&mut self, kind: &str) -> FactId {
            recorded(&self.send(kind))
        }

        fn read(&mut self, message: &FactId) -> Result<Vec<Entry>, EngineError> {
            self.eng.record_read(&self.case, &self.lead, message)
        }

        fn answer(&mut self, tag: &str) -> Result<Vec<Entry>, EngineError> {
            let writer = self.writer.clone();
            self.pay(&writer, State, tag)
        }

        fn ack(
            &mut self,
            seat: &SeatId,
            message: &FactId,
            tag: &str,
        ) -> Result<Vec<Entry>, EngineError> {
            self.pay(seat, DebtSubject::Message(message.clone()), tag)
        }

        fn admit(
            &self,
            seat: &SeatId,
            subject: DebtSubject,
            tag: &str,
        ) -> Result<AdmittedAnswer, EngineError> {
            let payload = data("_tag", tag);
            self.eng.admit_answer(&self.case, seat, subject, &payload)
        }

        fn pay(
            &mut self,
            seat: &SeatId,
            subject: DebtSubject,
            tag: &str,
        ) -> Result<Vec<Entry>, EngineError> {
            let admitted = self.admit(seat, subject, tag)?;
            self.eng.submit_answer(seat, admitted)
        }

        fn replay_only(&self, store: &MemoryTrailStore) -> Result<ReplayedWorld, ReplayError> {
            let mut plugin = Plugin(Rc::clone(&self.plugin));
            replay_from_store_with(store, &(self.validators)(), &mut plugin)
        }

        fn reopen(&self, store: &MemoryTrailStore) -> Result<Eng, EngineError> {
            let plugin: Box<dyn CheckEvaluator> = Box::new(Plugin(Rc::clone(&self.plugin)));
            let gate = |_: Option<&NamespacedName>| {
                let deny: Box<dyn SendGate> = Box::new(Gate(Rc::clone(&self.spare)));
                Ok(Some(deny))
            };
            Engine::open_existing(store.clone(), at(100), (self.validators)(), (plugin, gate))
        }

        fn replays(&self) -> Eng {
            let calls = self.plugin.get();
            self.replay_only(self.eng.store()).unwrap();
            let reopened = self.reopen(self.eng.store()).unwrap();
            assert_eq!(reopened.snapshots(), self.eng.snapshots());
            let seen = reopened.extension_observations();
            assert_eq!(seen, self.eng.extension_observations());
            assert_eq!(self.plugin.get(), calls, "replay runs no plugin");
            assert_eq!(self.spare.borrow().len(), 8, "replay calls no live gate");
            reopened
        }

        fn edited(&self, edit: impl FnOnce(&mut Vec<StoredEntry>)) -> MemoryTrailStore {
            let live = self.eng.store();
            let artifacts = live.read_spec_artifacts().unwrap();
            let mut entries = live.read_all().unwrap();
            edit(&mut entries);
            for (seq, entry) in (1_u64..).zip(entries.iter_mut()) {
                entry.seq = Some(seq);
            }
            MemoryTrailStore::from_parts(artifacts, entries)
        }

        fn fails(&self, edit: impl FnOnce(&mut Vec<StoredEntry>)) -> [ReplayError; 2] {
            let store = self.edited(edit);
            let EngineError::Replay(reopened) = self.reopen(&store).map(drop).unwrap_err() else {
                panic!("expected a replay error");
            };
            assert_eq!(self.spare.borrow().len(), 8, "replay calls no live gate");
            [self.replay_only(&store).unwrap_err(), reopened]
        }

        fn accepts(&self, edit: impl FnOnce(&mut Vec<StoredEntry>)) {
            let store = self.edited(edit);
            self.replay_only(&store).unwrap();
            self.reopen(&store).unwrap();
        }
    }

    fn observed_in_a_miss_batch() -> World {
        let mut w = world(&[], 2);
        w.message("brief");
        let listen = ProtocolName::new("listen").unwrap();
        for _ in 0..2 {
            w.eng.open_case(&listen, data("head", "h")).unwrap();
        }
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let check = CheckId::new("world.ready").unwrap();
        let args = data("head", "h");
        let observed = w
            .eng
            .observe_check(&check, &args, CheckOutcome::Passed, None);
        let observed = observed.unwrap();
        assert_eq!(kinds(&observed[3..]), ["check-observed", "check-observed"]);
        w.replays();
        w
    }

    #[test]
    fn removed_world_observation_in_a_miss_batch_fails_both_replay_paths() {
        let w = observed_in_a_miss_batch();
        assert_restaged(w.fails(|e| drop(e.pop())));
    }

    #[test]
    fn two_world_inputs_grouped_in_a_miss_batch_fail_both_replay_paths() {
        let w = observed_in_a_miss_batch();
        let last = w.eng.store().read_all().unwrap().len() - 1;
        assert_restaged(w.fails(|e| reshape(&mut e[last], |p| p["ok"] = json!(false))));
    }

    #[test]
    fn regenerated_message_id_differs_from_the_trail_fails_both_replay_paths() {
        let mut w = world(&[], 1);
        w.message("brief");
        w.eng.clock_mut().set(TimestampMs::new(1101));
        assert_eq!(kinds(&w.send("ask")), ["ack-missed", "message-recorded"]);
        w.replays();
        let last = w.eng.store().read_all().unwrap().len() - 1;
        assert_restaged(w.fails(|e| e[last].id = String::from("f-999999")));
    }

    #[test]
    fn generated_case_id_of_an_open_in_a_miss_batch_is_rederived_on_both_replay_paths() {
        let mut w = world(&[], 2);
        w.message("brief");
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let work = ProtocolName::new("work").unwrap();
        let opened = w.eng.open_case(&work, data("head", "x")).unwrap();
        assert_eq!(kinds(&opened.entries)[3..], ["case-opened"]);
        w.replays();
        let last = w.eng.store().read_all().unwrap().len() - 1;
        assert_restaged(w.fails(|e| {
            e[last].case_id = Some(String::from("c-000099"));
            reshape(&mut e[last], |p| p["case_id"] = json!("c-000099"));
        }));
    }

    #[test]
    fn a_miss_batch_whose_opens_disagree_on_blind_case_bound_fails_both_replay_paths() {
        let mut w = world(&[], 2);
        w.message("late");
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let work = ProtocolName::new("work").unwrap();
        let opened = w.eng.open_case(&work, data("head", "x")).unwrap();
        let opens = opened
            .entries
            .iter()
            .filter(|e| e.fact().kind_str() == "case-opened");
        assert_eq!(opens.count(), 2, "the miss and the host each open a case");
        w.replays();
        let first = w.eng.store().read_all().unwrap().len() - opened.entries.len();
        let host_open = first
            + kinds(&opened.entries)
                .iter()
                .rposition(|k| *k == "case-opened")
                .unwrap();
        let unbound = |e: &mut Vec<StoredEntry>| {
            reshape(&mut e[host_open], |p| {
                assert_eq!(
                    p.as_object_mut().unwrap().remove("blind_case_bound"),
                    Some(json!(true))
                );
            });
        };
        for err in w.fails(unbound) {
            assert!(
                matches!(err, ReplayError::MixedOpenMarkers { .. }),
                "{err:?}"
            );
        }
    }

    #[test]
    fn open_miss_case_id_aimed_at_an_enum_is_refused_at_admission() {
        let narrow = json!({"kind": "enum", "values": ["c-000001"]});
        let raw = raw_spec(|raw| raw["schemas"]["escalation"]["fields"]["case"]["schema"] = narrow);
        let err = InstallationSpec::from_json(&raw.to_string()).unwrap_err();
        let at = "messages.late.ack.onMiss[0].dataMap.case";
        assert!(format!("{err:?}").contains(at), "{err:?}");
    }

    fn kinds(entries: &[Entry]) -> Vec<&'static str> {
        entries.iter().map(|e| e.fact().kind_str()).collect()
    }

    const MISS: [&str; 4] = [
        "clock-advanced",
        "ack-missed",
        "extension-observed",
        "message-delivered",
    ];

    fn silent_after(mut eng: Eng) {
        eng.clock_mut().set(TimestampMs::new(1_000_000));
        assert_eq!(kinds(&eng.advance_clock().unwrap()), ["clock-advanced"]);
    }

    fn recorded(entries: &[Entry]) -> FactId {
        let sent = entries
            .iter()
            .find(|e| matches!(e.fact(), Fact::MessageRecorded { .. }));
        sent.unwrap().id().clone()
    }

    fn closed_world(tag: &str) -> (World, FactId, Vec<Entry>) {
        let mut w = world(&[], 1);
        let message = recorded(&w.answer(tag).unwrap());
        assert_eq!(w.eng.snapshot(&w.case).unwrap().phase().as_str(), "closed");
        let bound = w
            .eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap();
        assert_eq!(bound.seat_id, w.lead);
        (w, message, bound.entries)
    }

    #[test]
    fn read_on_a_none_ack_records_on_open_and_closed_cases_and_replays() {
        let mut w = world(&[], 2);
        let direct = w.message("quiet");
        assert_eq!(kinds(&w.read(&direct).unwrap()), ["message-read"]);
        let closing = recorded(&w.answer("End").unwrap());
        assert_eq!(w.eng.snapshot(&w.case).unwrap().phase().as_str(), "closed");
        assert_eq!(kinds(&w.read(&closing).unwrap()), ["message-read"]);
        silent_after(w.replays());
    }

    #[test]
    fn read_without_delivery_is_refused() {
        let (mut late, undelivered, _) = closed_world("End");
        let mut held = world(&[false], 2);
        let withheld = held.message("quiet");
        let refused = |w: &mut World, message: &FactId, code: &str| {
            let stored = w.eng.store().read_all().unwrap().len();
            assert_eq!(w.read(message).unwrap_err().code(), code);
            assert_eq!(
                w.eng.store().read_all().unwrap().len(),
                stored,
                "a refusal appends nothing"
            );
        };
        refused(&mut late, &undelivered, "MESSAGE_NOT_DELIVERED");
        refused(
            &mut late,
            &FactId::new("f-999999").unwrap(),
            "DEBT_NOT_OPEN",
        );
        refused(&mut held, &withheld, "MESSAGE_NOT_DELIVERED");
    }

    #[test]
    fn clock_tick_does_not_call_unrelated_plugin_evaluator() {
        let mut w = world(&[], 2);
        w.eng
            .open_case(&ProtocolName::new("listen").unwrap(), data("head", "h"))
            .unwrap();
        let ready = CheckId::new("world.ready").unwrap();
        w.eng
            .observe_check(&ready, &data("head", "h"), CheckOutcome::Passed, None)
            .unwrap();
        let calls = w.plugin.get();
        assert!(calls > 0, "the plugin ran while its case was touched");
        assert_eq!(kinds(&w.tick(500)), ["clock-advanced"]);
        w.message("brief");
        assert_eq!(kinds(&w.tick(1601)), MISS);
        assert_eq!(w.plugin.get(), calls);
        w.replays();
    }

    #[test]
    fn zero_miss_clock_tick_is_one_entry() {
        let mut w = world(&[], 2);
        assert_eq!(kinds(&w.tick(500)), ["clock-advanced"]);
        w.replays();
    }

    #[test]
    fn clock_advanced_at_ms_mismatch_fails_replay() {
        let mut w = world(&[], 2);
        w.tick(500);
        let last = w.eng.store().read_all().unwrap().len() - 1;
        for err in w.fails(|e| e[last].payload = parse_exact_json(r#"{"at_ms":501}"#).unwrap()) {
            assert!(
                matches!(&err, ReplayError::UnjustifiedAckFact { kind, .. } if kind == "clock-advanced"),
                "{err:?}"
            );
        }
    }

    #[test]
    fn ack_missed_fires_once_per_attempt_then_silence() {
        let mut w = world(&[], 2);
        w.message("brief");
        assert_eq!(kinds(&w.tick(1100)), ["clock-advanced"]);
        for (at, attempt) in [(1101, 1), (2102, 2)] {
            let miss = w.tick(at);
            assert_eq!(kinds(&miss), MISS);
            assert!(
                matches!(miss[1].fact(), Fact::AckMissed { attempt: a, .. } if a.get() == attempt)
            );
            assert!(
                matches!(miss[3].fact(), Fact::MessageDelivered(d) if d.attempt().get() == attempt + 1)
            );
            assert_eq!(kinds(&w.tick(at)), ["clock-advanced"], "once per attempt");
        }
        assert_eq!(kinds(&w.tick(9000)), ["clock-advanced"]);
        silent_after(w.replays());
    }

    #[test]
    fn read_before_deadline_prevents_miss() {
        let mut w = world(&[], 2);
        let m = w.message("brief");
        w.eng.clock_mut().set(TimestampMs::new(1099));
        assert_eq!(kinds(&w.read(&m).unwrap()), ["message-read"]);
        assert_eq!(kinds(&w.tick(9000)), ["clock-advanced"]);
        silent_after(w.replays());
    }

    #[test]
    fn receipt_at_deadline_boundary_live_and_replay() {
        let late = [
            "ack-missed",
            "extension-observed",
            "message-delivered",
            "message-read",
        ];
        for (when, want) in [(1099, &late[3..]), (1100, &late[3..]), (1101, &late[..])] {
            let mut w = world(&[], 2);
            let m = w.message("brief");
            w.eng.clock_mut().set(TimestampMs::new(when));
            assert_eq!(kinds(&w.read(&m).unwrap()), want, "read at {when}");
            silent_after(w.replays());
        }
    }

    #[test]
    fn redeliver_goes_through_send_gate() {
        let mut w = world(&[true, false], 2);
        w.message("brief");
        let miss = w.tick(1101);
        assert_eq!(
            kinds(&miss),
            [
                "clock-advanced",
                "ack-missed",
                "extension-observed",
                "message-withheld"
            ]
        );
        assert!(
            matches!(miss[3].fact(), Fact::MessageWithheld { attempt, .. } if attempt.get() == 2)
        );
        w.replays();
    }

    #[test]
    fn withheld_seat_refused_until_redelivery_delivers() {
        let mut w = world(&[false], 3);
        let m = w.message("brief");
        let stored = w.eng.store().read_all().unwrap().len();
        assert_eq!(w.read(&m).unwrap_err().code(), "MESSAGE_NOT_DELIVERED");
        assert_eq!(
            w.eng.store().read_all().unwrap().len(),
            stored,
            "a refusal appends nothing"
        );
        let redelivered = [&MISS[..], &MISS[2..]].concat();
        assert_eq!(kinds(&w.tick(1101)), redelivered);
        assert_eq!(kinds(&w.read(&m).unwrap()), ["message-read"]);
        w.replays();
    }

    #[test]
    fn closed_case_late_bound_seat_is_delivered_open_acks_and_reads_them() {
        let (mut w, brief, bound) = closed_world("Rush");
        assert_eq!(
            kinds(&bound),
            ["seat-bound", "extension-observed", "message-delivered"]
        );
        w.replays();
        assert_eq!(kinds(&w.read(&brief).unwrap()), ["message-read"]);
        silent_after(w.replays());
    }

    #[test]
    fn multi_case_observe_check_and_extension_observation_with_due_miss() {
        let mut w = world(&[], 2);
        w.message("brief");
        let listen = ProtocolName::new("listen").unwrap();
        for _ in 0..2 {
            w.eng.open_case(&listen, data("head", "h")).unwrap();
        }
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let ready = CheckId::new("world.ready").unwrap();
        let observed = w
            .eng
            .observe_check(&ready, &data("head", "h"), CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(kinds(&observed[..3]), &MISS[1..]);
        assert_eq!(kinds(&observed[3..]), ["check-observed", "check-observed"]);
        w.eng.clock_mut().set(TimestampMs::new(2102));
        let point = ExtensionPoint::parse("input:guild.config-check").unwrap();
        let digest = InputDigest::from_call(&json!({"kind": "guild.config-check"}), None).unwrap();
        let errors = BTreeMap::from([(
            NamespacedName::new("guild.config-errors").unwrap(),
            json!([]),
        )]);
        let observation =
            ExtensionObservation::new(StepIndex::new(7).unwrap(), point, digest, errors).unwrap();
        let entry = w
            .eng
            .record_extension_observation(observation, None)
            .unwrap();
        let stored = &w.eng.store().read_all().unwrap();
        let tail: Vec<&str> = stored[stored.len() - 4..]
            .iter()
            .map(|e| e.kind.as_str())
            .collect();
        assert_eq!(tail, [&MISS[1..], &["extension-observed"]].concat());
        assert_eq!(
            entry.seq().map(Seq::as_u64),
            u64::try_from(stored.len()).ok()
        );
        w.replays();
    }

    #[test]
    fn overdue_redeliver_before_input_replays_and_moved_denial_fails_both_replay_paths() {
        let mut w = world(&[true, false], 2);
        w.message("brief");
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let batch = w.send("quiet");
        let want = [
            "ack-missed",
            "extension-observed",
            "message-withheld",
            "message-recorded",
            "extension-observed",
            "message-delivered",
        ];
        assert_eq!(kinds(&batch), want);
        w.replays();
        let n = w.eng.store().read_all().unwrap().len() - 6;
        for step in 0..3 {
            let errors = w.fails(|e| match step {
                0 => drop(e.drain(n + 1..n + 3)),
                1 => {
                    let denial: Vec<_> = e.drain(n + 1..n + 3).collect();
                    e.splice(n + 4..n + 4, denial);
                }
                _ => drop(e.drain(n..n + 3)),
            });
            for err in errors {
                let missing_miss = matches!(err, ReplayError::MissingDueMiss { .. });
                assert!(
                    missing_miss == (step == 2)
                        && !matches!(err, ReplayError::InconsistentBatchTimestamp { .. }),
                    "{step}: {err:?}"
                );
            }
        }
    }

    #[test]
    fn bound_reached_with_due_miss_reopens_both_paths() {
        let mut w = world(&[], 2);
        w.message("brief");
        w.answer("Tick").unwrap();
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let EngineError::BoundReached { entries, .. } = w.answer("Tick").unwrap_err() else {
            panic!("expected the bound");
        };
        assert_eq!(
            kinds(&entries),
            [
                "ack-missed",
                "extension-observed",
                "message-delivered",
                "bound-limit-reached"
            ]
        );
        w.replays();
    }

    #[test]
    fn mixed_miss_and_host_hook_replay_uses_recorded_answers() {
        let mut w = world(&[true, true, false], 2);
        w.message("brief");
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let batch = w.send("quiet");
        let want = [
            "ack-missed",
            "extension-observed",
            "message-delivered",
            "message-recorded",
            "extension-observed",
            "message-withheld",
        ];
        assert_eq!(kinds(&batch), want);
        w.replays();
    }

    #[test]
    fn seatless_cancel_case_still_succeeds_with_due_miss() {
        let mut w = world(&[], 2);
        let m = w.message("brief");
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let cancel = w.eng.cancel_case(&w.case, String::from("stop")).unwrap();
        assert_eq!(
            kinds(&cancel),
            [
                "ack-missed",
                "extension-observed",
                "message-delivered",
                "case-cancelled"
            ]
        );
        assert_eq!(kinds(&w.read(&m).unwrap()), ["message-read"]);
        w.replays();
    }

    #[test]
    fn mixed_batch_timestamp_fails_both_replay_paths() {
        let mut w = world(&[], 2);
        let m = w.message("brief");
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let late = [
            "ack-missed",
            "extension-observed",
            "message-delivered",
            "message-read",
        ];
        assert_eq!(kinds(&w.read(&m).unwrap()), late);
        let read = w.eng.store().read_all().unwrap().len() - 1;
        for err in w.fails(|e| e[read].at_ms = 1100) {
            assert!(
                matches!(err, ReplayError::InconsistentBatchTimestamp { .. }),
                "{err:?}"
            );
        }
    }

    fn stray_miss(e: &mut Vec<StoredEntry>, from: usize, attempt: u32) {
        let mut copy = e[from].clone();
        let tick = e.last().unwrap();
        (copy.batch_id, copy.at_ms) = (tick.batch_id.clone(), tick.at_ms);
        copy.id = String::from("f-999999");
        reshape(&mut copy, |v| v["attempt"] = json!(attempt));
        e.push(copy);
    }

    fn early(e: &mut [StoredEntry]) {
        let at = e[0].at_ms.checked_sub(1).unwrap();
        for x in e.iter_mut() {
            x.at_ms = at;
        }
        reshape(&mut e[0], |v| v["at_ms"] = json!(at));
    }

    fn assert_restaged(errors: [ReplayError; 2]) {
        for err in errors {
            let restaged = matches!(err, ReplayError::RestageMismatch { .. });
            assert!(restaged, "{err:?}");
        }
    }

    #[test]
    fn removed_due_miss_fails_replay() {
        let mut w = world(&[], 2);
        w.message("brief");
        assert_eq!(kinds(&w.tick(1101)), MISS);
        let n = w.eng.store().read_all().unwrap().len();
        for err in w.fails(|e| drop(e.drain(n - 3..))) {
            assert!(matches!(err, ReplayError::MissingDueMiss { .. }), "{err:?}");
        }
    }

    #[test]
    fn duplicate_ack_missed_fails_replay() {
        let mut w = world(&[], 2);
        w.message("brief");
        assert_eq!(kinds(&w.tick(1101)), MISS);
        let miss = w.eng.store().read_all().unwrap().len() - 3;
        assert_eq!(kinds(&w.tick(1200)), ["clock-advanced"]);
        w.replays();
        assert_restaged(w.fails(|e| stray_miss(e, miss, 1)));
    }

    #[test]
    fn early_or_met_ack_missed_fails_replay() {
        let mut w = world(&[], 2);
        let m = w.message("brief");
        assert_eq!(kinds(&w.tick(1101)), MISS);
        let n = w.eng.store().read_all().unwrap().len();
        assert_restaged(w.fails(|e| early(&mut e[n - 4..])));
        w.eng.clock_mut().set(TimestampMs::new(1150));
        assert_eq!(kinds(&w.read(&m).unwrap()), ["message-read"]);
        assert_eq!(kinds(&w.tick(9000)), ["clock-advanced"]);
        w.replays();
        assert_restaged(w.fails(|e| stray_miss(e, n - 3, 2)));
    }

    #[test]
    fn terminal_redeliver_stays_readable_then_silence_live_and_replay() {
        let mut w = world(&[], 2);
        let once = w.message("once");
        assert_eq!(kinds(&w.tick(1101)), MISS);
        assert_eq!(kinds(&w.tick(100_000)), ["clock-advanced"]);
        assert_eq!(kinds(&w.read(&once).unwrap()), ["message-read"]);
        silent_after(w.replays());
    }

    fn overdue(host_message: Option<&str>) -> (World, usize) {
        let mut w = world(&[], 2);
        w.message("brief");
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let batch = match host_message {
            Some(kind) => w.send(kind),
            None => w.eng.advance_clock().unwrap(),
        };
        let start = w
            .eng
            .store()
            .read_all()
            .unwrap()
            .len()
            .saturating_sub(batch.len());
        let hook = (batch.iter())
            .position(|e| matches!(e.fact(), Fact::ExtensionObserved(_)))
            .unwrap();
        (w, start.saturating_add(hook))
    }

    fn reshape(entry: &mut StoredEntry, edit: impl FnOnce(&mut Value)) {
        let mut payload: Value = serde_json::from_str(&entry.payload.to_json_string()).unwrap();
        edit(&mut payload);
        entry.payload = parse_exact_json(&payload.to_string()).unwrap();
    }

    type Tamper = (&'static str, fn(&mut Vec<StoredEntry>, usize), &'static str);

    fn tampers() -> [Tamper; 4] {
        [
            ("removed", |e, at| drop(e.remove(at)), "recorded"),
            (
                "digest",
                |e, at| reshape(&mut e[at], |p| p["input_digest"] = json!("a".repeat(64))),
                "digest differs",
            ),
            (
                "foreign hook",
                |e, at| {
                    reshape(&mut e[at], |p| {
                        p["point"] = json!("hook:guild.other");
                        p["extensions"] = json!({"guild.other": {"allow": true}});
                    });
                },
                "unexpected send hook observation",
            ),
            (
                "unparsable verdict",
                |e, at| {
                    reshape(&mut e[at], |p| {
                        p["extensions"]["guild.send"] = json!({"allow": "yes"});
                    });
                },
                "allow",
            ),
        ]
    }

    fn assert_lockstep((w, hook): (World, usize), (tamper, apply, cause): Tamper) {
        for err in w.fails(|e| apply(e, hook)) {
            let ReplayError::InvalidDelivery { reason, .. } = &err else {
                panic!("{tamper}: {err:?}");
            };
            assert!(reason.contains(cause), "{tamper}: {reason}");
        }
    }

    #[test]
    fn recorded_gate_is_lockstep_on_both_replay_paths() {
        for host_message in [None, Some("quiet")] {
            for tamper in tampers() {
                assert_lockstep(overdue(host_message), tamper);
            }
        }
    }

    fn foreign_hook_artifact() -> StoredSpecArtifact {
        let spec = spec_with(|raw| raw["hooks"]["send"] = json!("guild.other"));
        let gate: Box<dyn SendGate> = Box::new(Gate(Rc::default()));
        let seams: Seams = (Box::new(Plugin(Rc::default())), Some(gate));
        let eng = Engine::new(
            spec,
            MemoryTrailStore::default(),
            at(100),
            ValidatorRegistry::new(),
            seams,
        );
        eng.unwrap().store().read_spec_artifacts().unwrap()[0].clone()
    }

    fn denied_send() -> (World, usize) {
        let mut w = world(&[false], 2);
        let batch = w.send("brief");
        let start = w
            .eng
            .store()
            .read_all()
            .unwrap()
            .len()
            .saturating_sub(batch.len());
        let hook = (batch.iter())
            .position(|e| matches!(e.fact(), Fact::ExtensionObserved(_)))
            .unwrap();
        (w, start.saturating_add(hook))
    }

    fn under_foreign_spec((w, hook): (World, usize)) -> [ReplayError; 2] {
        let foreign = foreign_hook_artifact();
        let store = w.edited(|e| e[hook].spec_version.clone_from(&foreign.cases_hash));
        let mut artifacts = store.read_spec_artifacts().unwrap();
        artifacts.push(foreign);
        let store = MemoryTrailStore::from_parts(artifacts, store.read_all().unwrap());
        let EngineError::Replay(reopened) = w.reopen(&store).map(drop).unwrap_err() else {
            panic!("expected a replay error");
        };
        [w.replay_only(&store).unwrap_err(), reopened]
    }

    #[test]
    fn hook_observation_under_a_spec_declaring_another_hook_fails_replay() {
        for err in under_foreign_spec(denied_send()) {
            let ReplayError::InvalidDelivery { reason, .. } = &err else {
                panic!("{err:?}");
            };
            assert!(
                reason.contains("unexpected send hook observation"),
                "{reason}"
            );
        }
        for host_message in [None, Some("quiet")] {
            assert_restaged(under_foreign_spec(overdue(host_message)));
        }
    }

    fn fixture_store(raw: &str) -> MemoryTrailStore {
        let v: Value = serde_json::from_str(raw).unwrap();
        let text = |e: &Value, k: &str| e[k].as_str().unwrap().to_owned();
        let int = |n: &Value| {
            let exact = parse_exact_json(&n.to_string()).unwrap();
            JsonInteger::from_exact(&exact).unwrap().as_i64()
        };
        let artifact = |a: &Value| StoredSpecArtifact {
            cases_hash: text(a, "cases_hash"),
            canonical_json: text(a, "canonical_json"),
            stored_at_ms: int(&a["stored_at_ms"]),
        };
        let entry = |e: &Value| StoredEntry {
            seq: u64::try_from(int(&e["seq"])).ok(),
            batch_id: text(e, "batch_id"),
            id: text(e, "id"),
            at_ms: int(&e["at_ms"]),
            spec_version: text(e, "spec_version"),
            case_id: e["case_id"].as_str().map(str::to_owned),
            provenance: StoredProvenance {
                source: text(&e["provenance"], "source"),
                r#ref: e["provenance"]["ref"].as_str().map(str::to_owned),
                method: text(&e["provenance"], "method"),
            },
            kind: text(e, "kind"),
            payload: parse_exact_json(&e["payload"].to_string()).unwrap(),
        };
        MemoryTrailStore::from_parts(
            v["artifacts"]
                .as_array()
                .unwrap()
                .iter()
                .map(artifact)
                .collect(),
            v["entries"].as_array().unwrap().iter().map(entry).collect(),
        )
    }

    fn reopens_fixture(raw: &str, entries: usize, phases: &[(&str, &str)]) {
        let plugin = Rc::new(Cell::new(0));
        let spare: Spare = Rc::new(RefCell::new([false; 8].into()));
        let none = &ValidatorRegistry::new();
        let replayed =
            replay_from_store_with(&fixture_store(raw), none, &mut Plugin(Rc::clone(&plugin)))
                .unwrap();
        let live = |_: Option<&NamespacedName>| {
            let gate: Box<dyn SendGate> = Box::new(Gate(Rc::clone(&spare)));
            Ok(Some(gate))
        };
        let seams: Box<dyn CheckEvaluator> = Box::new(Plugin(Rc::clone(&plugin)));
        let store = fixture_store(raw);
        let mut eng =
            Engine::open_existing(store, at(7000), ValidatorRegistry::new(), (seams, live))
                .unwrap();
        assert_eq!(&eng.snapshots(), replayed.cases());
        assert_eq!(eng.store().read_all().unwrap().len(), entries);
        let case = |id: &str| replayed.cases()[&CaseId::new(id).unwrap()].phase().as_str();
        for &(id, phase) in phases {
            assert_eq!(case(id), phase);
        }
        assert_eq!((plugin.get(), spare.borrow().len()), (0, 8));
        assert_eq!(kinds(&eng.advance_clock().unwrap()), ["clock-advanced"]);
        replay_from_store_with(eng.store(), none, &mut Plugin(plugin)).unwrap();
    }

    #[test]
    fn t9a_2b2_trail_reopens_on_both_paths() {
        let raw = include_str!("../fixtures/t9a-2b2-trail.json");
        let phases = [("c-000001", "cancelled"), ("c-000002", "open")];
        reopens_fixture(raw, 45, &phases);
    }

    #[test]
    fn a_root_miss_case_replays_and_the_next_miss_opens_under_its_message_case() {
        let raw = include_str!("../fixtures/pre-miss-child-root-miss-trail.json");
        let mut w = world(&[], 2);
        let spare = take(&mut w.spare);
        w.eng = w.reopen(&fixture_store(raw)).unwrap();
        w.spare = spare;
        let parent = |w: &World, id: &str| {
            let snap = w.eng.snapshot(&CaseId::new(id).unwrap()).unwrap();
            snap.parent().map(CaseId::as_str).map(str::to_owned)
        };
        assert_eq!(parent(&w, "c-000002"), None);
        w.eng.clock_mut().set(TimestampMs::new(1200));
        w.message("late");
        let miss = w.tick(2202);
        assert_eq!(kinds(&miss), OPENED);
        assert_eq!(parent(&w, "c-000003").as_deref(), Some("c-000001"));
        w.replays();
    }

    #[test]
    fn reopen_2b_closed_case_read_bind_trail_on_2c() {
        let raw = include_str!("../fixtures/t9a-2b3c-closed-trail.json");
        reopens_fixture(raw, 15, &[("c-000001", "closed")]);
    }

    #[derive(Debug)]
    struct ReviewNote;

    impl ValueValidator for ReviewNote {
        fn check(&self, value: &ExactJson, at: &JsonPointer) -> Vec<FieldProblem> {
            let note = value.as_object().and_then(|o| o.get("note"));
            if note.and_then(ExactJson::as_str) == Some("reviewed") {
                return Vec::new();
            }
            vec![FieldProblem::new(
                at.clone(),
                ProblemCode::Validator(ValidatorId::new("test.ns/review-note/1").unwrap()),
                NonEmptyString::new("the note is not reviewed").unwrap(),
                NonEmptyString::new("review the note").unwrap(),
            )]
        }
    }

    fn review_note() -> ValidatorRegistry {
        let mut registry = ValidatorRegistry::new();
        registry.register("test.ns/review-note/1", Box::new(ReviewNote));
        registry
    }

    fn refused_late_miss(mut w: World, code: &str) -> World {
        let late = w.message("late");
        let miss = w.tick(1101);
        let refused = ["clock-advanced", "ack-missed", "ack-miss-open-refused"];
        assert_eq!(kinds(&miss), refused);
        let Fact::AckMissOpenRefused {
            case_id,
            message,
            attempt,
            code: recorded,
            problems,
        } = miss[2].fact()
        else {
            panic!("a refused miss open is recorded");
        };
        assert_eq!(
            (case_id, message, *attempt),
            (&w.case, &late, Attempt::FIRST)
        );
        assert_eq!((recorded.as_str(), problems.len()), (code, 1));
        assert_eq!(w.eng.snapshots().len(), 1, "no case opens");
        writer_away(&mut w);
        let entries = w.eng.store().read_all().unwrap();
        let away = entries.last().unwrap();
        assert_eq!(away.kind, "role-availability-changed");
        silent_after(w.replays());
        w
    }

    #[test]
    fn due_miss_open_refused_by_predecessor_records_and_settles() {
        let spec = spec_with(|raw| {
            raw["protocols"]["esc"]["predecessorField"] = json!("case");
            raw["protocols"]["esc"]["predecessorProtocol"] = json!("work");
        });
        refused_late_miss(world_with(&[], 2, spec), "PREDECESSOR_NOT_CLOSED");
    }

    #[test]
    fn due_miss_open_refused_by_validator_records_and_settles() {
        let validator = json!("test.ns/review-note/1");
        let spec = spec_with(|raw| raw["schemas"]["escalation"]["validator"] = validator);
        let w = world_validated((&[], 2), spec, review_note);
        refused_late_miss(w, "INVALID_CASE_DATA");
    }

    #[test]
    fn a_tampered_or_dropped_miss_open_refusal_fails_both_replay_paths() {
        let validator = json!("test.ns/review-note/1");
        let spec = spec_with(|raw| raw["schemas"]["escalation"]["validator"] = validator);
        let w = refused_late_miss(
            world_validated((&[], 2), spec, review_note),
            "INVALID_CASE_DATA",
        );
        let at = (w.eng.store().read_all().unwrap().iter())
            .position(|e| e.kind == "ack-miss-open-refused")
            .unwrap();
        let batch_id = w.eng.store().read_all().unwrap()[at].batch_id.clone();
        let missing = ReplayError::MissingMissEffect { batch_id };
        let tampers: [Edit; 3] = [
            |e| reshape(e.last_mut().unwrap(), |p| p["code"] = json!("UNKNOWN_CASE")),
            |e| reshape(e.last_mut().unwrap(), |p| p["problems"] = json!(["other"])),
            |e| drop(e.pop()),
        ];
        for tamper in tampers {
            let errors = w.fails(|e| {
                let mut after = e.split_off(at.saturating_add(1));
                tamper(e);
                e.append(&mut after);
            });
            assert_eq!(errors, [missing.clone(), missing.clone()]);
        }
    }

    #[test]
    fn earlier_t9a_trail_with_admitted_singleton_enum_replays() {
        let raw = include_str!("../fixtures/t9a-827c432-enum-trail.json");
        reopens_fixture(raw, 10, &[("c-000001", "open"), ("c-000002", "open")]);
    }

    fn with_brief() -> World {
        let mut w = world(&[], 2);
        w.message("brief");
        w
    }

    fn watched(mut w: World) -> (World, usize) {
        watchers(&mut w);
        w.eng.clock_mut().set(TimestampMs::new(1101));
        observe(&mut w);
        let host_input = w.eng.store().read_all().unwrap().len().saturating_sub(6);
        (w, host_input)
    }

    type Edit = fn(&mut Vec<StoredEntry>);
    type HostTamper = (&'static str, Edit, usize);

    fn host_input_tampers() -> [HostTamper; 3] {
        [
            (
                "cascade moved ahead of the host input",
                |e| {
                    let cascade: Vec<_> = e.drain(2..4).collect();
                    e.splice(1..1, cascade);
                },
                4,
            ),
            ("cascade fact dropped", |e| drop(e.remove(4)), 7),
            (
                "derived fact altered",
                |e| reshape(&mut e[4], |p| p["visit"] = json!(2)),
                7,
            ),
        ]
    }

    fn at_host_input(edit: Edit, at: usize) -> impl FnOnce(&mut Vec<StoredEntry>) {
        move |entries| {
            let mut input = entries.split_off(at);
            edit(&mut input);
            entries.append(&mut input);
        }
    }

    #[test]
    fn host_input_tampers_fail_both_replay_paths_after_a_miss_prefix() {
        for (tamper, edit, index) in host_input_tampers() {
            let (w, at) = watched(with_brief());
            let stored = &w.eng.store().read_all().unwrap();
            let layout: Vec<&str> = stored[at - 3..].iter().map(|e| e.kind.as_str()).collect();
            let steps = ["step-taken", "case-closed"];
            let want = [&MISS[1..], &["check-observed"; 2], &steps[..], &steps[..]].concat();
            assert_eq!(layout, want);
            let batch_id = stored[at].batch_id.clone();
            for err in w.fails(at_host_input(edit, at)) {
                assert_eq!(
                    err,
                    ReplayError::RestageMismatch {
                        batch_id: batch_id.clone(),
                        index
                    },
                    "{tamper}"
                );
            }
        }
    }

    #[test]
    fn without_a_miss_prefix_the_per_fact_verifier_accepts_a_cascade_moved_ahead_of_its_host_input()
    {
        let (bare, at) = watched(world(&[], 2));
        let (_, moved, _) = host_input_tampers()[0];
        bare.accepts(at_host_input(moved, at));
    }

    type Row = (&'static str, fn(&mut World), fn(&mut World), &'static str);

    fn nothing(_: &mut World) {}

    fn tick_once(w: &mut World) {
        w.answer("Tick").unwrap();
    }

    fn watchers(w: &mut World) {
        let watch = ProtocolName::new("watch").unwrap();
        for _ in 0..2 {
            w.eng.open_case(&watch, data("head", "h")).unwrap();
        }
    }

    fn tick_to_the_bound(w: &mut World) {
        tick_once(w);
        w.answer("Tick").unwrap_err();
    }

    fn lead_resolves(w: &mut World, tag: &str, (key, note): (&str, &str)) {
        let answer = data("_tag", tag)
            .into_iter()
            .chain(data(key, note))
            .collect::<DataMap>();
        let admitted = w
            .eng
            .admit_answer(&w.case, &w.lead, State, &answer)
            .unwrap();
        w.eng.submit_answer(&w.lead, admitted).unwrap();
    }

    fn lead_holds(w: &mut World) {
        lead_resolves(w, "Hold", ("rationale", "stuck"));
    }

    fn lead_aborts(w: &mut World) {
        lead_resolves(w, "Abort", ("reason", "stop"));
    }

    fn observe(w: &mut World) {
        let ready = CheckId::new("world.ready").unwrap();
        let args = data("head", "h");
        w.eng
            .observe_check(&ready, &args, CheckOutcome::Passed, None)
            .unwrap();
    }

    fn record_input(w: &mut World) {
        let point = ExtensionPoint::parse("input:guild.config-check").unwrap();
        let digest = InputDigest::from_call(&json!({"kind": "guild.config-check"}), None).unwrap();
        let errors = NamespacedName::new("guild.config-errors").unwrap();
        let extensions = BTreeMap::from([(errors, json!([]))]);
        let step = StepIndex::new(7).unwrap();
        let seen = ExtensionObservation::new(step, point, digest, extensions).unwrap();
        w.eng.record_extension_observation(seen, None).unwrap();
    }

    fn open(w: &mut World) {
        let work = ProtocolName::new("work").unwrap();
        w.eng.open_case(&work, data("head", "w")).unwrap();
    }

    fn end(w: &mut World) {
        w.answer("End").unwrap();
    }

    fn past_the_bound(w: &mut World) {
        w.answer("Tick").unwrap_err();
    }

    fn quiet(w: &mut World) {
        w.send("quiet");
    }

    fn cancel(w: &mut World) {
        w.eng.cancel_case(&w.case, String::from("stop")).unwrap();
    }

    fn bind_lead(w: &mut World) {
        let lead = RoleName::new("lead").unwrap();
        w.eng.bind_seat(lead, SeatKey::All).unwrap();
    }

    fn close_lead(w: &mut World) {
        w.eng.close_seat(&w.lead).unwrap();
    }

    fn writer_away(w: &mut World) {
        let writer = RoleName::new("writer").unwrap();
        let away = RoleAvailability::Away;
        w.eng.set_role_availability(writer, away, None).unwrap();
    }

    fn open_vet(w: &mut World) {
        let vet = ProtocolName::new("vet").unwrap();
        w.eng.open_case(&vet, data("head", "ok")).unwrap();
    }

    fn vet_answers(w: &mut World) {
        let vet = ProtocolName::new("vet").unwrap();
        let found = (w.eng.snapshots().into_iter()).find(|(_, snap)| snap.protocol() == &vet);
        let (case, _) = found.unwrap();
        let admitted = w
            .eng
            .admit_answer(&case, &w.writer, State, &data("_tag", "End"))
            .unwrap();
        w.eng.submit_answer(&w.writer, admitted).unwrap();
    }

    fn rows() -> [Row; 13] {
        [
            ("open_case", nothing, open, "case-opened"),
            ("observe_check", watchers, observe, "check-observed"),
            ("state answer", nothing, end, "answer-recorded"),
            ("computed answer", open_vet, vet_answers, "check-observed"),
            (
                "bound answer",
                tick_to_the_bound,
                lead_holds,
                "answer-recorded",
            ),
            (
                "bound abort",
                tick_to_the_bound,
                lead_aborts,
                "answer-recorded",
            ),
            ("send_message", nothing, quiet, "message-recorded"),
            ("cancel_case", nothing, cancel, "case-cancelled"),
            ("bind_seat", nothing, bind_lead, "seat-bound"),
            ("close_seat", nothing, close_lead, "seat-closed"),
            (
                "set_role_availability",
                nothing,
                writer_away,
                "role-availability-changed",
            ),
            (
                "record_extension_observation",
                nothing,
                record_input,
                "extension-observed",
            ),
            (
                "check_step_bound",
                tick_once,
                past_the_bound,
                "bound-limit-reached",
            ),
        ]
    }

    #[test]
    fn every_writer_reopens_with_a_miss_prefix_on_both_paths() {
        for (name, setup, write, first) in rows() {
            let mut w = with_brief();
            setup(&mut w);
            w.eng.clock_mut().set(TimestampMs::new(1101));
            write(&mut w);
            let stored = &w.eng.store().read_all().unwrap();
            let batch = &stored.last().unwrap().batch_id;
            let tail: Vec<&str> = (stored.iter())
                .filter(|e| &e.batch_id == batch)
                .map(|e| e.kind.as_str())
                .collect();
            assert_eq!(tail[..3], MISS[1..], "{name}");
            assert_eq!(tail[3], first, "{name}");
            w.replays();
        }
    }

    const COPIED: [&str; 6] = [
        "case-opened",
        "seat-bound",
        "seat-closed",
        "role-availability-changed",
        "extension-observed",
        "bound-limit-reached",
    ];

    type Forge = (&'static str, fn(&mut StoredProvenance));

    const FORGED: [Forge; 3] = [
        ("method", |p| p.method = String::from("forged")),
        ("source", |p| p.source = String::from("forged")),
        ("ref", |p| p.r#ref = Some(String::from("forged"))),
    ];

    fn forged_copied_input((name, setup, write, first): Row, (field, forge): Forge) {
        let mut w = with_brief();
        setup(&mut w);
        w.eng.clock_mut().set(TimestampMs::new(1101));
        write(&mut w);
        let stored = &w.eng.store().read_all().unwrap();
        let batch = &stored.last().unwrap().batch_id;
        let at = (stored.iter().position(|e| &e.batch_id == batch)).unwrap();
        let at = at.saturating_add(3);
        assert_eq!(stored[at].kind, first, "{name}");
        let edit = |e: &mut Vec<StoredEntry>| forge(&mut e[at].provenance);
        if (first, field) == ("extension-observed", "ref") {
            w.accepts(edit);
        } else {
            assert_restaged(w.fails(edit));
        }
    }

    #[test]
    fn a_copied_host_input_keeps_only_the_provenance_its_caller_supplies_on_both_paths() {
        let copied = rows().into_iter().filter(|row| COPIED.contains(&row.3));
        for (row, forge) in copied.flat_map(|row| FORGED.map(|forge| (row, forge))) {
            forged_copied_input(row, forge);
        }
    }

    const OPENED: [&str; 4] = ["clock-advanced", "ack-missed", "case-opened", "step-taken"];

    fn strings(pairs: &[(&str, &str)]) -> DataMap {
        pairs.iter().flat_map(|(k, v)| data(k, v)).collect()
    }

    #[test]
    fn open_miss_fills_data_map_from_message() {
        let mut w = world(&[], 2);
        let late = w.message("late");
        let miss = w.tick(1101);
        assert_eq!(kinds(&miss), OPENED);
        let first = Attempt::FIRST;
        assert_eq!(
            miss[1].fact(),
            &Fact::AckMissed {
                case_id: w.case.clone(),
                message: late.clone(),
                attempt: first,
                action: MissActionKind::Open,
            }
        );
        let Fact::CaseOpened {
            case_id,
            protocol,
            parent,
            for_role,
            scope,
            links_bounds,
            tracks_delivery,
            send_origin,
            blind_case_bound,
            origin,
            data,
        } = miss[2].fact()
        else {
            panic!("a miss opens a case");
        };
        let fields = [
            ("message", late.as_str()),
            ("kind", "late"),
            ("toRole", "lead"),
            ("case", w.case.as_str()),
            ("note", "late"),
        ];
        assert_eq!(data, &strings(&fields));
        let cause = OpenOrigin::AckMissed {
            message: late,
            attempt: first,
        };
        assert_eq!((protocol.as_str(), origin), ("esc", &cause));
        assert_eq!(for_role.as_ref().map(RoleName::as_str), Some("lead"));
        assert_eq!((parent, scope), (&Some(w.case.clone()), &None));
        let markers = [links_bounds, tracks_delivery, send_origin, blind_case_bound];
        assert_eq!(markers, [&false, &true, &true, &true]);
        let state = w.eng.snapshot(case_id).unwrap().state().clone();
        assert_eq!(state.as_str(), "triaged");
        silent_after(w.replays());
    }

    #[test]
    fn miss_opened_case_links_bounds_as_its_protocol_does() {
        let mut w = world(&[], 2);
        w.message("twice");
        w.tick(1101);
        let second = w.tick(2102);
        let Fact::CaseOpened { links_bounds, .. } = second[2].fact() else {
            panic!("the second miss opens a case");
        };
        assert!(*links_bounds);
        w.replays();
    }

    #[test]
    fn policy_open_then_open_and_terminal_redeliver_live_and_replay() {
        let mut w = world(&[], 2);
        let twice = w.message("twice");
        assert_eq!(kinds(&w.tick(1100)), ["clock-advanced"]);
        let first = w.tick(1101);
        assert_eq!(kinds(&first), OPENED);
        assert_eq!(kinds(&w.tick(2101)), ["clock-advanced"]);
        let second = w.tick(2102);
        assert_eq!(kinds(&second), &OPENED[..3]);
        let opened = |batch: &[Entry], want: (u32, &str)| {
            let Fact::AckMissed { attempt, .. } = batch[1].fact() else {
                panic!("a miss comes first");
            };
            let Fact::CaseOpened { protocol, .. } = batch[2].fact() else {
                panic!("a miss opens a case");
            };
            assert_eq!((attempt.get(), protocol.as_str()), want);
        };
        opened(&first, (1, "esc"));
        opened(&second, (2, "linked"));
        assert_eq!(kinds(&w.tick(1_000_000)), ["clock-advanced"]);
        assert_eq!(kinds(&w.read(&twice).unwrap()), ["message-read"]);
        silent_after(w.replays());
        terminal_redeliver_stays_readable_then_silence_live_and_replay();
    }

    #[test]
    fn miss_cascade_moved_ahead_of_host_input_fails_both_replay_paths() {
        let mut w = world(&[], 2);
        w.message("late");
        w.eng.clock_mut().set(TimestampMs::new(1101));
        writer_away(&mut w);
        let stored = &w.eng.store().read_all().unwrap();
        let n = stored.len() - 4;
        let tail: Vec<&str> = stored[n..].iter().map(|e| e.kind.as_str()).collect();
        let host = "role-availability-changed";
        assert_eq!(tail, ["ack-missed", "case-opened", host, "step-taken"]);
        w.replays();
        for err in w.fails(|e| e.swap(n + 2, n + 3)) {
            assert!(
                matches!(&err, ReplayError::UnjustifiedAckFact { kind, .. } if kind == "step-taken"),
                "{err:?}"
            );
        }
    }

    type EditAt = fn(&mut Vec<StoredEntry>, usize);

    #[test]
    fn tampered_miss_open_fails_both_replay_paths() {
        let mut w = world(&[], 2);
        w.message("late");
        w.tick(1101);
        let opened = w.eng.store().read_all().unwrap().len() - 2;
        let edits: [EditAt; 4] = [
            |e, at| drop(e.remove(at)),
            |e, at| reshape(&mut e[at], |p| p["data"]["note"] = json!("other")),
            |e, at| reshape(&mut e[at], |p| p["for_role"] = json!("writer")),
            |e, at| reshape(&mut e[at], |p| p["origin"]["attempt"] = json!(2)),
        ];
        for edit in edits {
            for err in w.fails(|e| edit(e, opened)) {
                assert!(
                    matches!(err, ReplayError::MissingMissEffect { .. }),
                    "{err:?}"
                );
            }
        }
    }

    #[test]
    fn ack_on_closed_case_misses_when_unpaid() {
        let mut w = world(&[], 2);
        let late = recorded(&w.answer("Late").unwrap());
        assert_eq!(w.eng.snapshot(&w.case).unwrap().phase().as_str(), "closed");
        let miss = w.tick(1101);
        assert_eq!(kinds(&miss), OPENED);
        assert!(matches!(
            miss[2].fact(),
            Fact::CaseOpened { parent, origin: OpenOrigin::AckMissed { message, .. }, .. }
                if message == &late && parent.as_ref() == Some(&w.case)
        ));
        let lead = RoleName::new("lead").unwrap();
        let bound = w.eng.bind_seat(lead, SeatKey::All).unwrap();
        assert_eq!(kinds(&bound.entries), ["seat-bound"], "the debt ended");
        silent_after(w.replays());
        let mut paid = world(&[], 2);
        let late = recorded(&paid.answer("Late").unwrap());
        paid.eng.clock_mut().set(TimestampMs::new(1099));
        assert_eq!(kinds(&paid.read(&late).unwrap()), ["message-read"]);
        silent_after(paid.replays());
    }

    #[test]
    fn a_miss_on_an_ended_case_opens_under_its_nearest_open_ancestor() {
        let nested = spec_with(|raw| raw["protocols"]["listen"]["children"] = json!(["work"]));
        let mut w = world_with(&[], 2, nested);
        let listen = ProtocolName::new("listen").unwrap();
        let root = w.eng.open_case(&listen, data("head", "l")).unwrap().case_id;
        let req = OpenCaseRequest {
            protocol: ProtocolName::new("work").unwrap(),
            parent: Some(root.clone()),
            for_role: None,
            scope: None,
            data: data("head", "k"),
        };
        w.case = w.eng.open_case_with(req).unwrap().case_id;
        w.answer("Late").unwrap();
        let miss = w.tick(1101);
        let Fact::CaseOpened {
            case_id, parent, ..
        } = miss[2].fact()
        else {
            panic!("the miss opens a case");
        };
        assert_eq!(parent.as_ref(), Some(&root));
        w.eng.cancel_case(&root, String::from("done")).unwrap();
        let phase = w.eng.snapshot(case_id).unwrap().phase();
        assert_eq!(phase.as_str(), "cancelled");
        w.replays();
    }

    #[test]
    fn open_case_after_a_miss_open_prefix_replays_with_the_cascade_child() {
        let mut w = world(&[], 2);
        w.message("late");
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let auto = ProtocolName::new("auto").unwrap();
        let opened = w.eng.open_case(&auto, data("head", "a")).unwrap();
        let want = [
            "ack-missed",
            "case-opened",
            "case-opened",
            "step-taken",
            "step-taken",
            "case-opened",
        ];
        assert_eq!(kinds(&opened.entries), want);
        let ids: Vec<&str> = (opened.entries.iter())
            .filter_map(|e| e.fact().case_id())
            .map(CaseId::as_str)
            .collect();
        assert_eq!(opened.case_id.as_str(), "c-000003");
        let unique = ["c-000001", "c-000002", "c-000003", "c-000002", "c-000003"];
        assert_eq!(ids, [&unique[..], &["c-000004"]].concat());
        w.replays();
    }

    fn refused(w: &mut World, code: &str, write: impl FnOnce(&mut World) -> EngineError) {
        let stored = w.eng.store().read_all().unwrap().len();
        assert_eq!(write(w).code(), code);
        assert_eq!(
            w.eng.store().read_all().unwrap().len(),
            stored,
            "{code} appends nothing"
        );
    }

    fn lead_ack(w: &mut World, message: &FactId) -> Result<Vec<Entry>, EngineError> {
        let lead = w.lead.clone();
        w.ack(&lead, message, "Understood")
    }

    #[test]
    fn ack_debt_on_closed_case_is_payable() {
        let (mut w, ask, _) = closed_world("Ask");
        assert_eq!(w.eng.snapshot(&w.case).unwrap().phase().as_str(), "closed");
        let owed = w.eng.debts(&w.case);
        let subject = DebtSubject::Message(ask.clone());
        let shown = owed
            .iter()
            .map(|d| (d.subject(), d.role().as_str(), d.shape().as_str()));
        assert_eq!(shown.collect::<Vec<_>>(), [(&subject, "lead", "ack")]);
        assert_eq!(w.eng.seat_debts(&w.lead), owed);
        let tags = answer_instructions(w.eng.cases_spec(), &owed[0]).variants;
        assert_eq!(tags, ["Cannot", "Understood", "WillDo"]);
        assert_eq!(w.replay_only(w.eng.store()).unwrap().debts(&w.case), owed);
        let admitted = w.admit(&w.lead, subject, "WillDo").unwrap();
        let rehearsed = w.eng.rehearse_answer(&w.lead, admitted.clone()).unwrap();
        assert_eq!(kinds(&rehearsed), ["message-acked"]);
        assert_eq!(w.eng.debts(&w.case), owed, "a rehearsal pays nothing");
        let paid = w.eng.submit_answer(&w.lead, admitted).unwrap();
        let acked = Fact::MessageAcked {
            case_id: w.case.clone(),
            message: ask.clone(),
            seat_id: w.lead.clone(),
            role: RoleName::new("lead").unwrap(),
            payload: data("_tag", "WillDo"),
        };
        assert_eq!(paid.iter().map(Entry::fact).collect::<Vec<_>>(), [&acked]);
        assert_eq!(w.eng.debts(&w.case), Vec::new());
        refused(&mut w, "DEBT_NOT_OPEN", |w| lead_ack(w, &ask).unwrap_err());
        silent_after(w.replays());
    }

    #[test]
    fn closed_case_rejects_state_answer_message_and_cancel_while_accepting_ack_and_read() {
        let (mut w, ask, _) = closed_world("Ask");
        let writer = w.writer.clone();
        let end = data("_tag", "End");
        refused(&mut w, "CASE_NOT_OPEN", |w| {
            let admitted = w.eng.admit_answer(&w.case, &writer, State, &end);
            admitted.unwrap_err()
        });
        refused(&mut w, "CASE_NOT_OPEN", |w| {
            w.eng.send_message(w.request("quiet")).unwrap_err()
        });
        refused(&mut w, "INVALID_CANCEL", |w| {
            w.eng
                .cancel_case(&w.case, String::from("stop"))
                .unwrap_err()
        });
        assert_eq!(kinds(&w.read(&ask).unwrap()), ["message-read"]);
        assert_eq!(
            w.eng.debts(&w.case).len(),
            1,
            "a read does not pay an answer ack"
        );
        assert_eq!(kinds(&lead_ack(&mut w, &ask).unwrap()), ["message-acked"]);
        silent_after(w.replays());
    }

    #[test]
    fn wrong_role_invalid_ack_payload_returns_invalid_answer_shape_before_wrong_role() {
        let mut w = world(&[false], 3);
        let subject = DebtSubject::Message(w.message("ask"));
        let (writer, lead) = (w.writer.clone(), w.lead.clone());
        let code = |w: &World, seat: &SeatId, tag: &str| {
            w.admit(seat, subject.clone(), tag).unwrap_err().code()
        };
        assert_eq!(code(&w, &writer, "Nope"), "INVALID_ANSWER_SHAPE");
        assert_eq!(code(&w, &writer, "Understood"), "WRONG_ROLE");
        assert_eq!(code(&w, &lead, "Cannot"), "INVALID_ANSWER_SHAPE");
        let admitted = w.admit(&lead, subject.clone(), "Understood").unwrap();
        refused(&mut w, "WRONG_ROLE", |w| {
            w.eng.submit_answer(&writer, admitted.clone()).unwrap_err()
        });
        refused(&mut w, "MESSAGE_NOT_DELIVERED", |w| {
            w.eng.submit_answer(&lead, admitted).unwrap_err()
        });
        w.replays();
    }

    #[test]
    fn ack_refusals_follow_the_t5a_order_and_append_nothing() {
        let mut w = world(&[], 2);
        let ask = w.message("ask");
        let (lead, writer, case) = (w.lead.clone(), w.writer.clone(), w.case.clone());
        let role = RoleName::new("lead").unwrap();
        let work = ProtocolName::new("work").unwrap();
        let other = w.eng.open_case(&work, data("head", "x")).unwrap().case_id;
        let outsider = SeatKey::Case { case_id: other };
        let guest = RoleName::new("guest").unwrap();
        let outsider = w.eng.bind_seat(guest, outsider).unwrap().seat_id;
        let (no_case, no_seat) = (CaseId::new("c-999999").unwrap(), SeatId::from_counter(99));
        let no_message = FactId::new("f-999999").unwrap();
        let rows = [
            ("UNKNOWN_CASE", (&no_case, &lead, &ask)),
            ("UNKNOWN_SEAT", (&case, &no_seat, &ask)),
            ("SEAT_NOT_ELIGIBLE", (&case, &outsider, &ask)),
            ("DEBT_NOT_OPEN", (&case, &lead, &no_message)),
            ("INVALID_ANSWER_SHAPE", (&case, &writer, &ask)),
        ];
        for (code, (case, seat, message)) in rows {
            let subject = DebtSubject::Message(message.clone());
            let nope = data("_tag", "Nope");
            let err = w.eng.admit_answer(case, seat, subject, &nope).unwrap_err();
            assert_eq!(err.code(), code);
        }
        let admitted = w
            .admit(&lead, DebtSubject::Message(ask.clone()), "WillDo")
            .unwrap();
        w.eng.close_seat(&lead).unwrap();
        refused(&mut w, "SEAT_CLOSED", |w| {
            w.eng.submit_answer(&lead, admitted).unwrap_err()
        });
        let seat = w.eng.bind_seat(role, SeatKey::All).unwrap().seat_id;
        assert_eq!(
            kinds(&w.ack(&seat, &ask, "WillDo").unwrap()),
            ["message-acked"]
        );
        refused(&mut w, "DEBT_NOT_OPEN", |w| {
            w.ack(&seat, &ask, "WillDo").unwrap_err()
        });
        w.replays();
    }

    #[test]
    fn a_withheld_seat_owes_no_receipt_and_a_delivered_seat_of_its_role_does() {
        let mut w = world(&[false, true], 3);
        let ask = w.message("ask");
        let (withheld, delivered) = (w.lead.clone(), SeatId::from_counter(3));
        let owes = |debts: Vec<OpenDebt>| {
            let receipt = DebtSubject::Message(ask.clone());
            debts.iter().any(|d| d.subject() == &receipt)
        };
        assert!(!owes(w.eng.seat_debts(&withheld)));
        assert!(owes(w.eng.seat_debts(&delivered)));
        assert!(owes(w.eng.debts(&w.case)), "the case still owes it");
        assert!(!owes(w.replays().seat_debts(&withheld)));
        refused(&mut w, "MESSAGE_NOT_DELIVERED", |w| {
            w.ack(&withheld, &ask, "WillDo").unwrap_err()
        });
        assert_eq!(
            kinds(&w.ack(&delivered, &ask, "WillDo").unwrap()),
            ["message-acked"]
        );
        w.replays();
    }

    #[test]
    fn withheld_attempt1_redelivered_and_acked_in_same_batch() {
        let mut w = world(&[false], 3);
        let ask = w.message("ask");
        refused(&mut w, "MESSAGE_NOT_DELIVERED", |w| {
            lead_ack(w, &ask).unwrap_err()
        });
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let acked = lead_ack(&mut w, &ask).unwrap();
        let want = [&MISS[1..], &MISS[2..], &["message-acked"]].concat();
        assert_eq!(kinds(&acked), want);
        assert!(matches!(acked[2].fact(), Fact::MessageDelivered(d) if d.attempt().get() == 2));
        silent_after(w.replays());
        let mut held = world(&[false, true, false], 3);
        let ask = held.message("ask");
        held.eng.clock_mut().set(TimestampMs::new(1101));
        refused(&mut held, "MESSAGE_NOT_DELIVERED", |w| {
            lead_ack(w, &ask).unwrap_err()
        });
        held.replays();
    }

    #[test]
    fn tampered_message_acked_role_fails_replay() {
        let mut w = world(&[], 2);
        let ask = w.message("ask");
        lead_ack(&mut w, &ask).unwrap();
        let acked = w.eng.store().read_all().unwrap().len() - 1;
        let batch_id = w.eng.store().read_all().unwrap()[acked].batch_id.clone();
        for err in w.fails(|e| reshape(&mut e[acked], |p| p["role"] = json!("writer"))) {
            assert_eq!(
                err,
                ReplayError::RestageMismatch {
                    batch_id: batch_id.clone(),
                    index: 0
                }
            );
        }
    }

    #[test]
    fn receipt_at_deadline_boundary_live_and_replay_answer() {
        let miss = [
            "ack-missed",
            "extension-observed",
            "message-delivered",
            "message-acked",
        ];
        for (when, want) in [(1099, &miss[3..]), (1100, &miss[3..]), (1101, &miss[..])] {
            let mut w = world(&[], 2);
            let ask = w.message("ask");
            w.eng.clock_mut().set(TimestampMs::new(when));
            assert_eq!(
                kinds(&lead_ack(&mut w, &ask).unwrap()),
                want,
                "ack at {when}"
            );
            silent_after(w.replays());
        }
    }

    #[test]
    fn late_seat_handoff_on_a_closed_case_delivers_and_pays_the_ack() {
        let mut w = world(&[], 2);
        let ask = recorded(&w.answer("Ask").unwrap());
        let old = w.lead.clone();
        w.eng.close_seat(&old).unwrap();
        refused(&mut w, "SEAT_CLOSED", |w| {
            w.ack(&old, &ask, "Understood").unwrap_err()
        });
        let lead = RoleName::new("lead").unwrap();
        let bound = w.eng.bind_seat(lead.clone(), SeatKey::All).unwrap();
        assert_eq!(
            kinds(&bound.entries),
            ["seat-bound", "extension-observed", "message-delivered"]
        );
        assert_eq!(
            kinds(&w.ack(&bound.seat_id, &ask, "WillDo").unwrap()),
            ["message-acked"]
        );
        let after = w.eng.bind_seat(lead, SeatKey::All).unwrap();
        assert_eq!(
            kinds(&after.entries),
            ["seat-bound"],
            "a paid ack is not delivered again"
        );
        silent_after(w.replays());
    }

    #[test]
    fn an_ack_pays_only_its_message_never_a_state_debt() {
        let mut w = world(&[], 2);
        tick_to_the_bound(&mut w);
        let ask = w.message("ask");
        let owed = w.eng.debts(&w.case);
        let subjects: Vec<&DebtSubject> = owed.iter().map(OpenDebt::subject).collect();
        assert_eq!(subjects, [&State, &DebtSubject::Message(ask.clone())]);
        let lead = w.lead.clone();
        let hold = strings(&[("_tag", "Hold"), ("rationale", "stuck")]);
        let wrong = |w: &World, subject, payload| {
            w.eng
                .admit_answer(&w.case, &lead, subject, payload)
                .unwrap_err()
                .code()
        };
        assert_eq!(
            wrong(&w, DebtSubject::Message(ask.clone()), &hold),
            "INVALID_ANSWER_SHAPE"
        );
        assert_eq!(
            wrong(&w, State, &data("_tag", "Understood")),
            "INVALID_ANSWER_SHAPE"
        );
        assert_eq!(kinds(&lead_ack(&mut w, &ask).unwrap()), ["message-acked"]);
        assert_eq!(w.eng.debts(&w.case), owed[..1], "the bound is still owed");
        lead_holds(&mut w);
        let rest = w.eng.debts(&w.case);
        assert!(rest.iter().all(|debt| debt.subject() == &State));
        w.replays();
    }

    #[test]
    fn an_ack_racing_a_due_open_miss_replays_and_is_refused_once_the_ack_is_exhausted() {
        let mut w = world(&[], 2);
        let urgent = w.message("urgent");
        w.eng.clock_mut().set(TimestampMs::new(1101));
        let acked = lead_ack(&mut w, &urgent).unwrap();
        let want = ["ack-missed", "case-opened", "message-acked", "step-taken"];
        assert_eq!(kinds(&acked), want);
        w.replays();
        let mut late = world(&[], 2);
        let urgent = late.message("urgent");
        late.tick(1101);
        late.eng.clock_mut().set(TimestampMs::new(2101));
        let lead = late.lead.clone();
        let subject = DebtSubject::Message(urgent.clone());
        let admitted =
            late.eng
                .admit_answer(&late.case, &lead, subject, &data("_tag", "Understood"));
        late.eng.clock_mut().set(TimestampMs::new(2102));
        refused(&mut late, "DEBT_NOT_OPEN", |w| {
            w.eng.submit_answer(&lead, admitted.unwrap()).unwrap_err()
        });
        assert_eq!(
            kinds(&late.tick(2102)),
            OPENED[..].iter().copied().chain([]).collect::<Vec<_>>()
        );
        refused(&mut late, "DEBT_NOT_OPEN", |w| {
            lead_ack(w, &urgent).unwrap_err()
        });
        silent_after(late.replays());
    }

    #[test]
    fn a_declared_schema_is_an_ack_shape_beside_the_built_in_one() {
        let mut w = world(&[], 2);
        let tally = w.message("tally");
        let lead = w.lead.clone();
        let shapes: Vec<_> = (w.eng.seat_debts(&lead).iter())
            .map(|d| d.shape().as_str().to_owned())
            .collect();
        assert_eq!(shapes, ["cmd"]);
        refused(&mut w, "INVALID_ANSWER_SHAPE", |w| {
            w.ack(&lead, &tally, "Understood").unwrap_err()
        });
        assert_eq!(
            kinds(&w.ack(&lead, &tally, "End").unwrap()),
            ["message-acked"]
        );
        w.replays();
    }
}
