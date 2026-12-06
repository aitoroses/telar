#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{
        CasePhase, CheckOutcome, DebtSubject, Engine, EngineError, OpenCaseRequest, ReplayError,
        SendMessageRequest, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CasesHash, CheckId, DataMap, InstallationSpec, MessageKindName, ProtocolName,
        RoleName, StoredInstallationSpec, ValidatorRegistry, canonicalize_json, parse_exact_json,
        sha256_hex,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{
        Entry, Fact, MemoryTrailStore, StoredEntry, StoredProvenance, StoredRulesArtifact,
        StoredSpecArtifact, TrailError, TrailStore,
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

    #[derive(Clone, Copy)]
    enum ChildVariant {
        V1,
        V2FastTrack,
        V2ExtraField,
        V2RenamedFinal,
    }

    fn child_choice_schema(variant: ChildVariant) -> Value {
        match variant {
            ChildVariant::V2FastTrack => json!({
                "kind": "union",
                "tag": "_tag",
                "variants": {
                    "Finish": {"kind": "struct", "fields": {}},
                    "FastTrack": {"kind": "struct", "fields": {}}
                }
            }),
            ChildVariant::V1 | ChildVariant::V2ExtraField | ChildVariant::V2RenamedFinal => json!({
                "kind": "union",
                "tag": "_tag",
                "variants": {"Finish": {"kind": "struct", "fields": {}}}
            }),
        }
    }

    fn child_proto_def(variant: ChildVariant) -> (Value, Value) {
        let data = match variant {
            ChildVariant::V2ExtraField => json!({
                "kind": "struct",
                "fields": {
                    "title": {"schema": {"kind": "ref", "schema": "str"}},
                    "extra": {"schema": {"kind": "ref", "schema": "str"}}
                }
            }),
            ChildVariant::V1 | ChildVariant::V2FastTrack | ChildVariant::V2RenamedFinal => json!({
                "kind": "struct",
                "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}
            }),
        };
        let end_state = match variant {
            ChildVariant::V2RenamedFinal => "shipped",
            ChildVariant::V1 | ChildVariant::V2FastTrack | ChildVariant::V2ExtraField => "approved",
        };
        let mut steps = vec![json!({
            "name": "finish",
            "from": "open",
            "to": end_state,
            "needs": [{"kind": "answer", "roles": ["worker"], "shape": "child-choice", "variants": ["Finish"]}],
            "then": []
        })];
        if matches!(variant, ChildVariant::V2FastTrack) {
            steps.push(json!({
                "name": "fast-track-v2",
                "from": "open",
                "to": end_state,
                "needs": [{"kind": "answer", "roles": ["worker"], "shape": "child-choice", "variants": ["FastTrack"]}],
                "then": []
            }));
        }
        let proto = json!({
            "states": ["open", end_state],
            "start": "open",
            "final": [end_state],
            "data": "child-data",
            "children": [],
            "steps": steps
        });
        (data, proto)
    }

    fn board_proto_def(
        variant: ChildVariant,
        close_need: &Value,
        standing_spawn: Option<&str>,
    ) -> Value {
        let data_map = match variant {
            ChildVariant::V2ExtraField => {
                json!({"title": {"$literal": "t1"}, "extra": {"$literal": "e1"}})
            }
            ChildVariant::V1 | ChildVariant::V2FastTrack | ChildVariant::V2RenamedFinal => {
                json!({"title": {"$literal": "t1"}})
            }
        };
        let spawn_then = json!([{
            "kind": "open-child",
            "protocol": "task",
            "forRole": "worker",
            "dataMap": data_map
        }]);
        if let Some(spawn_to) = standing_spawn {
            return json!({
                "states": ["open", "done"],
                "start": "open",
                "final": ["done"],
                "standing": ["open"],
                "data": "empty",
                "children": ["task"],
                "steps": [
                    {"name": "spawn", "from": "open", "to": spawn_to,
                     "bound": {"max": 5, "onLimit": "lead"},
                     "needs": [{"kind": "answer", "roles": ["lead"], "shape": "parent-choice", "variants": ["Spawn"]}],
                     "then": spawn_then},
                    {"name": "close", "from": "open", "to": "done",
                     "needs": [{"kind": "answer", "roles": ["lead"], "shape": "parent-choice", "variants": ["Close"]}],
                     "then": []}
                ]
            });
        }
        json!({
            "states": ["open", "waiting", "done"],
            "start": "open",
            "final": ["done"],
            "data": "empty",
            "children": ["task"],
            "steps": [
                {"name": "spawn", "from": "open", "to": "waiting",
                 "needs": [{"kind": "answer", "roles": ["lead"], "shape": "parent-choice", "variants": ["Spawn"]}],
                 "then": spawn_then},
                {"name": "close", "from": "waiting", "to": "done", "needs": [close_need], "then": []}
            ]
        })
    }

    fn parent_child_spec(
        variant: ChildVariant,
        close_need: &Value,
        standing_spawn: Option<&str>,
    ) -> InstallationSpec {
        let (child_data, child_proto) = child_proto_def(variant);
        let parent_proto = board_proto_def(variant, close_need, standing_spawn);
        let raw = json!({
            "format": "telar.spec/1",
            "name": "adopted-child-test",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "empty": {"kind": "struct", "fields": {}},
                "child-data": child_data,
                "parent-choice": {
                    "kind": "union",
                    "tag": "_tag",
                    "variants": {
                        "Spawn": {"kind": "struct", "fields": {}},
                        "Close": {"kind": "struct", "fields": {}}
                    }
                },
                "child-choice": child_choice_schema(variant)
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "board",
            "protocols": {"board": parent_proto, "task": child_proto},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_exact(parse_exact_json(&raw.to_string()).unwrap())
            .admit()
            .unwrap()
    }

    fn seed_parent_v1(v1: InstallationSpec) -> Seeded {
        let mut eng = new_engine(v1, MemoryTrailStore::new());
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let parent = eng
            .open_case(&ProtocolName::new("board").unwrap(), BTreeMap::new())
            .unwrap()
            .case_id;
        (eng, lead, worker, parent)
    }

    fn opened_children(entries: &[Entry]) -> Vec<(CaseId, CasesHash)> {
        entries
            .iter()
            .filter_map(|e| {
                let Fact::CaseOpened { case_id, .. } = e.fact() else {
                    return None;
                };
                Some((case_id.clone(), e.spec_version().clone()))
            })
            .collect()
    }

    fn answer_entries(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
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

    type OpenedChild = (CaseId, CasesHash);

    fn one_opened_child(entries: &[Entry]) -> OpenedChild {
        let mut opened = opened_children(entries);
        assert_eq!(
            opened.len(),
            1,
            "expected one child opened, got {entries:?}"
        );
        opened.remove(0)
    }

    fn two_opened_children(entries: &[Entry]) -> (OpenedChild, OpenedChild) {
        let mut opened = opened_children(entries);
        assert_eq!(
            opened.len(),
            2,
            "expected two children opened, got {entries:?}"
        );
        let second = opened.remove(1);
        let first = opened.remove(0);
        (first, second)
    }

    #[test]
    fn standing_parent_opens_compatible_child_on_adopted_v2_and_child_takes_v2_step() {
        let ended = json!({"kind": "children", "condition": "ended", "allowEmpty": false});
        let v1 = parent_child_spec(ChildVariant::V1, &ended, Some("open"));
        let v2 = parent_child_spec(ChildVariant::V2FastTrack, &ended, Some("open"));
        let (v1_hash, v2_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );

        let (mut eng, lead, worker, parent) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();

        let spawned = answer_entries(&mut eng, &parent, &lead, "Spawn");
        let (child, child_ver) = one_opened_child(&spawned);
        assert_eq!(child_ver, v2_hash);
        assert_eq!(eng.snapshot(&child).unwrap().spec_version(), &v2_hash);

        answer_entries(&mut eng, &child, &worker, "FastTrack");
        assert!(
            steps_for_case(eng.store().entries(), &child).contains(&String::from("fast-track-v2"))
        );
        assert_eq!(eng.snapshot(&child).unwrap().phase(), CasePhase::Closed);

        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&parent).unwrap().spec_version(),
            &v1_hash
        );
        assert_eq!(
            replayed.cases().get(&child).unwrap().spec_version(),
            &v2_hash
        );
        assert_eq!(
            replayed.cases().get(&child).unwrap().phase(),
            CasePhase::Closed
        );
    }

    #[test]
    fn incompatible_v2_child_data_falls_back_to_parent_v1_and_parent_closes() {
        let ended = json!({"kind": "children", "condition": "ended", "allowEmpty": false});
        let v1 = parent_child_spec(ChildVariant::V1, &ended, None);
        let v2 = parent_child_spec(ChildVariant::V2ExtraField, &ended, None);
        let v1_hash = v1.cases().cases_hash().clone();

        let (mut eng, lead, worker, parent) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();

        let spawned = answer_entries(&mut eng, &parent, &lead, "Spawn");
        let (child, child_ver) = one_opened_child(&spawned);
        assert_eq!(child_ver, v1_hash);

        answer_entries(&mut eng, &child, &worker, "Finish");
        assert_eq!(eng.snapshot(&child).unwrap().phase(), CasePhase::Closed);
        assert_eq!(eng.snapshot(&parent).unwrap().phase(), CasePhase::Closed);

        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&parent).unwrap().phase(),
            CasePhase::Closed
        );
        assert_eq!(
            replayed.cases().get(&child).unwrap().spec_version(),
            &v1_hash
        );
    }

    #[test]
    fn incompatible_v2_children_ended_in_need_falls_back_to_parent_v1() {
        let ended_in_v1 = json!({
            "kind": "children",
            "protocol": "task",
            "condition": "ended-in",
            "state": "approved",
            "allowEmpty": false
        });
        let ended_in_v2 = json!({
            "kind": "children",
            "protocol": "task",
            "condition": "ended-in",
            "state": "shipped",
            "allowEmpty": false
        });
        let v1 = parent_child_spec(ChildVariant::V1, &ended_in_v1, None);
        let v2 = parent_child_spec(ChildVariant::V2RenamedFinal, &ended_in_v2, None);
        let v1_hash = v1.cases().cases_hash().clone();

        let (mut eng, lead, worker, parent) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();

        let spawned = answer_entries(&mut eng, &parent, &lead, "Spawn");
        let (child, child_ver) = one_opened_child(&spawned);
        assert_eq!(child_ver, v1_hash);

        answer_entries(&mut eng, &child, &worker, "Finish");
        assert_eq!(eng.snapshot(&parent).unwrap().phase(), CasePhase::Closed);

        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&parent).unwrap().phase(),
            CasePhase::Closed
        );
        assert_eq!(
            replayed.cases().get(&child).unwrap().spec_version(),
            &v1_hash
        );
    }

    #[derive(Clone, Copy)]
    enum DualMode {
        V1Both,
        V2Mixed,
        V2BothCompat,
    }

    fn dual_board_proto(mode: DualMode) -> Value {
        let incompat_map = match mode {
            DualMode::V2Mixed => json!({"title": {"$literal": "b"}, "extra": {"$literal": "e"}}),
            DualMode::V1Both | DualMode::V2BothCompat => json!({"title": {"$literal": "b"}}),
        };
        json!({
            "states": ["open", "waiting", "done"],
            "start": "open",
            "final": ["done"],
            "data": "empty",
            "children": ["compat", "incompat"],
            "steps": [
                {
                    "name": "spawn-both",
                    "from": "open",
                    "to": "waiting",
                    "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}],
                    "then": [
                        {"kind": "open-child", "protocol": "compat", "forRole": "worker", "dataMap": {"title": {"$literal": "a"}}},
                        {"kind": "open-child", "protocol": "incompat", "forRole": "worker", "dataMap": incompat_map}
                    ]
                },
                {
                    "name": "close",
                    "from": "waiting",
                    "to": "done",
                    "needs": [{"kind": "children", "condition": "ended", "allowEmpty": false}],
                    "then": []
                }
            ]
        })
    }

    fn dual_child_spec(mode: DualMode) -> InstallationSpec {
        let incompat_data = match mode {
            DualMode::V2Mixed => json!({
                "kind": "struct",
                "fields": {
                    "title": {"schema": {"kind": "ref", "schema": "str"}},
                    "extra": {"schema": {"kind": "ref", "schema": "str"}}
                }
            }),
            DualMode::V1Both | DualMode::V2BothCompat => json!({
                "kind": "struct",
                "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}
            }),
        };
        let finish_name = match mode {
            DualMode::V1Both => "finish-v1",
            DualMode::V2Mixed | DualMode::V2BothCompat => "finish-v2",
        };
        let leaf = |data_name: &str| {
            json!({
                "states": ["open", "done"],
                "start": "open",
                "final": ["done"],
                "data": data_name,
                "children": [],
                "steps": [{"name": finish_name, "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["worker"], "shape": "ans"}], "then": []}]
            })
        };
        let raw = json!({
            "format": "telar.spec/1",
            "name": "dual-child-test",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "empty": {"kind": "struct", "fields": {}},
                "compat-data": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}},
                "incompat-data": incompat_data,
                "ans": {"kind": "struct", "fields": {}}
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "board",
            "protocols": {"board": dual_board_proto(mode), "compat": leaf("compat-data"), "incompat": leaf("incompat-data")},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_exact(parse_exact_json(&raw.to_string()).unwrap())
            .admit()
            .unwrap()
    }

    fn answer_empty(
        eng: &mut Engine<MemoryTrailStore, ManualClock>,
        case_id: &CaseId,
        seat_id: &SeatId,
    ) -> Vec<Entry> {
        let admitted = eng
            .admit_answer(case_id, seat_id, DebtSubject::State, &DataMap::new())
            .unwrap();
        eng.submit_answer(seat_id, admitted).unwrap()
    }

    #[test]
    fn mixed_compatible_and_incompatible_children_in_one_step_succeeds_and_replays() {
        let v1 = dual_child_spec(DualMode::V1Both);
        let v2 = dual_child_spec(DualMode::V2Mixed);
        let (v1_hash, v2_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );

        let (mut eng, lead, worker, parent) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();

        let spawned = answer_empty(&mut eng, &parent, &lead);
        let ((c_compat, v_compat), (c_incompat, v_incompat)) = two_opened_children(&spawned);
        assert_eq!(v_compat, v2_hash);
        assert_eq!(v_incompat, v1_hash);

        answer_empty(&mut eng, &c_compat, &worker);
        answer_empty(&mut eng, &c_incompat, &worker);
        assert_eq!(eng.snapshot(&parent).unwrap().phase(), CasePhase::Closed);

        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&c_compat).unwrap().spec_version(),
            &v2_hash
        );
        assert_eq!(
            replayed.cases().get(&c_incompat).unwrap().spec_version(),
            &v1_hash
        );
        assert_eq!(
            replayed.cases().get(&parent).unwrap().phase(),
            CasePhase::Closed
        );
    }

    fn ack_miss_protocols(esc_step: &str) -> Value {
        json!({
            "board": {
                "states": ["open", "done"],
                "start": "open",
                "final": ["done"],
                "data": "empty",
                "children": ["escalate"],
                "steps": [{"name": "end", "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["worker"], "shape": "ans"}], "then": []}]
            },
            "escalate": {
                "states": ["open", "done"],
                "start": "open",
                "final": ["done"],
                "data": "esc-data",
                "children": [],
                "steps": [{"name": esc_step, "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}], "then": []}]
            }
        })
    }

    fn ack_miss_child_spec(esc_step: &str) -> InstallationSpec {
        let on_miss = json!([{"kind": "open", "protocol": "escalate", "forRole": "lead", "dataMap": {"msg": {"$message": "id"}}}]);
        let raw = json!({
            "format": "telar.spec/1",
            "name": "ack-miss-adopt-test",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "empty": {"kind": "struct", "fields": {}},
                "msg": {"kind": "struct", "fields": {"text": {"schema": {"kind": "ref", "schema": "str"}}}},
                "esc-data": {"kind": "struct", "fields": {"msg": {"schema": {"kind": "ref", "schema": "str"}}}},
                "ans": {"kind": "struct", "fields": {}}
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {"alert": {"payload": "msg", "template": "{{text}}", "ack": {"kind": "read", "within": 10, "onMiss": on_miss}}},
            "root": "board",
            "protocols": ack_miss_protocols(esc_step),
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_exact(parse_exact_json(&raw.to_string()).unwrap())
            .admit()
            .unwrap()
    }

    #[test]
    fn ack_missed_open_on_v1_parent_adopts_v2_when_compatible_and_replays() {
        let v1 = ack_miss_child_spec("resolve-v1");
        let v2 = ack_miss_child_spec("resolve-v2");
        let (v1_hash, v2_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );

        let (mut eng, lead, worker, parent) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();
        send_text(&mut eng, (&parent, &worker), "alert", "overdue");

        eng.clock_mut().advance_ms(20).unwrap();
        let ticked = eng.advance_clock().unwrap();
        let (esc_id, esc_ver) = one_opened_child(&ticked);
        assert_eq!(esc_ver, v2_hash);
        assert_eq!(eng.snapshot(&esc_id).unwrap().parent(), Some(&parent));

        answer_empty(&mut eng, &esc_id, &lead);
        assert!(
            steps_for_case(eng.store().entries(), &esc_id).contains(&String::from("resolve-v2"))
        );

        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&parent).unwrap().spec_version(),
            &v1_hash
        );
        assert_eq!(
            replayed.cases().get(&esc_id).unwrap().spec_version(),
            &v2_hash
        );
        assert_eq!(
            replayed.cases().get(&esc_id).unwrap().phase(),
            CasePhase::Closed
        );
    }

    #[test]
    fn legacy_v0_13_0_miss_child_trail_replays_and_next_child_adopts_v2() {
        let ended = json!({"kind": "children", "condition": "ended", "allowEmpty": false});
        let v1 = parent_child_spec(ChildVariant::V1, &ended, Some("open"));
        let v2 = parent_child_spec(ChildVariant::V2FastTrack, &ended, Some("open"));
        let (v1_hash, v2_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );

        let (mut eng, lead, worker, parent) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();
        let spawned = answer_entries(&mut eng, &parent, &lead, "Spawn");
        let (first_child, _) = one_opened_child(&spawned);

        let mut legacy_entries = eng.store().entries().to_vec();
        let open_entry = legacy_entries
            .iter_mut()
            .find(|e| e.kind == "case-opened" && e.case_id.as_deref() == Some(first_child.as_str()))
            .unwrap();
        open_entry.spec_version = v1_hash.as_str().to_owned();
        let legacy_store = MemoryTrailStore::from_parts(
            eng.store().read_spec_artifacts().unwrap(),
            legacy_entries,
        );

        let replayed = replay_from_store(&legacy_store, &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&first_child).unwrap().spec_version(),
            &v1_hash
        );

        let mut reopened = reopen_engine(legacy_store);
        let next_spawn = answer_entries(&mut reopened, &parent, &lead, "Spawn");
        let (second_child, second_ver) = one_opened_child(&next_spawn);
        assert_eq!(second_ver, v2_hash);
        answer_entries(&mut reopened, &second_child, &worker, "FastTrack");

        let replayed = replay_from_store(reopened.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&first_child).unwrap().spec_version(),
            &v1_hash
        );
        assert_eq!(
            replayed.cases().get(&second_child).unwrap().spec_version(),
            &v2_hash
        );
        assert_eq!(
            replayed.cases().get(&second_child).unwrap().phase(),
            CasePhase::Closed
        );
    }

    #[test]
    fn forged_v1_on_compatible_child_in_adopted_batch_fails_replay() {
        let v1 = dual_child_spec(DualMode::V1Both);
        let v2 = dual_child_spec(DualMode::V2BothCompat);
        let (v1_hash, v2_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );

        let (mut eng, lead, _worker, parent) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();

        let spawned = answer_empty(&mut eng, &parent, &lead);
        let ((first_child, first_ver), (second_child, second_ver)) = two_opened_children(&spawned);
        assert_eq!(first_ver, v2_hash);
        assert_eq!(second_ver, v2_hash);

        let mut forged = eng.store().entries().to_vec();
        let second_entry = forged
            .iter_mut()
            .find(|e| {
                e.kind == "case-opened" && e.case_id.as_deref() == Some(second_child.as_str())
            })
            .unwrap();
        second_entry.spec_version = v1_hash.as_str().to_owned();
        let forged_store =
            MemoryTrailStore::from_parts(eng.store().read_spec_artifacts().unwrap(), forged);

        let err = replay_from_store(&forged_store, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::UnjustifiedChildOpen { ref case_id, .. } if case_id == second_child.as_str()),
            "{err:?}"
        );
        assert_eq!(
            replay_from_store(eng.store(), &ValidatorRegistry::new())
                .unwrap()
                .cases()
                .get(&first_child)
                .unwrap()
                .spec_version(),
            &v2_hash
        );
    }

    #[derive(Clone, Copy)]
    enum DefaultFieldMode {
        V1Allowed,
        V2Forbidden,
        V2Required,
    }

    fn managed_default_protocols(mode: DefaultFieldMode, include_compat: Option<&str>) -> Value {
        let (managed, task_map, finish_name) = match mode {
            DefaultFieldMode::V1Allowed => (
                json!({"tier": {"default": "standard", "allowFromParentEffect": true}}),
                json!({"title": {"$literal": "t1"}}),
                "finish-v1",
            ),
            DefaultFieldMode::V2Forbidden => (
                json!({"tier": {"default": "standard", "allowFromParentEffect": false}}),
                json!({"title": {"$literal": "t1"}}),
                "finish-v2",
            ),
            DefaultFieldMode::V2Required => (
                json!({}),
                json!({"title": {"$literal": "t1"}, "tier": {"$literal": "gold"}}),
                "finish-v2",
            ),
        };
        let mut then = Vec::new();
        let mut children = Vec::new();
        if let Some(compat) = include_compat {
            children.push(compat);
            then.push(json!({"kind": "open-child", "protocol": compat, "forRole": "worker", "dataMap": {"title": {"$literal": "c1"}}}));
        }
        children.push("task");
        then.push(json!({"kind": "open-child", "protocol": "task", "forRole": "worker", "dataMap": task_map}));
        let mut protocols = json!({
            "board": {
                "states": ["open", "waiting", "done"], "start": "open", "final": ["done"], "data": "empty", "children": children,
                "steps": [
                    {"name": "spawn", "from": "open", "to": "waiting", "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}], "then": then},
                    {"name": "close", "from": "waiting", "to": "done", "needs": [{"kind": "children", "condition": "ended", "allowEmpty": false}], "then": []}
                ]
            },
            "task": {
                "states": ["open", "done"], "start": "open", "final": ["done"], "data": "task-data",
                "engineManagedFields": managed, "children": [],
                "steps": [{"name": finish_name, "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["worker"], "shape": "ans"}], "then": []}]
            }
        });
        if let Some(compat) = include_compat {
            protocols[compat] = json!({
                "states": ["open", "done"], "start": "open", "final": ["done"], "data": "compat-data", "children": [],
                "steps": [{"name": finish_name, "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["worker"], "shape": "ans"}], "then": []}]
            });
        }
        protocols
    }

    fn managed_default_spec(
        mode: DefaultFieldMode,
        include_compat: Option<&str>,
    ) -> InstallationSpec {
        let raw = json!({
            "format": "telar.spec/1", "name": "managed-default-adopt-test",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true}, "empty": {"kind": "struct", "fields": {}},
                "compat-data": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}},
                "task-data": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}, "tier": {"schema": {"kind": "ref", "schema": "str"}}}},
                "ans": {"kind": "struct", "fields": {}}
            },
            "classes": {}, "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "board",
            "protocols": managed_default_protocols(mode, include_compat),
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_exact(parse_exact_json(&raw.to_string()).unwrap())
            .admit()
            .unwrap()
    }

    fn rewrite_open_spec_version(
        store: &MemoryTrailStore,
        case_id: &CaseId,
        version: &CasesHash,
    ) -> MemoryTrailStore {
        let mut entries = store.entries().to_vec();
        let entry = entries
            .iter_mut()
            .find(|e| e.kind == "case-opened" && e.case_id.as_deref() == Some(case_id.as_str()))
            .unwrap();
        entry.spec_version = version.as_str().to_owned();
        MemoryTrailStore::from_parts(store.read_spec_artifacts().unwrap(), entries)
    }

    #[test]
    fn materialized_v1_default_replays_legacy_child_when_v2_forbids_parent_input() {
        let v1 = managed_default_spec(DefaultFieldMode::V1Allowed, None);
        let v2 = managed_default_spec(DefaultFieldMode::V2Forbidden, None);
        let (old_hash, next_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );
        let (mut eng, lead, _worker, parent) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();
        let spawned = answer_empty(&mut eng, &parent, &lead);
        let (child, child_ver) = one_opened_child(&spawned);
        assert_eq!(child_ver, next_hash);
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();

        let legacy_store = rewrite_open_spec_version(eng.store(), &child, &old_hash);
        let replayed = replay_from_store(&legacy_store, &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&child).unwrap().spec_version(),
            &old_hash
        );
    }

    #[test]
    fn materialized_v1_default_falls_back_in_mixed_batch_when_v2_drops_default() {
        let v1 = managed_default_spec(DefaultFieldMode::V1Allowed, Some("compat"));
        let v2 = managed_default_spec(DefaultFieldMode::V2Required, Some("compat"));
        let (base_hash, adopted_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );
        let (mut eng, lead, worker, parent) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();
        let spawned = answer_empty(&mut eng, &parent, &lead);
        let ((c_compat, v_compat), (c_task, v_task)) = two_opened_children(&spawned);
        assert_eq!(v_compat, adopted_hash);
        assert_eq!(v_task, base_hash);
        answer_empty(&mut eng, &c_compat, &worker);
        answer_empty(&mut eng, &c_task, &worker);
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&c_compat).unwrap().spec_version(),
            &adopted_hash
        );
        assert_eq!(
            replayed.cases().get(&c_task).unwrap().spec_version(),
            &base_hash
        );
        assert_eq!(
            replayed.cases().get(&parent).unwrap().phase(),
            CasePhase::Closed
        );
    }

    fn predecessor_chain_protocols(second_step: &str) -> Value {
        json!({
            "board": {
                "states": ["open", "first-running", "second-running", "done"], "start": "open", "final": ["done"],
                "data": "board-data", "children": ["first", "second"],
                "steps": [
                    {"name": "start-first", "from": "open", "to": "first-running",
                     "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}],
                     "then": [{"kind": "open-child", "protocol": "first", "forRole": "worker", "dataMap": {"seed": {"$literal": "s1"}}}]},
                    {"name": "start-second", "from": "first-running", "to": "second-running",
                     "needs": [{"kind": "children", "protocol": "first", "condition": "ended", "allowEmpty": false}],
                     "then": [{"kind": "open-child", "protocol": "second", "forRole": "worker", "dataMap": {"pred": {"$field": "pred_id"}}}]},
                    {"name": "close", "from": "second-running", "to": "done",
                     "needs": [{"kind": "children", "protocol": "second", "condition": "ended", "allowEmpty": false}], "then": []}
                ]
            },
            "first": {
                "states": ["open", "done"], "start": "open", "final": ["done"], "data": "first-data", "children": [],
                "steps": [{"name": "finish-first", "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["worker"], "shape": "ans"}], "then": []}]
            },
            "second": {
                "states": ["open", "done"], "start": "open", "final": ["done"], "data": "second-data", "children": [],
                "predecessorField": "pred", "predecessorProtocol": "first",
                "engineManagedFields": {"copied": {"fromPredecessor": "seed", "allowFromParentEffect": false}},
                "steps": [{"name": second_step, "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["worker"], "shape": "ans"}], "then": []}]
            }
        })
    }

    fn predecessor_chain_spec(second_step: &str) -> InstallationSpec {
        let raw = json!({
            "format": "telar.spec/1", "name": "same-batch-predecessor-test",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "board-data": {"kind": "struct", "fields": {"pred_id": {"schema": {"kind": "ref", "schema": "str"}}}},
                "first-data": {"kind": "struct", "fields": {"seed": {"schema": {"kind": "ref", "schema": "str"}}}},
                "second-data": {"kind": "struct", "fields": {
                    "pred": {"schema": {"kind": "ref", "schema": "str"}},
                    "copied": {"schema": {"kind": "ref", "schema": "str"}}
                }},
                "ans": {"kind": "struct", "fields": {}}
            },
            "classes": {}, "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "board",
            "protocols": predecessor_chain_protocols(second_step),
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_exact(parse_exact_json(&raw.to_string()).unwrap())
            .admit()
            .unwrap()
    }

    #[test]
    fn same_batch_closed_predecessor_replays_both_adopted_and_legacy_child_opens() {
        let v1 = predecessor_chain_spec("finish-v1");
        let v2 = predecessor_chain_spec("finish-v2");
        let (v1_hash, v2_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );
        let mut eng = new_engine(v1, MemoryTrailStore::new());
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let board = eng
            .open_case(
                &ProtocolName::new("board").unwrap(),
                json_obj(&json!({"pred_id": "c-000002"})),
            )
            .unwrap()
            .case_id;
        let first_batch = answer_empty(&mut eng, &board, &lead);
        let (first, _) = one_opened_child(&first_batch);
        assert_eq!(first.as_str(), "c-000002");

        eng.adopt_spec(v2, None).unwrap();
        let chain_batch = answer_empty(&mut eng, &first, &worker);
        let (second, second_ver) = one_opened_child(&chain_batch);
        assert_eq!(second_ver, v2_hash);
        assert_eq!(
            eng.snapshot(&second)
                .unwrap()
                .data()
                .get("copied")
                .and_then(|v| v.as_str()),
            Some("s1")
        );
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();

        let legacy_store = rewrite_open_spec_version(eng.store(), &second, &v1_hash);
        let replayed = replay_from_store(&legacy_store, &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&second).unwrap().spec_version(),
            &v1_hash
        );
    }

    #[derive(Clone, Copy)]
    enum ScopeMode {
        V1WithScopeBDefault,
        V2OptionalScopeBNoDefault,
    }

    fn sibling_scope_protocols(mode: ScopeMode) -> Value {
        let (managed, second_scope, second_map, finish_name) = match mode {
            ScopeMode::V1WithScopeBDefault => (
                json!({"scope_b": {"default": "beta", "allowFromParentEffect": true}}),
                "scope_b",
                json!({"scope_a": {"$literal": "alpha"}, "scope_b": {"$literal": "beta"}}),
                "finish-v1",
            ),
            ScopeMode::V2OptionalScopeBNoDefault => (
                json!({"scope_b": {"default": "beta", "allowFromParentEffect": false}}),
                "scope_a",
                json!({"scope_a": {"$literal": "alpha"}}),
                "finish-v2",
            ),
        };
        json!({
            "board": {
                "states": ["open", "waiting", "done"], "start": "open", "final": ["done"], "data": "empty", "children": ["task"],
                "steps": [
                    {"name": "spawn-two", "from": "open", "to": "waiting", "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}],
                     "then": [
                         {"kind": "open-child", "protocol": "task", "forRole": "worker", "seatScopeFromField": "scope_a", "dataMap": {"scope_a": {"$literal": "alpha"}}},
                         {"kind": "open-child", "protocol": "task", "forRole": "worker", "seatScopeFromField": second_scope, "dataMap": second_map}
                     ]},
                    {"name": "close", "from": "waiting", "to": "done", "needs": [{"kind": "children", "condition": "ended", "allowEmpty": false}], "then": []}
                ]
            },
            "task": {
                "states": ["open", "done"], "start": "open", "final": ["done"], "data": "task-data",
                "engineManagedFields": managed, "children": [],
                "steps": [{"name": finish_name, "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["worker"], "shape": "ans"}], "then": []}]
            }
        })
    }

    fn sibling_scope_spec(mode: ScopeMode) -> InstallationSpec {
        let task_data = json!({"kind": "struct", "fields": {
            "scope_a": {"schema": {"kind": "ref", "schema": "str"}},
            "scope_b": {"schema": {"kind": "ref", "schema": "str"}}
        }});
        let raw = json!({
            "format": "telar.spec/1", "name": "sibling-scope-test",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true}, "empty": {"kind": "struct", "fields": {}},
                "task-data": task_data, "ans": {"kind": "struct", "fields": {}}
            },
            "classes": {}, "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {}, "root": "board",
            "protocols": sibling_scope_protocols(mode),
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_exact(parse_exact_json(&raw.to_string()).unwrap())
            .admit()
            .unwrap()
    }

    #[test]
    fn repeated_sibling_effect_signatures_with_distinct_scope_fields_replay_cleanly() {
        let v1 = sibling_scope_spec(ScopeMode::V1WithScopeBDefault);
        let v2 = sibling_scope_spec(ScopeMode::V2OptionalScopeBNoDefault);
        let (v1_hash, v2_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );
        let (mut eng, lead, worker, parent) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();

        let spawned = answer_empty(&mut eng, &parent, &lead);
        let ((c1, v_c1), (c2, v_c2)) = two_opened_children(&spawned);
        assert_eq!(v_c1, v2_hash);
        assert_eq!(v_c2, v1_hash);
        assert_eq!(eng.snapshot(&c1).unwrap().scope(), Some("alpha"));
        assert_eq!(eng.snapshot(&c2).unwrap().scope(), Some("beta"));

        answer_empty(&mut eng, &c1, &worker);
        answer_empty(&mut eng, &c2, &worker);
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases().get(&c1).unwrap().spec_version(), &v2_hash);
        assert_eq!(replayed.cases().get(&c2).unwrap().spec_version(), &v1_hash);
        assert_eq!(
            replayed.cases().get(&parent).unwrap().phase(),
            CasePhase::Closed
        );
    }

    fn ack_miss_ended_in_protocols(esc_final: &str, with_sub: Option<&str>) -> Value {
        let esc_need = json!({"kind": "children", "protocol": "escalate", "condition": "ended-in", "state": esc_final, "allowEmpty": false});
        let mut protocols = json!({
            "escalate": {
                "states": ["open", esc_final], "start": "open", "final": [esc_final], "data": "esc-data", "children": [],
                "steps": [{"name": "resolve", "from": "open", "to": esc_final, "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}], "then": []}]
            }
        });
        if let Some(sub_name) = with_sub {
            protocols["board"] = json!({
                "states": ["open", "waiting", "done"], "start": "open", "final": ["done"], "data": "empty", "children": [sub_name, "escalate"],
                "steps": [
                    {"name": "spawn-sub", "from": "open", "to": "waiting", "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}],
                     "then": [{"kind": "open-child", "protocol": sub_name, "forRole": "worker", "dataMap": {}}]},
                    {"name": "close", "from": "waiting", "to": "done", "needs": [esc_need], "then": []}
                ]
            });
            protocols[sub_name] = json!({
                "states": ["open", "done"], "start": "open", "final": ["done"], "data": "empty", "children": [],
                "steps": [{"name": "end-sub", "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["worker"], "shape": "ans"}], "then": []}]
            });
        } else {
            protocols["board"] = json!({
                "states": ["open", "done"], "start": "open", "final": ["done"], "data": "empty", "children": ["escalate"],
                "steps": [{"name": "close", "from": "open", "to": "done", "needs": [esc_need], "then": []}]
            });
        }
        protocols
    }

    fn ack_miss_ended_in_spec(esc_final: &str, with_sub: Option<&str>) -> InstallationSpec {
        let on_miss = json!([{"kind": "open", "protocol": "escalate", "forRole": "lead", "dataMap": {"msg": {"$message": "id"}}}]);
        let raw = json!({
            "format": "telar.spec/1", "name": "ack-miss-parent-needs-test",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true}, "empty": {"kind": "struct", "fields": {}},
                "msg": {"kind": "struct", "fields": {"text": {"schema": {"kind": "ref", "schema": "str"}}}},
                "esc-data": {"kind": "struct", "fields": {"msg": {"schema": {"kind": "ref", "schema": "str"}}}},
                "ans": {"kind": "struct", "fields": {}}
            },
            "classes": {}, "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {}, "actions": {},
            "messages": {"alert": {"payload": "msg", "template": "{{text}}", "ack": {"kind": "read", "within": 10, "onMiss": on_miss}}},
            "root": "board", "protocols": ack_miss_ended_in_protocols(esc_final, with_sub),
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_exact(parse_exact_json(&raw.to_string()).unwrap())
            .admit()
            .unwrap()
    }

    #[test]
    fn ack_missed_on_open_v1_owner_falls_back_when_v2_breaks_children_need() {
        let v1 = ack_miss_ended_in_spec("resolved", None);
        let v2 = ack_miss_ended_in_spec("closed-v2", None);
        let v1_hash = v1.cases().cases_hash().clone();

        let (mut eng, lead, worker, board) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();
        send_text(&mut eng, (&board, &worker), "alert", "overdue");

        eng.clock_mut().advance_ms(20).unwrap();
        let ticked = eng.advance_clock().unwrap();
        let (esc_id, esc_ver) = one_opened_child(&ticked);
        assert_eq!(esc_ver, v1_hash);
        assert_eq!(eng.snapshot(&esc_id).unwrap().parent(), Some(&board));

        answer_empty(&mut eng, &esc_id, &lead);
        assert_eq!(eng.snapshot(&board).unwrap().phase(), CasePhase::Closed);
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&esc_id).unwrap().spec_version(),
            &v1_hash
        );
        assert_eq!(
            replayed.cases().get(&board).unwrap().phase(),
            CasePhase::Closed
        );
    }

    #[test]
    fn ack_missed_on_closed_child_checks_nearest_open_ancestor_children_need() {
        let v1 = ack_miss_ended_in_spec("resolved", Some("sub"));
        let v2 = ack_miss_ended_in_spec("closed-v2", Some("sub"));
        let v1_hash = v1.cases().cases_hash().clone();

        let (mut eng, lead, worker, root) = seed_parent_v1(v1);
        let sub_batch = answer_empty(&mut eng, &root, &lead);
        let (sub_id, _) = one_opened_child(&sub_batch);
        send_text(&mut eng, (&sub_id, &worker), "alert", "overdue-from-sub");
        answer_empty(&mut eng, &sub_id, &worker);
        assert_eq!(eng.snapshot(&sub_id).unwrap().phase(), CasePhase::Closed);

        eng.adopt_spec(v2, None).unwrap();
        eng.clock_mut().advance_ms(20).unwrap();
        let ticked = eng.advance_clock().unwrap();
        let (esc_id, esc_ver) = one_opened_child(&ticked);
        assert_eq!(esc_ver, v1_hash);
        assert_eq!(eng.snapshot(&esc_id).unwrap().parent(), Some(&root));

        answer_empty(&mut eng, &esc_id, &lead);
        assert_eq!(eng.snapshot(&root).unwrap().phase(), CasePhase::Closed);
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&esc_id).unwrap().spec_version(),
            &v1_hash
        );
        assert_eq!(
            replayed.cases().get(&root).unwrap().phase(),
            CasePhase::Closed
        );
    }

    #[test]
    fn ack_missed_on_closed_v2_child_under_v1_ancestor_falls_back_to_v1() {
        let v1 = ack_miss_ended_in_spec("resolved", Some("sub"));
        let v2 = ack_miss_ended_in_spec("closed-v2", Some("sub"));
        let (v1_hash, v2_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );

        let (mut eng, lead, worker, root) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();

        let sub_batch = answer_empty(&mut eng, &root, &lead);
        let (sub_id, sub_ver) = one_opened_child(&sub_batch);
        assert_eq!(sub_ver, v2_hash);

        send_text(&mut eng, (&sub_id, &worker), "alert", "overdue-from-v2-sub");
        answer_empty(&mut eng, &sub_id, &worker);
        assert_eq!(eng.snapshot(&sub_id).unwrap().phase(), CasePhase::Closed);

        eng.clock_mut().advance_ms(20).unwrap();
        let ticked = eng.advance_clock().unwrap();
        let (esc_id, esc_ver) = one_opened_child(&ticked);
        assert_eq!(esc_ver, v1_hash);
        assert_eq!(eng.snapshot(&esc_id).unwrap().parent(), Some(&root));

        answer_empty(&mut eng, &esc_id, &lead);
        assert_eq!(eng.snapshot(&root).unwrap().phase(), CasePhase::Closed);
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&sub_id).unwrap().spec_version(),
            &v2_hash
        );
        assert_eq!(
            replayed.cases().get(&esc_id).unwrap().spec_version(),
            &v1_hash
        );
        assert_eq!(
            replayed.cases().get(&root).unwrap().phase(),
            CasePhase::Closed
        );
    }

    fn ack_miss_legacy_field_spec(esc_final: &str, legacy_tag: Option<&str>) -> InstallationSpec {
        let (esc_data, data_map) = legacy_tag.map_or_else(
            || {
                (
                    json!({"kind": "struct", "fields": {"msg": {"schema": {"kind": "ref", "schema": "str"}}}}),
                    json!({"msg": {"$message": "id"}}),
                )
            },
            |tag| {
                (
                    json!({"kind": "struct", "fields": {
                        "msg": {"schema": {"kind": "ref", "schema": "str"}},
                        "legacy_tag": {"schema": {"kind": "ref", "schema": "str"}}
                    }}),
                    json!({"msg": {"$message": "id"}, "legacy_tag": {"$literal": tag}}),
                )
            },
        );
        let on_miss = json!([{"kind": "open", "protocol": "escalate", "forRole": "lead", "dataMap": data_map}]);
        let raw = json!({
            "format": "telar.spec/1", "name": "ack-miss-refuse-incompatible-test",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true}, "empty": {"kind": "struct", "fields": {}},
                "msg": {"kind": "struct", "fields": {"text": {"schema": {"kind": "ref", "schema": "str"}}}},
                "esc-data": esc_data, "ans": {"kind": "struct", "fields": {}}
            },
            "classes": {}, "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {}, "actions": {},
            "messages": {"alert": {"payload": "msg", "template": "{{text}}", "ack": {"kind": "read", "within": 10, "onMiss": on_miss}}},
            "root": "board", "protocols": ack_miss_ended_in_protocols(esc_final, Some("sub")),
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_exact(parse_exact_json(&raw.to_string()).unwrap())
            .admit()
            .unwrap()
    }

    #[test]
    fn ack_missed_on_closed_v2_child_under_v1_ancestor_refuses_when_no_version_compatible() {
        let v1 = ack_miss_legacy_field_spec("resolved", Some("legacy"));
        let v2 = ack_miss_legacy_field_spec("closed-v2", None);
        let v2_hash = v2.cases().cases_hash().clone();

        let (mut eng, lead, worker, root) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();

        let sub_batch = answer_empty(&mut eng, &root, &lead);
        let (sub_id, sub_ver) = one_opened_child(&sub_batch);
        assert_eq!(sub_ver, v2_hash);

        send_text(&mut eng, (&sub_id, &worker), "alert", "unopenable-miss");
        answer_empty(&mut eng, &sub_id, &worker);

        eng.clock_mut().advance_ms(20).unwrap();
        let ticked = eng.advance_clock().unwrap();
        assert!(opened_children(&ticked).is_empty(), "{ticked:?}");
        assert!(
            ticked
                .iter()
                .any(|e| matches!(e.fact(), Fact::AckMissOpenRefused { .. })),
            "{ticked:?}"
        );

        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases().len(), 2);
        assert_eq!(
            replayed.cases().get(&root).unwrap().phase(),
            CasePhase::Open
        );
    }

    #[test]
    fn legacy_miss_child_v2_ack_open_from_external_v2_child_under_v1_ancestor_replays() {
        let v1 = ack_miss_ended_in_spec("resolved", Some("sub"));
        let v2 = ack_miss_ended_in_spec("closed-v2", Some("sub"));
        let (v1_hash, v2_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );

        let (mut eng, _lead, worker, root) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();

        let sub_id = eng
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("sub").unwrap(),
                parent: Some(root.clone()),
                for_role: Some(RoleName::new("worker").unwrap()),
                scope: None,
                data: DataMap::new(),
            })
            .unwrap()
            .case_id;
        assert_eq!(eng.snapshot(&sub_id).unwrap().spec_version(), &v2_hash);

        send_text(&mut eng, (&sub_id, &worker), "alert", "pre-upgrade-miss");
        answer_empty(&mut eng, &sub_id, &worker);
        assert_eq!(eng.snapshot(&sub_id).unwrap().phase(), CasePhase::Closed);

        eng.clock_mut().advance_ms(20).unwrap();
        let ticked = eng.advance_clock().unwrap();
        let (esc_id, esc_ver) = one_opened_child(&ticked);
        assert_eq!(esc_ver, v1_hash);

        let legacy_store = rewrite_open_spec_version(eng.store(), &esc_id, &v2_hash);
        let replayed = replay_from_store(&legacy_store, &ValidatorRegistry::new()).unwrap();
        assert_eq!(
            replayed.cases().get(&root).unwrap().spec_version(),
            &v1_hash
        );
        assert_eq!(
            replayed.cases().get(&sub_id).unwrap().spec_version(),
            &v2_hash
        );
        assert_eq!(
            replayed.cases().get(&esc_id).unwrap().spec_version(),
            &v2_hash
        );
        assert_eq!(replayed.cases().get(&esc_id).unwrap().parent(), Some(&root));
        let reopened = reopen_engine(legacy_store);
        assert_eq!(reopened.snapshot(&esc_id).unwrap().spec_version(), &v2_hash);
    }

    fn flag_field() -> Value {
        json!({"flag": {"schema": {"kind": "ref", "schema": "str"}, "optional": true}})
    }

    fn parent_flag_spec(board_fields: &Value, task_needs: &Value) -> InstallationSpec {
        let raw = json!({
            "format": "telar.spec/1",
            "name": "parent-flag-adoption",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "board-data": {"kind": "struct", "fields": board_fields},
                "task-data": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}},
                "parent-choice": {"kind": "union", "tag": "_tag", "variants": {"Spawn": {"kind": "struct", "fields": {}}}},
                "child-choice": {"kind": "union", "tag": "_tag", "variants": {"Finish": {"kind": "struct", "fields": {}}}}
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {},
            "root": "board",
            "protocols": {
                "board": {"states": ["open", "waiting", "done"], "start": "open", "final": ["done"],
                    "data": "board-data", "children": ["task"], "steps": [
                    {"name": "spawn", "from": "open", "to": "waiting",
                     "needs": [{"kind": "answer", "roles": ["lead"], "shape": "parent-choice", "variants": ["Spawn"]}],
                     "then": [{"kind": "open-child", "protocol": "task", "forRole": "worker",
                               "dataMap": {"title": {"$literal": "t1"}}}]},
                    {"name": "close", "from": "waiting", "to": "done",
                     "needs": [{"kind": "children", "condition": "ended", "allowEmpty": false}], "then": []}]},
                "task": {"states": ["open", "done"], "start": "open", "final": ["done"],
                    "data": "task-data", "children": [], "steps": [
                    {"name": "finish", "from": "open", "to": "done", "needs": task_needs, "then": []}]}
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        StoredInstallationSpec::from_exact(parse_exact_json(&raw.to_string()).unwrap())
            .admit()
            .unwrap()
    }

    fn finish_answer() -> Value {
        json!({"kind": "answer", "roles": ["worker"], "shape": "child-choice", "variants": ["Finish"]})
    }

    fn flag_is_title() -> Value {
        json!({"kind": "parent", "parentField": "flag", "op": "eq", "childField": "title"})
    }

    fn assert_replay_equals_live(eng: &Engine<MemoryTrailStore, ManualClock>) {
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &eng.snapshots());
    }

    fn spawn_on_v2_without_parent_field_opens_child_on_v1(v2_task_needs: &Value) {
        let v1 = parent_flag_spec(&json!({}), &json!([finish_answer()]));
        let v2 = parent_flag_spec(&flag_field(), v2_task_needs);
        let v1_hash = v1.cases().cases_hash().clone();

        let (mut eng, lead, worker, parent) = seed_parent_v1(v1);
        eng.adopt_spec(v2, None).unwrap();

        let spawned = answer_entries(&mut eng, &parent, &lead, "Spawn");
        let (child, child_ver) = one_opened_child(&spawned);
        assert_eq!(child_ver, v1_hash);

        answer_entries(&mut eng, &child, &worker, "Finish");
        assert_eq!(eng.snapshot(&child).unwrap().phase(), CasePhase::Closed);
        assert_eq!(eng.snapshot(&parent).unwrap().phase(), CasePhase::Closed);
        assert_replay_equals_live(&eng);
    }

    #[test]
    fn parent_need_on_new_field_falls_back_to_pinned_child() {
        spawn_on_v2_without_parent_field_opens_child_on_v1(&json!([flag_is_title()]));
    }

    #[test]
    fn parent_need_inside_any_on_new_field_falls_back_to_pinned_child() {
        let any = json!({"kind": "any", "of": [flag_is_title(), finish_answer()]});
        spawn_on_v2_without_parent_field_opens_child_on_v1(&json!([any]));
    }

    #[test]
    fn parent_need_on_a_field_the_pinned_parent_has_adopts_v2_and_replays() {
        let v1 = parent_flag_spec(&flag_field(), &json!([finish_answer()]));
        let v2 = parent_flag_spec(&flag_field(), &json!([flag_is_title()]));
        let (v1_hash, v2_hash) = (
            v1.cases().cases_hash().clone(),
            v2.cases().cases_hash().clone(),
        );

        let mut eng = new_engine(v1, MemoryTrailStore::new());
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let board = ProtocolName::new("board").unwrap();
        let parent = eng
            .open_case(&board, json_obj(&json!({"flag": "t1"})))
            .unwrap()
            .case_id;
        eng.adopt_spec(v2, None).unwrap();

        let spawned = answer_entries(&mut eng, &parent, &lead, "Spawn");
        let (child, child_ver) = one_opened_child(&spawned);
        assert_eq!(child_ver, v2_hash);
        assert_eq!(eng.snapshot(&parent).unwrap().spec_version(), &v1_hash);
        assert_eq!(eng.snapshot(&child).unwrap().phase(), CasePhase::Closed);
        assert_eq!(eng.snapshot(&parent).unwrap().phase(), CasePhase::Closed);
        assert_replay_equals_live(&eng);
    }
}
