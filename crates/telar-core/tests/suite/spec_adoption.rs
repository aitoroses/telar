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
        RoleName, StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{Entry, Fact, MemoryTrailStore, StoredEntry};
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
        assert!(eng.seats().get(&old_seat).unwrap().as_active().is_none());
        replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
    }
}
