#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{
        CheckOutcome, DebtSubject, Engine, EngineError, NeedStatus, ReplayError,
        SendMessageRequest, replay_from_store, replay_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, EvaluatorId, ExactJson, InstallationSpec, MessageKindName,
        NonEmptyString, ProtocolName, RoleName, SlotLimit, SlotName, StoredInstallationSpec,
        ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{Principal, SeatId, SeatKey};
    use telar_core::trail::{
        Fact, MemoryTrailStore, StoredEntry, StoredProvenance, TrailStore, WaitTarget,
    };
    use telar_core::world::{
        CheckEvaluator, Evaluation, EvaluatorError, ManualClock, NoEvaluators, TimestampMs,
    };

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

    fn ordered_spec() -> Value {
        let mut spec = auto_slot_spec(Some(1));
        spec["protocols"]["work"]["orderBy"] = json!("title");
        spec["schemas"]["work-ans"]["variants"]["Order"] = json!({"kind":"struct","fields":{
            "expiresAtMs":{"schema":{"kind":"number","integer":true},"optional":true},
            "before":{"schema":{"kind":"ref","schema":"str"},"optional":true},
            "target":{"schema":{"kind":"ref","schema":"str"}},
            "position":{"schema":{"kind":"ref","schema":"str"}},
            "reason":{"schema":{"kind":"ref","schema":"str"}}
        }});
        spec["protocols"]["work"]["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "name":"move","from":"building","to":"building","optional":true,"order":"target",
                "needs":[ans("worker","Order")],"then":[],"bound":{"max":10,"onLimit":"worker"}
            }));
        spec
    }

    #[test]
    fn expiring_case_override_wakes_waiters_and_restores_group_order() {
        for advance in [false, true] {
            let mut eng = new_engine(admit(&ordered_spec()));
            let worker = bind_worker(&mut eng);
            let holder = open_work(&mut eng, "holder");
            let first = open_work(&mut eng, "ordinary");
            let group = open_work(&mut eng, "urgent");
            for (target, expires) in [
                ("group:urgent".to_owned(), None),
                (format!("case:{}", first.as_str()), Some(1_200)),
            ] {
                let mut payload = data(&[
                    ("_tag", json!("Order")),
                    ("target", json!(target)),
                    ("position", json!("first")),
                    ("reason", json!("deadline")),
                ]);
                payload.extend(
                    expires
                        .into_iter()
                        .flat_map(|at| data(&[("expiresAtMs", json!(at))])),
                );
                let admitted = eng
                    .admit_answer(&holder, &worker, DebtSubject::State, &payload)
                    .unwrap();
                eng.submit_answer(&worker, admitted).unwrap();
            }
            assert_eq!(eng.next_deadline(), Some(TimestampMs::new(1_200)));
            assert!(!eng.clock_due(TimestampMs::new(1_199)));
            assert!(eng.clock_due(TimestampMs::new(1_200)));
            eng.clock_mut().set(TimestampMs::new(1_200));
            if advance {
                eng.advance_clock().unwrap();
            }
            submit_tag(&mut eng, &holder, &worker, "Done");
            assert_eq!(eng.next_deadline(), None);
            assert_eq!(eng.snapshot(&group).unwrap().state().as_str(), "building");
            assert_eq!(eng.snapshot(&first).unwrap().state().as_str(), "queued");
            assert_replays(&eng);
        }
    }

    #[test]
    fn reserved_opening_admits_only_ranked_work_and_replays() {
        let mut spec = ordered_spec();
        spec["roster"]["slots"]["build"] = json!({"limit":2,"reserved":1});
        let mut eng = new_engine(admit(&spec));
        let worker = bind_worker(&mut eng);
        let holder = open_work(&mut eng, "a");
        let waiting = open_work(&mut eng, "b");
        let promoted = open_work(&mut eng, "c");
        assert_eq!(eng.snapshot(&waiting).unwrap().state().as_str(), "queued");
        let payload = data(&[
            ("_tag", json!("Order")),
            ("target", json!("group:c")),
            ("position", json!("first")),
            ("reason", json!("deadline")),
        ]);
        let admitted = eng
            .admit_answer(&holder, &worker, DebtSubject::State, &payload)
            .unwrap();
        eng.submit_answer(&worker, admitted).unwrap();
        assert_eq!(
            eng.snapshot(&promoted).unwrap().state().as_str(),
            "building"
        );
        submit_tag(&mut eng, &holder, &worker, "Done");
        assert_eq!(eng.snapshot(&waiting).unwrap().state().as_str(), "building");
        assert_replays(&eng);
        spec["roster"]["slots"]["build"]["reserved"] = json!(3);
        assert!(admit_err(&spec).iter().any(|e| e.contains("reserved")));
    }

    #[test]
    fn queue_visible_order_and_reservations_follow_admission() {
        let mut spec = ordered_spec();
        spec["roster"]["slots"]["build"] = json!({"limit":2,"reserved":1});
        let mut eng = new_engine(admit(&spec));
        let worker = bind_worker(&mut eng);
        let holder = open_work(&mut eng, "holder");
        let waiting = open_work(&mut eng, "ordinary");
        let focus = open_work(&mut eng, "urgent");
        let snap = eng.read_snapshot(&Principal::Seat(worker.clone()));
        let rows = snap.slot_queue();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].reason.as_str(), "holding");
        assert_eq!(rows[1].reason.as_str(), "reserved");
        assert_eq!(rows[1].used, Some(1));
        assert_eq!(rows[1].idle_reserved, Some(1));
        assert_eq!(rows[1].position, Some(1));
        let scoped = eng.read_snapshot(&Principal::Case(waiting.clone()));
        assert_eq!(scoped.slot_queue().len(), 1);
        assert_eq!(scoped.slot_queue()[0].case_id, waiting);
        assert_eq!(scoped.slot_queue()[0].used, None);
        assert_eq!(scoped.slot_queue()[0].idle_reserved, None);
        let payload = data(&[
            ("_tag", json!("Order")),
            ("target", json!("group:urgent")),
            ("position", json!("first")),
            ("reason", json!("deadline")),
            ("expiresAtMs", json!(1200)),
        ]);
        let order = eng
            .admit_answer(&holder, &worker, DebtSubject::State, &payload)
            .unwrap();
        eng.submit_answer(&worker, order).unwrap();
        let later = open_work(&mut eng, "urgent");
        let snap = eng.read_snapshot(&Principal::Installation);
        let rows = snap.slot_queue();
        assert_eq!(rows[0].case_id, focus);
        assert_eq!(rows[2].case_id, later);
        assert_eq!(rows[2].reason.as_str(), "full");
        assert_eq!(rows[2].expires_at, Some(TimestampMs::new(1200)));
        assert_eq!(rows[2].idle_reserved, Some(0));
        submit_tag(&mut eng, &holder, &worker, "Done");
        assert_eq!(eng.snapshot(&later).unwrap().state().as_str(), "building");
        assert_replays(&eng);
    }

    #[test]
    fn order_requires_a_declared_group_field_and_an_answer() {
        let mut spec = ordered_spec();
        spec["protocols"]["work"]["orderBy"] = json!("absent");
        assert!(admit_err(&spec).iter().any(|e| e.contains("orderBy")));
        let mut spec = ordered_spec();
        spec["protocols"]["work"]["steps"][0]["order"] = json!("target");
        assert!(admit_err(&spec).iter().any(|e| e.contains("direct answer")));
    }

    fn ready(eng: &mut Eng, title: &str) -> CaseId {
        let id = open_work(eng, title);
        eng.observe_check(
            &CheckId::new("ready").unwrap(),
            &data(&[("title", json!(title))]),
            CheckOutcome::Passed,
            None,
        )
        .unwrap();
        id
    }

    #[test]
    fn case_override_moves_before_group_and_blocked_group_does_not_reserve_capacity() {
        let mut spec = ordered_spec();
        spec["checks"] = json!({"ready":{"input":"ci-in"}});
        spec["protocols"]["work"]["steps"][0]["needs"] = json!([
            {"kind":"check","check":"ready","args":{"title":{"$field":"title"}}},
            {"kind":"slot","slot":"build"}
        ]);
        let mut eng = new_engine(admit(&spec));
        let worker = bind_worker(&mut eng);

        let holder = ready(&mut eng, "holder");
        let normal = ready(&mut eng, "normal");
        let group = ready(&mut eng, "urgent");
        let special = ready(&mut eng, "urgent");
        let blocked = open_work(&mut eng, "blocked");
        let case_target = format!("case:{}", special.as_str());
        for (target, position, before) in [
            ("group:urgent", "first", None),
            (case_target.as_str(), "before", Some("group:urgent")),
            ("group:blocked", "first", None),
        ] {
            let mut payload = data(&[
                ("_tag", json!("Order")),
                ("target", json!(target)),
                ("position", json!(position)),
                ("reason", json!("deadline")),
            ]);
            if let Some(other) = before {
                payload.extend(data(&[("before", json!(other))]));
            }
            let admitted = eng
                .admit_answer(&holder, &worker, DebtSubject::State, &payload)
                .unwrap();
            eng.submit_answer(&worker, admitted).unwrap();
        }
        submit_tag(&mut eng, &holder, &worker, "Done");
        assert_eq!(eng.snapshot(&special).unwrap().state().as_str(), "building");
        submit_tag(&mut eng, &special, &worker, "Done");
        assert_eq!(eng.snapshot(&group).unwrap().state().as_str(), "building");
        submit_tag(&mut eng, &group, &worker, "Done");
        assert_eq!(eng.snapshot(&normal).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&blocked).unwrap().state().as_str(), "queued");
        assert_replays(&eng);
    }

    #[test]
    fn ranked_group_passes_nine_waiters_and_clear_restores_fifo() {
        let mut eng = new_engine(admit(&ordered_spec()));
        let worker = bind_worker(&mut eng);
        let holder = open_work(&mut eng, "holder");
        let waiting: Vec<_> = (0..9)
            .map(|i| open_work(&mut eng, &format!("ordinary-{i}")))
            .collect();
        let urgent = open_work(&mut eng, "group-a");
        let set = |eng: &mut Eng, id: &CaseId, position: &str| {
            let payload = data(&[
                ("_tag", json!("Order")),
                ("target", json!("group:group-a")),
                ("position", json!(position)),
                ("reason", json!("deadline")),
            ]);
            let admitted = eng
                .admit_answer(id, &worker, DebtSubject::State, &payload)
                .unwrap();
            eng.submit_answer(&worker, admitted).unwrap();
        };
        set(&mut eng, &holder, "first");
        assert_eq!(eng.snapshot(&holder).unwrap().state().as_str(), "building");
        let later = open_work(&mut eng, "group-a");
        submit_tag(&mut eng, &holder, &worker, "Done");
        assert_eq!(eng.snapshot(&urgent).unwrap().state().as_str(), "building");
        submit_tag(&mut eng, &urgent, &worker, "Done");
        assert_eq!(eng.snapshot(&later).unwrap().state().as_str(), "building");
        let last = open_work(&mut eng, "group-a");
        set(&mut eng, &later, "clear");
        submit_tag(&mut eng, &later, &worker, "Done");
        assert_eq!(
            eng.snapshot(&waiting[0]).unwrap().state().as_str(),
            "building"
        );
        assert_eq!(eng.snapshot(&last).unwrap().state().as_str(), "queued");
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

    #[derive(Debug)]
    struct StdScoreOk;

    impl CheckEvaluator for StdScoreOk {
        fn evaluate(
            &mut self,
            _: &EvaluatorId,
            args: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            let score = args
                .get("score")
                .and_then(|v| v.to_json_string().parse::<i64>().ok())
                .unwrap_or(0);
            Ok(if score > 0 {
                Evaluation::pass(None)
            } else {
                Evaluation::fail(None)
            })
        }
    }

    #[derive(Clone, Copy)]
    enum ComputedMode {
        Seat,
        Auto,
    }

    fn computed_slot_spec(build_limit: u64, mode: ComputedMode) -> Value {
        let mut spec = auto_slot_spec(Some(build_limit));
        spec["schemas"]["score-in"] =
            json!({"kind": "struct", "fields": {"score": {"schema": {"kind": "number"}}}});
        spec["schemas"]["work-data"] = json!({"kind": "struct", "fields": {
            "title": {"schema": {"kind": "ref", "schema": "str"}},
            "score": {"schema": {"kind": "number"}}
        }});
        spec["checks"]["score.ok"] =
            json!({"input": "score-in", "evaluator": "telar.std/compare/1"});
        let chk =
            json!({"kind": "check", "check": "score.ok", "args": {"score": {"$field": "score"}}});
        let slot = json!({"kind": "slot", "slot": "build"});
        spec["protocols"]["work"]["steps"][0]["needs"] = match mode {
            ComputedMode::Auto => json!([chk, slot]),
            ComputedMode::Seat => json!([ans("worker", "Start"), chk, slot]),
        };
        spec
    }

    fn new_std_engine(spec: InstallationSpec) -> Eng {
        Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (Box::new(StdScoreOk), None),
        )
        .unwrap()
    }

    fn open_scored(eng: &mut Eng, title: &str, score: i64) -> CaseId {
        let proto = ProtocolName::new("work").unwrap();
        eng.open_case(
            &proto,
            data(&[("title", json!(title)), ("score", json!(score))]),
        )
        .unwrap()
        .case_id
    }

    fn assert_replays_std(eng: &Eng) {
        let mut evals = StdScoreOk;
        let replayed =
            replay_from_store_with(eng.store(), &ValidatorRegistry::new(), &mut evals).unwrap();
        assert_eq!(replayed.cases(), &eng.snapshots());
    }

    #[test]
    fn returning_peer_with_holding_std_computed_check_keeps_priority() {
        let mut eng = new_std_engine(admit(&computed_slot_spec(1, ComputedMode::Seat)));
        let worker = bind_worker(&mut eng);
        let c1 = open_scored(&mut eng, "returning", 10);
        submit_tag(&mut eng, &c1, &worker, "Start");
        submit_tag(&mut eng, &c1, &worker, "Rework");
        submit_tag(&mut eng, &c1, &worker, "Requeue");
        let c2 = open_scored(&mut eng, "new", 10);

        assert_eq!(eng.debts(&c2).len(), 0);
        assert!(eng.awaited_cases(&c2).contains(&c1));
        let payload = data(&[("_tag", json!("Start"))]);
        let admitted = eng
            .admit_answer(&c2, &worker, DebtSubject::State, &payload)
            .unwrap();
        let err = eng.submit_answer(&worker, admitted).unwrap_err();
        assert!(
            matches!(err, EngineError::UnsatisfiedNeed { ref reason, .. } if reason.contains("build (0/1)")),
            "{err:?}"
        );

        submit_tag(&mut eng, &c1, &worker, "Start");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "building");
        assert_replays_std(&eng);
    }

    #[test]
    fn higher_priority_peer_with_failing_std_computed_check_does_not_block() {
        let mut eng = new_std_engine(admit(&computed_slot_spec(1, ComputedMode::Seat)));
        let worker = bind_worker(&mut eng);
        let c1 = open_scored(&mut eng, "unready", 0);
        let c2 = open_scored(&mut eng, "ready", 10);

        assert!(!eng.awaited_cases(&c2).contains(&c1));
        assert_eq!(eng.debts(&c2).len(), 1);
        submit_tag(&mut eng, &c2, &worker, "Start");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "queued");
        assert_replays_std(&eng);
    }

    #[test]
    fn advance_slot_waiters_is_noop_when_waiter_computed_check_fails() {
        let mut eng = new_std_engine(admit(&computed_slot_spec(1, ComputedMode::Auto)));
        let c1 = open_scored(&mut eng, "unready", 0);
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "queued");
        let before = eng.store().read_all().unwrap().len();
        let advanced = eng.advance_slot_waiters().unwrap();
        assert_eq!(advanced.len(), 0);
        assert_eq!(eng.store().read_all().unwrap().len(), before);
        assert_replays_std(&eng);
    }

    fn miss_slot_spec(build_limit: u64) -> Value {
        let mut spec = auto_slot_spec(Some(build_limit));
        spec["messages"]["ping"] = json!({
            "payload": "empty",
            "template": "ping",
            "ack": {
                "kind": "read",
                "within": 100,
                "onMiss": [{
                    "kind": "open",
                    "protocol": "miss",
                    "forRole": "worker",
                    "dataMap": {"title": {"$literal": "missed"}}
                }]
            }
        });
        spec["protocols"]["work"]["children"] = json!(["miss"]);
        spec["protocols"]["miss"] = json!({
            "states": ["open", "done"],
            "start": "open",
            "final": ["done"],
            "data": "work-data",
            "children": [],
            "steps": [{"name": "auto-close", "from": "open", "to": "done", "needs": [], "then": []}]
        });
        spec
    }

    #[test]
    fn advance_slot_waiters_with_expired_ack_miss_noops_without_step_and_replays_on_step() {
        let mut eng = new_engine(admit(&miss_slot_spec(1)));
        let worker = bind_worker(&mut eng);
        let c1 = open_work(&mut eng, "a");
        let c2 = open_work(&mut eng, "b");
        assert_eq!(eng.snapshot(&c1).unwrap().state().as_str(), "building");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "queued");

        eng.send_message(SendMessageRequest {
            case_id: c1,
            seat_id: worker,
            to_role: RoleName::new("worker").unwrap(),
            message_kind: MessageKindName::new("ping").unwrap(),
            payload: DataMap::new(),
        })
        .unwrap();
        eng.clock_mut().set(TimestampMs::new(1_200));

        let before = eng.store().read_all().unwrap().len();
        let none = eng.advance_slot_waiters().unwrap();
        assert_eq!(none.len(), 0);
        assert_eq!(eng.store().read_all().unwrap().len(), before);

        eng.adopt_spec(admit(&miss_slot_spec(2)), None).unwrap();
        let advanced = eng.advance_slot_waiters().unwrap();
        assert!(
            advanced
                .iter()
                .any(|e| matches!(e.fact(), Fact::StepTaken { case_id, .. } if case_id == &c2))
        );
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "building");
        assert_replays(&eng);
    }

    fn wakeup_protocol(steps: &Value) -> Value {
        json!({
            "states": ["open", "working", "done"],
            "start": "open",
            "final": ["done"],
            "slots": {"build": ["working"]},
            "data": "work-data",
            "children": [],
            "steps": steps
        })
    }

    fn peer_wakeup_spec() -> Value {
        let ready =
            json!({"kind": "check", "check": "ready", "args": {"title": {"$field": "title"}}});
        let slot = json!({"kind": "slot", "slot": "build"});
        let finish = json!({"name": "finish", "from": "working", "to": "done", "needs": [ans("worker", "Done")], "then": []});
        let seat_steps = json!([
            {"name": "start", "from": "open", "to": "working", "needs": [ans("worker", "Start"), ready, slot], "then": []},
            {"name": "poke", "from": "open", "to": "open", "needs": [ans("worker", "Rework")], "bound": {"max": 1, "onLimit": "worker"}, "then": []},
            finish
        ]);
        let auto_steps = json!([
            {"name": "start", "from": "open", "to": "working", "needs": [ready, slot], "then": []},
            finish
        ]);
        json!({
            "format": "telar.spec/1",
            "name": "slots-wakeup",
            "schemas": schemas_json(),
            "classes": {},
            "roles": {"worker": {"view": "all"}},
            "checks": {"ready": {"input": "ci-in"}},
            "actions": {},
            "messages": {},
            "root": "seatp",
            "protocols": {
                "seatp": wakeup_protocol(&seat_steps),
                "autop": wakeup_protocol(&auto_steps)
            },
            "roster": {
                "seating": {},
                "bindings": {"worker": {"by": "all"}},
                "caps": {},
                "grants": {},
                "slots": {"build": 1}
            }
        })
    }

    #[test]
    fn observed_check_flip_to_false_wakes_lower_priority_automatic_waiter() {
        let mut eng = new_engine(admit(&peer_wakeup_spec()));
        let seatp = ProtocolName::new("seatp").unwrap();
        let autop = ProtocolName::new("autop").unwrap();
        let ready = CheckId::new("ready").unwrap();
        let a = eng
            .open_case(&seatp, data(&[("title", json!("a"))]))
            .unwrap()
            .case_id;
        let b = eng
            .open_case(&autop, data(&[("title", json!("b"))]))
            .unwrap()
            .case_id;

        let args_a = data(&[("title", json!("a"))]);
        let args_b = data(&[("title", json!("b"))]);
        eng.observe_check(&ready, &args_a, CheckOutcome::Passed, None)
            .unwrap();
        eng.observe_check(&ready, &args_b, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(eng.snapshot(&a).unwrap().state().as_str(), "open");
        assert_eq!(eng.snapshot(&b).unwrap().state().as_str(), "open");

        eng.observe_check(&ready, &args_a, CheckOutcome::Failed, None)
            .unwrap();
        assert_eq!(eng.snapshot(&b).unwrap().state().as_str(), "working");
        assert_replays(&eng);
    }

    #[test]
    fn bound_limit_reached_on_higher_priority_peer_wakes_lower_priority_waiter() {
        let mut eng = new_engine(admit(&peer_wakeup_spec()));
        let worker = bind_worker(&mut eng);
        let seatp = ProtocolName::new("seatp").unwrap();
        let autop = ProtocolName::new("autop").unwrap();
        let ready = CheckId::new("ready").unwrap();
        let a = eng
            .open_case(&seatp, data(&[("title", json!("a"))]))
            .unwrap()
            .case_id;
        submit_tag(&mut eng, &a, &worker, "Rework");
        let b = eng
            .open_case(&autop, data(&[("title", json!("b"))]))
            .unwrap()
            .case_id;
        let args_a = data(&[("title", json!("a"))]);
        let args_b = data(&[("title", json!("b"))]);
        eng.observe_check(&ready, &args_a, CheckOutcome::Passed, None)
            .unwrap();
        eng.observe_check(&ready, &args_b, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(eng.snapshot(&b).unwrap().state().as_str(), "open");

        let payload = data(&[("_tag", json!("Rework"))]);
        let admitted = eng
            .admit_answer(&a, &worker, DebtSubject::State, &payload)
            .unwrap();
        let err = eng.submit_answer(&worker, admitted).unwrap_err();
        assert!(matches!(err, EngineError::BoundReached { .. }), "{err:?}");
        assert_eq!(eng.snapshot(&b).unwrap().state().as_str(), "working");
        assert_replays(&eng);
    }

    fn linked_and_message_slot_spec() -> Value {
        let mut spec = computed_slot_spec(1, ComputedMode::Seat);
        spec["messages"]["ping"] =
            json!({"payload": "empty", "template": "ping", "ack": {"kind": "none"}});
        let chk =
            json!({"kind": "check", "check": "score.ok", "args": {"score": {"$field": "score"}}});
        let slot = json!({"kind": "slot", "slot": "build"});
        let ping = json!({"kind": "message", "messageKind": "ping", "fromRoles": ["worker"]});
        spec["protocols"]["linked"] = json!({
            "states": ["queued", "building", "done"],
            "start": "queued",
            "final": ["done"],
            "slots": {"build": ["building"]},
            "data": "work-data",
            "children": [],
            "steps": [
                {"name": "poke", "from": "queued", "to": "queued", "bound": {"max": 1, "onLimit": "worker"}, "needs": [ans("worker", "Rework")], "then": []},
                {"name": "enter-build", "from": "queued", "to": "building", "needs": [ans("worker", "Start"), {"kind": "bound-reached", "step": "poke"}, chk, slot], "then": []},
                {"name": "finish", "from": "building", "to": "done", "needs": [ans("worker", "Done")], "then": []}
            ]
        });
        spec["protocols"]["msgp"] = json!({
            "states": ["queued", "building", "done"],
            "start": "queued",
            "final": ["done"],
            "slots": {"build": ["building"]},
            "data": "work-data",
            "children": [],
            "steps": [
                {"name": "enter-by-msg", "from": "queued", "to": "building", "needs": [ping, slot], "then": []},
                {"name": "fallback-poke", "from": "queued", "to": "queued", "bound": {"max": 1, "onLimit": "worker"}, "needs": [ping], "then": []},
                {"name": "finish", "from": "building", "to": "done", "needs": [ans("worker", "Done")], "then": []}
            ]
        });
        spec
    }

    fn open_scored_proto(eng: &mut Eng, proto: &str, title: &str, score: i64) -> CaseId {
        let proto = ProtocolName::new(proto).unwrap();
        eng.open_case(
            &proto,
            data(&[("title", json!(title)), ("score", json!(score))]),
        )
        .unwrap()
        .case_id
    }

    fn ping_req(case_id: &CaseId, worker: &SeatId) -> SendMessageRequest {
        SendMessageRequest {
            case_id: case_id.clone(),
            seat_id: worker.clone(),
            to_role: RoleName::new("worker").unwrap(),
            message_kind: MessageKindName::new("ping").unwrap(),
            payload: DataMap::new(),
        }
    }

    #[test]
    fn review_linked_bound_ignores_failed_std_peer() {
        let mut eng = new_std_engine(admit(&linked_and_message_slot_spec()));
        let worker = bind_worker(&mut eng);
        let _failed_peer = open_scored_proto(&mut eng, "work", "failed", 0);
        let newer = open_scored_proto(&mut eng, "linked", "ready", 10);

        submit_tag(&mut eng, &newer, &worker, "Rework");
        let rework = data(&[("_tag", json!("Rework"))]);
        let admitted = eng
            .admit_answer(&newer, &worker, DebtSubject::State, &rework)
            .unwrap();
        let err = eng.submit_answer(&worker, admitted).unwrap_err();
        assert!(matches!(err, EngineError::BoundReached { .. }), "{err:?}");

        let debts = eng.debts(&newer);
        assert!(!debts.iter().any(|d| d.shape().is_bound_resolution()));
        assert!(debts.iter().any(|d| d.shape().as_str() == "work-ans"));

        submit_tag(&mut eng, &newer, &worker, "Start");
        assert_eq!(eng.snapshot(&newer).unwrap().state().as_str(), "building");
        assert_replays_std(&eng);
    }

    #[test]
    fn message_bound_block_check_ignores_failed_std_peer() {
        let mut eng = new_std_engine(admit(&linked_and_message_slot_spec()));
        let worker = bind_worker(&mut eng);
        let occ = open_scored_proto(&mut eng, "work", "occupant", 10);
        submit_tag(&mut eng, &occ, &worker, "Start");
        let _failed_peer = open_scored_proto(&mut eng, "work", "failed", 0);
        let target = open_scored_proto(&mut eng, "msgp", "target", 10);

        eng.send_message(ping_req(&target, &worker)).unwrap();
        let err = eng.send_message(ping_req(&target, &worker)).unwrap_err();
        assert!(matches!(err, EngineError::BoundReached { .. }), "{err:?}");

        let hold = data(&[("_tag", json!("Hold")), ("rationale", json!("lock"))]);
        let admitted = eng
            .admit_answer(&target, &worker, DebtSubject::State, &hold)
            .unwrap();
        eng.submit_answer(&worker, admitted).unwrap();
        submit_tag(&mut eng, &occ, &worker, "Done");

        eng.send_message(ping_req(&target, &worker)).unwrap();
        assert_eq!(eng.snapshot(&target).unwrap().state().as_str(), "building");
        assert_replays_std(&eng);
    }
}
