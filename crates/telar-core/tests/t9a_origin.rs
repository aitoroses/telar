#[cfg(test)]
mod tests {
    include!("common/mod.rs");
    include!("common/fixture.rs");

    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use telar_core::case::{Engine, SendMessageRequest, replay_from_store_with};
    use telar_core::protocol::{
        CaseId, ExactJson, MessageKindName, NamespacedName, RoleName, ValidatorRegistry,
    };
    use telar_core::seat::SeatId;
    use telar_core::trail::Fact;
    use telar_core::world::{
        CheckEvaluator, GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendVerdict,
    };

    type Seen = Rc<RefCell<Vec<Value>>>;

    struct Capture(Seen);

    impl SendGate for Capture {
        fn decide(&mut self, input: &SendInput) -> Result<SendVerdict, GateError> {
            let subject = input.to_hook_args()["subject"].clone();
            self.0.borrow_mut().push(subject);
            Ok(SendVerdict::Allow)
        }
    }

    fn reopen(store: TestStore, seen: &Seen) -> Engine<TestStore, ManualClock> {
        let live = Rc::clone(seen);
        let gate = move |_: Option<&NamespacedName>| {
            let gate: Box<dyn SendGate> = Box::new(Capture(live));
            Ok(Some(gate))
        };
        let evaluators: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        let clock = ManualClock::new(TimestampMs::new(2000));
        Engine::open_existing(store, clock, ValidatorRegistry::new(), (evaluators, gate)).unwrap()
    }

    fn opened_markers(store: &TestStore) -> Vec<(String, bool)> {
        let entries = store.entries.iter().filter(|e| e.kind == "case-opened");
        let marker = |e: &StoredEntry| {
            let ExactJson::Object(payload) = &e.payload else {
                panic!("a fact payload is an object");
            };
            let origin = payload.get("send_origin") == Some(&ExactJson::Bool(true));
            (e.case_id.clone().unwrap(), origin)
        };
        entries.map(marker).collect()
    }

    fn send_late(eng: &mut Engine<TestStore, ManualClock>) {
        let text = ExactJson::String(String::from("again"));
        eng.send_message(SendMessageRequest {
            case_id: CaseId::new("c-000001").unwrap(),
            seat_id: SeatId::new("s-000002").unwrap(),
            to_role: RoleName::new("lead").unwrap(),
            message_kind: MessageKindName::new("late").unwrap(),
            payload: BTreeMap::from([(String::from("text"), text)]),
        })
        .unwrap();
    }

    #[test]
    fn pre_origin_restaged_open_replays_on_historical_rule() {
        let raw = include_str!("fixtures/t9a-pre-origin-miss-open-trail.json");
        let none = &ValidatorRegistry::new();
        replay_from_store_with(&fixture_store(raw), none, &mut NoEvaluators).unwrap();
        let seen = Seen::default();
        let mut eng = reopen(fixture_store(raw), &seen);
        assert!(seen.borrow().is_empty());
        send_late(&mut eng);
        eng.clock_mut().set(TimestampMs::new(3001));
        let batch = eng.advance_clock().unwrap();
        let opened = batch
            .iter()
            .filter(|e| matches!(e.fact(), Fact::CaseOpened { .. }));
        assert_eq!(opened.count(), 1);
        let markers = [
            ("c-000001", false),
            ("c-000002", false),
            ("c-000003", false),
        ];
        let markers = markers.map(|(case, origin)| (case.to_owned(), origin));
        assert_eq!(opened_markers(eng.store()), markers);
        let origins: Vec<Value> = seen.borrow().iter().map(|s| s["origin"].clone()).collect();
        assert_eq!(
            origins,
            [Value::Null, json!({"_tag": "Step", "step": "triage"})]
        );
        replay_from_store_with(eng.store(), none, &mut NoEvaluators).unwrap();
        reopen(eng.store().clone(), &Seen::default());
    }

    #[test]
    fn unmarked_writer_trail_replays_and_appends_on_old_rules() {
        let raw = include_str!("fixtures/t9a-unmarked-writer-trail.json");
        let markers = opened_markers(&fixture_store(raw));
        assert!(markers.iter().all(|(_, origin)| !origin));
        let none = &ValidatorRegistry::new();
        replay_from_store_with(&fixture_store(raw), none, &mut NoEvaluators).unwrap();
        let seen = Seen::default();
        let mut eng = reopen(fixture_store(raw), &seen);
        send_late(&mut eng);
        let subjects = seen.borrow();
        assert_eq!(subjects.len(), 1);
        assert_eq!(subjects[0].get("origin"), None);
        replay_from_store_with(eng.store(), none, &mut NoEvaluators).unwrap();
        reopen(eng.store().clone(), &Seen::default());
    }
}
