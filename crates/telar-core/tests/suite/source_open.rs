#[cfg(test)]
mod tests {
    use serde_json::json;
    use telar_core::case::{Engine, OpenCaseRequest, replay_from_store};
    use telar_core::protocol::{
        ExactJson, InstallationSpec, NonEmptyString, ProtocolName, ValidatorRegistry,
        parse_exact_json,
    };
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{Fact, OpenOrigin, SourceEvent, TrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    const GATED_SPEC_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-gated-check.spec.json");

    fn text(v: &str) -> NonEmptyString {
        NonEmptyString::new(v).unwrap()
    }

    #[test]
    fn a_case_opened_from_a_source_records_its_event_and_replays() {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let mut engine = Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let event = SourceEvent {
            instance: text("nightly"),
            source: text("telar.std/source/schedule/1"),
            key: text("2026-12-01T00:00:00.000Z"),
            at: text("2026-12-01T00:00:00.000Z"),
        };
        let data = [(
            String::from("version"),
            parse_exact_json(&json!("1.0.0").to_string()).unwrap(),
        )];
        engine
            .open_case_from_source(
                OpenCaseRequest {
                    protocol: ProtocolName::new("release").unwrap(),
                    parent: None,
                    for_role: None,
                    scope: None,
                    data: data.into_iter().collect(),
                },
                event.clone(),
            )
            .unwrap();

        let stored = engine.store().read_all().unwrap();
        let opened = stored.iter().find(|e| e.kind == "case-opened").unwrap();
        let ExactJson::Object(payload) = &opened.payload else {
            panic!("a fact payload is an object");
        };
        assert_eq!(
            payload.get("origin").map(ExactJson::to_json_string),
            Some(
                json!({"kind": "source", "instance": "nightly", "source": "telar.std/source/schedule/1",
                       "key": "2026-12-01T00:00:00.000Z", "at": "2026-12-01T00:00:00.000Z"})
                .to_string()
            )
        );
        let entry = opened.clone().check().unwrap();
        assert!(matches!(
            entry.fact(),
            Fact::CaseOpened { origin: OpenOrigin::Source(e), .. } if *e == event
        ));
        replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();
    }
}
