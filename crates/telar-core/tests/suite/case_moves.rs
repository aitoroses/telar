#[cfg(test)]
mod tests {
    use core::slice;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::case::{
        CasePhase, DebtSubject, Engine, MoveProblem, OpenCaseRequest, ReplayError,
        SendMessageRequest, replay_from_store,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, InstallationSpec, MessageKindName, ProtocolName, RoleName,
        StateName, StoredInstallationSpec, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{MemoryTrailStore, StoredEntry, StoredProvenance, TrailStore};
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
        let mut eng = Engine::new(
            v1(),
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
        let moved = eng.move_cases(&plan.moves).unwrap();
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
        let err = eng.move_cases(slice(&case)).unwrap_err();
        assert_eq!(err.code(), "CASE_MOVE_REFUSED");
        assert_eq!(eng.store().entries().len(), before);
        assert_ne!(
            eng.snapshot(&case).unwrap().spec_version(),
            next.cases().cases_hash()
        );
    }

    fn slice(case: &CaseId) -> &[CaseId] {
        slice::from_ref(case)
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
    fn replay_refuses_a_forged_move_of_a_case_whose_data_fails_the_adopted_schema() {
        let (mut eng, _worker, case) = seeded();
        let owner = json!({"owner": {"schema": {"kind": "string", "nonEmpty": true}}});
        let next = spec(&owner, &base_work(), &task_protocol(&["open", "done"]));
        let (from, to) = (
            eng.snapshot(&case).unwrap().spec_version().clone(),
            next.cases().cases_hash().clone(),
        );
        eng.adopt_spec(next, None).unwrap();
        let mut entries = eng.store().entries().to_vec();
        let last = entries.last().unwrap();
        let (seq, at) = (last.seq.unwrap() + 1, last.at_ms);
        entries.push(StoredEntry {
            seq: Some(seq),
            batch_id: String::from("b-000099"),
            id: String::from("f-000099"),
            at_ms: at,
            spec_version: to.as_str().to_owned(),
            case_id: Some(case.as_str().to_owned()),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("move"),
            },
            kind: String::from("case-moved"),
            payload: parse_exact_json(
                &json!({"case_id": case.as_str(), "from": from.as_str(), "to": to.as_str()})
                    .to_string(),
            )
            .unwrap(),
        });
        let forged =
            MemoryTrailStore::from_parts(eng.store().read_spec_artifacts().unwrap(), entries);
        let err = replay_from_store(&forged, &ValidatorRegistry::new()).unwrap_err();
        assert!(
            matches!(&err, ReplayError::InvalidCaseMove { case_id, reason }
                if case_id == case.as_str() && reason.contains("owner")),
            "{err:?}"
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
        let moved = eng.move_cases(slice(&case)).unwrap();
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
}
