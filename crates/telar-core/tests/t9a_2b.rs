#[cfg(test)]
mod tests {
    include!("common/mod.rs");

    use serde_json::json;
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, VecDeque};
    use std::rc::Rc;
    use telar_core::case::{
        CheckOutcome, Engine, EngineError, ReplayError, SendMessageRequest, replay_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, EvaluatorId, FactId, InstallationSpec, MessageKindName,
        NamespacedName, NonEmptyString, ProtocolName, RoleName, ValidatorRegistry,
        parse_exact_json,
    };
    use telar_core::seat::{SeatBinding, SeatId};
    use telar_core::trail::Fact;
    use telar_core::world::{
        CheckEvaluator, Evaluation, EvaluatorError, GateError, ManualClock, SendGate, SendInput,
        SendVerdict,
    };

    fn spec() -> InstallationSpec {
        let field = json!({"schema": {"kind": "ref", "schema": "str"}});
        let cmd =
            json!({"kind": "answer", "roles": ["writer"], "shape": "cmd", "variants": ["End"]});
        let emit = json!({"kind": "emit-message", "messageKind": "quiet", "toRole": "lead", "payloadMap": {"text": {"$literal": "hi"}}});
        let check =
            |name| json!({"kind": "check", "check": name, "args": {"head": {"$field": "head"}}});
        let raw = json!({
            "format": "telar.spec/1", "name": "t9a-2b", "governedBy": "ops", "hooks": {"send": "guild.send"},
            "schemas": {"str": {"kind": "string", "nonEmpty": true},
                "note": {"kind": "struct", "fields": {"text": field}}, "node": {"kind": "struct", "fields": {"head": field}},
                "cmd": {"kind": "union", "tag": "_tag", "variants": {"End": {"kind": "struct", "fields": {}}}}},
            "classes": {"ops": {"authorizedRoles": ["writer"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "writer": {"view": "all"}},
            "checks": {"world.ready": {"input": "node"}, "guild.probe": {"input": "node", "evaluator": "guild.probe"}},
            "actions": {},
            "messages": {"quiet": {"payload": "note", "template": "{{text}}", "ack": {"kind": "none"}}},
            "root": "work",
            "protocols": {
                "work": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "node", "children": [], "steps": [
                    {"name": "end", "from": "open", "to": "done", "needs": [cmd], "then": [emit]}]},
                "listen": {"states": ["waiting", "done"], "start": "waiting", "final": ["done"], "data": "node", "children": [], "steps": [
                    {"name": "go", "from": "waiting", "to": "done", "needs": [check("world.ready"), check("guild.probe")], "then": []}]}},
            "roster": {"seating": {}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&raw.to_string()).unwrap()
    }

    struct Gate(Rc<RefCell<VecDeque<bool>>>);

    impl SendGate for Gate {
        fn decide(&mut self, _: &SendInput) -> Result<SendVerdict, GateError> {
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
        fn evaluate(&mut self, _: &EvaluatorId, _: &DataMap) -> Result<Evaluation, EvaluatorError> {
            self.0.set(self.0.get().saturating_add(1));
            Ok(Evaluation::fail(None))
        }
    }

    type Eng = Engine<TestStore, ManualClock>;

    struct World {
        eng: Eng,
        plugin: Rc<Cell<usize>>,
        case: CaseId,
        lead: SeatId,
        writer: SeatId,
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
        let plugin = Rc::new(Cell::new(0));
        let gate = Gate(Rc::new(RefCell::new(verdicts.iter().copied().collect())));
        let hooks: Seams = (Box::new(Plugin(Rc::clone(&plugin))), Some(Box::new(gate)));
        let (store, validators) = (TestStore::default(), ValidatorRegistry::new());
        let mut eng = Engine::new(spec(), store, at(100), validators, hooks).unwrap();
        let case = eng
            .open_case(&ProtocolName::new("work").unwrap(), data("head", "w"))
            .unwrap()
            .case_id;
        let mut bound = ["writer", "lead"].into_iter().take(seats).map(|role| {
            let role = RoleName::new(role).unwrap();
            eng.bind_seat(role, SeatBinding::All).unwrap().seat_id
        });
        let writer = bound.next().unwrap();
        let lead = bound.next().unwrap_or_else(|| SeatId::from_counter(2));
        drop(bound);
        World {
            eng,
            plugin,
            case,
            lead,
            writer,
        }
    }

    impl World {
        fn tick(&mut self, ms: i64) -> Vec<Entry> {
            self.eng.clock_mut().set(TimestampMs::new(ms));
            self.eng.advance_clock().unwrap()
        }

        fn send(&mut self, kind: &str) -> Vec<Entry> {
            let req = SendMessageRequest {
                case_id: self.case.clone(),
                seat_id: self.writer.clone(),
                to_role: RoleName::new("lead").unwrap(),
                message_kind: MessageKindName::new(kind).unwrap(),
                payload: data("text", "hi"),
            };
            self.eng.send_message(req).unwrap()
        }

        fn message(&mut self, kind: &str) -> FactId {
            recorded(&self.send(kind))
        }

        fn read(&mut self, message: &FactId) -> Result<Vec<Entry>, EngineError> {
            self.eng.record_read(&self.case, &self.lead, message)
        }

        fn answer(&mut self, tag: &str) -> Result<Vec<Entry>, EngineError> {
            let admitted = self
                .eng
                .admit_answer(&self.case, &self.writer, &data("_tag", tag))?;
            self.eng.submit_answer(&self.writer, admitted)
        }

        fn replay_only(&self, store: &TestStore) -> Result<(), ReplayError> {
            let mut plugin = Plugin(Rc::clone(&self.plugin));
            replay_from_store_with(store, &ValidatorRegistry::new(), &mut plugin).map(|_| ())
        }

        fn reopen(&self, store: &TestStore) -> Result<Eng, EngineError> {
            let plugin: Box<dyn CheckEvaluator> = Box::new(Plugin(Rc::clone(&self.plugin)));
            let gate = |_: Option<&NamespacedName>| {
                let deny: Box<dyn SendGate> =
                    Box::new(Gate(Rc::new(RefCell::new([false; 8].into()))));
                Ok(Some(deny))
            };
            let (artifacts, entries) = (store.artifacts.clone(), store.entries.clone());
            let stored = TestStore { artifacts, entries };
            Engine::open_existing(stored, at(100), ValidatorRegistry::new(), (plugin, gate))
        }

        fn replays(&self) -> Eng {
            let calls = self.plugin.get();
            self.replay_only(self.eng.store()).unwrap();
            let reopened = self.reopen(self.eng.store()).unwrap();
            assert_eq!(reopened.snapshots(), self.eng.snapshots());
            assert_eq!(self.plugin.get(), calls, "replay runs no plugin");
            reopened
        }

        fn fails(&self, edit: impl FnOnce(&mut Vec<StoredEntry>)) -> [ReplayError; 2] {
            let live = self.eng.store();
            let mut store = TestStore {
                artifacts: live.artifacts.clone(),
                entries: live.entries.clone(),
            };
            edit(&mut store.entries);
            for (seq, entry) in (1_u64..).zip(store.entries.iter_mut()) {
                entry.seq = Some(seq);
            }
            let EngineError::Replay(reopened) = self.reopen(&store).map(drop).unwrap_err() else {
                panic!("expected a replay error");
            };
            [self.replay_only(&store).unwrap_err(), reopened]
        }
    }

    fn kinds(entries: &[Entry]) -> Vec<&'static str> {
        entries.iter().map(|e| e.fact().kind_str()).collect()
    }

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

    fn closed_world() -> (World, FactId) {
        let mut w = world(&[], 1);
        let quiet = recorded(&w.answer("End").unwrap());
        assert_eq!(w.eng.snapshot(&w.case).unwrap().phase().as_str(), "closed");
        let bound = w
            .eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatBinding::All)
            .unwrap();
        assert_eq!(bound.seat_id, w.lead);
        (w, quiet)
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
        let (mut late, undelivered) = closed_world();
        let mut held = world(&[false], 2);
        let withheld = held.message("quiet");
        let refused = |w: &mut World, message: &FactId, code: &str| {
            let stored = w.eng.store().entries.len();
            assert_eq!(w.read(message).unwrap_err().code(), code);
            assert_eq!(
                w.eng.store().entries.len(),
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
        let last = w.eng.store().entries.len() - 1;
        for err in w.fails(|e| e[last].payload = parse_exact_json(r#"{"at_ms":501}"#).unwrap()) {
            assert!(
                matches!(&err, ReplayError::UnjustifiedAckFact { kind, .. } if kind == "clock-advanced"),
                "{err:?}"
            );
        }
    }
}
