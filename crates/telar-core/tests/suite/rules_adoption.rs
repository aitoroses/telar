#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{Engine, EngineError, ReplayError, RoleAvailability, replay_from_store};
    use telar_core::protocol::{
        InstallationSpec, RoleName, StoredInstallationSpec, ValidatorRegistry,
    };
    use telar_core::trail::{Entry, Fact, MemoryTrailStore, StoredEntry, TrailStore};
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;
    const SPEC: &str = include_str!("../fixtures/guild-like.spec.json");

    fn spec(tone: &str) -> InstallationSpec {
        let mut raw: Value = serde_json::from_str(SPEC).unwrap();
        raw["rules"] = json!({"conventions": {"tone": tone}, "users": ["ana"]});
        raw["roster"]["bindings"] = json!({"owner": {"by": "all"}, "cos": {"by": "all"}});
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

    fn started() -> Eng {
        let clock = ManualClock::new(TimestampMs::new(100));
        let (store, validators) = (MemoryTrailStore::new(), ValidatorRegistry::new());
        let seams: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), None);
        let mut eng = Engine::new(spec("plain"), store, clock, validators, seams).unwrap();
        let first = eng.adopt_spec(spec("plain"), None).unwrap();
        let kinds: Vec<&str> = first.iter().map(|e| e.fact().kind_str()).collect();
        assert_eq!(
            kinds,
            ["spec-adopted"],
            "the first adopt records the roster"
        );
        eng
    }

    #[test]
    fn a_rules_only_adopt_appends_one_seatless_rules_adopted() {
        let mut eng = started();
        let terse = spec("terse");
        let cases_hash = eng.cases_spec().cases_hash().clone();
        let entries = eng.adopt_spec(terse.clone(), None).unwrap();
        let facts: Vec<&Fact> = entries.iter().map(Entry::fact).collect();
        let rules = terse.rules().hash().clone();
        assert_eq!(facts, [&Fact::RulesAdopted { rules }]);
        assert_eq!(eng.cases_spec().cases_hash(), &cases_hash);
        assert_eq!(eng.rules(), terse.rules());
        let again = eng.adopt_spec(terse.clone(), None).unwrap();
        assert_eq!(again.len(), 0);
        let replayed = reopened(eng.store().clone()).unwrap();
        assert_eq!(replayed.rules(), terse.rules());
    }

    #[test]
    fn replay_refuses_a_missing_or_tampered_rules_artifact() {
        let mut eng = started();
        eng.adopt_spec(spec("terse"), None).unwrap();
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

    fn honest() -> MemoryTrailStore {
        let mut eng = started();
        let lead = RoleName::new("lead").unwrap();
        eng.set_role_availability(lead, RoleAvailability::Away, None)
            .unwrap();
        eng.adopt_spec(spec("terse"), None).unwrap();
        eng.store().clone()
    }

    fn swap_content(entries: &mut [StoredEntry], a: usize, b: usize) {
        let (x, y) = (entries[a].clone(), entries[b].clone());
        for (at, from) in [(a, y), (b, x)] {
            let to = &mut entries[at];
            (to.kind, to.payload, to.case_id) = (from.kind, from.payload, from.case_id);
            to.provenance = from.provenance;
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum Forgery {
        Repeat,
        OtherFactBefore,
        OtherFactAfter,
        RulesBeforeSpec,
    }

    const FORGERIES: [(Forgery, &str); 4] = [
        (Forgery::Repeat, "repeats the current rules"),
        (
            Forgery::OtherFactBefore,
            "shares its batch with other facts",
        ),
        (Forgery::OtherFactAfter, "shares its batch with other facts"),
        (Forgery::RulesBeforeSpec, "adoption needs its own batch"),
    ];

    fn forge(forgery: Forgery, e: &mut Vec<StoredEntry>) {
        let n = e.len();
        let at = |back: usize| n.checked_sub(back).unwrap();
        let (spec_at, other_at, rules_at) = (at(3), at(2), at(1));
        match forgery {
            Forgery::Repeat => {
                let mut again = e[rules_at].clone();
                again.seq = again.seq.map(|seq| seq.checked_add(1).unwrap());
                again.id = format!("f-{:06}", n.checked_add(1).unwrap());
                again.batch_id = String::from("b-999999");
                e.push(again);
            }
            Forgery::OtherFactBefore => e[rules_at].batch_id = e[other_at].batch_id.clone(),
            Forgery::OtherFactAfter => {
                swap_content(e, other_at, rules_at);
                e[rules_at].batch_id = e[other_at].batch_id.clone();
            }
            Forgery::RulesBeforeSpec => {
                swap_content(e, spec_at, rules_at);
                swap_content(e, other_at, rules_at);
                e[other_at].batch_id = e[spec_at].batch_id.clone();
            }
        }
    }

    #[test]
    fn replay_refuses_each_misplaced_rules_adopted() {
        let store = honest();
        let honest_entries = store.read_all().unwrap();
        let n = honest_entries.len();
        let kinds: Vec<&str> = honest_entries[n.checked_sub(3).unwrap()..]
            .iter()
            .map(|e| e.kind.as_str())
            .collect();
        assert_eq!(
            kinds,
            ["spec-adopted", "role-availability-changed", "rules-adopted"]
        );
        let validators = ValidatorRegistry::new();
        for (forgery, reason) in FORGERIES {
            let mut entries = honest_entries.clone();
            forge(forgery, &mut entries);
            let forged =
                MemoryTrailStore::from_parts(store.read_spec_artifacts().unwrap(), entries)
                    .with_rules_artifacts(store.read_rules_artifacts().unwrap());
            match replay_from_store(&forged, &validators).map(|_| ()) {
                Err(ReplayError::InvalidAdoption { reason: got }) => {
                    assert!(got.contains(reason), "{forgery:?}: {got}");
                }
                other => panic!("{forgery:?}: expected InvalidAdoption, got {other:?}"),
            }
        }
    }
}
