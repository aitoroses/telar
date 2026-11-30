#[cfg(test)]
mod tests {
    use serde_json::json;
    use telar_core::case::{Engine, OpenCaseRequest, ReplayError, replay_from_store};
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

    fn engine() -> Engine<MemoryTrailStore, ManualClock> {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn event(key: &str) -> SourceEvent {
        SourceEvent {
            instance: text("nightly"),
            source: text("telar.std/source/schedule/1"),
            key: text(key),
            at: text(key),
        }
    }

    fn request() -> OpenCaseRequest {
        let data = [(
            String::from("version"),
            parse_exact_json(&json!("1.0.0").to_string()).unwrap(),
        )];
        OpenCaseRequest {
            protocol: ProtocolName::new("release").unwrap(),
            parent: None,
            for_role: None,
            scope: None,
            data: data.into_iter().collect(),
        }
    }

    #[test]
    fn a_source_key_opens_once_and_replay_refuses_a_second() {
        let mut engine = engine();
        let (first, second) = (event("2026-12-01T00:00:00Z"), event("2026-12-02T00:00:00Z"));
        assert!(
            engine
                .open_case_from_source(request(), first.clone())
                .unwrap()
                .is_some()
        );
        assert!(
            engine
                .open_case_from_source(request(), first.clone())
                .unwrap()
                .is_none()
        );
        assert!(
            engine
                .open_case_from_source(request(), second.clone())
                .unwrap()
                .is_some()
        );
        assert_eq!(engine.source_last(&text("nightly")), Some(&second));
        assert_eq!(engine.source_last(&text("weekly")), None);
        replay_from_store(engine.store(), &ValidatorRegistry::new()).unwrap();

        let mut entries = engine.store().read_all().unwrap();
        for entry in &mut entries {
            if let ExactJson::Object(payload) = &mut entry.payload
                && let Some(ExactJson::Object(origin)) = payload.get_mut("origin")
                && origin.get("key").and_then(ExactJson::as_str) == Some("2026-12-02T00:00:00Z")
            {
                let key = ExactJson::String(first.key.as_str().to_owned());
                origin.insert(String::from("key"), key);
            }
        }
        let artifacts = engine.store().read_spec_artifacts().unwrap();
        let forged = MemoryTrailStore::from_parts(artifacts, entries);
        let err = replay_from_store(&forged, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::DuplicateSourceEvent { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn a_case_opened_from_a_source_records_its_event_and_replays() {
        let mut engine = engine();
        let event = SourceEvent {
            instance: text("nightly"),
            source: text("telar.std/source/schedule/1"),
            key: text("2026-12-01T00:00:00.000Z"),
            at: text("2026-12-01T00:00:00.000Z"),
        };
        engine
            .open_case_from_source(request(), event.clone())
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
