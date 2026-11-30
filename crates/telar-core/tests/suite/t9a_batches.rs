#[cfg(test)]
mod tests {
    use telar_core::trail::MemoryTrailStore;
    use telar_core::trail::{Seq, TrailStore};
    use telar_core::world::TimestampMs;

    use serde_json::{Value, json};
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use telar_core::case::{
        CheckOutcome, DebtSubject::State, Engine, EngineError, OpenCaseRequest, ReplayError,
        replay_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, EvaluatorId, InstallationSpec, NamespacedName, ProtocolName,
        RoleName, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{ExtensionObservation, ExtensionPoint, InputDigest, StepIndex};
    use telar_core::world::{CheckEvaluator, Evaluation, EvaluatorError, ManualClock};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"t9a-batches","governedBy":"ops","schemas":{"str":{"kind":"string","nonEmpty":true},"node":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"probe-args":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"reader-ans":{"kind":"union","tag":"_tag","variants":{"Mark":{"kind":"struct","fields":{}},"End":{"kind":"struct","fields":{}},"Rename":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"},"reader":{"view":"lineage"}},"checks":{"world.ready":{"input":"probe-args"},"guild.probe":{"input":"probe-args","evaluator":"guild.probe"}},"actions":{},"messages":{},"root":"outcome","protocols":{"reading":{"states":["open","mid","fin"],"start":"open","final":["fin"],"data":"node","children":[],"steps":[{"name":"mark","from":"open","to":"mid","needs":[{"kind":"answer","roles":["reader"],"shape":"reader-ans","variants":["Mark"]}],"then":[]},{"name":"end","from":"mid","to":"fin","needs":[{"kind":"answer","roles":["reader"],"shape":"reader-ans","variants":["End"]}],"then":[]},{"name":"rename","from":"mid","to":"mid","bound":{"max":5,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["reader"],"shape":"reader-ans","variants":["Rename"]}],"then":[{"kind":"record-data","mode":"set","targetField":"head","fromAnswerField":"head"}]}]},"outcome":{"states":["working","seen","matched","done"],"start":"working","final":["done"],"data":"node","children":["reading"],"steps":[{"name":"see-mid","from":"working","to":"seen","needs":[{"kind":"children","protocol":"reading","condition":"state","state":"mid","allowEmpty":false}],"then":[]},{"name":"see-match","from":"seen","to":"matched","needs":[{"kind":"children","protocol":"reading","condition":"state","state":"mid","where":{"childField":"head","parentField":"head"},"allowEmpty":false}],"then":[]},{"name":"finish","from":"matched","to":"done","needs":[{"kind":"children","protocol":"reading","condition":"ended","allowEmpty":false}],"then":[]}]},"solo":{"states":["waiting","done"],"start":"waiting","final":["done"],"data":"node","children":[],"steps":[{"name":"go","from":"waiting","to":"done","needs":[{"kind":"check","check":"world.ready","args":{"head":{"$field":"head"}}},{"kind":"check","check":"guild.probe","args":{"head":{"$field":"head"}}}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    #[derive(Debug)]
    struct Counting(Rc<Cell<usize>>);

    impl CheckEvaluator for Counting {
        fn evaluate(&mut self, _: &EvaluatorId, _: &DataMap) -> Result<Evaluation, EvaluatorError> {
            self.0.set(self.0.get().saturating_add(1));
            Ok(Evaluation::fail(None))
        }
    }

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn data(head: &str) -> DataMap {
        BTreeMap::from([(
            String::from("head"),
            parse_exact_json(&json!(head).to_string()).unwrap(),
        )])
    }

    fn proto(name: &str) -> ProtocolName {
        ProtocolName::new(name).unwrap()
    }

    fn engine() -> (Eng, Rc<Cell<usize>>) {
        let calls = Rc::new(Cell::new(0));
        let eng = Engine::new(
            InstallationSpec::from_json(SPEC).unwrap(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(Counting(Rc::clone(&calls))), None),
        )
        .unwrap();
        (eng, calls)
    }

    fn copy_of(store: &MemoryTrailStore) -> MemoryTrailStore {
        MemoryTrailStore::from_parts(
            store.read_spec_artifacts().unwrap(),
            store.read_all().unwrap(),
        )
    }

    fn reopen(store: MemoryTrailStore) -> Result<Eng, EngineError> {
        Engine::open_existing(
            store,
            ManualClock::new(TimestampMs::new(900)),
            ValidatorRegistry::new(),
            (Box::new(Counting(Rc::default())), |_hook| Ok(None)),
        )
    }

    fn replay_error(store: &MemoryTrailStore) -> ReplayError {
        replay_from_store_with(
            store,
            &ValidatorRegistry::new(),
            &mut Counting(Rc::default()),
        )
        .unwrap_err()
    }

    fn reopen_error(store: &MemoryTrailStore) -> ReplayError {
        let EngineError::Replay(err) = reopen(copy_of(store)).unwrap_err() else {
            panic!("expected a replay error");
        };
        err
    }

    fn answer(eng: &mut Eng, case: &CaseId, seat: &SeatId, raw: &Value) {
        let payload: DataMap = raw
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), parse_exact_json(&v.to_string()).unwrap()))
            .collect();
        let admitted = eng.admit_answer(case, seat, State, &payload).unwrap();
        eng.submit_answer(seat, admitted).unwrap();
    }

    struct World {
        eng: Eng,
        calls: Rc<Cell<usize>>,
        parent: CaseId,
        child: CaseId,
        reader: SeatId,
        waiting_on_plugin: CaseId,
    }

    fn world() -> World {
        let (mut eng, calls) = engine();
        let waiting_on_plugin = eng.open_case(&proto("solo"), data("solo")).unwrap().case_id;
        let ready = CheckId::new("world.ready").unwrap();
        eng.observe_check(&ready, &data("solo"), CheckOutcome::Passed, None)
            .unwrap();
        let parent = eng
            .open_case(&proto("outcome"), data("alpha"))
            .unwrap()
            .case_id;
        let child = eng
            .open_case_with(OpenCaseRequest {
                protocol: proto("reading"),
                parent: Some(parent.clone()),
                for_role: None,
                scope: None,
                data: data("beta"),
            })
            .unwrap()
            .case_id;
        let reader = eng
            .bind_seat(
                RoleName::new("reader").unwrap(),
                SeatKey::Case {
                    case_id: child.clone(),
                },
            )
            .unwrap()
            .seat_id;
        World {
            eng,
            calls,
            parent,
            child,
            reader,
            waiting_on_plugin,
        }
    }

    fn state(eng: &Eng, case: &CaseId) -> String {
        eng.snapshot(case).unwrap().state().as_str().to_owned()
    }

    fn assert_replays_on_both_paths(eng: &Eng) {
        let replayed =
            replay_from_store_with(eng.store(), eng.validators(), &mut Counting(Rc::default()))
                .unwrap();
        assert_eq!(replayed.cases(), &eng.snapshots());
        let reopened = reopen(copy_of(eng.store())).unwrap();
        assert_eq!(reopened.snapshots(), eng.snapshots());
    }

    #[test]
    fn child_nonfinal_state_and_data_touch_parent_without_calling_unrelated_plugin() {
        let mut w = world();
        let baseline = w.calls.get();
        assert!(baseline > 0, "the plugin ran while its case was touched");
        assert_eq!(state(&w.eng, &w.parent), "working");

        answer(&mut w.eng, &w.child, &w.reader, &json!({"_tag": "Mark"}));
        assert_eq!(state(&w.eng, &w.child), "mid");
        assert_eq!(state(&w.eng, &w.parent), "seen");
        assert_eq!(w.calls.get(), baseline);

        let rename = json!({"_tag": "Rename", "head": "alpha"});
        answer(&mut w.eng, &w.child, &w.reader, &rename);
        assert_eq!(state(&w.eng, &w.child), "mid");
        assert_eq!(state(&w.eng, &w.parent), "matched");
        assert_eq!(state(&w.eng, &w.waiting_on_plugin), "waiting");
        assert_eq!(w.calls.get(), baseline);
        assert_replays_on_both_paths(&w.eng);
    }

    fn batches(store: &MemoryTrailStore) -> Vec<Vec<usize>> {
        let mut out: Vec<Vec<usize>> = Vec::new();
        for (idx, entry) in store.entries().iter().enumerate() {
            match out.last_mut() {
                Some(last) if store.entries()[last[0]].batch_id == entry.batch_id => last.push(idx),
                Some(_) | None => out.push(vec![idx]),
            }
        }
        out
    }

    #[test]
    fn batch_timestamp_mismatch_fails_both_replay_paths() {
        let mut w = world();
        answer(&mut w.eng, &w.child, &w.reader, &json!({"_tag": "Mark"}));
        assert_replays_on_both_paths(&w.eng);
        let store = w.eng.store();
        let multi: Vec<Vec<usize>> = batches(store).into_iter().filter(|b| b.len() > 1).collect();
        assert!(
            multi.iter().any(|b| b.len() >= 3),
            "a cascading batch exists"
        );
        for idx in multi.into_iter().flatten() {
            let mut entries = store.read_all().unwrap();
            entries[idx].at_ms += 1;
            let tampered =
                MemoryTrailStore::from_parts(store.read_spec_artifacts().unwrap(), entries);
            for err in [replay_error(&tampered), reopen_error(&tampered)] {
                assert!(
                    matches!(&err, ReplayError::InconsistentBatchTimestamp { batch_id }
                        if batch_id == &store.entries()[idx].batch_id),
                    "entry {idx}: {err:?}"
                );
            }
        }
    }

    #[test]
    fn checked_entries_and_contiguous_batches_come_before_the_timestamp_check() {
        let mut w = world();
        answer(&mut w.eng, &w.child, &w.reader, &json!({"_tag": "Mark"}));
        let store = w.eng.store();
        let groups = batches(store);
        let multi = groups.iter().find(|b| b.len() > 1).unwrap();
        let mut entries = store.read_all().unwrap();
        entries[multi[1]].at_ms += 1;
        let skewed = MemoryTrailStore::from_parts(store.read_spec_artifacts().unwrap(), entries);
        let mut entries = skewed.read_all().unwrap();
        let last = entries.len() - 1;

        let mut malformed_entries = entries.clone();
        malformed_entries[last].kind = String::from("not-a-fact");
        let malformed =
            MemoryTrailStore::from_parts(skewed.read_spec_artifacts().unwrap(), malformed_entries);
        for err in [replay_error(&malformed), reopen_error(&malformed)] {
            assert!(matches!(err, ReplayError::InvalidTrailEntry(_)), "{err:?}");
        }

        entries[last]
            .batch_id
            .clone_from(&store.entries()[0].batch_id);
        let split = MemoryTrailStore::from_parts(skewed.read_spec_artifacts().unwrap(), entries);
        for err in [replay_error(&split), reopen_error(&split)] {
            assert!(matches!(err, ReplayError::SplitBatch { .. }), "{err:?}");
        }
    }

    fn observation(step: u64) -> ExtensionObservation {
        let point = ExtensionPoint::parse("input:guild.config-check").unwrap();
        let digest = InputDigest::from_call(&json!({"kind": "guild.config-check"}), None).unwrap();
        let entries = BTreeMap::from([(
            NamespacedName::new("guild.config-errors").unwrap(),
            json!([]),
        )]);
        ExtensionObservation::new(StepIndex::new(step).unwrap(), point, digest, entries).unwrap()
    }

    #[test]
    fn record_extension_observation_commits_in_its_own_batch_and_replays() {
        let mut w = world();
        let baseline = w.calls.get();
        let before = w.eng.store().read_all().unwrap().len();
        w.eng.clock_mut().set(TimestampMs::new(500));
        let entry = w
            .eng
            .record_extension_observation(observation(0), Some(String::from("guild-config")))
            .unwrap();
        let stored = &w.eng.store().read_all().unwrap();
        assert_eq!(stored.len(), before + 1);
        assert_eq!(
            entry.seq().map(Seq::as_u64),
            Some(u64::try_from(before + 1).unwrap())
        );
        assert_eq!(entry.at(), TimestampMs::new(500));
        assert_eq!(entry.provenance().reference(), Some("guild-config"));
        assert_eq!(stored[before].batch_id, entry.batch_id().as_str());
        assert_ne!(stored[before - 1].batch_id, stored[before].batch_id);
        assert_eq!(w.calls.get(), baseline, "no plugin ran for the observation");

        let ready = CheckId::new("world.ready").unwrap();
        w.eng
            .observe_check(&ready, &data("solo"), CheckOutcome::Passed, None)
            .unwrap();
        let ids: Vec<String> = batches(w.eng.store())
            .iter()
            .map(|b| w.eng.store().entries()[b[0]].batch_id.clone())
            .collect();
        let want: Vec<String> = (1..=ids.len()).map(|n| format!("b-{n:06}")).collect();
        assert_eq!(ids, want);

        let replayed = replay_from_store_with(
            w.eng.store(),
            w.eng.validators(),
            &mut Counting(Rc::default()),
        )
        .unwrap();
        let reopened = reopen(copy_of(w.eng.store())).unwrap();
        for seen in [
            replayed.extension_observations(),
            reopened.extension_observations(),
        ] {
            assert_eq!(seen, w.eng.extension_observations());
            assert_eq!(seen.len(), 1);
        }
    }
}
