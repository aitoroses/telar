#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{
        CheckOutcome, DebtSubject, Engine, EngineError, NeedStatus, ReplayError, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, ExactJson, InstallationSpec, NonEmptyString, ProtocolName,
        RoleName, SlotLimit, SlotName, StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{
        Fact, MemoryTrailStore, StoredEntry, StoredProvenance, TrailStore, WaitTarget,
    };
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn schemas_json() -> Value {
        json!({
            "str": {"kind": "string", "nonEmpty": true},
            "empty": {"kind": "struct", "fields": {}},
            "ci-in": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}},
            "work-data": {"kind": "struct", "fields": {
                "title": {"schema": {"kind": "ref", "schema": "str"}}
            }},
            "work-ans": {"kind": "union", "tag": "_tag", "variants": {
                "Start": {"kind": "struct", "fields": {}},
                "Rework": {"kind": "struct", "fields": {}},
                "Requeue": {"kind": "struct", "fields": {}},
                "Done": {"kind": "struct", "fields": {}}
            }}
        })
    }

    fn ans(role: &str, tag: &str) -> Value {
        json!({"kind": "answer", "roles": [role], "shape": "work-ans", "variants": [tag]})
    }

    fn auto_slot_spec(build_limit: Option<u64>) -> Value {
        let mut roster = json!({
            "seating": {},
            "bindings": {"worker": {"by": "all"}},
            "caps": {},
            "grants": {}
        });
        if let Some(limit) = build_limit {
            roster["slots"] = json!({"build": limit});
        }
        json!({
            "format": "telar.spec/1",
            "name": "slots-auto",
            "schemas": schemas_json(),
            "classes": {},
            "roles": {"worker": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["queued", "building", "rework", "done"],
                    "start": "queued",
                    "final": ["done"],
                    "slots": {"build": ["building"]},
                    "data": "work-data",
                    "children": [],
                    "steps": [
                        {"name": "enter-build", "from": "queued", "to": "building", "needs": [{"kind": "slot", "slot": "build"}], "then": []},
                        {"name": "need-rework", "from": "building", "to": "rework", "needs": [ans("worker", "Rework")], "bound": {"max": 3, "onLimit": "worker"}, "then": []},
                        {"name": "requeue", "from": "rework", "to": "queued", "needs": [ans("worker", "Requeue")], "then": []},
                        {"name": "finish", "from": "building", "to": "done", "needs": [ans("worker", "Done")], "then": []}
                    ]
                }
            },
            "roster": roster
        })
    }

    fn admit(spec: &Value) -> InstallationSpec {
        StoredInstallationSpec::from_json_str(&spec.to_string())
            .unwrap()
            .admit()
            .unwrap()
    }

    fn admit_err(spec: &Value) -> Vec<String> {
        StoredInstallationSpec::from_json_str(&spec.to_string())
            .unwrap()
            .admit()
            .unwrap_err()
            .into_iter()
            .map(|p| format!("{}: {}", p.path, p.message))
            .collect()
    }

    fn data(pairs: &[(&str, Value)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), parse_exact_json(&v.to_string()).unwrap()))
            .collect()
    }

    fn new_engine(spec: InstallationSpec) -> Eng {
        Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn open_work(eng: &mut Eng, title: &str) -> CaseId {
        let proto = ProtocolName::new("work").unwrap();
        eng.open_case(&proto, data(&[("title", json!(title))]))
            .unwrap()
            .case_id
    }

    fn bind_worker(eng: &mut Eng) -> SeatId {
        eng.bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id
    }

    fn submit_tag(eng: &mut Eng, case_id: &CaseId, seat_id: &SeatId, tag: &str) {
        let payload = data(&[("_tag", json!(tag))]);
        let admitted = eng
            .admit_answer(case_id, seat_id, DebtSubject::State, &payload)
            .unwrap();
        eng.submit_answer(seat_id, admitted).unwrap();
    }

    fn assert_replays(eng: &Eng) {
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases(), &eng.snapshots());
    }

    fn assert_bad_spec(mutate: impl FnOnce(&mut Value), needle: &str) {
        let mut spec = auto_slot_spec(Some(1));
        mutate(&mut spec);
        let errs = admit_err(&spec);
        assert!(errs.iter().any(|e| e.contains(needle)), "{errs:?}");
    }

    #[test]
    fn admission_rejects_invalid_slots_and_accepts_valid_ones() {
        let valid = auto_slot_spec(Some(2));
        let admitted = admit(&valid);
        let build = SlotName::new("build").unwrap();
        assert_eq!(
            admitted
                .roster()
                .slots
                .get(&build)
                .copied()
                .map(SlotLimit::get),
            Some(2)
        );

        assert_bad_spec(
            |s| {
                s["protocols"]["work"]["steps"][0]["needs"] =
                    json!([{"kind": "slot", "slot": "missing"}]);
            },
            "unknown slot missing",
        );
        assert_bad_spec(
            |s| s["roster"]["slots"] = json!({"ghost": 1}),
            "unknown slot ghost",
        );
        assert_bad_spec(
            |s| s["protocols"]["work"]["slots"] = json!({"build": ["done"]}),
            "final",
        );
        assert_bad_spec(
            |s| s["protocols"]["work"]["slots"] = json!({"build": ["building", "building"]}),
            "duplicate",
        );
        assert_bad_spec(
            |s| s["protocols"]["work"]["slots"] = json!({"build": ["nope"]}),
            "unknown slot state nope",
        );
        assert_bad_spec(
            |s| s["protocols"]["work"]["slots"] = json!({"build": []}),
            "at least 1",
        );
        assert_bad_spec(
            |s| s["roster"]["slots"] = json!({"build": 0}),
            "roster.slots.build",
        );
        assert_bad_spec(
            |s| s["roster"]["slots"] = json!({"build": 1.5}),
            "roster.slots.build",
        );
    }

    #[test]
    fn roster_slots_changes_roster_hash_only_not_cases_hash() {
        let s0 = admit(&auto_slot_spec(None));
        let s1 = admit(&auto_slot_spec(Some(1)));
        let s2 = admit(&auto_slot_spec(Some(2)));
        assert_eq!(s0.cases().cases_hash(), s1.cases().cases_hash());
        assert_eq!(s1.cases().cases_hash(), s2.cases().cases_hash());
        assert_ne!(s0.roster().roster_hash, s1.roster().roster_hash);
        assert_ne!(s1.roster().roster_hash, s2.roster().roster_hash);
    }

    #[test]
    fn unlimited_default_when_slot_capacity_omitted() {
        let mut eng = new_engine(admit(&auto_slot_spec(None)));
        let c1 = open_work(&mut eng, "a");
        let c2 = open_work(&mut eng, "b");
        let c3 = open_work(&mut eng, "c");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c3).unwrap().state().as_str(), "building");
        assert_replays(&eng);
    }

    #[test]
    fn reentry_priority_and_fifo_ordering_with_deterministic_replay() {
        let mut eng = new_engine(admit(&auto_slot_spec(Some(1))));
        let worker = bind_worker(&mut eng);
        let c1 = open_work(&mut eng, "one");
        let c2 = open_work(&mut eng, "two");
        let c3 = open_work(&mut eng, "three");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "queued");
        assert_eq!(eng.snapshot(&c3).unwrap().state().as_str(), "queued");

        let steps = eng.next_steps(&c2);
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].needs[0].kind, "slot");
        assert_eq!(steps[0].needs[0].detail, "build (1/1)");
        assert_eq!(steps[0].needs[0].status, NeedStatus::Pending);

        let awaited = eng.awaited_cases(&c2);
        assert!(awaited.contains(&c1));

        submit_tag(&mut eng, &c1, &worker, "Rework");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "rework");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c3).unwrap().state().as_str(), "queued");

        submit_tag(&mut eng, &c1, &worker, "Requeue");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "queued");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c3).unwrap().state().as_str(), "queued");

        submit_tag(&mut eng, &c2, &worker, "Done");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "done");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c3).unwrap().state().as_str(), "queued");

        submit_tag(&mut eng, &c1, &worker, "Done");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "done");
        assert_eq!(eng.snapshot(&c3).unwrap().state().as_str(), "building");
        assert_replays(&eng);
    }

    #[test]
    fn unready_and_waiting_peers_do_not_head_of_line_block() {
        let mut spec = auto_slot_spec(Some(1));
        spec["checks"] = json!({"ready": {"input": "ci-in"}});
        spec["protocols"]["work"]["steps"][0]["needs"] = json!([
            {"kind": "check", "check": "ready", "args": {"title": {"$field": "title"}}},
            {"kind": "slot", "slot": "build"}
        ]);
        let mut eng = new_engine(admit(&spec));
        let c1 = open_work(&mut eng, "first");
        let c2 = open_work(&mut eng, "second");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "queued");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "queued");

        let ready = CheckId::new("ready").unwrap();
        let args_second = data(&[("title", json!("second"))]);
        eng.observe_check(&ready, &args_second, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "queued");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "building");
        assert_replays(&eng);

        let mut wait_spec = auto_slot_spec(Some(1));
        wait_spec["checks"] = json!({"hold": {"input": "ci-in"}});
        wait_spec["protocols"]["work"]["steps"][0]["needs"] =
            json!([ans("worker", "Start"), {"kind": "slot", "slot": "build"}]);
        let mut weng = new_engine(admit(&wait_spec));
        let worker = bind_worker(&mut weng);
        let a1 = open_work(&mut weng, "waiter");
        let a2 = open_work(&mut weng, "runner");
        weng.record_wait(
            &a1,
            &worker,
            vec![WaitTarget::Check {
                check: CheckId::new("hold").unwrap(),
                args: data(&[("title", json!("waiter"))]),
            }],
            Some(NonEmptyString::new("hold").unwrap()),
        )
        .unwrap();
        submit_tag(&mut weng, &a2, &worker, "Start");
        assert_eq!(weng.snapshot(&a2).unwrap().state().as_str(), "building");
        assert_eq!(weng.snapshot(&a1).unwrap().state().as_str(), "queued");
        assert_replays(&weng);
    }

    #[test]
    fn capacity_raise_and_lower_adopt_and_replay_deterministically() {
        let mut eng = new_engine(admit(&auto_slot_spec(Some(1))));
        let worker = bind_worker(&mut eng);
        let c1 = open_work(&mut eng, "a");
        let c2 = open_work(&mut eng, "b");
        let c3 = open_work(&mut eng, "c");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "queued");
        assert_eq!(eng.snapshot(&c3).unwrap().state().as_str(), "queued");

        eng.adopt_spec(admit(&auto_slot_spec(Some(2))), None)
            .unwrap();
        let advanced = eng.advance_slot_waiters().unwrap();
        assert_eq!(advanced.len(), 1);
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c3).unwrap().state().as_str(), "queued");

        eng.adopt_spec(admit(&auto_slot_spec(Some(1))), None)
            .unwrap();
        let none = eng.advance_slot_waiters().unwrap();
        assert_eq!(none.len(), 0);
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c3).unwrap().state().as_str(), "queued");

        submit_tag(&mut eng, &c1, &worker, "Done");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c3).unwrap().state().as_str(), "queued");

        submit_tag(&mut eng, &c2, &worker, "Done");
        assert_eq!(eng.snapshot(&c3).unwrap().state().as_str(), "building");
        assert_replays(&eng);
    }

    #[test]
    fn forged_spec_adopted_with_undeclared_slot_fails_replay() {
        let spec = admit(&auto_slot_spec(Some(1)));
        let roster_hash = spec.roster().roster_hash.clone();
        let eng = new_engine(spec);
        let artifacts = eng.store().read_spec_artifacts().unwrap();
        let mut entries = eng.store().read_all().unwrap();
        let first = entries.first_mut().unwrap();
        assert_eq!(first.kind, "spec-adopted");
        let forged = json!({
            "previous": eng.cases_spec().cases_hash().as_str(),
            "roster": roster_hash.as_str(),
            "slots": {"ghost": 1}
        });
        first.payload = parse_exact_json(&forged.to_string()).unwrap();
        let tampered = MemoryTrailStore::from_parts(artifacts, entries);
        let err = replay_from_store(&tampered, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::InvalidAdoption { ref reason } if reason.contains("ghost")),
            "{err:?}"
        );
    }

    #[test]
    fn answer_driven_slot_step_refuses_when_full_and_renders_usage() {
        let mut spec = auto_slot_spec(Some(1));
        spec["protocols"]["work"]["steps"][0]["needs"] =
            json!([ans("worker", "Start"), {"kind": "slot", "slot": "build"}]);
        let mut eng = new_engine(admit(&spec));
        let worker = bind_worker(&mut eng);
        let c1 = open_work(&mut eng, "a");
        let c2 = open_work(&mut eng, "b");

        submit_tag(&mut eng, &c1, &worker, "Start");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "queued");

        let steps = eng.next_steps(&c2);
        assert!(steps[0].needs.iter().any(|n| n.kind == "slot"
            && n.detail == "build (1/1)"
            && n.status == NeedStatus::Pending));
        assert_eq!(eng.debts(&c2).len(), 0);

        let payload = data(&[("_tag", json!("Start"))]);
        let admitted = eng
            .admit_answer(&c2, &worker, DebtSubject::State, &payload)
            .unwrap();
        let err = eng.submit_answer(&worker, admitted).unwrap_err();
        assert!(
            matches!(err, EngineError::UnsatisfiedNeed { ref reason, .. } if reason.contains("build (1/1)")),
            "{err:?}"
        );

        submit_tag(&mut eng, &c1, &worker, "Done");
        assert_eq!(eng.debts(&c2).len(), 1);
        submit_tag(&mut eng, &c2, &worker, "Start");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "building");
        assert_replays(&eng);
    }

    #[test]
    fn spec_adopted_roundtrips_empty_and_non_empty_slots() {
        let spec = admit(&auto_slot_spec(Some(2)));
        let empty_fact = Fact::SpecAdopted {
            previous: spec.cases().cases_hash().clone(),
            roster: spec.roster().roster_hash.clone(),
            slots: BTreeMap::new(),
        };
        let encoded_empty = empty_fact.to_payload_exact();
        assert!(matches!(&encoded_empty, ExactJson::Object(map) if !map.contains_key("slots")));

        let mut slots = BTreeMap::new();
        slots.insert(SlotName::new("build").unwrap(), SlotLimit::new(2).unwrap());
        let with_slots = Fact::SpecAdopted {
            previous: spec.cases().cases_hash().clone(),
            roster: spec.roster().roster_hash.clone(),
            slots,
        };
        let stored = StoredEntry {
            seq: Some(1),
            batch_id: String::from("b-000001"),
            id: String::from("f-000001"),
            at_ms: 1_000,
            kind: String::from("spec-adopted"),
            case_id: None,
            spec_version: spec.cases().cases_hash().as_str().to_owned(),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("adopt"),
            },
            payload: with_slots.to_payload_exact(),
        };
        let decoded = stored.check().unwrap();
        assert_eq!(decoded.fact(), &with_slots);
    }
}
