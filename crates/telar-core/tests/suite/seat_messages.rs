#[cfg(test)]
mod tests {
    use serde_json::json;
    use telar_core::case::{Engine, SeatMessage};
    use telar_core::protocol::{
        DataMap, NamespacedName, ProtocolName, RoleName, StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::{
        CheckEvaluator, GateError, ManualClock, NoEvaluators, SendGate, TimestampMs,
    };

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn spec() -> String {
        let text = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let ask = json!({"kind": "emit-message", "messageKind": "ask", "toRole": "owner",
            "payloadMap": {"text": {"$literal": "ready?"}}});
        let end = json!({"kind": "answer", "roles": ["owner"], "shape": "empty"});
        json!({"format": "telar.spec/1", "name": "seat-messages", "governedBy": "ops",
            "schemas": {"text": {"kind": "struct", "fields": {"text": text}},
                "empty": {"kind": "struct", "fields": {}}},
            "classes": {"ops": {"authorizedRoles": ["owner"], "requires": [], "admitsImpossible": false}},
            "roles": {"owner": {"view": "all"}}, "checks": {}, "actions": {},
            "messages": {"ask": {"payload": "text", "template": "{{text}}",
                "ack": {"kind": "read", "within": 10, "onMiss": [{"kind": "redeliver"}]}}},
            "root": "conv",
            "protocols": {"conv": {"states": ["open", "asked", "done"], "start": "open",
                "final": ["done"], "data": "empty", "children": [], "steps": [
                {"name": "ask", "from": "open", "to": "asked", "needs": [], "then": [ask]},
                {"name": "end", "from": "asked", "to": "done", "needs": [end], "then": []}]}},
            "roster": {"seating": {}, "bindings": {"owner": {"by": "all"}}, "caps": {}, "grants": {}}})
        .to_string()
    }

    type Gate = Option<Box<dyn SendGate>>;
    type GateFor = fn(Option<&NamespacedName>) -> Result<Gate, GateError>;

    fn plugins() -> (Box<dyn CheckEvaluator>, GateFor) {
        let plugins: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        (plugins, |_: Option<&NamespacedName>| Ok(None))
    }

    fn seat(eng: &mut Eng) -> SeatId {
        let owner = RoleName::new("owner").unwrap();
        eng.bind_seat(owner, SeatKey::All).unwrap().seat_id
    }

    fn reads(eng: &Eng, seats: [&SeatId; 2]) -> [Vec<SeatMessage>; 2] {
        seats.map(|s| eng.seat_messages(s))
    }

    #[test]
    fn a_live_read_marks_only_its_seat_and_reopening_the_store_agrees() {
        let stored = StoredInstallationSpec::from_json_str(&spec()).unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let evaluators: Box<dyn CheckEvaluator> = Box::new(NoEvaluators);
        let seams = (evaluators, None);
        let store = MemoryTrailStore::new();
        let mut eng = Engine::new(
            stored.admit().unwrap(),
            store,
            clock,
            ValidatorRegistry::new(),
            seams,
        )
        .unwrap();
        let conv = ProtocolName::new("conv").unwrap();
        let case = eng.open_case(&conv, DataMap::new()).unwrap().case_id;
        let (a, b) = (seat(&mut eng), seat(&mut eng));
        let message = eng.seat_messages(&a)[0].message.clone();
        eng.record_read(&case, &a, &message).unwrap();
        let live = reads(&eng, [&a, &b]);
        assert_eq!(live.each_ref().map(Vec::len), [1, 1]);
        assert!(!live[0][0].is_unread());
        assert!(live[1][0].is_unread());
        let clock = ManualClock::new(TimestampMs::new(200));
        let reopened = Engine::open_existing(
            eng.store().clone(),
            clock,
            ValidatorRegistry::new(),
            plugins(),
        );
        assert_eq!(reads(&reopened.unwrap(), [&a, &b]), live);
    }
}
