#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{
        CaseMove, CasePhase, DebtSubject, Engine, EngineError, MoveProblem, NeedStatus,
        OpenCaseRequest, ReplayError, SendMessageRequest, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, InstallationSpec, MessageKindName, ProtocolName, RoleName,
        StateName, StoredInstallationSpec, UpcasterId, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{
        CaseUpcast, MemoryTrailStore, StoredEntry, StoredProvenance, TrailStore,
    };
    use telar_core::world::{ManualClock, NoEvaluators, TimestampMs};

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    fn json_obj(val: &Value) -> DataMap {
        parse_exact_json(&val.to_string())
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    }

    fn answer_step(name: &str, from: &str, to: &str, variant: &str) -> Value {
        json!({
            "name": name, "from": from, "to": to,
            "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": [variant]}],
            "then": []
        })
    }

    fn work_protocol(states: &[&str], steps: &[Value]) -> Value {
        json!({
            "states": states, "start": states[0], "final": ["done"], "data": "data",
            "children": ["task"], "steps": steps
        })
    }

    fn base_work() -> Value {
        work_protocol(
            &["open", "done"],
            &[
                json!({
                    "name": "retry", "from": "open", "to": "open",
                    "needs": [{"kind": "answer", "roles": ["worker"], "shape": "choice", "variants": ["Retry"]}],
                    "then": [], "bound": {"max": 1, "onLimit": "lead"}
                }),
                answer_step("finish", "open", "done", "Done"),
            ],
        )
    }

    fn task_protocol(states: &[&str]) -> Value {
        let mut steps = vec![answer_step("close", "open", "done", "Done")];
        if states.contains(&"checked") {
            steps.push(answer_step("check", "open", "checked", "Retry"));
            steps.push(answer_step("pass", "checked", "done", "Done"));
        }
        json!({
            "states": states, "start": "open", "final": ["done"], "data": "data", "children": [],
            "steps": steps
        })
    }

    fn spec(data_fields: &Value, work: &Value, task: &Value) -> InstallationSpec {
        spec_with(data_fields, work, task, |_| ())
    }

    fn spec_with(
        data_fields: &Value,
        work: &Value,
        task: &Value,
        tweak: impl FnOnce(&mut Value),
    ) -> InstallationSpec {
        let mut raw = json!({
            "format": "telar.spec/1",
            "name": "case-moves-test",
            "schemas": {
                "data": {"kind": "struct", "fields": data_fields},
                "choice": {
                    "kind": "union", "tag": "_tag",
                    "variants": {
                        "Retry": {"kind": "struct", "fields": {}},
                        "Done": {"kind": "struct", "fields": {}}
                    }
                }
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}, "worker": {"view": "all"}},
            "checks": {}, "actions": {}, "messages": {},
            "root": "work",
            "protocols": {"work": work, "task": task},
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}, "worker": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        tweak(&mut raw);
        let exact = parse_exact_json(&raw.to_string()).unwrap();
        StoredInstallationSpec::from_exact(exact).admit().unwrap()
    }

    fn v1() -> InstallationSpec {
        spec(&json!({}), &base_work(), &task_protocol(&["open", "done"]))
    }

    fn with_note() -> InstallationSpec {
        let note =
            json!({"note": {"schema": {"kind": "string", "nonEmpty": true}, "optional": true}});
        let mut work = base_work();
        work["steps"][1]["name"] = json!("complete");
        spec(&note, &work, &task_protocol(&["open", "done"]))
    }

    fn seeded() -> (Eng, SeatId, CaseId) {
        seeded_with(v1(), &json!({}))
    }

    fn seeded_with(first: InstallationSpec, data: &Value) -> (Eng, SeatId, CaseId) {
        let mut eng = Engine::new(
            first,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        eng.bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap();
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let work = ProtocolName::new("work").unwrap();
        let case = eng.open_case(&work, json_obj(data)).unwrap().case_id;
        (eng, worker, case)
    }

    fn answer(eng: &mut Eng, (case, seat): (&CaseId, &SeatId), tag: &str) -> Vec<String> {
        let payload = json_obj(&json!({"_tag": tag}));
        let admitted = eng
            .admit_answer(case, seat, DebtSubject::State, &payload)
            .unwrap();
        let entries = eng.submit_answer(seat, admitted).unwrap();
        entries
            .iter()
            .map(|e| e.fact().kind_str().to_owned())
            .collect()
    }

    fn kinds(eng: &Eng, kind: &str) -> usize {
        eng.store()
            .entries()
            .iter()
            .filter(|e| e.kind == kind)
            .count()
    }

    fn pinned_problem(eng: &Eng, next: &InstallationSpec, case: &CaseId) -> MoveProblem {
        let plan = eng.plan_moves(next.cases());
        assert!(!plan.moves.contains(case), "{plan:?}");
        plan.pinned
            .into_iter()
            .find(|p| &p.case == case)
            .unwrap()
            .problem
    }

    #[test]
    fn a_compatible_case_moves_with_one_fact_and_runs_the_adopted_steps() {
        let (mut eng, worker, case) = seeded();
        answer(&mut eng, (&case, &worker), "Retry");
        let next = with_note();
        let to = next.cases().cases_hash().clone();
        eng.adopt_spec(next, None).unwrap();
        let plan = eng.plan_moves(eng.cases_spec());
        assert_eq!(plan.moves, vec![case.clone()]);
        assert_eq!(plan.pinned, Vec::new());
        let to_move: Vec<CaseMove> = plan.moves.into_iter().map(CaseMove::plain).collect();
        let moved = eng.move_cases(&to_move).unwrap();
        assert_eq!(moved.len(), 1);
        assert_eq!(kinds(&eng, "case-moved"), 1);
        assert_eq!(eng.snapshot(&case).unwrap().spec_version(), &to);
        assert_eq!(eng.plan_moves(eng.cases_spec()).moves, Vec::<CaseId>::new());
        answer(&mut eng, (&case, &worker), "Done");
        let steps: Vec<String> = (eng.store().entries().iter())
            .filter(|e| e.kind == "step-taken")
            .map(|e| {
                e.payload.as_object().unwrap()["step"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect();
        assert_eq!(steps.last().map(String::as_str), Some("complete"));
        let world = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.cases(), &eng.snapshots());
    }

    #[test]
    fn invalid_data_stays_pinned_and_a_move_of_it_is_refused_without_appending() {
        let (mut eng, _worker, case) = seeded();
        let owner = json!({"owner": {"schema": {"kind": "string", "nonEmpty": true}}});
        let next = spec(&owner, &base_work(), &task_protocol(&["open", "done"]));
        eng.adopt_spec(next.clone(), None).unwrap();
        let problem = pinned_problem(&eng, &next, &case);
        assert!(
            matches!(problem, MoveProblem::DataInvalid { .. }),
            "{problem:?}"
        );
        assert!(problem.to_string().contains("owner"), "{problem}");
        let before = eng.store().entries().len();
        let err = eng.move_cases(&plain(&case)).unwrap_err();
        assert_eq!(err.code(), "CASE_MOVE_REFUSED");
        assert_eq!(eng.store().entries().len(), before);
        assert_ne!(
            eng.snapshot(&case).unwrap().spec_version(),
            next.cases().cases_hash()
        );
    }

    fn plain(case: &CaseId) -> [CaseMove; 1] {
        [CaseMove::plain(case.clone())]
    }

    #[test]
    fn a_case_whose_state_is_gone_stays_pinned() {
        let (eng, _worker, case) = seeded();
        let mut work = base_work();
        work["states"] = json!(["begin", "done"]);
        work["start"] = json!("begin");
        work["steps"][0]["from"] = json!("begin");
        work["steps"][0]["to"] = json!("begin");
        work["steps"][1]["from"] = json!("begin");
        let next = spec(&json!({}), &work, &task_protocol(&["open", "done"]));
        assert_eq!(
            pinned_problem(&eng, &next, &case),
            MoveProblem::StateGone {
                state: StateName::new("open").unwrap()
            }
        );
    }

    #[test]
    fn an_open_child_that_no_longer_fits_its_parent_keeps_the_parent_pinned() {
        let (mut eng, _worker, parent) = seeded();
        let child = eng
            .open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new("task").unwrap(),
                parent: Some(parent.clone()),
                for_role: Some(RoleName::new("worker").unwrap()),
                scope: None,
                data: BTreeMap::new(),
            })
            .unwrap()
            .case_id;
        let mut work = base_work();
        work["steps"][1]["needs"]
            .as_array_mut()
            .unwrap()
            .push(json!({"kind": "children", "protocol": "task", "condition": "state", "state": "checked", "allowEmpty": false}));
        let next = spec(
            &json!({}),
            &work,
            &task_protocol(&["open", "checked", "done"]),
        );
        assert_eq!(
            pinned_problem(&eng, &next, &parent),
            MoveProblem::ChildMismatch { child }
        );
    }

    #[test]
    fn a_move_that_enables_an_automatic_step_takes_it_in_the_same_batch() {
        let (mut eng, _worker, case) = seeded();
        let mut work = base_work();
        work["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name": "auto", "from": "open", "to": "done", "needs": [], "then": []}));
        eng.adopt_spec(
            spec(&json!({}), &work, &task_protocol(&["open", "done"])),
            None,
        )
        .unwrap();
        let moved = eng.move_cases(&plain(&case)).unwrap();
        let kinds: Vec<&str> = moved.iter().map(|e| e.fact().kind_str()).collect();
        assert_eq!(kinds, ["case-moved", "step-taken", "case-closed"]);
        assert_eq!(eng.snapshot(&case).unwrap().phase(), CasePhase::Closed);
        let world = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.cases(), &eng.snapshots());
    }

    #[test]
    fn a_case_whose_state_is_final_in_the_adopted_protocol_stays_pinned() {
        let (eng, _worker, case) = seeded();
        let work = json!({
            "states": ["begin", "open", "done"], "start": "begin", "final": ["open", "done"],
            "data": "data", "children": ["task"],
            "steps": [answer_step("go", "begin", "open", "Retry"), answer_step("finish", "begin", "done", "Done")]
        });
        let next = spec(&json!({}), &work, &task_protocol(&["open", "done"]));
        assert_eq!(
            pinned_problem(&eng, &next, &case),
            MoveProblem::StateFinal {
                state: StateName::new("open").unwrap()
            }
        );
    }

    #[test]
    fn a_check_whose_field_argument_is_unset_keeps_the_case_pinned() {
        let owner =
            json!({"owner": {"schema": {"kind": "string", "nonEmpty": true}, "optional": true}});
        let mut work = base_work();
        work["steps"][1]["needs"].as_array_mut().unwrap().push(
            json!({"kind": "check", "check": "owned", "args": {"owner": {"$field": "owner"}}}),
        );
        let next = spec_with(&owner, &work, &task_protocol(&["open", "done"]), |raw| {
            raw["schemas"]["own"] = json!({"kind": "struct", "fields": {"owner": {"schema": {"kind": "string", "nonEmpty": true}}}});
            raw["checks"] = json!({"owned": {"input": "own"}});
        });
        let (eng, _worker, case) = seeded();
        assert_eq!(
            pinned_problem(&eng, &next, &case),
            MoveProblem::CheckArgs {
                check: CheckId::new("owned").unwrap()
            }
        );
    }

    fn with_note_ack(ack: Value) -> impl FnOnce(&mut Value) {
        move |raw| {
            raw["schemas"]["msg"] = json!({"kind": "struct", "fields": {"text": {"schema": {"kind": "string", "nonEmpty": true}}}});
            raw["messages"] =
                json!({"note": {"payload": "msg", "template": "{{text}}", "ack": ack}});
        }
    }

    #[test]
    fn a_case_whose_open_receipt_changes_its_acknowledgement_stays_pinned() {
        let read = json!({"kind": "read", "within": 10, "onMiss": [{"kind": "redeliver"}]});
        let tasks = task_protocol(&["open", "done"]);
        let first = spec_with(&json!({}), &base_work(), &tasks, with_note_ack(read));
        let mut eng = Engine::new(
            first,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        eng.bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap();
        let worker = eng
            .bind_seat(RoleName::new("worker").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let work = ProtocolName::new("work").unwrap();
        let case = eng.open_case(&work, BTreeMap::new()).unwrap().case_id;
        eng.send_message(SendMessageRequest {
            case_id: case.clone(),
            seat_id: worker,
            to_role: RoleName::new("lead").unwrap(),
            message_kind: MessageKindName::new("note").unwrap(),
            payload: json_obj(&json!({"text": "read me"})),
        })
        .unwrap();
        assert_eq!(eng.open_receipts().len(), 1);
        let none = json!({"kind": "none"});
        let next = spec_with(&json!({}), &base_work(), &tasks, with_note_ack(none));
        assert_eq!(
            pinned_problem(&eng, &next, &case),
            MoveProblem::ReceiptChanged {
                kind: MessageKindName::new("note").unwrap()
            }
        );
    }

    #[test]
    fn a_check_only_exit_whose_argument_comes_from_an_answer_keeps_the_case_pinned() {
        let owner =
            json!({"owner": {"schema": {"kind": "string", "nonEmpty": true}, "optional": true}});
        let mut work = base_work();
        work["steps"][1]["needs"] = json!([
            {"kind": "check", "check": "owned", "args": {"owner": {"$answer": "owner"}}}
        ]);
        let next = spec_with(&owner, &work, &task_protocol(&["open", "done"]), |raw| {
            raw["schemas"]["own"] = json!({"kind": "struct", "fields": {"owner": {"schema": {"kind": "string", "nonEmpty": true}}}});
            raw["checks"] = json!({"owned": {"input": "own"}});
        });
        let (eng, _worker, case) = seeded();
        assert_eq!(
            pinned_problem(&eng, &next, &case),
            MoveProblem::CheckArgs {
                check: CheckId::new("owned").unwrap()
            }
        );
    }
    const UPCASTER: &str = "case-moves-test/upcaster/work/1";

    fn string_field() -> Value {
        json!({"schema": {"kind": "string", "nonEmpty": true}})
    }

    fn titled() -> InstallationSpec {
        let title = json!({"title": string_field()});
        spec(&title, &base_work(), &task_protocol(&["open", "done"]))
    }

    fn owned_with_upcaster(upcaster: Option<&str>) -> InstallationSpec {
        let fields = json!({"title": string_field(), "owner": string_field()});
        let mut work = base_work();
        if let Some(id) = upcaster {
            work["upcaster"] = json!(id);
        }
        spec(&fields, &work, &task_protocol(&["open", "done"]))
    }

    fn upcast(case: &CaseId, data: &Value) -> [CaseMove; 1] {
        [CaseMove {
            case: case.clone(),
            upcast: Some(CaseUpcast {
                upcaster: UpcasterId::new(UPCASTER).unwrap(),
                data: json_obj(data),
            }),
        }]
    }

    fn adopted_owner_case() -> (Eng, CaseId) {
        let (mut eng, _worker, case) = seeded_with(titled(), &json!({"title": "a"}));
        eng.adopt_spec(owned_with_upcaster(Some(UPCASTER)), None)
            .unwrap();
        (eng, case)
    }

    fn refused_reason(eng: &mut Eng, moves: &[CaseMove]) -> String {
        let before = eng.store().entries().len();
        let err = eng.move_cases(moves).unwrap_err();
        assert_eq!(err.code(), "CASE_MOVE_REFUSED");
        assert_eq!(eng.store().entries().len(), before);
        err.to_string()
    }

    #[test]
    fn an_upcast_move_lands_the_upcast_data_records_it_and_replays() {
        let (mut eng, case) = adopted_owner_case();
        let data = json!({"title": "a", "owner": "unassigned"});
        let moved = eng.move_cases(&upcast(&case, &data)).unwrap();
        assert_eq!(moved.len(), 1);
        assert_eq!(eng.snapshot(&case).unwrap().data(), &json_obj(&data));
        let fact = eng.store().entries().last().unwrap().payload.clone();
        let recorded = &fact.as_object().unwrap()["upcast"];
        assert_eq!(
            recorded.to_value(),
            json!({"upcaster": UPCASTER, "data": data})
        );
        let world = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.cases(), &eng.snapshots());
    }

    #[test]
    fn an_upcast_that_leaves_the_data_invalid_is_refused() {
        let (mut eng, case) = adopted_owner_case();
        let reason = refused_reason(&mut eng, &upcast(&case, &json!({"title": "a"})));
        assert!(reason.contains("owner"), "{reason}");
    }

    #[test]
    fn an_upcast_that_changes_a_field_the_adopted_schema_accepts_is_refused() {
        let (mut eng, case) = adopted_owner_case();
        let data = json!({"title": "changed", "owner": "unassigned"});
        let reason = refused_reason(&mut eng, &upcast(&case, &data));
        assert!(reason.contains("changes field title"), "{reason}");
    }

    #[test]
    fn an_upcast_the_adopted_protocol_does_not_declare_is_refused() {
        let (mut eng, _worker, case) = seeded_with(titled(), &json!({"title": "a"}));
        eng.adopt_spec(owned_with_upcaster(None), None).unwrap();
        let data = json!({"title": "a", "owner": "unassigned"});
        let reason = refused_reason(&mut eng, &upcast(&case, &data));
        assert!(reason.contains("does not declare upcaster"), "{reason}");
    }

    fn forge_move(eng: &Eng, case: &CaseId, upcast: Option<Value>) -> MemoryTrailStore {
        let mut entries = eng.store().entries().to_vec();
        let last = entries.last().unwrap();
        let (seq, at) = (last.seq.unwrap().checked_add(1).unwrap(), last.at_ms);
        let to = eng.cases_spec().cases_hash().as_str().to_owned();
        let from = eng
            .snapshot(case)
            .unwrap()
            .spec_version()
            .as_str()
            .to_owned();
        let mut payload = json!({"case_id": case.as_str(), "from": from, "to": to});
        if let Some(up) = upcast {
            payload["upcast"] = up;
        }
        entries.push(StoredEntry {
            seq: Some(seq),
            batch_id: String::from("b-000099"),
            id: String::from("f-000099"),
            at_ms: at,
            spec_version: to,
            case_id: Some(case.as_str().to_owned()),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("move"),
            },
            kind: String::from("case-moved"),
            payload: parse_exact_json(&payload.to_string()).unwrap(),
        });
        MemoryTrailStore::from_parts(eng.store().read_spec_artifacts().unwrap(), entries)
    }

    #[test]
    fn replay_refuses_a_recorded_upcast_that_touches_an_accepted_field_or_stays_invalid() {
        let (eng, case) = adopted_owner_case();
        for data in [
            json!({"title": "changed", "owner": "x"}),
            json!({"title": "a"}),
        ] {
            let forged = forge_move(
                &eng,
                &case,
                Some(json!({"upcaster": UPCASTER, "data": data})),
            );
            let err = replay_from_store(&forged, &ValidatorRegistry::new()).unwrap_err();
            assert!(
                matches!(&err, ReplayError::InvalidCaseMove { case_id, .. } if case_id == case.as_str()),
                "{err:?}"
            );
        }
        let plain = forge_move(&eng, &case, None);
        let err = replay_from_store(&plain, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(&err, ReplayError::InvalidCaseMove { reason, .. } if reason.contains("owner")),
            "{err:?}"
        );
    }

    fn exact(raw: &str) -> DataMap {
        parse_exact_json(raw).unwrap().as_object().unwrap().clone()
    }

    fn adopted_scored_case() -> (Eng, CaseId) {
        let number = json!({"schema": {"kind": "number"}});
        let v1 = spec(
            &json!({"title": string_field(), "score": number}),
            &base_work(),
            &task_protocol(&["open", "done"]),
        );
        let mut v2_work = base_work();
        v2_work["upcaster"] = json!(UPCASTER);
        let v2 = spec(
            &json!({"title": string_field(), "score": number, "owner": string_field()}),
            &v2_work,
            &task_protocol(&["open", "done"]),
        );
        let (mut eng, _worker, _plain) = seeded_with(v1, &json!({"title": "a", "score": 3}));
        let work = ProtocolName::new("work").unwrap();
        let scored = eng
            .open_case(&work, exact(r#"{"title":"a","score":1e0}"#))
            .unwrap()
            .case_id;
        eng.adopt_spec(v2, None).unwrap();
        (eng, scored)
    }

    fn exact_upcast(case: &CaseId, data: &str) -> [CaseMove; 1] {
        [CaseMove {
            case: case.clone(),
            upcast: Some(CaseUpcast {
                upcaster: UpcasterId::new(UPCASTER).unwrap(),
                data: exact(data),
            }),
        }]
    }

    #[test]
    fn an_upcast_that_respells_an_accepted_number_moves_and_keeps_its_stored_spelling() {
        let (mut eng, scored) = adopted_scored_case();
        let changed = exact_upcast(&scored, r#"{"title":"a","score":2,"owner":"x"}"#);
        let reason = refused_reason(&mut eng, &changed);
        assert!(reason.contains("changes field score"), "{reason}");
        eng.move_cases(&exact_upcast(
            &scored,
            r#"{"title":"a","score":1,"owner":"x"}"#,
        ))
        .unwrap();
        let score = eng.snapshot(&scored).unwrap().data()["score"].to_json_string();
        assert_eq!(score, "1e0");
        let fact = eng.store().entries().last().unwrap().payload.clone();
        let recorded = fact.as_object().unwrap()["upcast"].to_json_string();
        assert!(recorded.contains(r#""score":1e0"#), "{recorded}");
        let world = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.cases(), &eng.snapshots());
    }

    #[test]
    fn replay_refuses_recorded_upcast_data_whose_stored_form_the_move_does_not_apply() {
        let (eng, scored) = adopted_scored_case();
        let respelled = json!({"title": "a", "score": 1, "owner": "x"});
        let upcast = json!({"upcaster": UPCASTER, "data": respelled});
        let forged = forge_move(&eng, &scored, Some(upcast));
        let err = replay_from_store(&forged, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(&err, ReplayError::InvalidCaseMove { reason, .. }
                if reason.contains("not the data the move applies")),
            "{err:?}"
        );
    }

    fn linked_bound_spec(max: u32, extra_field: Option<&str>) -> InstallationSpec {
        let fields = extra_field.map_or_else(
            || json!({}),
            |name| json!({name: {"schema": {"kind": "string", "nonEmpty": true}, "optional": true}}),
        );
        let work = json!({
            "states": ["open", "escalated", "done"], "start": "open", "final": ["escalated", "done"],
            "data": "data", "children": [],
            "steps": [
                {
                    "name": "reopen", "from": "open", "to": "open",
                    "bound": {"max": max, "onLimit": "lead"},
                    "needs": [{"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["Reopen"]}],
                    "then": []
                },
                {
                    "name": "loop-escalation", "from": "open", "to": "escalated",
                    "needs": [
                        {"kind": "bound-reached", "step": "reopen"},
                        {"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["LoopEscalation"]}
                    ],
                    "then": []
                },
                {
                    "name": "finish", "from": "open", "to": "done",
                    "needs": [{"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["Done"]}],
                    "then": []
                }
            ]
        });
        spec_with(&fields, &work, &task_protocol(&["open", "done"]), |raw| {
            raw["schemas"]["choice"]["variants"] = json!({
                "Reopen": {"kind": "struct", "fields": {}},
                "LoopEscalation": {"kind": "struct", "fields": {}},
                "Done": {"kind": "struct", "fields": {}}
            });
        })
    }

    fn seed_lead_case(first: InstallationSpec) -> (Eng, SeatId, CaseId) {
        let mut eng = Engine::new(
            first,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let lead = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let case = eng
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        (eng, lead, case)
    }

    fn try_answer(
        eng: &mut Eng,
        (case, seat): (&CaseId, &SeatId),
        tag: &str,
    ) -> Result<Vec<String>, EngineError> {
        let payload = json_obj(&json!({"_tag": tag}));
        let admitted = eng.admit_answer(case, seat, DebtSubject::State, &payload)?;
        let entries = eng.submit_answer(seat, admitted)?;
        Ok(entries
            .iter()
            .map(|e| e.fact().kind_str().to_owned())
            .collect())
    }

    fn adopt_and_move(eng: &mut Eng, next: InstallationSpec, case: &CaseId) {
        eng.adopt_spec(next, None).unwrap();
        eng.move_cases(&[CaseMove::plain(case.clone())]).unwrap();
    }

    fn bound_need_status(eng: &Eng, case: &CaseId) -> NeedStatus {
        eng.next_steps(case)
            .into_iter()
            .find(|s| s.step.as_str() == "loop-escalation")
            .unwrap()
            .needs
            .into_iter()
            .find(|n| n.kind == "bound-reached")
            .unwrap()
            .status
    }

    #[test]
    fn a_linked_bound_reached_across_a_spec_move_opens_its_remedy_directly() {
        let (mut eng, lead, case) = seed_lead_case(linked_bound_spec(2, None));
        try_answer(&mut eng, (&case, &lead), "Reopen").unwrap();
        adopt_and_move(&mut eng, linked_bound_spec(2, Some("note")), &case);
        try_answer(&mut eng, (&case, &lead), "Reopen").unwrap();
        let reopen_step = eng
            .next_steps(&case)
            .into_iter()
            .find(|s| s.step.as_str() == "reopen")
            .unwrap();
        assert!(reopen_step.blocked_by_bound);
        assert_eq!(bound_need_status(&eng, &case), NeedStatus::Met);
        let rehearse = eng
            .admit_answer(
                &case,
                &lead,
                DebtSubject::State,
                &json_obj(&json!({"_tag": "Reopen"})),
            )
            .and_then(|admitted| eng.rehearse_answer(&lead, admitted));
        assert!(matches!(rehearse, Err(EngineError::BoundReached { .. })));
        try_answer(&mut eng, (&case, &lead), "LoopEscalation").unwrap();
        assert_eq!(
            eng.snapshot(&case).unwrap().state(),
            &StateName::new("escalated").unwrap()
        );
        let world = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.cases(), &eng.snapshots());
    }

    #[test]
    fn a_spec_move_lowering_max_below_count_opens_remedy_and_commits_bound_limit() {
        let (mut eng, lead, direct) = seed_lead_case(linked_bound_spec(3, None));
        let hit = eng
            .open_case(&ProtocolName::new("work").unwrap(), DataMap::new())
            .unwrap()
            .case_id;
        for cid in [&direct, &hit] {
            try_answer(&mut eng, (cid, &lead), "Reopen").unwrap();
            try_answer(&mut eng, (cid, &lead), "Reopen").unwrap();
        }
        eng.adopt_spec(linked_bound_spec(1, Some("note")), None)
            .unwrap();
        eng.move_cases(&[
            CaseMove::plain(direct.clone()),
            CaseMove::plain(hit.clone()),
        ])
        .unwrap();
        assert_eq!(bound_need_status(&eng, &direct), NeedStatus::Met);
        try_answer(&mut eng, (&direct, &lead), "LoopEscalation").unwrap();
        let err = try_answer(&mut eng, (&hit, &lead), "Reopen").unwrap_err();
        assert!(matches!(err, EngineError::BoundReached { ref entries, .. } if entries.len() == 1));
        assert_eq!(kinds(&eng, "bound-limit-reached"), 1);
        try_answer(&mut eng, (&hit, &lead), "LoopEscalation").unwrap();
        let world = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.cases(), &eng.snapshots());
    }

    #[test]
    fn a_spec_move_raising_max_above_count_clears_stale_reached_bound() {
        let (mut eng, lead, case) = seed_lead_case(linked_bound_spec(1, None));
        try_answer(&mut eng, (&case, &lead), "Reopen").unwrap();
        let first_hit = try_answer(&mut eng, (&case, &lead), "Reopen").unwrap_err();
        assert!(
            matches!(first_hit, EngineError::BoundReached { ref entries, .. } if entries.len() == 1)
        );
        adopt_and_move(&mut eng, linked_bound_spec(2, Some("note")), &case);
        assert_eq!(bound_need_status(&eng, &case), NeedStatus::Pending);
        assert!(matches!(
            try_answer(&mut eng, (&case, &lead), "LoopEscalation"),
            Err(EngineError::UnsatisfiedNeed { .. })
        ));
        try_answer(&mut eng, (&case, &lead), "Reopen").unwrap();
        assert_eq!(bound_need_status(&eng, &case), NeedStatus::Met);
        let second_hit = try_answer(&mut eng, (&case, &lead), "Reopen").unwrap_err();
        assert!(
            matches!(second_hit, EngineError::BoundReached { ref entries, .. } if entries.len() == 1)
        );
        assert_eq!(kinds(&eng, "bound-limit-reached"), 2);
        let world = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.cases(), &eng.snapshots());
    }

    fn append_legacy_step(
        eng: &Eng,
        case: &CaseId,
        seat: &SeatId,
        (tag, step): (&str, &str),
    ) -> MemoryTrailStore {
        let mut entries = eng.store().read_all().unwrap();
        let last = entries.last().unwrap();
        let next_seq = last.seq.unwrap().saturating_add(1);
        let at_ms = last.at_ms;
        let spec_version = eng.cases_spec().cases_hash().as_str().to_owned();
        let visit = eng.snapshot(case).unwrap().visit();
        let batch_id = String::from("b-000099");
        let cid = case.as_str();
        let facts = [
            (
                "answer",
                "answer-recorded",
                json!({"case_id": cid, "seat_id": seat.as_str(), "role": "lead", "shape": "choice", "payload": {"_tag": tag}}),
            ),
            (
                "step",
                "step-taken",
                json!({"case_id": cid, "step": step, "from": "open", "to": "escalated", "visit": visit}),
            ),
            (
                "close",
                "case-closed",
                json!({"case_id": cid, "state": "escalated"}),
            ),
        ];
        for (offset, (method, kind, payload)) in facts.into_iter().enumerate() {
            let seq = next_seq.saturating_add(u64::try_from(offset).unwrap());
            entries.push(StoredEntry {
                seq: Some(seq),
                batch_id: batch_id.clone(),
                id: format!("f-{seq:06}"),
                at_ms,
                spec_version: spec_version.clone(),
                case_id: Some(cid.to_owned()),
                provenance: StoredProvenance {
                    source: String::from("engine"),
                    r#ref: None,
                    method: method.to_owned(),
                },
                kind: kind.to_owned(),
                payload: parse_exact_json(&payload.to_string()).unwrap(),
            });
        }
        MemoryTrailStore::from_parts(eng.store().read_spec_artifacts().unwrap(), entries)
    }

    #[test]
    fn a_legacy_trail_escalating_after_a_bound_increase_still_replays_while_live_refuses() {
        let (mut eng, lead, case) = seed_lead_case(linked_bound_spec(1, None));
        try_answer(&mut eng, (&case, &lead), "Reopen").unwrap();
        let hit = try_answer(&mut eng, (&case, &lead), "Reopen").unwrap_err();
        assert!(matches!(hit, EngineError::BoundReached { ref entries, .. } if entries.len() == 1));
        adopt_and_move(&mut eng, linked_bound_spec(3, Some("note")), &case);
        assert_eq!(bound_need_status(&eng, &case), NeedStatus::Pending);
        assert!(matches!(
            try_answer(&mut eng, (&case, &lead), "LoopEscalation"),
            Err(EngineError::UnsatisfiedNeed { .. })
        ));
        let legacy = append_legacy_step(&eng, &case, &lead, ("LoopEscalation", "loop-escalation"));
        let world = replay_from_store(&legacy, &ValidatorRegistry::new()).unwrap();
        assert_eq!(world.cases()[&case].phase(), CasePhase::Closed);
        assert_eq!(
            world.cases()[&case].state(),
            &StateName::new("escalated").unwrap()
        );

        let (mut unreached, lead2, case2) = seed_lead_case(linked_bound_spec(2, None));
        try_answer(&mut unreached, (&case2, &lead2), "Reopen").unwrap();
        adopt_and_move(&mut unreached, linked_bound_spec(3, Some("note")), &case2);
        let forged = append_legacy_step(
            &unreached,
            &case2,
            &lead2,
            ("LoopEscalation", "loop-escalation"),
        );
        let err = replay_from_store(&forged, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::UnjustifiedTransition { ref step, .. } if step == "loop-escalation"),
            "{err:?}"
        );
    }

    fn two_bound_spec(reopen_max: u32, extra_field: Option<&str>) -> InstallationSpec {
        let fields = extra_field.map_or_else(
            || json!({}),
            |name| json!({name: {"schema": {"kind": "string", "nonEmpty": true}, "optional": true}}),
        );
        let work = json!({
            "states": ["open", "escalated", "done"], "start": "open", "final": ["escalated", "done"],
            "data": "data", "children": [],
            "steps": [
                {
                    "name": "reopen", "from": "open", "to": "open",
                    "bound": {"max": reopen_max, "onLimit": "lead"},
                    "needs": [{"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["Reopen"]}],
                    "then": []
                },
                {
                    "name": "retry", "from": "open", "to": "open",
                    "bound": {"max": 1, "onLimit": "lead"},
                    "needs": [{"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["Retry"]}],
                    "then": []
                },
                {
                    "name": "loop-escalation", "from": "open", "to": "escalated",
                    "needs": [
                        {"kind": "bound-reached", "step": "reopen"},
                        {"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["LoopEscalation"]}
                    ],
                    "then": []
                },
                {
                    "name": "escalate-both", "from": "open", "to": "escalated",
                    "needs": [
                        {"kind": "bound-reached", "step": "reopen"},
                        {"kind": "bound-reached", "step": "retry"},
                        {"kind": "answer", "roles": ["lead"], "shape": "choice", "variants": ["Both"]}
                    ],
                    "then": []
                }
            ]
        });
        spec_with(&fields, &work, &task_protocol(&["open", "done"]), |raw| {
            raw["schemas"]["choice"]["variants"] = json!({
                "Reopen": {"kind": "struct", "fields": {}},
                "Retry": {"kind": "struct", "fields": {}},
                "LoopEscalation": {"kind": "struct", "fields": {}},
                "Both": {"kind": "struct", "fields": {}},
                "Done": {"kind": "struct", "fields": {}}
            });
        })
    }

    #[test]
    fn a_legacy_two_bound_trail_replays_while_live_raises_and_resolves_pending_bound() {
        let (mut eng, lead, case) = seed_lead_case(two_bound_spec(1, None));
        try_answer(&mut eng, (&case, &lead), "Reopen").unwrap();
        let hit1 = try_answer(&mut eng, (&case, &lead), "Reopen").unwrap_err();
        assert!(
            matches!(hit1, EngineError::BoundReached { ref entries, .. } if entries.len() == 1)
        );
        adopt_and_move(&mut eng, two_bound_spec(3, Some("note")), &case);
        try_answer(&mut eng, (&case, &lead), "Retry").unwrap();
        let hit2 = try_answer(&mut eng, (&case, &lead), "Retry").unwrap_err();
        assert!(
            matches!(hit2, EngineError::BoundReached { ref entries, .. } if entries.len() == 1)
        );
        assert!(eng.debts(&case)[0].shape().is_bound_resolution());
        let at_hit = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(at_hit.debts(&case), eng.debts(&case).as_slice());

        let legacy = append_legacy_step(&eng, &case, &lead, ("Both", "escalate-both"));
        let replayed = replay_from_store(&legacy, &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases()[&case].phase(), CasePhase::Closed);
        assert_eq!(
            replayed.cases()[&case].state(),
            &StateName::new("escalated").unwrap()
        );

        let hold = json_obj(&json!({"_tag": "Hold", "rationale": "keep working"}));
        let admitted = eng
            .admit_answer(&case, &lead, DebtSubject::State, &hold)
            .unwrap();
        eng.submit_answer(&lead, admitted).unwrap();
        let after_hold = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(after_hold.debts(&case), eng.debts(&case).as_slice());

        let (mut unreached, lead2, case2) = seed_lead_case(two_bound_spec(2, None));
        try_answer(&mut unreached, (&case2, &lead2), "Reopen").unwrap();
        adopt_and_move(&mut unreached, two_bound_spec(3, Some("note")), &case2);
        try_answer(&mut unreached, (&case2, &lead2), "Retry").unwrap();
        try_answer(&mut unreached, (&case2, &lead2), "Retry").unwrap_err();
        let forged = append_legacy_step(&unreached, &case2, &lead2, ("Both", "escalate-both"));
        let err = replay_from_store(&forged, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(err, ReplayError::InvalidBound { ref reason, .. } if reason.contains("pending bound blocks step escalate-both")),
            "{err:?}"
        );
    }
}
