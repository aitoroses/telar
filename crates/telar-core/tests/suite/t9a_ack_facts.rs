#[cfg(test)]
mod tests {
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{StoredEntry, TrailStore};
    use telar_core::world::TimestampMs;

    use serde_json::{Value, json};
    use telar_core::case::{Engine, EngineError, ReplayError, replay_from_store};
    use telar_core::protocol::{
        DataMap, InstallationSpec, ProtocolName, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::trail::StoredProvenance;
    use telar_core::world::{ManualClock, NoEvaluators};

    const SPEC: &str = include_str!("../fixtures/t9a-acks.spec.json");

    fn ack_free_value() -> Value {
        let mut spec: Value = serde_json::from_str(SPEC).unwrap();
        for message in spec["messages"].as_object_mut().unwrap().values_mut() {
            message["ack"] = json!({"kind": "none"});
        }
        for proto in spec["protocols"].as_object_mut().unwrap().values_mut() {
            proto.as_object_mut().unwrap().remove("acks");
        }
        spec
    }

    fn admit(spec: &Value) -> InstallationSpec {
        InstallationSpec::from_json(&spec.to_string()).unwrap()
    }

    fn new_engine(spec: &Value) -> Result<Engine<MemoryTrailStore, ManualClock>, EngineError> {
        Engine::new(
            admit(spec),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
    }

    fn stored(kind: &str, case_id: Option<&str>, payload: &str) -> StoredEntry {
        StoredEntry {
            seq: Some(1),
            batch_id: String::from("b-000001"),
            id: String::from("f-000009"),
            at_ms: 500,
            spec_version: "a".repeat(64),
            case_id: case_id.map(str::to_owned),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("clock"),
            },
            kind: kind.to_owned(),
            payload: parse_exact_json(payload).unwrap(),
        }
    }

    type Row = (&'static str, Option<&'static str>, &'static str);

    const GOOD_ROWS: &[Row] = &[
        ("clock-advanced", None, r#"{"at_ms":500}"#),
        (
            "message-read",
            Some("c-1"),
            r#"{"case_id":"c-1","message":"f-000002","seat_id":"s-1"}"#,
        ),
        (
            "message-acked",
            Some("c-1"),
            r#"{"case_id":"c-1","message":"f-000002","payload":{"_tag":"WillDo"},"role":"lead","seat_id":"s-1"}"#,
        ),
        (
            "ack-missed",
            Some("c-1"),
            r#"{"action":"redeliver","attempt":1,"case_id":"c-1","message":"f-000002"}"#,
        ),
        (
            "ack-missed",
            Some("c-1"),
            r#"{"action":"open","attempt":3,"case_id":"c-1","message":"f-000002"}"#,
        ),
        (
            "case-opened",
            Some("c-2"),
            r#"{"case_id":"c-2","data":{},"for_role":"chief-of-staff","origin":{"attempt":2,"kind":"ack-missed","message":"f-000002"},"protocol":"missed-ack"}"#,
        ),
        (
            "ack-miss-open-refused",
            Some("c-1"),
            r#"{"attempt":2,"case_id":"c-1","code":"PREDECESSOR_NOT_CLOSED","message":"f-000002","problems":["predecessor c-1 is not closed"]}"#,
        ),
    ];

    const BAD_ROWS: &[Row] = &[
        ("clock-advanced", Some("c-1"), r#"{"at_ms":500}"#),
        ("clock-advanced", None, r#"{"at_ms":500.5}"#),
        (
            "message-read",
            Some("c-1"),
            r#"{"case_id":"c-1","message":"f-2","seat_id":"s-1","x":1}"#,
        ),
        (
            "ack-missed",
            Some("c-1"),
            r#"{"action":"redeliver","attempt":0,"case_id":"c-1","message":"f-2"}"#,
        ),
        (
            "ack-missed",
            Some("c-1"),
            r#"{"action":"redeliver","attempt":1.5,"case_id":"c-1","message":"f-2"}"#,
        ),
        (
            "ack-missed",
            Some("c-1"),
            r#"{"action":"page","attempt":1,"case_id":"c-1","message":"f-2"}"#,
        ),
        (
            "message-acked",
            Some("c-1"),
            r#"{"case_id":"c-1","message":"f-2","role":"lead","seat_id":"s-1"}"#,
        ),
        (
            "case-opened",
            Some("c-2"),
            r#"{"case_id":"c-2","data":{},"origin":{"attempt":0,"kind":"ack-missed","message":"f-2"},"protocol":"p"}"#,
        ),
        (
            "case-opened",
            Some("c-2"),
            r#"{"case_id":"c-2","data":{},"parent":"c-1","origin":{"attempt":1,"kind":"ack-missed","message":"f-2"},"protocol":"p"}"#,
        ),
        (
            "ack-miss-open-refused",
            None,
            r#"{"attempt":1,"case_id":"c-1","code":"INVALID_CASE_DATA","message":"f-2","problems":["x"]}"#,
        ),
        (
            "ack-miss-open-refused",
            Some("c-1"),
            r#"{"attempt":1,"case_id":"c-1","code":"","message":"f-2","problems":["x"]}"#,
        ),
        (
            "ack-miss-open-refused",
            Some("c-1"),
            r#"{"attempt":1,"case_id":"c-1","code":"INVALID_CASE_DATA","message":"f-2","problems":[""]}"#,
        ),
        (
            "ack-miss-open-refused",
            Some("c-1"),
            r#"{"attempt":1,"case_id":"c-1","code":"INVALID_CASE_DATA","message":"f-2"}"#,
        ),
    ];

    #[test]
    fn ack_facts_round_trip_through_stored_entry() {
        for (kind, case_id, payload) in GOOD_ROWS {
            let row = stored(kind, *case_id, payload);
            let entry = row.clone().check().unwrap();
            assert_eq!(entry.to_stored(), row, "{kind} round-trips");
        }
    }

    #[test]
    fn malformed_ack_facts_are_refused_at_check() {
        for (kind, case_id, payload) in BAD_ROWS {
            assert!(
                stored(kind, *case_id, payload).check().is_err(),
                "{kind} {payload}"
            );
        }
    }

    const REPLAY_REFUSED_ROWS: &[Row] = &[
        ("clock-advanced", None, r#"{"at_ms":501}"#),
        (
            "message-read",
            Some("c-000001"),
            r#"{"case_id":"c-000001","message":"f-000002","seat_id":"s-1"}"#,
        ),
        (
            "message-acked",
            Some("c-000001"),
            r#"{"case_id":"c-000001","message":"f-000002","payload":{"_tag":"WillDo"},"role":"lead","seat_id":"s-1"}"#,
        ),
        (
            "ack-missed",
            Some("c-000001"),
            r#"{"action":"redeliver","attempt":1,"case_id":"c-000001","message":"f-000002"}"#,
        ),
        (
            "case-opened",
            Some("c-9"),
            r#"{"case_id":"c-9","data":{"message":"f-1","messageKind":"ask-brief"},"for_role":"chief-of-staff","origin":{"attempt":1,"kind":"ack-missed","message":"f-1"},"protocol":"missed-ack"}"#,
        ),
    ];

    #[test]
    fn replay_refuses_ack_facts_this_engine_does_not_record() {
        let mut eng = Engine::new(
            admit(&ack_free_value()),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        eng.open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap();
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        let last = eng.store().read_all().unwrap().last().unwrap().clone();
        for &(kind, case_id, payload) in REPLAY_REFUSED_ROWS {
            let artifacts = eng.store().read_spec_artifacts().unwrap();
            let mut entries = eng.store().read_all().unwrap();
            let mut row = stored(kind, case_id, payload);
            row.seq = last.seq.map(|n| n + 1);
            row.batch_id = String::from("b-999999");
            row.id = String::from("f-999999");
            row.spec_version.clone_from(&last.spec_version);
            entries.push(row);
            let store = MemoryTrailStore::from_parts(artifacts, entries);
            let err = replay_from_store(&store, &ValidatorRegistry::new()).unwrap_err();
            assert!(
                matches!(&err, ReplayError::UnjustifiedAckFact { kind: k, .. } if k == kind),
                "{kind}: {err:?}"
            );
        }
    }

    #[test]
    fn engine_admits_read_and_answer_acks_with_any_policy() {
        let original: Value = serde_json::from_str(SPEC).unwrap();
        let read = original["messages"]["ask-brief"]["ack"].clone();
        let answer = original["messages"]["ping"]["ack"].clone();
        let protocol_read =
            json!({"kind": "read", "within": 1000, "onMiss": [{"kind": "redeliver"}]});
        let mut by_message_read = ack_free_value();
        by_message_read["messages"]["ask-brief"]["ack"] = read;
        let mut by_message_answer = ack_free_value();
        by_message_answer["messages"]["ping"]["ack"] = answer;
        let mut by_protocol = ack_free_value();
        by_protocol["protocols"]["work"]["acks"] = json!({"ask-brief": protocol_read});
        let mut by_protocol_answer = ack_free_value();
        by_protocol_answer["protocols"]["work"]["acks"] =
            original["protocols"]["work"]["acks"].clone();

        for spec in [
            ack_free_value(),
            by_protocol,
            by_message_read,
            by_message_answer,
            by_protocol_answer,
        ] {
            new_engine(&spec).unwrap();
        }
        let acked = admit(&original);
        let mut store = MemoryTrailStore::default();
        store
            .put_spec_artifact(
                acked.cases().cases_hash(),
                acked.cases().canonical_cases_json(),
                TimestampMs::new(100),
            )
            .unwrap();
        Engine::open_existing(
            store,
            ManualClock::new(TimestampMs::new(200)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_hook| Ok(None)),
        )
        .unwrap();
    }
}
