#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{Engine, EngineError, ReplayError, replay_from_store};
    use telar_core::protocol::{
        ExactJson, InstallationSpec, ProtocolName, RoleName, StoredInstallationSpec,
        ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, Fact, MemoryTrailStore, StoredRulesArtifact, TrailStore};
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn spec(finish: &str, rules: Option<Value>) -> InstallationSpec {
        let mut raw = json!({
            "format": "telar.spec/1",
            "name": "rules-core-test",
            "governedBy": "ops",
            "schemas": {"empty": {"kind": "struct", "fields": {}}},
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {"work": {
                "states": ["open", "done"], "start": "open", "final": ["done"], "data": "empty",
                "children": [],
                "steps": [{"name": finish, "from": "open", "to": "done",
                    "needs": [{"kind": "answer", "roles": ["worker"], "shape": "empty"}], "then": []}]
            }},
            "roster": {"seating": {}, "caps": {}, "grants": {}}
        });
        if let Some(rules) = rules {
            raw["rules"] = rules;
        }
        let exact = parse_exact_json(&raw.to_string()).unwrap();
        StoredInstallationSpec::from_exact(exact).admit().unwrap()
    }

    fn tone(value: &str) -> Value {
        json!({"conventions": {"tone": value}, "users": ["ana"]})
    }

    fn started(spec: InstallationSpec) -> (Eng, SeatId, SeatId) {
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let mut bind = |role: &str| {
            let role = RoleName::new(role).unwrap();
            eng.bind_seat(role, SeatKey::All).unwrap().seat_id
        };
        let (lead, worker) = (bind("lead"), bind("worker"));
        let work = ProtocolName::new("work").unwrap();
        eng.open_case(&work, BTreeMap::new()).unwrap();
        (eng, lead, worker)
    }

    fn reopened(store: MemoryTrailStore) -> Result<Eng, EngineError> {
        Engine::open_existing(
            store,
            ManualClock::new(TimestampMs::new(200)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
    }

    fn rules_facts(eng: &Eng) -> Vec<(String, Fact)> {
        let stored = eng.store().read_all().unwrap();
        let checked = stored.into_iter().map(|e| e.check().unwrap());
        checked
            .filter(|e| matches!(e.fact(), Fact::RulesAdopted { .. }))
            .map(|e| (e.batch_id().as_str().to_owned(), e.fact().clone()))
            .collect()
    }

    fn adopted_seat_once(eng: &mut Eng, lead: &SeatId) {
        let first = eng.adopt_spec(spec("finish", Some(tone("plain"))), lead, None);
        let kinds: Vec<&str> = first.unwrap().iter().map(|e| e.fact().kind_str()).collect();
        assert_eq!(
            kinds,
            ["spec-adopted"],
            "the first adopt records the roster"
        );
    }

    #[test]
    fn a_new_trail_records_non_empty_rules_once_in_its_first_batch() {
        let (eng, ..) = started(spec("finish", Some(tone("plain"))));
        let facts = rules_facts(&eng);
        let expected = Fact::RulesAdopted {
            rules: spec("finish", Some(tone("plain"))).rules().hash().clone(),
            by_seat: None,
        };
        assert_eq!(facts, vec![(String::from("b-000001"), expected)]);
        assert_eq!(eng.rules(), spec("finish", Some(tone("plain"))).rules());

        let (bare, ..) = started(spec("finish", None));
        assert_eq!(rules_facts(&bare).len(), 0);
        assert_eq!(bare.rules().data().len(), 0);
        let replayed = reopened(eng.store().clone()).unwrap();
        assert_eq!(replayed.rules(), eng.rules());
    }

    #[test]
    fn a_rules_only_adopt_appends_one_rules_adopted_and_keeps_the_cases_hash() {
        let (mut eng, lead, _) = started(spec("finish", Some(tone("plain"))));
        adopted_seat_once(&mut eng, &lead);
        let cases_hash = eng.cases_spec().cases_hash().clone();
        let next = spec("finish", Some(tone("terse")));
        assert_eq!(next.cases().cases_hash(), &cases_hash);
        assert_eq!(
            next.version().roster_hash(),
            spec("finish", None).version().roster_hash()
        );

        let entries = eng.adopt_spec(next.clone(), &lead, None).unwrap();
        let facts: Vec<&Fact> = entries.iter().map(Entry::fact).collect();
        let expected = Fact::RulesAdopted {
            rules: next.rules().hash().clone(),
            by_seat: Some(lead.clone()),
        };
        assert_eq!(facts, vec![&expected]);
        assert_eq!(eng.cases_spec().cases_hash(), &cases_hash);
        assert_eq!(eng.rules(), next.rules());
        assert_eq!(eng.adopt_spec(next.clone(), &lead, None).unwrap().len(), 0);

        let replayed = reopened(eng.store().clone()).unwrap();
        assert_eq!(replayed.rules(), next.rules());
        assert_eq!(replayed.cases_spec().cases_hash(), &cases_hash);
    }

    #[test]
    fn a_version_and_rules_change_share_one_batch() {
        let (mut eng, lead, _) = started(spec("finish", None));
        let next = spec("finish-v2", Some(tone("plain")));
        let entries = eng.adopt_spec(next.clone(), &lead, None).unwrap();
        let kinds: Vec<&str> = entries.iter().map(|e| e.fact().kind_str()).collect();
        assert_eq!(kinds, ["spec-adopted", "rules-adopted"]);
        assert_eq!(entries[0].batch_id(), entries[1].batch_id());
        let replayed = reopened(eng.store().clone()).unwrap();
        assert_eq!(replayed.rules(), next.rules());
        assert_eq!(
            replayed.cases_spec().cases_hash(),
            next.cases().cases_hash()
        );
    }

    #[test]
    fn the_governing_class_refuses_a_rules_change_from_another_role() {
        let (mut eng, lead, worker) = started(spec("finish", Some(tone("plain"))));
        adopted_seat_once(&mut eng, &lead);
        let before = eng.store().read_all().unwrap();
        let err = eng
            .adopt_spec(spec("finish", Some(tone("terse"))), &worker, None)
            .unwrap_err();
        assert!(
            matches!(err, EngineError::UnauthorizedClass { .. }),
            "{err:?}"
        );
        assert_eq!(eng.store().read_all().unwrap(), before);
        assert_eq!(eng.rules(), spec("finish", Some(tone("plain"))).rules());
    }

    fn adopted_trail() -> MemoryTrailStore {
        let (mut eng, lead, _) = started(spec("finish", Some(tone("plain"))));
        adopted_seat_once(&mut eng, &lead);
        eng.adopt_spec(spec("finish", Some(tone("terse"))), &lead, None)
            .unwrap();
        eng.store().clone()
    }

    fn with_rules(store: &MemoryTrailStore, rules: Vec<StoredRulesArtifact>) -> MemoryTrailStore {
        let artifacts = store.read_spec_artifacts().unwrap();
        MemoryTrailStore::from_parts(artifacts, store.read_all().unwrap())
            .with_rules_artifacts(rules)
    }

    #[test]
    fn replay_refuses_a_missing_or_tampered_rules_artifact() {
        let store = adopted_trail();
        let validators = ValidatorRegistry::new();
        assert!(replay_from_store(&store, &validators).is_ok());
        let mut artifacts = store.read_rules_artifacts().unwrap();
        assert_eq!(artifacts.len(), 2);

        let missing = with_rules(&store, artifacts[..1].to_vec());
        let err = replay_from_store(&missing, &validators).unwrap_err();
        assert!(
            matches!(err, ReplayError::MissingRulesArtifact { .. }),
            "{err:?}"
        );

        artifacts[0].canonical_json = String::from(r#"{"conventions":{"tone":"forged"}}"#);
        let tampered = with_rules(&store, artifacts);
        assert!(replay_from_store(&tampered, &validators).is_err());
        assert!(reopened(tampered).is_err());
    }

    #[test]
    fn replay_refuses_a_seatless_rules_adopted_after_the_first_batch() {
        let store = adopted_trail();
        let mut entries = store.read_all().unwrap();
        let last = entries.last_mut().unwrap();
        assert_eq!(last.kind, "rules-adopted");
        let mut payload = last.payload.as_object().unwrap().clone();
        payload.remove("by_seat");
        last.payload = ExactJson::Object(payload);
        let forged = MemoryTrailStore::from_parts(store.read_spec_artifacts().unwrap(), entries)
            .with_rules_artifacts(store.read_rules_artifacts().unwrap());
        let err = replay_from_store(&forged, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::InvalidAdoption { .. }),
            "{err:?}"
        );
    }
}
