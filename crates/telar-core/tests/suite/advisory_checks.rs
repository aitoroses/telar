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

    fn text(pairs: &[(&str, &str)]) -> DataMap {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), ExactJson::String((*v).to_owned())))
            .collect()
    }

    fn wrap_spec(name: &str, schemas: Value, checks: Value, needs: Vec<Value>) -> InstallationSpec {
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
        wrap_spec("advisory-test", schemas, json!({"ci.green": decl}), needs)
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
        wrap_spec("advisory-computed", schemas, json!({"cmp.eq": decl}), needs)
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
}
