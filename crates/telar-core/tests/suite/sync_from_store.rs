#[cfg(test)]
mod tests {
    use core::cell::RefCell;
    use core::slice;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::rc::Rc;
    use telar_core::case::{DebtSubject, Engine, EngineError, ReplayError};
    use telar_core::protocol::RulesSpec;
    use telar_core::protocol::{
        CaseId, CasesHash, DataMap, InstallationSpec, ProtocolName, RoleBinding, RoleName,
        StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::StoredRulesArtifact;
    use telar_core::trail::{
        Entry, MemoryTrailStore, Seq, StoreError, StoredEntry, StoredProvenance,
        StoredSpecArtifact, TrailHeadMeta, TrailStore,
    };
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    #[derive(Clone, Default)]
    struct SharedStore(Rc<RefCell<MemoryTrailStore>>);

    impl SharedStore {
        fn snapshot(&self) -> MemoryTrailStore {
            self.0.borrow().clone()
        }

        fn replace(&self, next: MemoryTrailStore) {
            *self.0.borrow_mut() = next;
        }
    }

    impl TrailStore for SharedStore {
        fn put_spec_artifact(
            &mut self,
            cases_hash: &CasesHash,
            canonical_cases_json: &str,
            stored_at: TimestampMs,
        ) -> Result<(), StoreError> {
            self.0
                .borrow_mut()
                .put_spec_artifact(cases_hash, canonical_cases_json, stored_at)
        }

        fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
            self.0.borrow().read_spec_artifacts()
        }

        fn put_rules_artifact(
            &mut self,
            rules: &RulesSpec,
            at: TimestampMs,
        ) -> Result<(), StoreError> {
            self.0.borrow_mut().put_rules_artifact(rules, at)
        }

        fn read_rules_artifacts(&self) -> Result<Vec<StoredRulesArtifact>, StoreError> {
            self.0.borrow().read_rules_artifacts()
        }

        fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
            self.0.borrow_mut().append_batch(entries)
        }

        fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
            self.0.borrow().read_all()
        }

        fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError> {
            self.0.borrow().read_since(after)
        }

        fn head_meta(&self) -> Result<Option<TrailHeadMeta>, StoreError> {
            self.0.borrow().head_meta()
        }

        fn fact_digest_at(&self, seq: Seq) -> Result<Option<String>, StoreError> {
            self.0.borrow().fact_digest_at(seq)
        }
    }

    fn json_obj(val: &Value) -> DataMap {
        let exact = parse_exact_json(&val.to_string()).unwrap();
        exact.as_object().unwrap().clone()
    }

    fn work_steps(reopen_max: u64, finish_step_name: &str) -> Value {
        json!([
            {
                "name": "retry",
                "from": "open",
                "to": "open",
                "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Retry"]}],
                "then": [],
                "bound": {"max": reopen_max, "onLimit": "lead"}
            },
            {
                "name": finish_step_name,
                "from": "open",
                "to": "done",
                "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Done"]}],
                "then": []
            }
        ])
    }

    fn versioned_spec(reopen_max: u64, finish_step_name: &str) -> InstallationSpec {
        let raw = json!({
            "format": "telar.spec/1",
            "name": "sync-core-test",
            "schemas": {
                "empty": {"kind": "struct", "fields": {}},
                "choice": {
                    "kind": "union",
                    "tag": "_tag",
                    "variants": {
                        "Retry": {"kind": "struct", "fields": {}},
                        "Done": {"kind": "struct", "fields": {}}
                    }
                }
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "empty",
                    "children": [],
                    "steps": work_steps(reopen_max, finish_step_name)
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        let exact = parse_exact_json(&raw.to_string()).unwrap();
        StoredInstallationSpec::from_exact(exact).admit().unwrap()
    }

    fn seed_store(v1: &InstallationSpec) -> (SharedStore, CaseId, SeatId, SeatId) {
        let shared = SharedStore::default();
        let mut init = Engine::new(
            v1.clone(),
            shared.clone(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let opened = init
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap();
        let lead = init
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let worker = init
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        (shared, opened.case_id, lead, worker)
    }

    fn live_bindings() -> BTreeMap<RoleName, RoleBinding> {
        let all = |role: &str| (RoleName::new(role).unwrap(), RoleBinding::All);
        BTreeMap::from([all("lead"), all("worker")])
    }

    fn open_shared(shared: SharedStore, at: i64) -> Engine<SharedStore, ManualClock> {
        Engine::open_existing(
            shared,
            ManualClock::new(TimestampMs::new(at)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap()
        .with_role_bindings(live_bindings())
    }

    fn open_memory(store: MemoryTrailStore, at: i64) -> Engine<MemoryTrailStore, ManualClock> {
        Engine::open_existing(
            store,
            ManualClock::new(TimestampMs::new(at)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap()
        .with_role_bindings(live_bindings())
    }

    fn submit_choice<S: TrailStore>(
        eng: &mut Engine<S, ManualClock>,
        case_id: &CaseId,
        seat_id: &SeatId,
        tag: &str,
    ) -> Vec<Entry> {
        let admitted = eng
            .admit_answer(
                case_id,
                seat_id,
                DebtSubject::State,
                &json_obj(&json!({"_tag": tag})),
            )
            .unwrap();
        eng.submit_answer(seat_id, admitted).unwrap()
    }

    fn assert_same_engine_state<S1: TrailStore, S2: TrailStore>(
        eng_a: &Engine<S1, ManualClock>,
        eng_b: &Engine<S2, ManualClock>,
    ) {
        assert_eq!(
            eng_a.cases_spec().cases_hash(),
            eng_b.cases_spec().cases_hash()
        );
        assert_eq!(eng_a.snapshots(), eng_b.snapshots());
        assert_eq!(eng_a.seats(), eng_b.seats());
        for case_id in eng_a.snapshots().keys() {
            assert_eq!(eng_a.debts(case_id), eng_b.debts(case_id));
        }
        for seat_id in eng_a.seats().keys() {
            assert_eq!(eng_a.seat_view(seat_id), eng_b.seat_view(seat_id));
            assert_eq!(eng_a.seat_debts(seat_id), eng_b.seat_debts(seat_id));
            assert_eq!(eng_a.seat_brief(seat_id), eng_b.seat_brief(seat_id));
        }
    }

    fn commit_same_next_inputs<S1: TrailStore, S2: TrailStore>(
        eng_a: &mut Engine<S1, ManualClock>,
        eng_b: &mut Engine<S2, ManualClock>,
        case_id: &CaseId,
        worker: &SeatId,
    ) {
        let opened_a = eng_a
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap();
        let opened_b = eng_b
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap();
        assert_eq!(opened_a.case_id, opened_b.case_id);
        assert_eq!(opened_a.entries, opened_b.entries);

        let bound_a = eng_a
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap();
        let bound_b = eng_b
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap();
        assert_eq!(bound_a.seat_id, bound_b.seat_id);
        assert_eq!(bound_a.entries, bound_b.entries);

        let done_a = submit_choice(eng_a, case_id, worker, "Done");
        let done_b = submit_choice(eng_b, case_id, worker, "Done");
        assert_eq!(done_a, done_b);
        assert_same_engine_state(eng_a, eng_b);
    }

    #[test]
    fn sync_from_store_matches_fresh_open_after_foreign_answer_seat_and_adoption() {
        let v1 = versioned_spec(2, "finish");
        let v2 = versioned_spec(3, "complete");
        let (shared, case_id, _lead, worker) = seed_store(&v1);
        let mut eng_a = open_shared(shared.clone(), 300);

        let mut writer = open_shared(shared.clone(), 200);
        drop(submit_choice(&mut writer, &case_id, &worker, "Retry"));
        let extra_worker = writer
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        assert_eq!(writer.adopt_spec(v2.clone(), None).unwrap().len(), 1);

        let synced_at = eng_a
            .sync_from_store(slice::from_ref(v2.cases()), |_| Ok(None))
            .unwrap();
        assert!(synced_at.is_some());
        assert_eq!(eng_a.cases_spec().cases_hash(), v2.cases().cases_hash());

        let mut eng_b = open_memory(shared.snapshot(), 300);
        assert_same_engine_state(&eng_a, &eng_b);
        commit_same_next_inputs(&mut eng_a, &mut eng_b, &case_id, &extra_worker);
    }

    fn append_forged_entry(
        shared: &SharedStore,
        batch_id: &str,
        case_id: Option<&str>,
        kind: &str,
        payload: &Value,
    ) {
        let snap = shared.snapshot();
        let artifacts = snap.read_spec_artifacts().unwrap();
        let mut entries = snap.read_all().unwrap();
        let last = entries.last().unwrap().clone();
        let next_seq = last.seq.unwrap().saturating_add(1);
        entries.push(StoredEntry {
            seq: Some(next_seq),
            batch_id: batch_id.to_owned(),
            id: String::from("f-000099"),
            at_ms: last.at_ms.saturating_add(10),
            spec_version: last.spec_version,
            case_id: case_id.map(ToOwned::to_owned),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("engine"),
            },
            kind: kind.to_owned(),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        });
        shared.replace(MemoryTrailStore::from_parts(artifacts, entries));
    }

    #[test]
    fn sync_from_store_refuses_tampered_foreign_batches_identically_to_open() {
        let v1 = versioned_spec(2, "finish");
        let (shared_bad_step, _, _, _) = seed_store(&v1);
        let mut eng_bad = open_shared(shared_bad_step.clone(), 300);
        let before_snaps = eng_bad.snapshots();
        append_forged_entry(
            &shared_bad_step,
            "b-000099",
            Some("c-000001"),
            "step-taken",
            &json!({"case_id": "c-000001", "step": "finish", "from": "open", "to": "done", "visit": 1}),
        );
        let sync_err = eng_bad.sync_from_store(&[], |_| Ok(None)).unwrap_err();
        let open_err = Engine::open_existing(
            shared_bad_step.snapshot(),
            ManualClock::new(TimestampMs::new(300)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap_err();
        assert_eq!(sync_err.to_string(), open_err.to_string());
        assert_eq!(eng_bad.snapshots(), before_snaps);

        let (shared_split, _, _, _) = seed_store(&v1);
        let mut eng_split = open_shared(shared_split.clone(), 300);
        append_forged_entry(
            &shared_split,
            "b-000001",
            None,
            "clock-advanced",
            &json!({"at_ms": 200}),
        );
        let split_sync = eng_split.sync_from_store(&[], |_| Ok(None)).unwrap_err();
        let split_open = Engine::open_existing(
            shared_split.snapshot(),
            ManualClock::new(TimestampMs::new(300)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap_err();
        assert_eq!(split_sync.to_string(), split_open.to_string());
        assert!(split_sync.to_string().contains("b-000001"));
    }

    #[test]
    fn sync_from_store_with_nothing_new_is_a_no_op() {
        let v1 = versioned_spec(2, "finish");
        let (shared, case_id, _, worker) = seed_store(&v1);
        let mut eng_a = open_shared(shared.clone(), 300);
        let mut eng_b = open_memory(shared.snapshot(), 300);
        assert_eq!(eng_a.sync_from_store(&[], |_| Ok(None)).unwrap(), None);
        assert_same_engine_state(&eng_a, &eng_b);
        commit_same_next_inputs(&mut eng_a, &mut eng_b, &case_id, &worker);
    }

    fn fork_onto(
        base: &Engine<MemoryTrailStore, ManualClock>,
        suffix: Vec<StoredEntry>,
    ) -> Result<Engine<MemoryTrailStore, ManualClock>, EngineError> {
        base.fork(
            (suffix, &[]),
            ManualClock::new(TimestampMs::new(300)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
    }

    fn fork_memory(
        base: &Engine<MemoryTrailStore, ManualClock>,
        suffix: Vec<StoredEntry>,
    ) -> Engine<MemoryTrailStore, ManualClock> {
        fork_onto(base, suffix)
            .unwrap()
            .with_role_bindings(live_bindings())
    }

    fn suffix_after(
        base: &Engine<MemoryTrailStore, ManualClock>,
        longer: &MemoryTrailStore,
    ) -> Vec<StoredEntry> {
        longer.entries()[base.store().entries().len()..].to_vec()
    }

    #[test]
    fn a_fork_equals_a_fresh_open_of_its_trail_and_of_a_longer_trail() {
        let v1 = versioned_spec(2, "finish");
        let (shared, case_id, _, worker) = seed_store(&v1);
        let base = open_memory(shared.snapshot(), 300);
        let mut twin = fork_memory(&base, Vec::new());
        let mut reopened = open_memory(shared.snapshot(), 300);
        assert_same_engine_state(&twin, &reopened);
        commit_same_next_inputs(&mut twin, &mut reopened, &case_id, &worker);

        let mut writer = open_memory(shared.snapshot(), 300);
        drop(submit_choice(&mut writer, &case_id, &worker, "Retry"));
        let mut forked = fork_memory(&base, suffix_after(&base, writer.store()));
        assert_eq!(forked.store().entries(), writer.store().entries());
        assert_eq!(forked.sync_from_store(&[], |_| Ok(None)).unwrap(), None);
        let mut opened = open_memory(writer.store().clone(), 300);
        assert_same_engine_state(&forked, &opened);
        commit_same_next_inputs(&mut forked, &mut opened, &case_id, &worker);
    }

    #[test]
    fn first_fork_with_a_suffix_checks_preexisting_artifacts_even_after_an_empty_fork() {
        let v1 = versioned_spec(2, "finish");
        let (shared, _, _, _) = seed_store(&v1);
        let mut artifacts = shared.snapshot().read_spec_artifacts().unwrap();
        artifacts[0].canonical_json.push(' ');
        let store = MemoryTrailStore::from_parts(artifacts, Vec::new());
        let base = Engine::new(
            v1,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let child = fork_memory(&base, Vec::new());
        let err = fork_onto(&child, suffix_after(&child, &shared.snapshot())).unwrap_err();
        assert!(
            matches!(
                err,
                EngineError::Replay(ReplayError::ArtifactHashMismatch { .. })
            ),
            "{err}"
        );
    }

    #[test]
    fn a_fork_keeps_the_parent_artifacts_so_its_own_trail_reopens() {
        let v1 = versioned_spec(2, "finish");
        let (shared, case_id, _, worker) = seed_store(&v1);
        let base = open_memory(shared.snapshot(), 300);
        let mut writer = open_memory(shared.snapshot(), 300);
        drop(submit_choice(&mut writer, &case_id, &worker, "Retry"));
        for suffix in [Vec::new(), suffix_after(&base, writer.store())] {
            let mut forked = fork_memory(&base, suffix);
            let artifacts = forked.store().read_spec_artifacts().unwrap();
            assert_eq!(artifacts, base.store().read_spec_artifacts().unwrap());
            let mut twin = open_memory(forked.store().clone(), 300);
            commit_same_next_inputs(&mut forked, &mut twin, &case_id, &worker);
            let reopened = open_memory(forked.store().clone(), 300);
            assert_same_engine_state(&forked, &reopened);
        }
    }

    #[test]
    fn a_commit_on_a_fork_never_appends_to_its_parent() {
        let v1 = versioned_spec(2, "finish");
        let (shared, case_id, _, worker) = seed_store(&v1);
        let base = open_memory(shared.snapshot(), 300);
        let before = base.store().entries().to_vec();
        let mut forked = fork_memory(&base, Vec::new());
        drop(submit_choice(&mut forked, &case_id, &worker, "Retry"));
        assert!(forked.store().entries().len() > before.len());
        assert_eq!(base.store().entries(), before.as_slice());
        assert_same_engine_state(&base, &open_memory(shared.snapshot(), 300));
    }

    #[test]
    fn a_fork_refuses_a_suffix_that_does_not_extend_the_parent_trail() {
        let v1 = versioned_spec(2, "finish");
        let (shared, _, _, _) = seed_store(&v1);
        let base = open_memory(shared.snapshot(), 300);
        let err = fork_onto(&base, base.store().read_all().unwrap())
            .err()
            .unwrap();
        assert!(
            matches!(err, EngineError::Replay(ReplayError::InvalidSequence)),
            "{err}"
        );
    }
}
