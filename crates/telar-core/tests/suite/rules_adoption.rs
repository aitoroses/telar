#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{Engine, EngineError, ReplayError, replay_from_store};
    use telar_core::protocol::{
        InstallationSpec, RoleName, StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, Fact, MemoryTrailStore, TrailStore};
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;
    const SPEC: &str = include_str!("../fixtures/guild-like.spec.json");

    fn spec(tone: &str) -> InstallationSpec {
        let mut raw: Value = serde_json::from_str(SPEC).unwrap();
        raw["rules"] = json!({"conventions": {"tone": tone}, "users": ["ana"]});
        let stored = StoredInstallationSpec::from_json_str(&raw.to_string()).unwrap();
        stored.admit().unwrap()
    }

    fn reopened(store: MemoryTrailStore) -> Result<Eng, EngineError> {
        let clock = ManualClock::new(TimestampMs::new(200));
        let validators = ValidatorRegistry::new();
        Engine::open_existing(
            store,
            clock,
            validators,
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
    }

    fn started() -> (Eng, SeatId, SeatId) {
        let clock = ManualClock::new(TimestampMs::new(100));
        let (store, validators) = (MemoryTrailStore::new(), ValidatorRegistry::new());
        let seams: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), None);
        let mut eng = Engine::new(spec("plain"), store, clock, validators, seams).unwrap();
        let owner = RoleName::new("owner").unwrap();
        let owner = eng.bind_seat(owner, SeatKey::All).unwrap().seat_id;
        let cos = RoleName::new("cos").unwrap();
        let cos = eng.bind_seat(cos, SeatKey::All).unwrap().seat_id;
        let first = eng.adopt_spec(spec("plain"), &owner, None).unwrap();
        let kinds: Vec<&str> = first.iter().map(|e| e.fact().kind_str()).collect();
        assert_eq!(
            kinds,
            ["spec-adopted"],
            "the first adopt records the roster"
        );
        (eng, owner, cos)
    }

    #[test]
    fn a_rules_only_adopt_appends_one_rules_adopted_under_the_governing_class() {
        let (mut eng, owner, cos) = started();
        let (before, terse) = (eng.store().read_all().unwrap(), spec("terse"));
        let err = eng.adopt_spec(terse.clone(), &cos, None).unwrap_err();
        assert!(
            matches!(err, EngineError::UnauthorizedClass { .. }),
            "{err:?}"
        );
        assert_eq!(eng.store().read_all().unwrap(), before);
        let cases_hash = eng.cases_spec().cases_hash().clone();
        let entries = eng.adopt_spec(terse.clone(), &owner, None).unwrap();
        let facts: Vec<&Fact> = entries.iter().map(Entry::fact).collect();
        let rules = terse.rules().hash().clone();
        let by_seat = Some(owner.clone());
        assert_eq!(facts, [&Fact::RulesAdopted { rules, by_seat }]);
        assert_eq!(eng.cases_spec().cases_hash(), &cases_hash);
        assert_eq!(eng.rules(), terse.rules());
        let again = eng.adopt_spec(terse.clone(), &owner, None).unwrap();
        assert_eq!(again.len(), 0);
        let replayed = reopened(eng.store().clone()).unwrap();
        assert_eq!(replayed.rules(), terse.rules());
    }

    #[test]
    fn replay_refuses_a_missing_or_tampered_rules_artifact() {
        let (mut eng, owner, _) = started();
        eng.adopt_spec(spec("terse"), &owner, None).unwrap();
        let store = eng.store();
        let validators = ValidatorRegistry::new();
        let rebuilt = |rules| {
            let entries = store.read_all().unwrap();
            let artifacts = store.read_spec_artifacts().unwrap();
            MemoryTrailStore::from_parts(artifacts, entries).with_rules_artifacts(rules)
        };
        let mut artifacts = store.read_rules_artifacts().unwrap();
        assert_eq!(artifacts.len(), 2);
        let missing = replay_from_store(&rebuilt(artifacts[..1].to_vec()), &validators);
        let missing = missing.map(|_| ()).unwrap_err();
        assert!(matches!(missing, ReplayError::MissingRulesArtifact { .. }));
        artifacts[0].canonical_json = String::from(r#"{"conventions":{"tone":"forged"}}"#);
        let tampered = rebuilt(artifacts);
        assert!(replay_from_store(&tampered, &validators).is_err());
        assert!(reopened(tampered).is_err());
    }
}
