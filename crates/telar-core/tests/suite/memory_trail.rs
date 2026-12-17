#[cfg(test)]
mod tests {
    use core::ptr;
    use serde_json::json;
    use telar_core::case::{CheckOutcome, Engine, replay_from_store};
    use telar_core::protocol::{
        CasesHash, CheckId, DataMap, InstallationSpec, JsonInteger, ProtocolName,
        ValidatorRegistry, parse_exact_json,
    };
    use telar_core::trail::{MemoryTrailStore, Seq, StoreError, TrailStore};
    use telar_core::world::{CheckEvaluator, ManualClock, NoEvaluators, TimestampMs};

    const GATED_SPEC_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-gated-check.spec.json");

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

    fn renumbered(seq: fn(u64) -> u64) -> Eng {
        let old = released().store().clone();
        let mut entries = old.read_all().unwrap();
        for e in &mut entries {
            e.seq = e.seq.map(seq);
        }
        let artifacts = old.read_spec_artifacts().unwrap();
        let store = MemoryTrailStore::from_parts(artifacts, entries);
        let none = |_: Option<&_>| Ok(None);
        let plugins: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), none);
        let clock = ManualClock::new(TimestampMs::new(200));
        Engine::open_existing(store, clock, ValidatorRegistry::new(), plugins).unwrap()
    }

    fn assert_appends_after_the_highest_sequence(seq: fn(u64) -> u64) {
        let mut eng = renumbered(seq);
        let last = eng.store().read_all().unwrap().last().unwrap().seq.unwrap();
        let release = ProtocolName::new("release").unwrap();
        let next = parse_exact_json(&json!("2.0.0").to_string()).unwrap();
        let input = DataMap::from([(String::from("version"), next)]);
        eng.open_case(&release, input).unwrap();
        let appended = eng.store().read_since(Seq::new(last).unwrap()).unwrap();
        assert_eq!(appended.first().and_then(|e| e.seq), last.checked_add(1));
        let store = eng.store().clone();
        let none = |_: Option<&_>| Ok(None);
        let plugins: (Box<dyn CheckEvaluator>, _) = (Box::new(NoEvaluators), none);
        let clock = ManualClock::new(TimestampMs::new(300));
        let reopened = Engine::open_existing(store, clock, ValidatorRegistry::new(), plugins);
        assert_eq!(reopened.unwrap().snapshots(), eng.snapshots());
    }

    #[test]
    fn a_trail_with_sequence_gaps_replays_after_an_append() {
        assert_appends_after_the_highest_sequence(|s| s.saturating_mul(2).saturating_sub(1));
    }

    #[test]
    fn a_trail_that_starts_after_one_replays_after_an_append() {
        assert_appends_after_the_highest_sequence(|s| s.saturating_add(100));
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
    fn prefixes_share_artifacts_but_append_independently() {
        let store = released().store().clone();
        let before = store.read_all().unwrap();
        let mut prefix = store.prefix(1).unwrap();
        assert_eq!(prefix.entries(), &before[..1]);
        let sibling = prefix.clone();
        assert_eq!(prefix.read_spec_artifacts(), store.read_spec_artifacts());
        assert_eq!(prefix.read_rules_artifacts(), store.read_rules_artifacts());
        assert!(store.prefix(before.len().saturating_add(1)).is_none());
        prefix
            .append_batch(&[before[1].clone().check().unwrap()])
            .unwrap();
        let first = store.iter_entries().next().unwrap();
        assert!(ptr::eq(first, prefix.iter_entries().next().unwrap()));
        assert!(ptr::eq(first, sibling.iter_entries().next().unwrap()));
        assert_eq!(prefix.entries(), &before[..2]);
        assert_eq!(sibling.entries(), &before[..1]);
        assert_eq!(store.entries(), before);
    }

    #[test]
    fn appending_to_a_unique_store_refreshes_the_slice_only_on_success() {
        let before = released().store().read_all().unwrap();
        let mut store = MemoryTrailStore::default();
        let first = before[0].clone().check().unwrap();
        store.append_batch(&[first]).unwrap();
        assert_eq!(store.entries(), &before[..1]);
        let second = before[1].clone().check().unwrap();
        let duplicate = before[1].clone().check().unwrap();
        let err = store.append_batch(&[second, duplicate]).unwrap_err();
        assert!(matches!(err, StoreError::Constraint { .. }));
        assert_eq!(store.read_all().unwrap(), store.entries());
        assert_eq!(store.entries(), &before[..1]);
        store
            .append_batch(&[before[1].clone().check().unwrap()])
            .unwrap();
        assert_eq!(store.entries(), &before[..2]);
    }

    #[test]
    fn sequence_overflow_does_not_publish_a_partial_batch() {
        let before = released().store().read_all().unwrap();
        let mut last = before.last().unwrap().clone();
        last.id = String::from("boundary");
        last.seq = JsonInteger::MAX.checked_sub(1);
        let mut store = MemoryTrailStore::from_parts(Vec::new(), vec![last.clone()]);
        let batch = before[..2]
            .iter()
            .cloned()
            .map(|row| row.check().unwrap())
            .collect::<Vec<_>>();
        let err = store.append_batch(&batch).unwrap_err();
        assert!(matches!(err, StoreError::Backend { .. }));
        assert_eq!(store.entries(), &[last]);
        assert_eq!(store.read_all().unwrap(), store.entries());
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
