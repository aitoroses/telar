#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{
        CasePhase, CheckOutcome, DebtSubject, Engine, EngineError, SendMessageRequest,
        replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CasesHash, CheckId, DataMap, InstallationSpec, MessageKindName, ProtocolName,
        RoleName, StoredInstallationSpec, ValidatorRegistry, canonicalize_json, parse_exact_json,
        sha256_hex,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{
        Entry, Fact, MemoryTrailStore, StoredEntry, StoredProvenance, StoredRulesArtifact,
        StoredSpecArtifact, TrailError,
    };
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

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
            "name": "adopt-core-test",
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

    fn new_engine(
        spec: InstallationSpec,
        store: MemoryTrailStore,
    ) -> Engine<MemoryTrailStore, ManualClock> {
        Engine::new(
            spec,
            store,
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn reopen_engine(store: MemoryTrailStore) -> Engine<MemoryTrailStore, ManualClock> {
        Engine::open_existing(
            store,
            ManualClock::new(TimestampMs::new(200)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap()
    }

    fn answer_choice(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        case_id: &CaseId,
        seat_id: &SeatId,
        tag: &str,
    ) -> Result<(), EngineError> {
        let admitted = eng.admit_answer(
            case_id,
            seat_id,
            DebtSubject::State,
            &json_obj(&json!({"_tag": tag})),
        )?;
        eng.submit_answer(seat_id, admitted)?;
        Ok(())
    }

    fn resolve_hold(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        case_id: &CaseId,
        gov: &SeatId,
    ) {
        let adm = eng
            .admit_answer(
                case_id,
                gov,
                DebtSubject::State,
                &json_obj(&json!({"_tag": "Hold", "rationale": "continue"})),
            )
            .unwrap();
        eng.submit_answer(gov, adm).unwrap();
    }

    fn steps_for_case(entries: &[StoredEntry], target: &CaseId) -> Vec<String> {
        let mut out = Vec::new();
        for raw in entries {
            let entry = raw.clone().check().unwrap();
            if let Fact::StepTaken { case_id, step, .. } = entry.fact()
                && case_id == target
            {
                out.push(step.as_str().to_owned());
            }
        }
        out
    }

    fn finish_both_cases_and_check_replay(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        (c1, c2): (&CaseId, &CaseId),
        (gov, worker): (&SeatId, &SeatId),
        (v1_hash, v2_hash): (&CasesHash, &CasesHash),
    ) {
        answer_choice(eng, c2, worker, "Retry").unwrap();
        answer_choice(eng, c2, worker, "Retry").unwrap();
        assert!(matches!(
            answer_choice(eng, c2, worker, "Retry"),
            Err(EngineError::BoundReached { .. })
        ));
        resolve_hold(eng, c1, gov);
        resolve_hold(eng, c2, gov);
        answer_choice(eng, c1, worker, "Done").unwrap();
        answer_choice(eng, c2, worker, "Done").unwrap();
        assert_eq!(eng.snapshot(c1).unwrap().phase(), CasePhase::Closed);
        assert_eq!(eng.snapshot(c2).unwrap().phase(), CasePhase::Closed);

        let entries = eng.store().entries();
        assert!(steps_for_case(entries, c1).contains(&String::from("finish-v1")));
        assert!(steps_for_case(entries, c2).contains(&String::from("finish-v2")));

        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases().get(c1).unwrap().phase(), CasePhase::Closed);
        assert_eq!(replayed.cases().get(c2).unwrap().phase(), CasePhase::Closed);
        assert_eq!(replayed.cases().get(c1).unwrap().spec_version(), v1_hash);
        assert_eq!(replayed.cases().get(c2).unwrap().spec_version(), v2_hash);
    }

    fn assert_binding_mismatch(eng: &mut Engine<MemoryTrailStore, ManualClock>, c1: &CaseId) {
        let case_lead = eng.bind_seat(
            RoleName::new("lead").unwrap(),
            SeatKey::Case {
                case_id: c1.clone(),
            },
        );
        assert!(matches!(
            case_lead,
            Err(EngineError::BindingKindMismatch { .. })
        ));
    }

    type Seeded = (
        Engine<MemoryTrailStore, ManualClock>,
        SeatId,
        SeatId,
        CaseId,
    );

    fn seed_v1(v1: InstallationSpec) -> Seeded {
        let mut eng = new_engine(v1, MemoryTrailStore::new());
        let gov = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let c1 = eng
            .open_case(&ProtocolName::new("work").unwrap(), BTreeMap::new())
            .unwrap()
            .case_id;
        (eng, gov, worker, c1)
    }

    #[test]
    fn open_v1_case_keeps_v1_steps_and_bounds_while_new_cases_run_v2_and_replay_matches() {
        let (v1, v2) = (
            versioned_spec(1, "finish-v1"),
            versioned_spec(2, "finish-v2"),
        );
        let (v1_hash, v2_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );
        assert_ne!(v1_hash, v2_hash);

        let (mut eng, gov, worker, c1) = seed_v1(v1);
        assert_binding_mismatch(&mut eng, &c1);

        let plan = eng.plan_adoption(&v2).unwrap();
        assert_eq!((&plan.previous, &plan.next), (&v1_hash, &v2_hash));
        assert_eq!(plan.open_by_version.get(&v1_hash), Some(&1));

        let entries = eng.adopt_spec(v2.clone(), None).unwrap();
        let [entry] = entries.as_slice() else {
            panic!("one spec-adopted entry, got {entries:?}")
        };
        assert!(matches!(entry.fact(), Fact::SpecAdopted { .. }));
        assert_eq!(entry.spec_version(), &v2_hash);
        assert_eq!(eng.adopt_spec(v2, None).unwrap().len(), 0);
        answer_choice(&mut eng, &c1, &worker, "Retry").unwrap();

        let mut eng = reopen_engine(eng.store().clone());
        assert_eq!(eng.cases_spec().cases_hash(), &v2_hash);
        assert!(matches!(
            answer_choice(&mut eng, &c1, &worker, "Retry"),
            Err(EngineError::BoundReached { .. })
        ));
        let c2 = eng
            .open_case(&ProtocolName::new("work").unwrap(), BTreeMap::new())
            .unwrap()
            .case_id;
        assert_eq!(eng.snapshot(&c1).unwrap().spec_version(), &v1_hash);
        assert_eq!(eng.snapshot(&c2).unwrap().spec_version(), &v2_hash);
        finish_both_cases_and_check_replay(
            &mut eng,
            (&c1, &c2),
            (&gov, &worker),
            (&v1_hash, &v2_hash),
        );
    }

    fn pin_steps(tag: &str, check_field: &str) -> Value {
        json!([
            {
                "name": format!("check-{tag}"),
                "from": "open",
                "to": "checked",
                "needs": [{
                    "kind": "check",
                    "check": "world.gate",
                    "args": {check_field: {"$field": check_field}}
                }],
                "then": []
            },
            {
                "name": format!("msg-{tag}"),
                "from": "checked",
                "to": "messaged",
                "needs": [{"kind": "message", "messageKind": "ping", "fromRoles": ["worker"]}],
                "then": []
            },
            {
                "name": format!("finish-{tag}"),
                "from": "messaged",
                "to": "done",
                "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Done"]}],
                "then": []
            }
        ])
    }

    fn pinned_messages() -> Value {
        json!({
            "note": {
                "payload": "msg",
                "template": "{{text}}",
                "ack": {
                    "kind": "read",
                    "within": 10,
                    "onMiss": [
                        {"kind": "redeliver"},
                        {"kind": "redeliver"},
                        {"kind": "redeliver"},
                        {"kind": "redeliver"}
                    ]
                }
            },
            "ping": {"payload": "msg", "template": "{{text}}", "ack": {"kind": "none"}}
        })
    }

    fn pinned_spec(tag: &str, gate_schema: &Value, check_field: &str) -> InstallationSpec {
        let raw = json!({
            "format": "telar.spec/1",
            "name": "adopt-pin-test",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "msg": {"kind": "struct", "fields": {"text": {"schema": {"kind": "ref", "schema": "str"}}}},
                "gate-args": gate_schema,
                "choice": {
                    "kind": "union",
                    "tag": "_tag",
                    "variants": {"Done": {"kind": "struct", "fields": {}}}
                }
            },
            "classes": {
                "ops": {
                    "authorizedRoles": ["lead"],
                    "requires": [],
                    "admitsImpossible": false,
                    "guide": "Only lead may govern adoption"
                }
            },
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {"world.gate": {"input": "gate-args"}},
            "actions": {},
            "messages": pinned_messages(),
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "checked", "messaged", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "gate-args",
                    "children": [],
                    "steps": pin_steps(tag, check_field)
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        let exact = parse_exact_json(&raw.to_string()).unwrap();
        StoredInstallationSpec::from_exact(exact).admit().unwrap()
    }

    fn send_text(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        (case_id, seat_id): (&CaseId, &SeatId),
        kind: &str,
        text: &str,
    ) -> Vec<Entry> {
        eng.send_message(SendMessageRequest {
            case_id: case_id.clone(),
            seat_id: seat_id.clone(),
            to_role: RoleName::new("lead").unwrap(),
            message_kind: MessageKindName::new(kind).unwrap(),
            payload: json_obj(&json!({"text": text})),
        })
        .unwrap()
    }

    fn assert_miss_batch_spec(batch: &[Entry], expected: &CasesHash) {
        assert!(matches!(batch[0].fact(), Fact::AckMissed { .. }));
        assert!(batch.iter().all(|entry| entry.spec_version() == expected));
    }

    fn exercise_v1_pinned_batches(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        (c1, worker): (&CaseId, &SeatId),
        (v1_hash, v2_hash): (&CasesHash, &CasesHash),
    ) -> CaseId {
        let work = ProtocolName::new("work").unwrap();
        eng.clock_mut().advance_ms(20).unwrap();
        let check_batch = eng
            .observe_check(
                &CheckId::new("world.gate").unwrap(),
                &json_obj(&json!({"legacy": "abc"})),
                CheckOutcome::Passed,
                None,
            )
            .unwrap();
        assert_miss_batch_spec(&check_batch, v1_hash);

        eng.clock_mut().advance_ms(20).unwrap();
        let msg_batch = send_text(eng, (c1, worker), "ping", "advance");
        assert_miss_batch_spec(&msg_batch, v1_hash);

        eng.clock_mut().advance_ms(20).unwrap();
        let opened_c2 = eng
            .open_case(&work, json_obj(&json!({"modern": 7})))
            .unwrap();
        assert!(matches!(
            opened_c2.entries[0].fact(),
            Fact::AckMissed { .. }
        ));
        assert_eq!(opened_c2.entries[0].spec_version(), v1_hash);
        let c2_open = opened_c2
            .entries
            .iter()
            .find(|entry| matches!(entry.fact(), Fact::CaseOpened { .. }))
            .unwrap();
        assert_eq!(c2_open.spec_version(), v2_hash);

        eng.clock_mut().advance_ms(20).unwrap();
        let admitted = eng
            .admit_answer(
                c1,
                worker,
                DebtSubject::State,
                &json_obj(&json!({"_tag": "Done"})),
            )
            .unwrap();
        let ans_batch = eng.submit_answer(worker, admitted).unwrap();
        assert_miss_batch_spec(&ans_batch, v1_hash);
        opened_c2.case_id
    }

    #[test]
    fn v1_case_answer_message_check_and_ack_miss_batch_replay_after_v2_adoption() {
        let v1_gate = json!({"kind": "struct", "fields": {"legacy": {"schema": {"kind": "ref", "schema": "str"}}}});
        let v2_gate = json!({"kind": "struct", "fields": {"modern": {"schema": {"kind": "number", "integer": true}}}});
        let v1 = pinned_spec("v1", &v1_gate, "legacy");
        let v2 = pinned_spec("v2", &v2_gate, "modern");
        let v1_hash = v1.cases().cases_hash().clone();
        let v2_hash = v2.cases().cases_hash().clone();

        let mut eng = new_engine(v1, MemoryTrailStore::new());
        let _gov = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let work = ProtocolName::new("work").unwrap();
        let c1 = eng
            .open_case(&work, json_obj(&json!({"legacy": "abc"})))
            .unwrap()
            .case_id;

        assert_eq!(eng.adopt_spec(v2, None).unwrap().len(), 1);
        send_text(&mut eng, (&c1, &worker), "note", "arm acks");
        let c2 = exercise_v1_pinned_batches(&mut eng, (&c1, &worker), (&v1_hash, &v2_hash));

        assert_eq!(
            steps_for_case(eng.store().entries(), &c1),
            vec!["check-v1", "msg-v1", "finish-v1"]
        );
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&c1).unwrap().phase(),
            CasePhase::Closed
        );
        assert_eq!(replayed.cases().get(&c1).unwrap().spec_version(), &v1_hash);
        assert_eq!(replayed.cases().get(&c2).unwrap().phase(), CasePhase::Open);
        assert_eq!(replayed.cases().get(&c2).unwrap().spec_version(), &v2_hash);
    }

    fn binding_spec(data: &Value, worker_binding: &Value) -> InstallationSpec {
        let raw = json!({
            "format": "telar.spec/1",
            "name": "adopt-binding-test",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "d": data,
                "ans": {"kind": "struct", "fields": {}}
            },
            "classes": {},
            "roles": {"worker": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "d",
                    "children": [],
                    "steps": [{"name": "end", "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["worker"], "shape": "ans"}], "then": []}]
                }
            },
            "roster": {"seating": {}, "bindings": {"worker": worker_binding}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_exact(parse_exact_json(&raw.to_string()).unwrap())
            .admit()
            .unwrap()
    }

    #[test]
    fn adoption_refuses_incompatible_role_binding_and_closes_seats_on_compatible_change() {
        let v1_data = json!({"kind": "struct", "fields": {"project": {"schema": {"kind": "ref", "schema": "str"}}}});
        let v2_data = json!({"kind": "struct", "fields": {"project": {"schema": {"kind": "ref", "schema": "str"}}, "area": {"schema": {"kind": "ref", "schema": "str"}}}});
        let v1 = binding_spec(&v1_data, &json!({"by": "all"}));
        let incompatible = binding_spec(&v2_data, &json!({"by": "field", "field": "area"}));
        let compatible = binding_spec(&v1_data, &json!({"by": "field", "field": "project"}));

        let mut eng = new_engine(v1, MemoryTrailStore::new());
        let old_seat = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let _c1 = eng
            .open_case(
                &ProtocolName::new("work").unwrap(),
                json_obj(&json!({"project": "alpha"})),
            )
            .unwrap()
            .case_id;

        let err = eng.adopt_spec(incompatible, None).unwrap_err();
        assert!(
            matches!(err, EngineError::AdoptionRefused { .. }),
            "{err:?}"
        );
        assert!(eng.seats().get(&old_seat).unwrap().as_active().is_some());

        let entries = eng.adopt_spec(compatible, None).unwrap();
        assert_eq!(entries.len(), 1);
        assert!(eng.seats().get(&old_seat).unwrap().as_active().is_some());
        assert!(!eng.seat_matches_binding(&old_seat));
        assert_eq!(eng.mismatched_seat_ids(), vec![old_seat.clone()]);
        eng.close_seat(&old_seat).unwrap();
        assert_eq!(eng.mismatched_seat_ids(), Vec::<SeatId>::new());
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
    }

    fn legacy_v0_7_0_cases_json(reopen_max: u64, finish_step: &str) -> (CasesHash, String) {
        let raw = json!({
            "format": "telar.spec/1",
            "name": "adopt-legacy-test",
            "governedBy": "ops",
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
                    "steps": work_steps(reopen_max, finish_step)
                }
            }
        });
        let canon = canonicalize_json(&raw).unwrap();
        let hash = CasesHash::new(sha256_hex(&canon)).unwrap();
        (hash, canon)
    }

    fn stored_entry(
        (seq, at_ms): (u64, i64),
        (batch, id): (&str, &str),
        (version, case_id): (&CasesHash, Option<&str>),
        (kind, method, payload): (&str, &str, Value),
    ) -> StoredEntry {
        StoredEntry {
            seq: Some(seq),
            batch_id: batch.to_owned(),
            id: id.to_owned(),
            at_ms,
            spec_version: version.as_str().to_owned(),
            case_id: case_id.map(str::to_owned),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: method.to_owned(),
            },
            kind: kind.to_owned(),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        }
    }

    fn seed_v0_7_0_trail() -> (MemoryTrailStore, CasesHash, CasesHash, String, String) {
        let (v1_hash, v1_json) = legacy_v0_7_0_cases_json(1, "finish-v1");
        let (v2_hash, v2_json) = legacy_v0_7_0_cases_json(2, "finish-v2");
        let roster_hash = sha256_hex(
            &canonicalize_json(&json!({
                "seating": {},
                "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}},
                "caps": {},
                "grants": {}
            }))
            .unwrap(),
        );
        let r1_json = canonicalize_json(&json!({"conventions": {"tone": "plain"}})).unwrap();
        let r1_hash = sha256_hex(&r1_json);
        let r2_json = canonicalize_json(&json!({"conventions": {"tone": "terse"}})).unwrap();
        let r2_hash = sha256_hex(&r2_json);
        let specs = vec![
            StoredSpecArtifact {
                cases_hash: v1_hash.as_str().to_owned(),
                canonical_json: v1_json,
                stored_at_ms: 10,
            },
            StoredSpecArtifact {
                cases_hash: v2_hash.as_str().to_owned(),
                canonical_json: v2_json,
                stored_at_ms: 20,
            },
        ];
        let rules = vec![
            StoredRulesArtifact {
                rules_hash: r1_hash.clone(),
                canonical_json: r1_json,
                stored_at_ms: 20,
            },
            StoredRulesArtifact {
                rules_hash: r2_hash.clone(),
                canonical_json: r2_json,
                stored_at_ms: 30,
            },
        ];
        let raw_entries = v0_7_0_entries(&v1_hash, &v2_hash, &roster_hash, (&r1_hash, &r2_hash));
        let store = MemoryTrailStore::from_parts(specs, raw_entries).with_rules_artifacts(rules);
        (store, v1_hash, v2_hash, roster_hash, r2_hash)
    }

    fn v0_7_0_entries(
        v1: &CasesHash,
        v2: &CasesHash,
        roster: &str,
        (r1, r2): (&str, &str),
    ) -> Vec<StoredEntry> {
        let open = |id| json!({"case_id": id, "protocol": "work", "origin": {"kind": "external"}, "data": {}});
        let bind = json!({"seat_id": "s-000001", "role": "lead", "binding": {"kind": "all"}});
        let adopt_spec = json!({"previous": v1.as_str(), "roster": roster, "class": "ops", "by_seat": "s-000001"});
        vec![
            stored_entry(
                (1, 10),
                ("b-000001", "f-000001"),
                (v1, None),
                ("seat-bound", "bind-seat", bind),
            ),
            stored_entry(
                (2, 20),
                ("b-000002", "f-000002"),
                (v1, Some("c-000001")),
                ("case-opened", "open", open("c-000001")),
            ),
            stored_entry(
                (3, 30),
                ("b-000003", "f-000003"),
                (v2, None),
                ("spec-adopted", "adopt", adopt_spec),
            ),
            stored_entry(
                (4, 30),
                ("b-000003", "f-000004"),
                (v2, None),
                (
                    "rules-adopted",
                    "adopt",
                    json!({"rules": r1, "by_seat": "s-000001"}),
                ),
            ),
            stored_entry(
                (5, 40),
                ("b-000004", "f-000005"),
                (v2, None),
                (
                    "rules-adopted",
                    "adopt",
                    json!({"rules": r2, "by_seat": "s-000001"}),
                ),
            ),
            stored_entry(
                (6, 50),
                ("b-000005", "f-000006"),
                (v2, Some("c-000002")),
                ("case-opened", "open", open("c-000002")),
            ),
        ]
    }

    fn assert_malformed_adoption(v1: &CasesHash, v2: &CasesHash, roster: &str, rules: &str) {
        let cases = [
            (
                "spec-adopted",
                json!({"previous": v1.as_str(), "roster": roster, "bogus": "x"}),
            ),
            (
                "spec-adopted",
                json!({"previous": v1.as_str(), "roster": roster, "class": 1}),
            ),
            ("rules-adopted", json!({"rules": rules, "bogus": "x"})),
            ("rules-adopted", json!({"rules": rules, "by_seat": 1})),
        ];
        for (i, (kind, payload)) in cases.into_iter().enumerate() {
            let seq = u64::try_from(i).unwrap().saturating_add(10);
            let entry = stored_entry(
                (seq, 100),
                ("b-000010", "f-000010"),
                (v2, None),
                (kind, "adopt", payload),
            );
            assert!(matches!(
                entry.check(),
                Err(TrailError::MalformedPayload { .. })
            ));
        }
    }

    #[test]
    fn replays_v0_7_0_adoption_events_without_rewriting_and_rejects_unknown_fields() {
        let (store, v1_hash, v2_hash, roster_hash, r2_hash) = seed_v0_7_0_trail();
        let before = store.entries().to_vec();

        let replayed = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        let c1 = CaseId::new("c-000001").unwrap();
        let c2 = CaseId::new("c-000002").unwrap();
        assert_eq!(replayed.cases().get(&c1).unwrap().spec_version(), &v1_hash);
        assert_eq!(replayed.cases().get(&c2).unwrap().spec_version(), &v2_hash);
        assert_eq!(store.entries(), before.as_slice());

        let mut eng = reopen_engine(store);
        assert_eq!(eng.cases_spec().cases_hash(), &v2_hash);
        assert_eq!(eng.rules().hash().as_str(), r2_hash);

        let emitted = eng
            .adopt_spec(versioned_spec(3, "finish-v3"), None)
            .unwrap();
        assert_eq!(emitted.len(), 2);
        let spec_payload = emitted[0].to_stored().payload.to_value();
        let rules_payload = emitted[1].to_stored().payload.to_value();
        assert!(spec_payload.get("class").is_none() && spec_payload.get("by_seat").is_none());
        assert!(rules_payload.get("by_seat").is_none());
        assert_malformed_adoption(&v1_hash, &v2_hash, &roster_hash, &r2_hash);
    }

    #[derive(Clone, Copy)]
    enum AreaField {
        Absent,
        Present,
    }

    fn multi_protocol_defs(area: AreaField) -> Value {
        let open_child = match area {
            AreaField::Present => {
                json!({"kind": "open-child", "protocol": "child", "forRole": "worker", "dataMap": {"area": {"$literal": "ops"}}})
            }
            AreaField::Absent => {
                json!({"kind": "open-child", "protocol": "child", "forRole": "worker", "dataMap": {}})
            }
        };
        let end = |role| json!([{"name": "end", "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": [role], "shape": "ans"}], "then": []}]);
        json!({
            "leaf": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "empty", "children": [], "steps": end("lead")},
            "work": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "work-data", "children": [], "steps": end("worker")},
            "parent": {
                "states": ["open", "delegated", "done"],
                "start": "open",
                "final": ["done"],
                "data": "empty",
                "children": ["child"],
                "steps": [
                    {"name": "spawn", "from": "open", "to": "delegated", "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}], "then": [open_child]},
                    {"name": "end", "from": "delegated", "to": "done", "needs": [{"kind": "children", "condition": "ended", "allowEmpty": false}], "then": []}
                ]
            },
            "child": {"states": ["open", "done"], "start": "open", "final": ["done"], "data": "work-data", "children": [], "steps": end("worker")}
        })
    }

    fn multi_protocol_binding_spec(area: AreaField, worker_binding: &Value) -> InstallationSpec {
        let work_data = match area {
            AreaField::Present => {
                json!({"kind": "struct", "fields": {"area": {"schema": {"kind": "ref", "schema": "str"}}}})
            }
            AreaField::Absent => json!({"kind": "struct", "fields": {}}),
        };
        let raw = json!({
            "format": "telar.spec/1",
            "name": "adopt-scope-test",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "empty": {"kind": "struct", "fields": {}},
                "work-data": work_data,
                "ans": {"kind": "struct", "fields": {}}
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "leaf",
            "protocols": multi_protocol_defs(area),
            "roster": {
                "seating": {},
                "bindings": {"lead": {"by": "all"}, "worker": worker_binding},
                "caps": {},
                "grants": {}
            }
        });
        StoredInstallationSpec::from_exact(parse_exact_json(&raw.to_string()).unwrap())
            .admit()
            .unwrap()
    }

    #[test]
    fn binding_change_allows_open_unrelated_leaf_and_refuses_open_or_reachable_missing_field_protocol()
     {
        let v1 = multi_protocol_binding_spec(AreaField::Absent, &json!({"by": "all"}));
        let v2 = multi_protocol_binding_spec(
            AreaField::Present,
            &json!({"by": "field", "field": "area"}),
        );

        let mut leaf_eng = new_engine(v1.clone(), MemoryTrailStore::new());
        leaf_eng
            .open_case(&ProtocolName::new("leaf").unwrap(), BTreeMap::new())
            .unwrap();
        let adopted = leaf_eng.adopt_spec(v2.clone(), None).unwrap();
        assert_eq!(adopted.len(), 1);
        replay_from_store(leaf_eng.store(), &ValidatorRegistry::new()).unwrap();

        for proto in ["work", "parent"] {
            let mut eng = new_engine(v1.clone(), MemoryTrailStore::new());
            eng.open_case(&ProtocolName::new(proto).unwrap(), BTreeMap::new())
                .unwrap();
            let before = eng.store().entries().to_vec();
            let err = eng.adopt_spec(v2.clone(), None).unwrap_err();
            assert!(
                matches!(err, EngineError::AdoptionRefused { .. }),
                "{proto}: {err:?}"
            );
            assert_eq!(eng.store().entries(), before.as_slice(), "{proto}");
        }
    }
}
