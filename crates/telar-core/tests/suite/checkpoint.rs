#[cfg(test)]
mod tests {
    use core::cell::Cell;
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};
    use telar_core::case::{
        CHECKPOINT_FORMAT_VERSION, CaseMove, CaseSnapshot, CheckOutcome, DebtSubject, Engine,
        EngineCheckpoint, EngineError, OpenCaseRequest, RoleAvailability, SendMessageRequest,
    };
    use telar_core::protocol::{
        CaseId, CasesHash, CheckId, DataMap, InstallationSpec, JsonNumber, MessageKindName,
        NonEmptyString, ProtocolName, RoleName, RulesSpec, StoredInstallationSpec, UpcasterId,
        ValidatorRegistry, parse_exact_json, sha256_hex,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{
        CaseUpcast, Entry, MemoryTrailStore, ReadingsScope, Seq, SourceEvent, StoreError,
        StoredEntry, StoredProvenance, StoredRulesArtifact, StoredSpecArtifact, TrailHeadMeta,
        TrailStore, WaitTarget, Work, WorkEvidence,
    };
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type MemEngine = Engine<MemoryTrailStore, ManualClock>;
    type CheckpointList = Vec<(u64, EngineCheckpoint)>;
    type RichHistory = (MemoryTrailStore, CheckpointList);

    #[derive(Clone, Copy)]
    enum SpecMode {
        V1,
        V2(&'static str),
    }

    fn obj(val: &Value) -> DataMap {
        parse_exact_json(&val.to_string())
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    }

    fn work_proto(upcaster: Option<&str>) -> Value {
        let mut work = json!({
            "states": ["open", "done"],
            "start": "open",
            "final": ["done"],
            "data": "data",
            "children": ["child"],
            "steps": [
                {
                    "name": "ping", "from": "open", "to": "open",
                    "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Ping"]}],
                    "then": [{"kind": "emit-message", "toRole": "lead", "messageKind": "ask", "payloadMap": {"note": {"$literal": "hi"}}}],
                    "bound": {"max": 2, "onLimit": "lead"}
                },
                {
                    "name": "finish", "from": "open", "to": "done",
                    "needs": [
                        {"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Done"]},
                        {"kind": "check", "check": "gate.ok", "args": {"area": {"$field": "area"}}}
                    ],
                    "then": [{"kind": "emit-message", "toRole": "lead", "messageKind": "ask", "payloadMap": {"note": {"$literal": "closed-ack"}}}]
                }
            ]
        });
        if let Some(up) = upcaster {
            work["upcaster"] = json!(up);
        }
        work
    }

    fn spec_with_version(mode: SpecMode, rules_tag: &str) -> InstallationSpec {
        let mut fields = json!({
            "title": {"schema": {"kind": "string", "nonEmpty": true}},
            "area": {"schema": {"kind": "string", "nonEmpty": true}}
        });
        let upcaster = match mode {
            SpecMode::V1 => None,
            SpecMode::V2(up) => {
                fields["tag"] = json!({"schema": {"kind": "string", "nonEmpty": true}});
                Some(up)
            }
        };
        let raw = json!({
            "format": "telar.spec/1",
            "name": "checkpoint-parity",
            "schemas": {
                "data": {"kind": "struct", "fields": fields},
                "child-data": {"kind": "struct", "fields": {"title": {"schema": {"kind": "string", "nonEmpty": true}}}},
                "choice": {
                    "kind": "union", "tag": "_tag",
                    "variants": {"Ping": {"kind": "struct", "fields": {}}, "Done": {"kind": "struct", "fields": {}}}
                },
                "note": {"kind": "struct", "fields": {"note": {"schema": {"kind": "string", "nonEmpty": true}}}},
                "check-args": {"kind": "struct", "fields": {"area": {"schema": {"kind": "string", "nonEmpty": true}}}}
            },
            "classes": {"ops": {"authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false}},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {"gate.ok": {"input": "check-args"}, "gate.wait": {"input": "check-args"}},
            "actions": {},
            "messages": {
                "ask": {
                    "payload": "note", "template": "{{note}}",
                    "ack": {"kind": "answer", "shape": "note", "within": 60000, "onMiss": [{"kind": "redeliver"}]}
                }
            },
            "rules": {"mode": rules_tag},
            "root": "work",
            "protocols": {
                "work": work_proto(upcaster),
                "child": {
                    "states": ["open", "done"], "start": "open", "final": ["done"], "data": "child-data", "children": [],
                    "steps": [{"name": "close", "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Done"]}], "then": []}]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_json_str(&raw.to_string())
            .unwrap()
            .admit()
            .unwrap()
    }

    fn submit(
        engine: &mut MemEngine,
        case_id: &CaseId,
        seat_id: &SeatId,
        subject: DebtSubject,
        payload: &Value,
    ) {
        let admitted = engine
            .admit_answer(case_id, seat_id, subject, &obj(payload))
            .unwrap();
        engine.submit_answer(seat_id, admitted).unwrap();
    }

    fn snap_ckpt(eng: &MemEngine, out: &mut CheckpointList) {
        if let Some(ckpt) = eng.export_checkpoint().unwrap() {
            out.push((eng.last_seq(), ckpt));
        }
    }

    fn open_initial_cases(engine: &mut MemEngine) -> (SeatId, CaseId, CaseId, CaseId) {
        let _lead = engine
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let worker = engine
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let c1 = engine
            .open_case_from_source(
                OpenCaseRequest {
                    protocol: ProtocolName::new("work").unwrap(),
                    parent: None,
                    for_role: None,
                    scope: None,
                    data: obj(&json!({"title": "pinned", "area": "alpha"})),
                },
                SourceEvent {
                    instance: NonEmptyString::new("src-1").unwrap(),
                    source: NonEmptyString::new("gh").unwrap(),
                    key: NonEmptyString::new("ev-1").unwrap(),
                    at: NonEmptyString::new("2026-12-11T00:00:00Z").unwrap(),
                },
            )
            .unwrap()
            .unwrap()
            .case_id;
        let c2 = engine
            .open_case(
                &ProtocolName::new("work").unwrap(),
                obj(&json!({"title": "to-move", "area": "beta"})),
            )
            .unwrap()
            .case_id;
        let c3 = engine
            .open_case(
                &ProtocolName::new("work").unwrap(),
                obj(&json!({"title": "wait-target", "area": "gamma"})),
            )
            .unwrap()
            .case_id;
        (worker, c1, c2, c3)
    }

    fn apply_work_and_waits(
        engine: &mut MemEngine,
        worker: &SeatId,
        (c1, c2, c3): (&CaseId, &CaseId, &CaseId),
        checkpoints: &mut CheckpointList,
    ) {
        engine
            .record_work(
                worker,
                Work {
                    id: NonEmptyString::new("work-1").unwrap(),
                    started_at: NonEmptyString::new("2026-12-11T00:00:00Z").unwrap(),
                    ended_at: NonEmptyString::new("2026-12-11T00:00:01Z").unwrap(),
                    evidence: None,
                    cases: Vec::new(),
                    outcome: None,
                    profile: None,
                    session: None,
                },
            )
            .unwrap();
        submit(
            engine,
            c1,
            worker,
            DebtSubject::State,
            &json!({"_tag": "Ping"}),
        );
        pass_gate(engine, "alpha");
        snap_ckpt(engine, checkpoints);
        submit(
            engine,
            c1,
            worker,
            DebtSubject::State,
            &json!({"_tag": "Done"}),
        );
        snap_ckpt(engine, checkpoints);
        pass_gate(engine, "beta");
        engine
            .record_wait(
                c2,
                worker,
                vec![
                    WaitTarget::Case {
                        case_id: c3.clone(),
                    },
                    WaitTarget::Check {
                        check: CheckId::new("gate.wait").unwrap(),
                        args: obj(&json!({"area": "beta"})),
                    },
                ],
                Some(NonEmptyString::new("waiting on peer and gate").unwrap()),
            )
            .unwrap();
        snap_ckpt(engine, checkpoints);
    }

    fn pass_gate(engine: &mut MemEngine, area: &str) {
        engine
            .observe_check(
                &CheckId::new("gate.ok").unwrap(),
                &obj(&json!({"area": area})),
                CheckOutcome::Passed,
                None,
            )
            .unwrap();
    }

    fn build_rich_history() -> RichHistory {
        let v1 = spec_with_version(SpecMode::V1, "v1");
        let v2 = spec_with_version(SpecMode::V2("demo/upcaster/add-tag/1"), "v2");
        let mut engine = Engine::new(
            v1,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let mut checkpoints = Vec::new();
        snap_ckpt(&engine, &mut checkpoints);
        let (worker, c1, c2, c3) = open_initial_cases(&mut engine);
        snap_ckpt(&engine, &mut checkpoints);
        apply_work_and_waits(&mut engine, &worker, (&c1, &c2, &c3), &mut checkpoints);
        engine.adopt_spec(v2, None).unwrap();
        snap_ckpt(&engine, &mut checkpoints);
        engine
            .move_cases(&[CaseMove {
                case: c2,
                upcast: Some(CaseUpcast {
                    upcaster: UpcasterId::new("demo/upcaster/add-tag/1").unwrap(),
                    data: obj(&json!({"title": "to-move", "area": "beta", "tag": "upgraded"})),
                }),
            }])
            .unwrap();
        engine
            .set_role_availability(RoleName::new("lead").unwrap(), RoleAvailability::Away, None)
            .unwrap();
        engine
            .send_message(SendMessageRequest {
                case_id: c3,
                seat_id: worker,
                to_role: RoleName::new("lead").unwrap(),
                message_kind: MessageKindName::new("ask").unwrap(),
                payload: obj(&json!({"note": "direct"})),
            })
            .unwrap();
        snap_ckpt(&engine, &mut checkpoints);
        (engine.store().clone(), checkpoints)
    }

    fn assert_engines_equal(a: &mut MemEngine, b: &mut MemEngine) {
        assert_eq!(a.last_seq(), b.last_seq());
        assert_eq!(a.cases_spec().cases_hash(), b.cases_spec().cases_hash());
        assert_eq!(a.rules(), b.rules());
        assert_eq!(a.snapshots(), b.snapshots());
        assert_eq!(a.seats(), b.seats());
        assert_eq!(a.role_availability(), b.role_availability());
        assert_eq!(a.awaited_checks(), b.awaited_checks());
        assert_eq!(a.pending_actions(), b.pending_actions());
        assert_eq!(a.open_receipts(), b.open_receipts());
        assert_eq!(a.next_deadline(), b.next_deadline());
        assert_eq!(a.extension_observations(), b.extension_observations());
        assert_eq!(a.last_at(), b.last_at());
        assert_eq!(a.cost_index(), b.cost_index());
        let src = NonEmptyString::new("src-1").unwrap();
        assert_eq!(a.source_last(&src), b.source_last(&src));
        let slots = |eng: &Engine<MemoryTrailStore, ManualClock>| {
            let cp = eng.export_checkpoint().unwrap();
            serde_json::to_value(cp).unwrap()["body"]["table"]["slot_cases"].clone()
        };
        assert_eq!(slots(a), slots(b));
        for cid in a.snapshots().keys() {
            assert_eq!(a.debts(cid), b.debts(cid));
            assert_eq!(a.next_steps(cid), b.next_steps(cid));
            assert_eq!(a.case_progress(cid), b.case_progress(cid));
            assert_eq!(a.active_wait(cid), b.active_wait(cid));
            assert_eq!(a.case_timing(cid), b.case_timing(cid));
            assert_eq!(a.case_children(cid), b.case_children(cid));
            assert_eq!(a.case_seat_answerable(cid), b.case_seat_answerable(cid));
            assert_eq!(a.case_open_receipts(cid), b.case_open_receipts(cid));
        }
        for sid in a.seats().keys() {
            assert_eq!(a.seat_debts(sid), b.seat_debts(sid));
            assert_eq!(a.seat_messages(sid), b.seat_messages(sid));
        }
        let open_data = obj(&json!({"title": "counter-check", "area": "z", "tag": "t"}));
        let oa = a
            .open_case(&ProtocolName::new("work").unwrap(), open_data.clone())
            .unwrap();
        let ob = b
            .open_case(&ProtocolName::new("work").unwrap(), open_data)
            .unwrap();
        assert_eq!(oa.case_id, ob.case_id);
        assert_eq!(oa.entries.len(), ob.entries.len());
        assert_eq!(oa.entries[0].id(), ob.entries[0].id());
        assert_eq!(oa.entries[0].batch_id(), ob.entries[0].batch_id());
    }

    #[test]
    fn checkpoint_plus_delta_equals_full_replay_at_every_seq() {
        let (store, checkpoints) = build_rich_history();
        let head_seq = store.head_meta().unwrap().unwrap().last_seq.as_u64();
        assert!(checkpoints.len() >= 5);
        for (seq, ckpt) in checkpoints {
            let wire = serde_json::to_string(&ckpt).unwrap();
            let decoded: EngineCheckpoint = serde_json::from_str(&wire).unwrap();
            assert_eq!(decoded.format_version(), CHECKPOINT_FORMAT_VERSION);
            assert_eq!(decoded.last_seq(), seq);
            let mut from_ckpt = open_ckpt(&store, &decoded).unwrap();
            assert_eq!(from_ckpt.1, head_seq - seq);
            assert_eq!(from_ckpt.0.facts_replayed(), head_seq - seq);
            let mut full = Engine::open_existing(
                store.clone(),
                ManualClock::new(TimestampMs::new(9_000)),
                ValidatorRegistry::new(),
                (Box::new(NoEvaluators), |_| Ok(None)),
            )
            .unwrap();
            assert_eq!(full.facts_replayed(), head_seq);
            assert_engines_equal(&mut from_ckpt.0, &mut full);
        }
    }

    fn resign_body(val: &mut Value) {
        let typed: EngineCheckpoint = serde_json::from_value(val.clone()).unwrap();
        let serialized = serde_json::to_string(&typed).unwrap();
        let body_raw = serialized
            .split_once("\"body\":")
            .unwrap()
            .1
            .strip_suffix('}')
            .unwrap();
        val["body_digest"] = json!(sha256_hex(body_raw));
    }

    fn assert_ckpt_invalid(
        store: &MemoryTrailStore,
        ckpt: &EngineCheckpoint,
        expected_reason: &str,
    ) {
        let err = open_ckpt(store, ckpt).unwrap_err();
        let EngineError::CheckpointInvalid { reason } = err else {
            panic!("expected CheckpointInvalid, got {err:?}");
        };
        assert!(
            reason.contains(expected_reason),
            "expected reason containing {expected_reason:?}, got {reason:?}"
        );
    }

    #[test]
    fn checkpoint_empty_trail_invalid_headers_and_corrupt_body_rejected() {
        let (store, checkpoints) = build_rich_history();
        let (_, valid) = checkpoints.last().unwrap().clone();
        assert_eq!(valid.format_version(), CHECKPOINT_FORMAT_VERSION);
        assert_ckpt_invalid(&MemoryTrailStore::new(), &valid, "trail is empty");
        let mut wrong_ver = serde_json::to_value(&valid).unwrap();
        wrong_ver["format_version"] = json!(CHECKPOINT_FORMAT_VERSION.saturating_add(1));
        assert_ckpt_invalid(
            &store,
            &serde_json::from_value(wrong_ver).unwrap(),
            "unsupported checkpoint version",
        );
        for (field, bad, expected) in [
            ("last_seq", json!(0), "last_seq must be >= 1"),
            (
                "first_fact_digest",
                json!("0".repeat(64)),
                "first fact does not match",
            ),
            (
                "last_seq",
                json!(valid.last_seq().saturating_add(10)),
                "trail head seq is behind",
            ),
            (
                "last_fact_digest",
                json!("f".repeat(64)),
                "last fact does not match",
            ),
        ] {
            let mut val = serde_json::to_value(&valid).unwrap();
            val["body"][field] = bad;
            resign_body(&mut val);
            assert_ckpt_invalid(&store, &serde_json::from_value(val).unwrap(), expected);
        }
        assert_corrupt_body_rejected(&store, &valid);
    }

    fn assert_corrupt_body_rejected(store: &MemoryTrailStore, valid: &EngineCheckpoint) {
        let mut dropped_case = serde_json::to_value(valid).unwrap();
        dropped_case["body"]["table"]["cases"]
            .as_object_mut()
            .unwrap()
            .clear();
        assert_ckpt_invalid(
            store,
            &serde_json::from_value(dropped_case).unwrap(),
            "body digest mismatch",
        );
        let mut bad_counter = serde_json::to_value(valid).unwrap();
        bad_counter["body"]["counters"][0] = json!(999);
        assert_ckpt_invalid(
            store,
            &serde_json::from_value(bad_counter).unwrap(),
            "body digest mismatch",
        );
    }

    #[test]
    fn checkpoint_rejects_non_positive_case_snapshot_visit_in_deserializer() {
        let (_, checkpoints) = build_rich_history();
        let (_, valid) = checkpoints.last().unwrap();
        let val = serde_json::to_value(valid).unwrap();
        let mut snap = val["body"]["table"]["cases"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()["snapshot"]
            .clone();
        snap["visit"] = json!(0);
        assert!(serde_json::from_value::<CaseSnapshot>(snap.clone()).is_err());
        snap["visit"] = json!(-1);
        assert!(serde_json::from_value::<CaseSnapshot>(snap).is_err());
    }

    #[derive(Clone, Copy)]
    enum TargetCase {
        First,
        Second,
    }

    fn build_two_case_engine_answering(target_case: TargetCase) -> MemEngine {
        let spec = spec_with_version(SpecMode::V1, "v1");
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let c1 = eng
            .open_case(
                &ProtocolName::new("work").unwrap(),
                obj(&json!({"title": "first", "area": "a"})),
            )
            .unwrap()
            .case_id;
        let c2 = eng
            .open_case(
                &ProtocolName::new("work").unwrap(),
                obj(&json!({"title": "second", "area": "a"})),
            )
            .unwrap()
            .case_id;
        pass_gate(&mut eng, "a");
        let target = match target_case {
            TargetCase::First => &c1,
            TargetCase::Second => &c2,
        };
        submit(
            &mut eng,
            target,
            &worker,
            DebtSubject::State,
            &json!({"_tag": "Done"}),
        );
        eng
    }

    #[test]
    fn checkpoint_distinguishes_distinct_trails_with_identical_counter_ids() {
        let eng_a = build_two_case_engine_answering(TargetCase::First);
        let eng_b = build_two_case_engine_answering(TargetCase::Second);
        let ckpt_a = eng_a.export_checkpoint().unwrap().unwrap();
        let ckpt_b = eng_b.export_checkpoint().unwrap().unwrap();
        let store_a = eng_a.store();
        let store_b = eng_b.store();
        assert_eq!(ckpt_a.last_seq(), ckpt_b.last_seq());
        let ids_a: Vec<String> = store_a
            .read_all()
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect();
        let ids_b: Vec<String> = store_b
            .read_all()
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(ids_a, ids_b);
        assert_ne!(ckpt_a.last_fact_digest(), ckpt_b.last_fact_digest());
        assert_ckpt_invalid(store_b, &ckpt_a, "last fact does not match");
        assert_ckpt_invalid(store_a, &ckpt_b, "last fact does not match");
        assert!(open_ckpt(store_a, &ckpt_a).is_ok());
        assert!(open_ckpt(store_b, &ckpt_b).is_ok());
    }

    #[test]
    fn checkpoint_boundary_identity_limit_with_equal_boundaries_and_divergent_interior() {
        let mut eng_a = build_two_case_engine_answering(TargetCase::First);
        let mut eng_b = build_two_case_engine_answering(TargetCase::Second);
        let shared_third = obj(&json!({"title": "shared-third", "area": "a"}));
        eng_a
            .open_case(&ProtocolName::new("work").unwrap(), shared_third.clone())
            .unwrap();
        eng_b
            .open_case(&ProtocolName::new("work").unwrap(), shared_third)
            .unwrap();
        let ckpt_a = eng_a.export_checkpoint().unwrap().unwrap();
        let ckpt_b = eng_b.export_checkpoint().unwrap().unwrap();
        assert_eq!(ckpt_a.last_seq(), ckpt_b.last_seq());
        assert_eq!(ckpt_a.first_fact_digest(), ckpt_b.first_fact_digest());
        assert_eq!(ckpt_a.last_fact_digest(), ckpt_b.last_fact_digest());
        assert_ne!(ckpt_a.body_digest(), ckpt_b.body_digest());

        let (restored_on_b, delta) = open_ckpt(eng_b.store(), &ckpt_a).unwrap();
        assert_eq!(delta, 0);
        let full_b = Engine::open_existing(
            eng_b.store().clone(),
            ManualClock::new(TimestampMs::new(9_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        assert_ne!(restored_on_b.snapshots(), full_b.snapshots());
    }

    fn open_ckpt(
        store: &MemoryTrailStore,
        ckpt: &EngineCheckpoint,
    ) -> Result<(MemEngine, u64), EngineError> {
        Engine::open_from_checkpoint(
            store.clone(),
            ManualClock::new(TimestampMs::new(9_000)),
            ValidatorRegistry::new(),
            (&[], ckpt),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .map_err(|b| b.0)
    }

    #[derive(Debug)]
    struct CountingStore {
        inner: MemoryTrailStore,
        read_all_calls: Cell<u64>,
        read_since_calls: Cell<u64>,
    }

    impl TrailStore for CountingStore {
        fn put_spec_artifact(
            &mut self,
            cases_hash: &CasesHash,
            canonical_cases_json: &str,
            stored_at: TimestampMs,
        ) -> Result<(), StoreError> {
            self.inner
                .put_spec_artifact(cases_hash, canonical_cases_json, stored_at)
        }
        fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError> {
            self.inner.read_spec_artifacts()
        }
        fn put_rules_artifact(
            &mut self,
            rules: &RulesSpec,
            at: TimestampMs,
        ) -> Result<(), StoreError> {
            self.inner.put_rules_artifact(rules, at)
        }
        fn read_rules_artifacts(&self) -> Result<Vec<StoredRulesArtifact>, StoreError> {
            self.inner.read_rules_artifacts()
        }
        fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError> {
            self.inner.append_batch(entries)
        }
        fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError> {
            self.read_all_calls
                .set(self.read_all_calls.get().saturating_add(1));
            self.inner.read_all()
        }
        fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError> {
            self.read_since_calls
                .set(self.read_since_calls.get().saturating_add(1));
            self.inner.read_since(after)
        }
        fn head_meta(&self) -> Result<Option<TrailHeadMeta>, StoreError> {
            self.inner.head_meta()
        }
        fn fact_digest_at(&self, seq: Seq) -> Result<Option<String>, StoreError> {
            self.inner.fact_digest_at(seq)
        }
    }

    #[test]
    fn checkpoint_open_performs_zero_full_scans_and_only_reads_delta() {
        let (store, checkpoints) = build_rich_history();
        let (_, head_ckpt) = checkpoints.last().unwrap();
        let counting_head = CountingStore {
            inner: store.clone(),
            read_all_calls: Cell::new(0),
            read_since_calls: Cell::new(0),
        };
        let (engine, delta) = Engine::open_from_checkpoint(
            counting_head,
            ManualClock::new(TimestampMs::new(9_000)),
            ValidatorRegistry::new(),
            (&[], head_ckpt),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        assert_eq!(delta, 0);
        assert_eq!(engine.store().read_all_calls.get(), 0);
        assert_eq!(engine.store().read_since_calls.get(), 0);

        let (mid_seq, mid_ckpt) = &checkpoints[1];
        let head_seq = store.head_meta().unwrap().unwrap().last_seq.as_u64();
        let counting_mid = CountingStore {
            inner: store,
            read_all_calls: Cell::new(0),
            read_since_calls: Cell::new(0),
        };
        let (engine, delta) = Engine::open_from_checkpoint(
            counting_mid,
            ManualClock::new(TimestampMs::new(9_000)),
            ValidatorRegistry::new(),
            (&[], mid_ckpt),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        assert_eq!(delta, head_seq - mid_seq);
        assert_eq!(engine.store().read_all_calls.get(), 0);
        assert_eq!(engine.store().read_since_calls.get(), 1);
    }

    fn legacy_seed_store(spec: &InstallationSpec) -> MemoryTrailStore {
        let hash = spec.cases().cases_hash().as_str().to_owned();
        let legacy_open = StoredEntry {
            seq: Some(1),
            batch_id: String::from("b-000001"),
            id: String::from("f-000001"),
            at_ms: 500,
            spec_version: hash.clone(),
            case_id: Some(String::from("c-000001")),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("open"),
            },
            kind: String::from("case-opened"),
            payload: parse_exact_json(
                r#"{"case_id":"c-000001","protocol":"work","data":{"title":"legacy","area":"a"}}"#,
            )
            .unwrap(),
        };
        let mut store = MemoryTrailStore::from_parts(
            vec![StoredSpecArtifact {
                cases_hash: hash,
                canonical_json: spec.cases().canonical_cases_json().to_owned(),
                stored_at_ms: 500,
            }],
            vec![legacy_open],
        );
        store
            .put_rules_artifact(spec.rules(), TimestampMs::new(500))
            .unwrap();
        store
    }

    fn build_mixed_rule_version_store() -> (MemoryTrailStore, EngineCheckpoint) {
        let spec = spec_with_version(SpecMode::V1, "v1");
        let mut eng = Engine::open_existing(
            legacy_seed_store(&spec),
            ManualClock::new(TimestampMs::new(600)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap()
        .with_role_bindings(spec.roster().bindings.clone());
        let ckpt_at_1 = eng.export_checkpoint().unwrap().unwrap();
        let _lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap();
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let c2 = eng
            .open_case(
                &ProtocolName::new("work").unwrap(),
                obj(&json!({"title": "current", "area": "b"})),
            )
            .unwrap()
            .case_id;
        pass_gate(&mut eng, "b");
        submit(
            &mut eng,
            &c2,
            &worker,
            DebtSubject::State,
            &json!({"_tag": "Done"}),
        );
        (eng.store().clone(), ckpt_at_1)
    }

    #[test]
    fn checkpoint_preserves_mixed_rule_versions_and_closed_case_open_acks() {
        let (final_store, ckpt_at_1) = build_mixed_rule_version_store();
        let head_seq = final_store.head_meta().unwrap().unwrap().last_seq.as_u64();
        let wire = serde_json::to_string(&ckpt_at_1).unwrap();
        let decoded: EngineCheckpoint = serde_json::from_str(&wire).unwrap();
        let (mut from_ckpt, delta) = open_ckpt(&final_store, &decoded).unwrap();
        assert_eq!(delta, head_seq - 1);
        assert_ne!(from_ckpt.open_receipts().len(), 0);
        let mut full = Engine::open_existing(
            final_store,
            ManualClock::new(TimestampMs::new(9_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap();
        assert_eq!(from_ckpt.open_receipts(), full.open_receipts());
        assert_eq!(from_ckpt.next_deadline(), full.next_deadline());
        assert_eq!(from_ckpt.snapshots(), full.snapshots());
        for cid in full.snapshots().keys() {
            assert_eq!(from_ckpt.debts(cid), full.debts(cid));
            assert_eq!(from_ckpt.next_steps(cid), full.next_steps(cid));
        }
        let open_data = obj(&json!({"title": "post-mixed", "area": "c"}));
        assert_eq!(
            from_ckpt
                .open_case(&ProtocolName::new("work").unwrap(), open_data.clone())
                .unwrap()
                .case_id,
            full.open_case(&ProtocolName::new("work").unwrap(), open_data)
                .unwrap()
                .case_id
        );
    }

    fn build_v2_timing_work_engine() -> (MemEngine, SeatId, CaseId) {
        let spec = spec_with_version(SpecMode::V1, "v1");
        let mut eng = Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let c1 = eng
            .open_case(
                &ProtocolName::new("work").unwrap(),
                obj(&json!({"title": "one", "area": "a"})),
            )
            .unwrap()
            .case_id;
        eng.clock_mut().set(TimestampMs::new(2_500));
        pass_gate(&mut eng, "a");
        submit(
            &mut eng,
            &c1,
            &worker,
            DebtSubject::State,
            &json!({"_tag": "Done"}),
        );
        eng.clock_mut().set(TimestampMs::new(3_000));
        let ne = |s: &str| NonEmptyString::new(s).unwrap();
        let usd = (ne("usd"), JsonNumber::parse("1.25").unwrap());
        let ev = WorkEvidence {
            refs: Vec::new(),
            status: None,
            readings_scope: Some(ReadingsScope::Work),
            readings: BTreeMap::from([usd]),
        };
        let work = Work {
            id: ne("w-usd"),
            started_at: ne("2026-12-11T00:00:00Z"),
            ended_at: ne("2026-12-11T00:00:05Z"),
            evidence: Some(ev),
            cases: vec![c1.clone()],
            outcome: None,
            profile: None,
            session: None,
        };
        eng.record_work(&worker, work).unwrap();
        (eng, worker, c1)
    }

    #[test]
    fn checkpoint_v2_preserves_timing_and_cost_index_and_rejects_v1() {
        assert_eq!(CHECKPOINT_FORMAT_VERSION, 2);
        let (eng, worker, c1) = build_v2_timing_work_engine();
        let ckpt = eng.export_checkpoint().unwrap().unwrap();
        assert_eq!(ckpt.format_version(), 2);
        let (restored, delta) = open_ckpt(eng.store(), &ckpt).unwrap();
        assert_eq!(delta, 0);
        let timing = restored.case_timing(&c1).unwrap();
        assert_eq!(timing.0, TimestampMs::new(1_000));
        assert_eq!(timing.1, Some(TimestampMs::new(2_500)));
        assert_eq!(timing.2, TimestampMs::new(2_500));
        let (acts, work) = restored.cost_index();
        assert_eq!(work.len(), 1);
        assert_eq!(work[0].3.as_deref(), Some("1.25"));
        assert_ne!(acts.get(&worker).unwrap().len(), 0);

        let mut v1_header = serde_json::to_value(&ckpt).unwrap();
        v1_header["format_version"] = json!(1);
        assert_ckpt_invalid(
            eng.store(),
            &serde_json::from_value(v1_header).unwrap(),
            "unsupported checkpoint version 1",
        );

        let mut legacy_v1 = serde_json::to_value(&ckpt).unwrap();
        legacy_v1["format_version"] = json!(1);
        let table = legacy_v1["body"]["table"].as_object_mut().unwrap();
        table.remove("seat_acts");
        table.remove("recorded_work");
        assert!(serde_json::from_value::<EngineCheckpoint>(legacy_v1).is_err());
    }

    const SLOT_INDEX_SPEC: &str = r#"{
        "format": "telar.spec/1",
        "name": "slot-index-proof",
        "schemas": {"empty": {"kind": "struct", "fields": {}}},
        "classes": {},
        "roles": {"worker": {"view": "all"}},
        "checks": {}, "actions": {}, "messages": {},
        "root": "plain",
        "protocols": {
            "work": {
                "states": ["queued", "building", "done"],
                "start": "queued", "final": ["done"], "data": "empty", "children": [],
                "slots": {"build": ["building"]},
                "steps": [
                    {"name": "enter", "from": "queued", "to": "building",
                     "needs": [{"kind": "slot", "slot": "build"}], "then": []},
                    {"name": "finish", "from": "building", "to": "done",
                     "needs": [{"kind": "answer", "roles": ["worker"], "shape": "empty"}], "then": []}
                ]
            },
            "other": {
                "states": ["queued", "running", "done"],
                "start": "queued", "final": ["done"], "data": "empty", "children": [],
                "slots": {"other": ["running"]},
                "steps": [
                    {"name": "enter", "from": "queued", "to": "running",
                     "needs": [{"kind": "slot", "slot": "other"}], "then": []},
                    {"name": "finish", "from": "running", "to": "done",
                     "needs": [{"kind": "answer", "roles": ["worker"], "shape": "empty"}], "then": []}
                ]
            },
            "plain": {
                "states": ["open", "done"], "start": "open", "final": ["done"],
                "data": "empty", "children": [],
                "steps": [
                    {"name": "finish", "from": "open", "to": "done",
                     "needs": [{"kind": "answer", "roles": ["worker"], "shape": "empty"}], "then": []}
                ]
            }
        },
        "roster": {"seating": {}, "bindings": {"worker": {"by": "all"}}, "caps": {}, "grants": {}, "slots": {"build": 1, "other": 1}}
    }"#;

    fn slot_index_spec() -> InstallationSpec {
        StoredInstallationSpec::from_json_str(SLOT_INDEX_SPEC)
            .unwrap()
            .admit()
            .unwrap()
    }

    fn seed_slot_world(unrelated_pairs: usize) -> (MemEngine, SeatId, CaseId, CaseId) {
        let mut eng = Engine::new(
            slot_index_spec(),
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let work = ProtocolName::new("work").unwrap();
        let c1 = eng.open_case(&work, DataMap::new()).unwrap().case_id;
        let c2 = eng.open_case(&work, DataMap::new()).unwrap().case_id;
        let other = ProtocolName::new("other").unwrap();
        let plain = ProtocolName::new("plain").unwrap();
        for _ in 0..unrelated_pairs {
            eng.open_case(&other, DataMap::new()).unwrap();
            eng.open_case(&plain, DataMap::new()).unwrap();
        }
        (eng, worker, c1, c2)
    }

    fn resign_checkpoint_without_slot_occupant(
        ckpt: &EngineCheckpoint,
        slot: &str,
        drop_case: &CaseId,
    ) -> EngineCheckpoint {
        let mut val = serde_json::to_value(ckpt).unwrap();
        let arr = val["body"]["table"]["slot_cases"][slot]
            .as_array_mut()
            .unwrap();
        arr.retain(|v| v.as_str() != Some(drop_case.as_str()));
        let parsed: EngineCheckpoint = serde_json::from_value(val).unwrap();
        let raw = serde_json::to_string(&parsed).unwrap();
        let body_idx = raw.find("\"body\":").unwrap();
        let body_start = body_idx.saturating_add("\"body\":".len());
        let body_end = raw.len().saturating_sub(1);
        let body_json = raw.get(body_start..body_end).unwrap();
        let digest = sha256_hex(body_json);
        let patched = raw.replace(parsed.body_digest(), &digest);
        serde_json::from_str(&patched).unwrap()
    }

    #[test]
    fn rejected_checkpoint_returns_same_store_for_single_open_fallback() {
        let (eng, _, c1) = build_v2_timing_work_engine();
        let ckpt = eng.export_checkpoint().unwrap().unwrap();
        for tamper in [true, false] {
            let mut v = serde_json::to_value(&ckpt).unwrap();
            if tamper {
                v["format_version"] = json!(1);
            } else {
                v["body_digest"] = json!("0".repeat(64));
            }
            let bad: EngineCheckpoint = serde_json::from_value(v).unwrap();
            let store = CountingStore {
                inner: eng.store().clone(),
                read_all_calls: Cell::new(0),
                read_since_calls: Cell::new(0),
            };
            let err = Engine::open_from_checkpoint(
                store,
                ManualClock::new(TimestampMs::new(9_000)),
                ValidatorRegistry::new(),
                (&[], &bad),
                (Box::new(NoEvaluators), |_| Ok(None)),
            )
            .err()
            .unwrap();
            assert!(matches!(err.0, EngineError::CheckpointInvalid { .. }));
            assert_eq!(err.1.read_all_calls.get(), 0);
            assert_eq!(err.1.read_since_calls.get(), 0);
            let recovered = Engine::open_existing_with_specs(
                err.1,
                ManualClock::new(TimestampMs::new(9_000)),
                ValidatorRegistry::new(),
                &[],
                (Box::new(NoEvaluators), |_| Ok(None)),
            )
            .unwrap();
            assert_eq!(recovered.store().read_all_calls.get(), 1);
            assert!(recovered.snapshot(&c1).is_some());
        }
    }

    #[test]
    fn slot_index_tracks_only_slot_members_and_slot_queries_never_scan_unrelated_cases() {
        let (eng_small, _, s_c1, s_c2) = seed_slot_world(0);
        let (mut eng, worker, c1, c2) = seed_slot_world(50);
        let slot_ids = |e: &MemEngine, slot: &str| -> Vec<String> {
            let cp = e.export_checkpoint().unwrap().unwrap();
            serde_json::to_value(cp).unwrap()["body"]["table"]["slot_cases"][slot]
                .as_array()
                .map_or_default(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
        };
        assert_eq!(
            slot_ids(&eng_small, "build"),
            vec![s_c1.as_str().to_owned(), s_c2.as_str().to_owned()]
        );
        assert_eq!(
            slot_ids(&eng, "build"),
            vec![c1.as_str().to_owned(), c2.as_str().to_owned()]
        );
        assert_eq!(eng.awaited_cases(&c2), BTreeSet::from([c1.clone()]));

        let ckpt = eng.export_checkpoint().unwrap().unwrap();
        let mutated = resign_checkpoint_without_slot_occupant(&ckpt, "build", &c1);
        let (eng_mut, delta) = open_ckpt(eng.store(), &mutated).unwrap();
        assert_eq!(delta, 0);
        assert_eq!(eng_mut.snapshot(&c1).unwrap().state().as_str(), "building");
        assert!(eng_mut.awaited_cases(&c2).is_empty());

        submit(&mut eng, &c1, &worker, DebtSubject::State, &json!({}));
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "done");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "building");
        assert_eq!(slot_ids(&eng, "build"), vec![c2.as_str().to_owned()]);
        let (eng_delta, delta2) = open_ckpt(eng.store(), &ckpt).unwrap();
        assert!(delta2 > 0);
        assert_eq!(slot_ids(&eng_delta, "build"), vec![c2.as_str().to_owned()]);

        submit(&mut eng, &c2, &worker, DebtSubject::State, &json!({}));
        assert_eq!(slot_ids(&eng, "build"), Vec::<String>::new());
    }
}
