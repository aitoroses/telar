#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        CaseMove, CasePhase, CheckOutcome, DebtSubject, Engine, EngineError, NeedStatus,
        replay_from_store, replay_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, EvaluatorId, ExactJson, InstallationSpec, ProtocolName, RoleName,
        ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{CheckMethod, Entry, Fact, MemoryTrailStore};
    use telar_core::world::{
        CheckEvaluator, Evaluation, EvaluatorError, ManualClock, NoEvaluators, TimestampMs,
    };

    type Eng = Engine<MemoryTrailStore, ManualClock>;

    #[derive(Clone, Copy)]
    enum Mode {
        Advisory,
        Gating,
    }

    #[derive(Clone, Copy)]
    enum NeedsShape {
        CheckOnly,
        WithAnswer,
    }

    #[derive(Debug)]
    struct EqEval;

    impl CheckEvaluator for EqEval {
        fn evaluate(
            &mut self,
            _: &EvaluatorId,
            args: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            let holds = args.get("left") == args.get("right");
            Ok(if holds {
                Evaluation::pass(None)
            } else {
                Evaluation::fail(None)
            })
        }
    }

    #[derive(Debug)]
    struct FailingEval;

    impl CheckEvaluator for FailingEval {
        fn evaluate(
            &mut self,
            id: &EvaluatorId,
            _: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            Err(EvaluatorError {
                evaluator: id.clone(),
                reason: String::from("eval crashed"),
            })
        }
    }

    fn text(pairs: &[(&str, &str)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), ExactJson::String((*v).to_owned())))
            .collect()
    }

    fn wrap_spec(name: &str, schemas: &Value, checks: &Value, needs: &[Value]) -> InstallationSpec {
        let spec = json!({
            "format": "telar.spec/1",
            "name": name,
            "schemas": schemas,
            "classes": {},
            "roles": {"lead": {"view": "all"}},
            "checks": checks,
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "case-data",
                    "children": [],
                    "steps": [{"name": "finish", "from": "open", "to": "done", "needs": needs, "then": []}]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&spec.to_string()).unwrap()
    }

    fn observed_spec(mode: Mode, shape: NeedsShape) -> InstallationSpec {
        let req = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let mut decl = json!({"input": "ver-args"});
        if matches!(mode, Mode::Advisory) {
            decl.as_object_mut()
                .unwrap()
                .insert(String::from("advisory"), Value::Bool(true));
        }
        let mut needs = vec![
            json!({"kind": "check", "check": "ci.green", "args": {"version": {"$field": "version"}}}),
        ];
        if matches!(shape, NeedsShape::WithAnswer) {
            needs.push(json!({"kind": "answer", "roles": ["lead"], "shape": "empty"}));
        }
        let schemas = json!({
            "empty": {"kind": "struct", "fields": {}},
            "case-data": {"kind": "struct", "fields": {"version": req}},
            "ver-args": {"kind": "struct", "fields": {"version": req}}
        });
        wrap_spec(
            "advisory-test",
            &schemas,
            &json!({"ci.green": decl}),
            &needs,
        )
    }

    fn computed_spec(mode: Mode, shape: NeedsShape) -> InstallationSpec {
        let req = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let mut decl = json!({"input": "cmp-args", "evaluator": "telar.std/eq/1"});
        if matches!(mode, Mode::Advisory) {
            decl.as_object_mut()
                .unwrap()
                .insert(String::from("advisory"), Value::Bool(true));
        }
        let mut needs = vec![
            json!({"kind": "check", "check": "cmp.eq", "args": {"left": {"$field": "left"}, "right": {"$field": "right"}}}),
        ];
        if matches!(shape, NeedsShape::WithAnswer) {
            needs.push(json!({"kind": "answer", "roles": ["lead"], "shape": "empty"}));
        }
        let schemas = json!({
            "empty": {"kind": "struct", "fields": {}},
            "case-data": {"kind": "struct", "fields": {"left": req, "right": req}},
            "cmp-args": {"kind": "struct", "fields": {"left": req, "right": req}}
        });
        wrap_spec(
            "advisory-computed",
            &schemas,
            &json!({"cmp.eq": decl}),
            &needs,
        )
    }

    fn engine(spec: InstallationSpec, evals: Box<dyn CheckEvaluator>) -> Eng {
        Engine::new(
            spec,
            MemoryTrailStore::new(),
            ManualClock::new(TimestampMs::new(1_000)),
            ValidatorRegistry::new(),
            (evals, None),
        )
        .unwrap()
    }

    fn answer_empty(eng: &mut Eng, cid: &CaseId, seat: &SeatId) -> Result<Vec<Entry>, EngineError> {
        let admitted = eng.admit_answer(cid, seat, DebtSubject::State, &DataMap::new())?;
        eng.submit_answer(seat, admitted)
    }

    #[test]
    fn pending_advisory_observed_check_does_not_gate_step() {
        let spec = observed_spec(Mode::Advisory, NeedsShape::CheckOnly);
        let mut eng = engine(spec, Box::new(NoEvaluators));
        let proto = ProtocolName::new("work").unwrap();
        let res = eng.open_case(&proto, text(&[("version", "1.0")])).unwrap();
        let snap = eng.snapshot(&res.case_id).unwrap();
        assert_eq!(snap.state().as_str(), "done");
        assert_eq!(snap.phase(), CasePhase::Closed);
        assert_eq!(eng.awaited_checks(), Vec::new());
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases()[&res.case_id].state().as_str(), "done");
    }

    #[test]
    fn advisory_observed_check_awaits_once_records_fail_and_never_suppresses_debt() {
        let spec = observed_spec(Mode::Advisory, NeedsShape::WithAnswer);
        let mut eng = engine(spec, Box::new(NoEvaluators));
        let seat = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let proto = ProtocolName::new("work").unwrap();
        let cid = eng
            .open_case(&proto, text(&[("version", "1.0")]))
            .unwrap()
            .case_id;

        assert_eq!(eng.awaited_checks().len(), 1);
        assert!(eng.awaited_checks()[0].advisory());
        assert_eq!(eng.seat_debts(&seat).len(), 1);
        assert!(eng.seat_debts(&seat)[0].is_waiting());
        assert!(eng.next_steps(&cid)[0].needs[0].advisory);
        assert_eq!(eng.next_steps(&cid)[0].needs[0].status, NeedStatus::Pending);

        let ci = CheckId::new("ci.green").unwrap();
        let entries = eng
            .observe_check(
                &ci,
                &text(&[("version", "1.0")]),
                CheckOutcome::Failed,
                None,
            )
            .unwrap();
        assert!(entries.iter().any(|e| matches!(
            e.fact(),
            Fact::CheckObserved { check, ok: false, method: CheckMethod::Observed, .. }
                if check == &ci
        )));
        assert_eq!(eng.awaited_checks(), Vec::new());
        assert!(eng.next_steps(&cid)[0].needs[0].advisory);
        assert_eq!(eng.next_steps(&cid)[0].needs[0].status, NeedStatus::Failed);

        answer_empty(&mut eng, &cid, &seat).unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().phase(), CasePhase::Closed);
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Closed);
    }

    #[test]
    fn computed_advisory_check_is_not_deciding_records_false_and_allows_answer() {
        let no_ans = computed_spec(Mode::Advisory, NeedsShape::CheckOnly);
        let proto_spec = &no_ans.cases().protocols()[&ProtocolName::new("work").unwrap()];
        assert_eq!(proto_spec.deciding_states.len(), 0);

        let spec = computed_spec(Mode::Advisory, NeedsShape::WithAnswer);
        let mut eng = engine(spec, Box::new(EqEval));
        let seat = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let proto = ProtocolName::new("work").unwrap();
        let cid = eng
            .open_case(&proto, text(&[("left", "a"), ("right", "b")]))
            .unwrap()
            .case_id;

        assert_eq!(eng.seat_debts(&seat).len(), 1);
        assert!(eng.seat_debts(&seat)[0].is_waiting());
        assert!(eng.next_steps(&cid)[0].needs[0].advisory);
        assert_eq!(eng.next_steps(&cid)[0].needs[0].status, NeedStatus::Failed);

        let entries = answer_empty(&mut eng, &cid, &seat).unwrap();
        assert!(entries.iter().any(|e| matches!(
            e.fact(),
            Fact::CheckObserved {
                ok: false,
                method: CheckMethod::Computed { .. },
                ..
            }
        )));
        assert_eq!(eng.snapshot(&cid).unwrap().phase(), CasePhase::Closed);
        let replayed =
            replay_from_store_with(eng.store(), &ValidatorRegistry::new(), &mut EqEval).unwrap();
        assert_eq!(replayed.cases()[&cid].phase(), CasePhase::Closed);
    }

    #[test]
    fn promoting_advisory_to_gating_changes_cases_hash_and_gates_on_move() {
        let v1 = observed_spec(Mode::Advisory, NeedsShape::WithAnswer);
        let v2 = observed_spec(Mode::Gating, NeedsShape::WithAnswer);
        assert_ne!(v1.cases().cases_hash(), v2.cases().cases_hash());

        let mut eng = engine(v1, Box::new(NoEvaluators));
        let seat = eng
            .bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let proto = ProtocolName::new("work").unwrap();
        let args = text(&[("version", "1.0")]);
        let cid = eng.open_case(&proto, args.clone()).unwrap().case_id;
        let ci = CheckId::new("ci.green").unwrap();
        eng.observe_check(&ci, &args, CheckOutcome::Failed, None)
            .unwrap();

        eng.adopt_spec(v2.clone(), None).unwrap();
        eng.move_cases(&[CaseMove::plain(cid.clone())]).unwrap();
        assert_eq!(
            eng.snapshot(&cid).unwrap().spec_version(),
            v2.cases().cases_hash()
        );
        assert_eq!(eng.awaited_checks().len(), 1);
        assert!(!eng.awaited_checks()[0].advisory());

        eng.observe_check(&ci, &args, CheckOutcome::Failed, None)
            .unwrap();
        let err = answer_empty(&mut eng, &cid, &seat).unwrap_err();
        assert!(matches!(err, EngineError::UnsatisfiedNeed { .. }));

        eng.observe_check(&ci, &args, CheckOutcome::Passed, None)
            .unwrap();
        answer_empty(&mut eng, &cid, &seat).unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().phase(), CasePhase::Closed);
    }

    fn spec_with_any(any_need: &Value) -> Value {
        let req = json!({"schema": {"kind": "string", "nonEmpty": true}});
        json!({
            "format": "telar.spec/1",
            "name": "advisory-any",
            "schemas": {
                "empty": {"kind": "struct", "fields": {}},
                "case-data": {"kind": "struct", "fields": {"version": req}},
                "ver-args": {"kind": "struct", "fields": {"version": req}}
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}},
            "checks": {
                "adv.ci": {"input": "ver-args", "advisory": true},
                "gate.ok": {"input": "ver-args"}
            },
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "case-data",
                    "children": [],
                    "steps": [{"name": "finish", "from": "open", "to": "done", "needs": [any_need], "then": []}]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    #[test]
    fn spec_admission_refuses_advisory_check_inside_direct_or_nested_any() {
        let adv =
            json!({"kind": "check", "check": "adv.ci", "args": {"version": {"$field": "version"}}});
        let gate = json!({"kind": "check", "check": "gate.ok", "args": {"version": {"$field": "version"}}});
        let direct = json!({"kind": "any", "of": [adv, gate]});
        let direct_err =
            InstallationSpec::from_json(&spec_with_any(&direct).to_string()).unwrap_err();
        assert!(
            direct_err.iter().any(|p| p.path.ends_with(".of[0].check")
                && p.message.contains("cannot appear inside any")),
            "{direct_err:?}"
        );
        let nested = json!({"kind": "any", "of": [gate, {"kind": "any", "of": [gate, adv]}]});
        let nested_err =
            InstallationSpec::from_json(&spec_with_any(&nested).to_string()).unwrap_err();
        assert!(
            nested_err
                .iter()
                .any(|p| p.path.ends_with(".of[1].of[1].check")
                    && p.message.contains("cannot appear inside any")),
            "{nested_err:?}"
        );
    }

    #[test]
    fn computed_advisory_evaluator_error_and_invalid_args_record_and_never_block() {
        let err_spec = computed_spec(Mode::Advisory, NeedsShape::CheckOnly);
        let mut eng = engine(err_spec, Box::new(FailingEval));
        let proto = ProtocolName::new("work").unwrap();
        let res = eng
            .open_case(&proto, text(&[("left", "a"), ("right", "b")]))
            .unwrap();
        assert_eq!(
            eng.snapshot(&res.case_id).unwrap().phase(),
            CasePhase::Closed
        );
        assert!(res.entries.iter().any(|e| matches!(
            e.fact(),
            Fact::CheckObserved { ok: false, hint: Some(h), method: CheckMethod::Computed { .. }, .. }
                if h.contains("evaluator failed")
        )));
        let rep = replay_from_store_with(eng.store(), &ValidatorRegistry::new(), &mut FailingEval)
            .unwrap();
        assert_eq!(rep.cases()[&res.case_id].phase(), CasePhase::Closed);

        let req_str = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let req_num = json!({"schema": {"kind": "number"}});
        let schemas = json!({
            "case-data": {"kind": "struct", "fields": {"left": req_str, "right": req_str}},
            "cmp-args": {"kind": "struct", "fields": {"left": req_num, "right": req_num}}
        });
        let checks = json!({"cmp.eq": {"input": "cmp-args", "evaluator": "telar.std/eq/1", "advisory": true}});
        let needs = [
            json!({"kind": "check", "check": "cmp.eq", "args": {"left": {"$field": "left"}, "right": {"$field": "right"}}}),
        ];
        let bad_args_spec = wrap_spec("advisory-bad-args", &schemas, &checks, &needs);
        let mut eng2 = engine(bad_args_spec, Box::new(EqEval));
        let res2 = eng2
            .open_case(&proto, text(&[("left", "a"), ("right", "b")]))
            .unwrap();
        assert_eq!(
            eng2.snapshot(&res2.case_id).unwrap().phase(),
            CasePhase::Closed
        );
        assert!(res2.entries.iter().any(|e| matches!(
            e.fact(),
            Fact::CheckObserved { ok: false, hint: Some(h), method: CheckMethod::Computed { .. }, .. }
                if h.contains("invalid args")
        )));
        let replayed_bad =
            replay_from_store_with(eng2.store(), &ValidatorRegistry::new(), &mut EqEval).unwrap();
        assert_eq!(
            replayed_bad.cases()[&res2.case_id].phase(),
            CasePhase::Closed
        );
    }

    fn advisory_select_spec() -> InstallationSpec {
        let req = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let gate_need =
            json!({"kind": "check", "check": "gate.ok", "args": {"left": {"$field": "left"}}});
        let adv_need = json!({"kind": "check", "check": "adv.eq", "args": {"left": {"$field": "left"}, "right": {"$field": "right"}}});
        let spec_json = json!({
            "format": "telar.spec/1",
            "name": "advisory-select",
            "schemas": {
                "case-data": {"kind": "struct", "fields": {"left": req, "right": req}},
                "cmp-args": {"kind": "struct", "fields": {"left": req, "right": req}},
                "gate-args": {"kind": "struct", "fields": {"left": req}}
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}},
            "checks": {
                "gate.ok": {"input": "gate-args"},
                "adv.eq": {"input": "cmp-args", "evaluator": "telar.std/eq/1", "advisory": true}
            },
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "first", "second"],
                    "start": "open",
                    "final": ["first", "second"],
                    "data": "case-data",
                    "children": [],
                    "steps": [
                        {"name": "take-first", "from": "open", "to": "first", "needs": [gate_need, adv_need], "then": []},
                        {"name": "take-second", "from": "open", "to": "second", "needs": [gate_need], "then": []}
                    ]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&spec_json.to_string()).unwrap()
    }

    #[test]
    fn computed_advisory_check_never_causes_ambiguous_step_selection() {
        let mut eng = engine(advisory_select_spec(), Box::new(EqEval));
        let proto = ProtocolName::new("work").unwrap();
        let cid = eng
            .open_case(&proto, text(&[("left", "a"), ("right", "b")]))
            .unwrap()
            .case_id;
        let gate = CheckId::new("gate.ok").unwrap();
        eng.observe_check(&gate, &text(&[("left", "a")]), CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().state().as_str(), "first");
        let rep =
            replay_from_store_with(eng.store(), &ValidatorRegistry::new(), &mut EqEval).unwrap();
        assert_eq!(rep.cases()[&cid].state().as_str(), "first");
    }
}
