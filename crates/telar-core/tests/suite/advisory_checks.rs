#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        CaseMove, CasePhase, CheckOutcome, DebtSubject, Engine, EngineError, NeedStatus,
        ReplayError, replay_from_store, replay_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, CasesHash, CheckId, DataMap, EvaluatorId, ExactJson, InstallationSpec,
        ProtocolName, RoleName, ValidatorRegistry, parse_exact_json,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{CheckMethod, Entry, Fact, MemoryTrailStore, TrailStore};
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
            json!({"kind": "check", "check": "ci.green", "guide": "Check {{version}}", "args": {"version": {"$field": "version"}}}),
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
        assert!(eng.next_steps(&cid)[0].needs[0].guide.is_none());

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
    fn computed_advisory_evaluator_error_records_and_never_blocks() {
        let proto = ProtocolName::new("work").unwrap();
        let mut eng = engine(
            computed_spec(Mode::Advisory, NeedsShape::CheckOnly),
            Box::new(FailingEval),
        );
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
    }

    #[test]
    fn computed_advisory_invalid_args_records_and_never_blocks() {
        let proto = ProtocolName::new("work").unwrap();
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
        let mut eng = engine(
            wrap_spec("advisory-bad-args", &schemas, &checks, &needs),
            Box::new(EqEval),
        );
        let res = eng
            .open_case(&proto, text(&[("left", "a"), ("right", "b")]))
            .unwrap();
        assert_eq!(
            eng.snapshot(&res.case_id).unwrap().phase(),
            CasePhase::Closed
        );
        assert!(res.entries.iter().any(|e| matches!(
            e.fact(),
            Fact::CheckObserved { ok: false, hint: Some(h), method: CheckMethod::ComputedInvalidArgs { .. }, .. }
                if h.contains("invalid args")
        )));
        let rep =
            replay_from_store_with(eng.store(), &ValidatorRegistry::new(), &mut EqEval).unwrap();
        assert_eq!(rep.cases()[&res.case_id].phase(), CasePhase::Closed);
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

    #[derive(Debug)]
    struct AlwaysPassEval;

    impl CheckEvaluator for AlwaysPassEval {
        fn evaluate(&mut self, _: &EvaluatorId, _: &DataMap) -> Result<Evaluation, EvaluatorError> {
            Ok(Evaluation::pass(None))
        }
    }

    #[derive(Clone, Copy)]
    enum NeedOrder {
        BadFirst,
        GoodFirst,
    }

    fn mixed_plugin_spec(order: NeedOrder) -> InstallationSpec {
        let req_str = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let req_num = json!({"schema": {"kind": "number"}});
        let schemas = json!({
            "case-data": {"kind": "struct", "fields": {"version": req_str}},
            "num-args": {"kind": "struct", "fields": {"version": req_num}},
            "str-args": {"kind": "struct", "fields": {"version": req_str}}
        });
        let checks = json!({
            "release.bad": {"input": "num-args", "evaluator": "acme/evaluator/check/1", "advisory": true},
            "release.good": {"input": "str-args", "evaluator": "acme/evaluator/check/1"}
        });
        let bad = json!({"kind": "check", "check": "release.bad", "args": {"version": {"$field": "version"}}});
        let good = json!({"kind": "check", "check": "release.good", "args": {"version": {"$field": "version"}}});
        let needs = match order {
            NeedOrder::BadFirst => [bad, good],
            NeedOrder::GoodFirst => [good, bad],
        };
        wrap_spec("mixed-plugin-advisory", &schemas, &checks, &needs)
    }

    #[test]
    fn mixed_plugin_advisory_invalid_args_and_gating_pass_replays() {
        for order in [NeedOrder::BadFirst, NeedOrder::GoodFirst] {
            let mut eng = engine(mixed_plugin_spec(order), Box::new(AlwaysPassEval));
            let proto = ProtocolName::new("work").unwrap();
            let res = eng
                .open_case(&proto, text(&[("version", "1.0.0")]))
                .unwrap();
            assert_eq!(
                eng.snapshot(&res.case_id).unwrap().phase(),
                CasePhase::Closed
            );
            assert!(res.entries.iter().any(|e| matches!(
                e.fact(),
                Fact::CheckObserved {
                    check,
                    ok: false,
                    method: CheckMethod::ComputedInvalidArgs { .. },
                    ..
                } if check.as_str() == "release.bad"
            )));
            assert!(res.entries.iter().any(|e| matches!(
                e.fact(),
                Fact::CheckObserved {
                    check,
                    ok: true,
                    method: CheckMethod::Computed { .. },
                    ..
                } if check.as_str() == "release.good"
            )));
            let rep =
                replay_from_store_with(eng.store(), &ValidatorRegistry::new(), &mut AlwaysPassEval)
                    .unwrap();
            assert_eq!(rep.cases()[&res.case_id].phase(), CasePhase::Closed);
        }
    }

    fn late_verdict_mutating_spec(ci_version: &Value) -> InstallationSpec {
        let req = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let spec_json = json!({
            "format": "telar.spec/1",
            "name": "late-advisory-mutate",
            "schemas": {
                "release-data": {"kind": "struct", "fields": {"version": req}},
                "ci-input": {"kind": "struct", "fields": {"version": ci_version}},
                "health-input": {"kind": "struct", "fields": {"version": req}}
            },
            "classes": {},
            "roles": {"owner": {"view": "all"}},
            "checks": {
                "release.ci-green": {"input": "ci-input", "advisory": true},
                "release.health-ok": {"input": "health-input"}
            },
            "actions": {},
            "messages": {},
            "root": "release",
            "protocols": {
                "release": {
                    "states": ["boarded", "verified", "released"],
                    "start": "boarded",
                    "final": ["released"],
                    "data": "release-data",
                    "children": [],
                    "steps": [
                        {
                            "name": "verify-ci",
                            "from": "boarded",
                            "to": "verified",
                            "needs": [{"kind": "check", "check": "release.ci-green", "args": {"version": {"$field": "version"}}}],
                            "then": [{"kind": "record-data", "targetField": "version", "mode": "set", "value": {"$literal": "2.0.0"}}]
                        },
                        {
                            "name": "verify-health",
                            "from": "verified",
                            "to": "released",
                            "needs": [{"kind": "check", "check": "release.health-ok", "args": {"version": {"$field": "version"}}}],
                            "then": []
                        }
                    ]
                }
            },
            "roster": {"seating": {}, "bindings": {"owner": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&spec_json.to_string()).unwrap()
    }

    #[test]
    fn late_advisory_verdict_matches_guarded_step_args_after_record_data() {
        let req = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let mut eng = engine(late_verdict_mutating_spec(&req), Box::new(NoEvaluators));
        let proto = ProtocolName::new("release").unwrap();
        let cid = eng
            .open_case(&proto, text(&[("version", "1.0.0")]))
            .unwrap()
            .case_id;
        assert_eq!(eng.snapshot(&cid).unwrap().state().as_str(), "verified");
        let ci = CheckId::new("release.ci-green").unwrap();
        let health = CheckId::new("release.health-ok").unwrap();
        assert_eq!(eng.awaited_checks().len(), 2);
        let ignored = eng
            .observe_check(
                &ci,
                &text(&[("version", "2.0.0")]),
                CheckOutcome::Failed,
                None,
            )
            .unwrap();
        assert_eq!(ignored.len(), 0);
        let recorded = eng
            .observe_check(
                &ci,
                &text(&[("version", "1.0.0")]),
                CheckOutcome::Failed,
                None,
            )
            .unwrap();
        assert!(recorded.iter().any(|e| matches!(
            e.fact(),
            Fact::CheckObserved { check, ok: false, method: CheckMethod::Observed, .. }
                if check == &ci
        )));
        assert_eq!(eng.awaited_checks().len(), 1);
        assert_eq!(eng.awaited_checks()[0].check(), &health);
        eng.observe_check(
            &health,
            &text(&[("version", "2.0.0")]),
            CheckOutcome::Passed,
            None,
        )
        .unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().phase(), CasePhase::Closed);
        let rep = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(rep.cases()[&cid].phase(), CasePhase::Closed);
    }

    fn tamper_observed_fact(
        store: &MemoryTrailStore,
        mutate: impl FnOnce(&mut Value),
    ) -> MemoryTrailStore {
        let mut tampered = MemoryTrailStore::new();
        for art in store.read_spec_artifacts().unwrap() {
            let hash = CasesHash::new(&art.cases_hash).unwrap();
            tampered
                .put_spec_artifact(
                    &hash,
                    &art.canonical_json,
                    TimestampMs::new(art.stored_at_ms),
                )
                .unwrap();
        }
        let mut mutate = Some(mutate);
        let entries: Vec<Entry> = store
            .read_all()
            .unwrap()
            .into_iter()
            .map(|mut row| {
                if row.kind == "check-observed"
                    && let Some(f) = mutate.take()
                {
                    let mut val = row.payload.to_value();
                    f(&mut val);
                    row.payload = parse_exact_json(&val.to_string()).unwrap();
                }
                row.check().unwrap()
            })
            .collect();
        for batch in entries.chunk_by(|a, b| a.batch_id() == b.batch_id()) {
            tampered.append_batch(batch).unwrap();
        }
        tampered
    }

    #[test]
    fn observed_invalid_args_method_round_trips_and_rejects_malformed_wire_shapes() {
        let req_num = json!({"schema": {"kind": "number"}});
        let mut eng = engine(late_verdict_mutating_spec(&req_num), Box::new(NoEvaluators));
        let proto = ProtocolName::new("release").unwrap();
        eng.open_case(&proto, text(&[("version", "1.0.0")]))
            .unwrap();
        let ci = CheckId::new("release.ci-green").unwrap();
        let args = text(&[("version", "1.0.0")]);
        eng.observe_invalid_advisory_check(&ci, &args, "bad type")
            .unwrap();
        let stored = eng
            .store()
            .read_all()
            .unwrap()
            .into_iter()
            .find(|r| r.kind == "check-observed")
            .unwrap();
        let val = stored.payload.to_value();
        assert_eq!(
            val["method"],
            json!({"kind": "observed", "invalid_args": true})
        );
        let parsed = stored.clone().check().unwrap();
        assert!(matches!(
            parsed.fact(),
            Fact::CheckObserved {
                method: CheckMethod::ObservedInvalidArgs,
                ..
            }
        ));
        for bad in [
            json!({"kind": "observed"}),
            json!({"kind": "observed", "invalid_args": false}),
            json!({"kind": "observed", "invalid_args": true, "evaluator": "telar.std/eq/1"}),
        ] {
            let mut row = stored.clone();
            let mut payload = row.payload.to_value();
            payload["method"] = bad;
            row.payload = parse_exact_json(&payload.to_string()).unwrap();
            assert!(row.check().is_err());
        }
    }

    #[test]
    fn invalid_late_advisory_args_record_once_and_replay_cleanly() {
        let req_num = json!({"schema": {"kind": "number"}});
        let mut eng = engine(late_verdict_mutating_spec(&req_num), Box::new(NoEvaluators));
        let proto = ProtocolName::new("release").unwrap();
        let cid = eng
            .open_case(&proto, text(&[("version", "1.0.0")]))
            .unwrap()
            .case_id;
        let ci = CheckId::new("release.ci-green").unwrap();
        let health = CheckId::new("release.health-ok").unwrap();
        let awaited = eng.awaited_checks();
        assert_eq!(awaited.len(), 2);
        let ci_item = awaited.iter().find(|c| c.check() == &ci).unwrap();
        assert!(ci_item.advisory());
        assert_eq!(ci_item.args(), &text(&[("version", "1.0.0")]));
        let reason = ci_item.invalid_args().unwrap().to_owned();
        let recorded = eng
            .observe_invalid_advisory_check(&ci, ci_item.args(), &reason)
            .unwrap();
        assert!(recorded.iter().any(|e| matches!(
            e.fact(),
            Fact::CheckObserved {
                check,
                args,
                ok: false,
                hint: Some(h),
                method: CheckMethod::ObservedInvalidArgs,
                ..
            } if check == &ci && args == &text(&[("version", "1.0.0")]) && h.starts_with("invalid args: ")
        )));
        assert_eq!(eng.awaited_checks().len(), 1);
        assert_eq!(eng.awaited_checks()[0].check(), &health);
        let again = eng
            .observe_invalid_advisory_check(&ci, &text(&[("version", "1.0.0")]), &reason)
            .unwrap();
        assert_eq!(again, Vec::new());
        eng.observe_check(
            &health,
            &text(&[("version", "2.0.0")]),
            CheckOutcome::Passed,
            None,
        )
        .unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().phase(), CasePhase::Closed);
        let rep = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(rep.cases()[&cid].phase(), CasePhase::Closed);
    }

    #[test]
    fn current_step_invalid_advisory_args_record_once_and_replay_cleanly() {
        let schemas = json!({
            "case-data": {"kind": "struct", "fields": {"version": {"schema": {"kind": "string", "nonEmpty": true}}}},
            "empty": {"kind": "struct", "fields": {}},
            "num-args": {"kind": "struct", "fields": {"version": {"schema": {"kind": "number"}}}}
        });
        let checks = json!({"adv.ci": {"input": "num-args", "advisory": true}});
        let needs = [
            json!({"kind": "answer", "roles": ["lead"], "shape": "empty"}),
            json!({"kind": "check", "check": "adv.ci", "args": {"version": {"$field": "version"}}}),
        ];
        let mut eng = engine(
            wrap_spec("current-step-invalid-advisory", &schemas, &checks, &needs),
            Box::new(NoEvaluators),
        );
        let cid = eng
            .open_case(
                &ProtocolName::new("work").unwrap(),
                text(&[("version", "1.0.0")]),
            )
            .unwrap()
            .case_id;
        let awaited = eng.awaited_checks();
        assert_eq!(awaited.len(), 1);
        let reason = awaited[0].invalid_args().unwrap().to_owned();
        let recorded = eng
            .observe_invalid_advisory_check(awaited[0].check(), awaited[0].args(), &reason)
            .unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(eng.awaited_checks(), Vec::new());
        assert_eq!(eng.snapshot(&cid).unwrap().phase(), CasePhase::Open);
        let rep = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(rep.cases()[&cid].phase(), CasePhase::Open);
    }

    #[test]
    fn replay_rejects_observed_invalid_args_when_ok_valid_or_non_advisory() {
        let req_num = json!({"schema": {"kind": "number"}});
        let mut eng = engine(late_verdict_mutating_spec(&req_num), Box::new(NoEvaluators));
        eng.open_case(
            &ProtocolName::new("release").unwrap(),
            text(&[("version", "1.0.0")]),
        )
        .unwrap();
        let ci = CheckId::new("release.ci-green").unwrap();
        eng.observe_invalid_advisory_check(&ci, &text(&[("version", "1.0.0")]), "bad type")
            .unwrap();
        let ok_true = tamper_observed_fact(eng.store(), |v| v["ok"] = json!(true));
        assert!(matches!(
            replay_from_store(&ok_true, &ValidatorRegistry::new()),
            Err(ReplayError::InvalidCheckArgs { .. })
        ));
        let valid_args = tamper_observed_fact(eng.store(), |v| v["args"] = json!({"version": 1}));
        assert!(matches!(
            replay_from_store(&valid_args, &ValidatorRegistry::new()),
            Err(ReplayError::InvalidCheckMethod { .. })
        ));
        let non_advisory = tamper_observed_fact(eng.store(), |v| {
            v["check"] = json!("release.health-ok");
            v["args"] = json!({"version": 1});
        });
        assert!(matches!(
            replay_from_store(&non_advisory, &ValidatorRegistry::new()),
            Err(ReplayError::InvalidCheckArgs { .. })
        ));
    }

    #[test]
    fn replay_rejects_observed_invalid_args_on_computed_check() {
        let schemas = json!({
            "case-data": {"kind": "struct", "fields": {"version": {"schema": {"kind": "string", "nonEmpty": true}}}},
            "num-args": {"kind": "struct", "fields": {"version": {"schema": {"kind": "number"}}}}
        });
        let checks = json!({
            "adv.cmp": {"input": "num-args", "evaluator": "telar.std/eq/1", "advisory": true}
        });
        let needs = [
            json!({"kind": "check", "check": "adv.cmp", "args": {"version": {"$field": "version"}}}),
        ];
        let mut eng = engine(
            wrap_spec("computed-mismatch", &schemas, &checks, &needs),
            Box::new(EqEval),
        );
        eng.open_case(
            &ProtocolName::new("work").unwrap(),
            text(&[("version", "1.0.0")]),
        )
        .unwrap();
        let forged = tamper_observed_fact(eng.store(), |v| {
            v["method"] = json!({"kind": "observed", "invalid_args": true});
        });
        assert!(matches!(
            replay_from_store_with(&forged, &ValidatorRegistry::new(), &mut EqEval),
            Err(ReplayError::InvalidCheckMethod { .. })
        ));
    }

    fn gating_ci_string_spec() -> InstallationSpec {
        let req = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let spec_json = json!({
            "format": "telar.spec/1",
            "name": "late-advisory-mutate",
            "schemas": {
                "release-data": {"kind": "struct", "fields": {"version": req}},
                "ci-input": {"kind": "struct", "fields": {"version": req}}
            },
            "classes": {},
            "roles": {"owner": {"view": "all"}},
            "checks": {"release.ci-green": {"input": "ci-input"}},
            "actions": {},
            "messages": {},
            "root": "release",
            "protocols": {
                "release": {
                    "states": ["boarded", "released"],
                    "start": "boarded",
                    "final": ["released"],
                    "data": "release-data",
                    "children": [],
                    "steps": [{
                        "name": "verify-ci",
                        "from": "boarded",
                        "to": "released",
                        "needs": [{"kind": "check", "check": "release.ci-green", "args": {"version": {"$field": "version"}}}],
                        "then": []
                    }]
                }
            },
            "roster": {"seating": {}, "bindings": {"owner": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&spec_json.to_string()).unwrap()
    }

    #[test]
    fn mixed_pinned_specs_invalid_advisory_never_blocks_valid_gating_peer() {
        let req_num = json!({"schema": {"kind": "number"}});
        let mut eng = engine(late_verdict_mutating_spec(&req_num), Box::new(NoEvaluators));
        let proto = ProtocolName::new("release").unwrap();
        let ci = CheckId::new("release.ci-green").unwrap();
        let health = CheckId::new("release.health-ok").unwrap();
        let v1_args = text(&[("version", "1.0.0")]);
        let c1 = eng.open_case(&proto, v1_args.clone()).unwrap().case_id;
        eng.adopt_spec(gating_ci_string_spec(), None).unwrap();
        let c2 = eng.open_case(&proto, v1_args.clone()).unwrap().case_id;
        let ci_awaited: Vec<_> = eng
            .awaited_checks()
            .into_iter()
            .filter(|a| a.check() == &ci)
            .collect();
        assert_eq!(ci_awaited.len(), 2);
        assert!(
            ci_awaited
                .iter()
                .any(|a| a.advisory() && a.invalid_args().is_some())
        );
        assert!(
            ci_awaited
                .iter()
                .any(|a| !a.advisory() && a.invalid_args().is_none())
        );
        eng.observe_check(&ci, &v1_args, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(eng.snapshot(&c2).unwrap().phase(), CasePhase::Closed);
        assert_eq!(eng.snapshot(&c1).unwrap().phase(), CasePhase::Open);
        eng.observe_invalid_advisory_check(&ci, &v1_args, "expected number")
            .unwrap();
        let c3 = eng.open_case(&proto, v1_args.clone()).unwrap().case_id;
        eng.observe_check(&ci, &v1_args, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(eng.snapshot(&c3).unwrap().phase(), CasePhase::Closed);
        eng.observe_check(
            &health,
            &text(&[("version", "2.0.0")]),
            CheckOutcome::Passed,
            None,
        )
        .unwrap();
        assert_eq!(eng.snapshot(&c1).unwrap().phase(), CasePhase::Closed);
        let rep = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(rep.cases()[&c1].phase(), CasePhase::Closed);
        assert_eq!(rep.cases()[&c2].phase(), CasePhase::Closed);
        assert_eq!(rep.cases()[&c3].phase(), CasePhase::Closed);
    }
}
