#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::Engine;
    use telar_core::protocol::{
        CaseId, DataMap, LabelKey, LabelValue, MessageKindName, ProtocolName, RoleName,
        StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::{SeatBinding, SeatId, SeatLabels};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators, SendGate, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn spec() -> Value {
        let answer = |variant: &str, rung: &str| {
            json!({"kind": "answer", "roles": ["writer"], "shape": "pick", "variants": [variant],
                "seatLabel": {"key": "rung", "values": [rung]}})
        };
        let reply = json!({"kind": "message", "messageKind": "reply", "fromRoles": ["lead"]});
        let variant = json!({"kind": "struct", "fields": {}});
        json!({"format": "telar.spec/1", "name": "r3-needs", "governedBy": "ops",
            "schemas": {"empty": {"kind": "struct", "fields": {}},
                "pick": {"kind": "union", "tag": "_tag",
                    "variants": {"Cheap": variant, "Strong": variant}}},
            "classes": {"ops": {"authorizedRoles": ["writer"], "requires": [], "admitsImpossible": false}},
            "roles": {"writer": {"view": "all", "seatLabels": {"rung": ["cheap", "strong"]}},
                "lead": {"view": "all"}},
            "checks": {}, "actions": {},
            "messages": {"reply": {"payload": "empty", "template": "ok", "ack": {"kind": "none"}}},
            "root": "work",
            "protocols": {"work": {"states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": [], "steps": [
                {"name": "cheap", "from": "open", "to": "done",
                    "needs": [answer("Cheap", "cheap"), reply], "then": []},
                {"name": "strong", "from": "open", "to": "done",
                    "needs": [answer("Strong", "strong")], "then": []},
                {"name": "close", "from": "open", "to": "done", "needs": [reply], "then": []}]}},
            "roster": {"seating": {}, "caps": {}, "grants": {}}})
    }

    type Plugins = (Box<dyn CheckEvaluator>, Option<Box<dyn SendGate>>);

    fn plugins() -> Plugins {
        (Box::new(NoEvaluators), None)
    }

    fn engine() -> Eng {
        let stored = StoredInstallationSpec::from_json_str(&spec().to_string()).unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let store = MemoryTrailStore::new();
        let validators = ValidatorRegistry::new();
        Engine::new(stored.admit().unwrap(), store, clock, validators, plugins()).unwrap()
    }

    fn replayed(eng: &Eng) -> Eng {
        let clock = ManualClock::new(TimestampMs::new(100));
        let gate = |_: Option<&_>| Ok(None);
        let (evaluators, _) = plugins();
        let store = eng.store().clone();
        Engine::open_existing(store, clock, ValidatorRegistry::new(), (evaluators, gate)).unwrap()
    }

    fn open(eng: &mut Eng) -> CaseId {
        let work = ProtocolName::new("work").unwrap();
        eng.open_case(&work, DataMap::new()).unwrap().case_id
    }

    fn seat(eng: &mut Eng, role: &str) -> SeatId {
        let role = RoleName::new(role).unwrap();
        eng.bind_seat(role, SeatBinding::All).unwrap().seat_id
    }

    #[test]
    fn answer_needs_name_only_payable_steps_with_their_labels() {
        let mut eng = engine();
        let case = open(&mut eng);
        let needs = eng.payable_answer_needs(&case);
        assert_eq!(needs.len(), 1, "{needs:?}");
        let need = &needs[0];
        assert_eq!(need.role().as_str(), "writer");
        assert_eq!(need.variants(), Some(&[String::from("Strong")][..]));
        let label = need.label().unwrap();
        assert_eq!(label.key().as_str(), "rung");
        let strong = LabelValue::new("strong").unwrap();
        assert_eq!(label.values().iter().collect::<Vec<_>>(), vec![&strong]);
        let labels: SeatLabels = [(LabelKey::new("rung").unwrap(), strong)].into();
        let writer = RoleName::new("writer").unwrap();
        let binding = SeatBinding::Case {
            case_id: case.clone(),
        };
        eng.bind_seat_with_labels(writer, binding, labels).unwrap();
        assert_eq!(replayed(&eng).payable_answer_needs(&case), needs);
        eng.cancel_case(&case, String::from("done")).unwrap();
        assert_eq!(eng.payable_answer_needs(&case).len(), 0);
        assert_eq!(replayed(&eng).payable_answer_needs(&case).len(), 0);
    }

    #[test]
    fn message_moves_name_the_active_eligible_seats_that_can_send() {
        let mut eng = engine();
        let case = open(&mut eng);
        assert_eq!(eng.message_moves(&case).len(), 0);
        seat(&mut eng, "writer");
        assert_eq!(eng.message_moves(&case).len(), 0);
        let lead = seat(&mut eng, "lead");
        let moves = eng.message_moves(&case);
        assert_eq!(moves.len(), 1, "{moves:?}");
        assert_eq!(moves[0].seat_id(), &lead);
        let reply = MessageKindName::new("reply").unwrap();
        assert_eq!(moves[0].message_kind(), &reply);
        assert_eq!(replayed(&eng).message_moves(&case), moves);
        eng.close_seat(&lead).unwrap();
        assert_eq!(eng.message_moves(&case).len(), 0);
        assert_eq!(replayed(&eng).message_moves(&case).len(), 0);
    }
}
