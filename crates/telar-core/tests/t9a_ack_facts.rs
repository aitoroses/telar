#[cfg(test)]
mod tests {
    include!("common/mod.rs");

    use telar_core::case::{Engine, ReplayError, replay_from_store};
    use telar_core::protocol::{
        DataMap, InstallationSpec, ProtocolName, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::trail::StoredProvenance;
    use telar_core::world::{ManualClock, NoEvaluators};

    const SPEC: &str = include_str!("fixtures/t9a-acks.spec.json");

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
        ("clock-advanced", None, r#"{"at_ms":500}"#),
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
            InstallationSpec::from_json(SPEC).unwrap(),
            TestStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        eng.open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap();
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        let last = eng.store().entries.last().unwrap().clone();
        for &(kind, case_id, payload) in REPLAY_REFUSED_ROWS {
            let mut store = TestStore {
                artifacts: eng.store().artifacts.clone(),
                entries: eng.store().entries.clone(),
            };
            let mut row = stored(kind, case_id, payload);
            row.seq = last.seq.map(|n| n + 1);
            row.batch_id = String::from("b-999999");
            row.id = String::from("f-999999");
            row.spec_version.clone_from(&last.spec_version);
            store.entries.push(row);
            let err = replay_from_store(&store, &ValidatorRegistry::new()).unwrap_err();
            assert!(
                matches!(&err, ReplayError::UnjustifiedAckFact { kind: k, .. } if k == kind),
                "{kind}: {err:?}"
            );
        }
    }
}
