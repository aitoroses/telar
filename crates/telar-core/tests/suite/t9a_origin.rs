#[cfg(test)]
mod tests {
    use crate::fixture::fixture_store;
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::StoredEntry;
    use telar_core::world::TimestampMs;

    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use telar_core::case::ReadScope;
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
        fn decide(
            &mut self,
            input: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            let subject = input.to_hook_args()["subject"].clone();
            self.0.borrow_mut().push(subject);
            Ok(SendVerdict::Allow)
        }
    }

    fn reopen(store: MemoryTrailStore, seen: &Seen) -> Engine<MemoryTrailStore, ManualClock> {
        let live = Rc::clone(seen);
        let gate = move |_: Option<&NamespacedName>| {
            let gate: Box<dyn SendGate> = Box::new(Capture(live));
            Ok(Some(gate))
        };
        let evaluators: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        let clock = ManualClock::new(TimestampMs::new(2000));
        Engine::open_existing(store, clock, ValidatorRegistry::new(), (evaluators, gate)).unwrap()
    }

    fn opened_markers(store: &MemoryTrailStore) -> Vec<(String, bool)> {
        let entries = store.entries().iter().filter(|e| e.kind == "case-opened");
        let marker = |e: &StoredEntry| {
            let ExactJson::Object(payload) = &e.payload else {
                panic!("a fact payload is an object");
            };
            let origin = payload.get("send_origin") == Some(&ExactJson::Bool(true));
            (e.case_id.clone().unwrap(), origin)
        };
        entries.map(marker).collect()
    }

    fn send_late(eng: &mut Engine<MemoryTrailStore, ManualClock>) {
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
        let raw = include_str!("../fixtures/t9a-pre-origin-miss-open-trail.json");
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
        let markers = [("c-000001", false), ("c-000002", false), ("c-000003", true)];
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
        let raw = include_str!("../fixtures/t9a-unmarked-writer-trail.json");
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

#[cfg(test)]
mod withheld {
    use crate::fixture::fixture_store;
    use telar_core::trail::MemoryTrailStore;

    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::slice;
    use telar_core::case::ReadScope;
    use telar_core::case::{
        DebtSubject, Engine, EngineError, OpenDebt, SendMessageRequest, replay_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, DataMap, ExactJson, FactId, InstallationSpec, MessageKindName, NamespacedName,
        NonEmptyString, ProtocolName, RoleName, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, Fact, StoredEntry, TrailStore};
    use telar_core::world::TimestampMs;
    use telar_core::world::{
        CheckEvaluator, GateError, ManualClock, NoEvaluators, SendGate, SendInput, SendVerdict,
    };

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    struct DenySeat(&'static str);

    const FIRST: &str = "s-000001";

    impl SendGate for DenySeat {
        fn decide(
            &mut self,
            input: &SendInput,
            _read: &ReadScope<'_>,
        ) -> Result<SendVerdict, GateError> {
            if input.seat.id.as_str() != self.0 {
                return Ok(SendVerdict::Allow);
            }
            let reason = NonEmptyString::new("held").map_err(|err| GateError::Failed {
                message: err.to_string(),
            })?;
            Ok(SendVerdict::Deny { reason })
        }
    }

    fn role(name: &str) -> RoleName {
        RoleName::new(name).unwrap()
    }

    fn sent_late(roles: &[&str]) -> Eng {
        sent_denying(FIRST, roles, "late")
    }

    fn with_answer_ack() -> String {
        let raw = include_str!("../fixtures/t9a-origin-miss.spec.json");
        let mut spec: Value = serde_json::from_str(raw).unwrap();
        let mut ask = spec["messages"]["late"].clone();
        ask["ack"]["kind"] = json!("answer");
        ask["ack"]["shape"] = json!("ans");
        spec["messages"]["ask"] = ask;
        spec.to_string()
    }

    fn sent_denying(denied: &'static str, roles: &[&str], kind: &str) -> Eng {
        let gate: Box<dyn SendGate> = Box::new(DenySeat(denied));
        let mut eng = Engine::new(
            InstallationSpec::from_json(&with_answer_ack()).unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), Some(gate)),
        )
        .unwrap();
        let work = ProtocolName::new("work").unwrap();
        eng.open_case(&work, DataMap::new()).unwrap();
        for name in roles {
            eng.bind_seat(role(name), SeatKey::All).unwrap();
        }
        let text = ExactJson::String(String::from("plan"));
        eng.send_message(SendMessageRequest {
            case_id: CaseId::new("c-000001").unwrap(),
            seat_id: SeatId::new(format!("s-{:06}", roles.len())).unwrap(),
            to_role: role("lead"),
            message_kind: MessageKindName::new(kind).unwrap(),
            payload: BTreeMap::from([(String::from("text"), text)]),
        })
        .unwrap();
        eng
    }

    fn tick(eng: &mut Eng, at: i64) -> Vec<&'static str> {
        eng.clock_mut().set(TimestampMs::new(at));
        let batch = eng.advance_clock().unwrap();
        batch.iter().map(|e: &Entry| e.fact().kind_str()).collect()
    }

    fn both_replays_accept(store: &MemoryTrailStore) {
        let none = &ValidatorRegistry::new();
        replay_from_store_with(store, none, &mut NoEvaluators).unwrap();
        let gate = |_: Option<&NamespacedName>| {
            let gate: Box<dyn SendGate> = Box::new(DenySeat(FIRST));
            Ok(Some(gate))
        };
        let evaluators: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        let clock = ManualClock::new(TimestampMs::new(9000));
        Engine::open_existing(
            store.clone(),
            clock,
            ValidatorRegistry::new(),
            (evaluators, gate),
        )
        .unwrap();
    }

    #[test]
    fn message_withheld_from_every_seat_runs_no_deadline() {
        let mut eng = sent_late(&["lead", "writer"]);
        assert_eq!(tick(&mut eng, 1101), ["clock-advanced"]);
        assert_eq!(tick(&mut eng, 5000), ["clock-advanced"]);
        both_replays_accept(eng.store());
    }

    #[test]
    fn withheld_message_opens_its_receipt_on_a_later_allowed_seat() {
        let mut eng = sent_late(&["lead", "writer"]);
        eng.clock_mut().set(TimestampMs::new(600));
        let late = eng.bind_seat(role("lead"), SeatKey::All).unwrap();
        assert!(matches!(
            late.entries.last().unwrap().fact(),
            Fact::MessageDelivered(_)
        ));
        assert_eq!(tick(&mut eng, 1600), ["clock-advanced"]);
        assert_eq!(tick(&mut eng, 1601)[..2], ["clock-advanced", "ack-missed"]);
        both_replays_accept(eng.store());
    }

    #[test]
    fn delivery_then_withhold_keeps_deadline() {
        let mut eng = sent_denying("s-000002", &["lead", "lead", "writer"], "late");
        let seat_of = |e: &StoredEntry| e.payload.as_object()?.get("seat_id").cloned();
        let entries = eng.store().read_all().unwrap();
        let outcomes: Vec<_> = entries
            .iter()
            .filter_map(|e| Some((e.kind.as_str(), seat_of(e)?)))
            .collect();
        let seat = |id: &str| ExactJson::String(id.to_owned());
        let expected = [
            ("message-delivered", seat(FIRST)),
            ("message-withheld", seat("s-000002")),
        ];
        assert_eq!(outcomes[3..], expected);
        assert_eq!(tick(&mut eng, 1100), ["clock-advanced"]);
        assert_eq!(tick(&mut eng, 1101)[..2], ["clock-advanced", "ack-missed"]);
        both_replays_accept(eng.store());
    }

    fn message_debts(debts: &[OpenDebt]) -> Vec<DebtSubject> {
        let subjects = debts.iter().map(|debt| debt.subject().clone());
        subjects
            .filter(|s| matches!(s, DebtSubject::Message(_)))
            .collect()
    }

    #[test]
    fn answer_withheld_from_its_only_seat_owes_nothing_until_a_later_seat() {
        let mut eng = sent_denying(FIRST, &["lead", "writer"], "ask");
        let entries = eng.store().read_all().unwrap();
        let asked = entries.iter().rfind(|e| e.kind == "message-recorded");
        let owed = DebtSubject::Message(FactId::new(&asked.unwrap().id).unwrap());
        let case = CaseId::new("c-000001").unwrap();
        let (first, late) = (
            SeatId::new(FIRST).unwrap(),
            SeatId::new("s-000003").unwrap(),
        );
        assert_eq!(message_debts(&eng.debts(&case)), []);
        assert_eq!(message_debts(&eng.seat_debts(&first)), []);
        let ok = BTreeMap::from([(String::from("ok"), ExactJson::Bool(true))]);
        let refused = eng.admit_answer(&case, &first, owed.clone(), &ok);
        assert!(matches!(refused, Err(EngineError::DebtNotOpen { .. })));
        eng.bind_seat(role("lead"), SeatKey::All).unwrap();
        assert_eq!(message_debts(&eng.debts(&case)), slice::from_ref(&owed));
        assert_eq!(
            message_debts(&eng.seat_debts(&late)),
            slice::from_ref(&owed)
        );
        let admitted = eng.admit_answer(&case, &late, owed, &ok).unwrap();
        eng.submit_answer(&late, admitted).unwrap();
        assert_eq!(message_debts(&eng.debts(&case)), []);
        both_replays_accept(eng.store());
    }

    #[test]
    fn message_with_no_eligible_seat_still_misses() {
        let mut eng = sent_late(&["writer"]);
        assert_eq!(tick(&mut eng, 1101)[..2], ["clock-advanced", "ack-missed"]);
        both_replays_accept(eng.store());
    }

    #[test]
    fn pre_origin_case_keeps_t9a_miss_for_withheld_message() {
        let mut store = fixture_store(include_str!(
            "../fixtures/t9a-pre-origin-withheld-trail.json"
        ));
        both_replays_accept(&store);
        let gate = |_: Option<&NamespacedName>| {
            let gate: Box<dyn SendGate> = Box::new(DenySeat(FIRST));
            Ok(Some(gate))
        };
        let evaluators: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        let clock = ManualClock::new(TimestampMs::new(100));
        let mut eng =
            Engine::open_existing(store, clock, ValidatorRegistry::new(), (evaluators, gate))
                .unwrap();
        assert_eq!(tick(&mut eng, 1101)[..2], ["clock-advanced", "ack-missed"]);
        store = eng.store().clone();
        both_replays_accept(&store);
    }
}
