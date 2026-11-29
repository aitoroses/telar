#[cfg(test)]
mod tests {
    use serde_json::json;
    use telar_core::case::{CheckOutcome, Engine, replay_from_store};
    use telar_core::protocol::{
        CasesHash, CheckId, DataMap, InstallationSpec, ProtocolName, ValidatorRegistry,
        parse_exact_json,
    };
    use telar_core::trail::{Seq, StoreError, TrailStore};
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators, TimestampMs};
    use telar_store::memory::MemoryTrailStore;

    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn version() -> DataMap {
        let value = parse_exact_json(&json!("1.0.0").to_string()).unwrap();
        DataMap::from([(String::from("version"), value)])
    }

    fn released() -> Eng {
        let spec = InstallationSpec::from_json(GATED_SPEC_JSON).unwrap();
        let clock = ManualClock::new(TimestampMs::new(100));
        let store = MemoryTrailStore::new();
        let plugins: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), None);
        let mut eng = Engine::new(spec, store, clock, ValidatorRegistry::new(), plugins).unwrap();
        let release = ProtocolName::new("release").unwrap();
        eng.open_case(&release, version()).unwrap();
        let check = CheckId::new("release.ci-green").unwrap();
        let outcome = CheckOutcome::Passed;
        eng.observe_check(&check, &version(), outcome, None)
            .unwrap();
        eng
    }

    #[test]
    fn an_engine_on_the_memory_store_reopens_from_its_trail() {
        let eng = released();
        let store = eng.store().clone();
        let none = |_: Option<&_>| Ok(None);
        let plugins: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), none);
        let clock = ManualClock::new(TimestampMs::new(200));
        let reopened = Engine::open_existing(store, clock, ValidatorRegistry::new(), plugins);
        assert_eq!(reopened.unwrap().snapshots(), eng.snapshots());
        let world = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.cases(), &eng.snapshots());
    }

    #[test]
    fn a_batch_with_a_known_fact_id_appends_nothing() {
        let eng = released();
        let mut store = eng.store().clone();
        let before = store.read_all().unwrap();
        let again = [before[0].clone().check().unwrap()];
        let err = store.append_batch(&again).unwrap_err();
        assert!(matches!(err, StoreError::Constraint { .. }), "got {err}");
        assert_eq!(store.read_all().unwrap(), before);
    }

    #[test]
    fn read_since_returns_only_later_entries_in_order() {
        let store = released().store().clone();
        let all = store.read_all().unwrap();
        let later = store.read_since(Seq::new(1).unwrap()).unwrap();
        assert_eq!(later, all[1..]);
        let seqs: Vec<_> = all.iter().map(|e| e.seq).collect();
        let want: Vec<_> = (1..=u64::try_from(all.len()).unwrap()).map(Some).collect();
        assert_eq!(seqs, want);
    }

    #[test]
    fn a_spec_artifact_is_stored_once_and_never_replaced() {
        let mut store = released().store().clone();
        let artifact = store.read_spec_artifacts().unwrap().remove(0);
        let hash = CasesHash::new(&artifact.cases_hash).unwrap();
        let later = TimestampMs::new(300);
        store
            .put_spec_artifact(&hash, &artifact.canonical_json, later)
            .unwrap();
        assert_eq!(store.read_spec_artifacts().unwrap(), vec![artifact]);
        let err = store.put_spec_artifact(&hash, "{}", later).unwrap_err();
        assert!(matches!(err, StoreError::Constraint { .. }), "got {err}");
    }
}
