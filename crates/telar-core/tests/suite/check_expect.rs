#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::{
        CheckOutcome, DebtSubject, Engine, OpenDebt, replay_from_store, replay_from_store_with,
    };
    use telar_core::protocol::{
        CaseId, CheckId, DataMap, EvaluatorId, ExactJson, InstallationSpec, NeedSpec, ProtocolName,
        RoleName, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::MemoryTrailStore;
    use telar_core::world::{
        CheckEvaluator, Evaluation, EvaluatorError, ManualClock, NoEvaluators, TimestampMs,
    };

    type Eng = Engine<MemoryTrailStore, ManualClock>;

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

    fn answer(roles: &[&str], shape: &str, variants: &[&str]) -> Value {
        if variants.is_empty() {
            json!({"kind": "answer", "roles": roles, "shape": shape})
        } else {
            json!({"kind": "answer", "roles": roles, "shape": shape, "variants": variants})
        }
    }

    fn ci_check(expect: Option<bool>) -> Value {
        let mut obj =
            json!({"kind": "check", "check": "ci.green", "args": {"head": {"$field": "head"}}});
        if let Some(exp) = expect
            && let Some(map) = obj.as_object_mut()
        {
            map.insert(String::from("expect"), Value::Bool(exp));
        }
        obj
    }

    fn base_spec_json(states: &Value, steps: &Value) -> Value {
        let empty = json!({"kind": "struct", "fields": {}});
        let req_str = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let lead_vars = json!({"Finish": empty, "Retry": empty, "Escalate": empty});
        json!({
            "format": "telar.spec/1",
            "name": "check-expect",
            "schemas": {
                "empty": empty,
                "case-data": {"kind": "struct", "fields": {"head": req_str}},
                "head-args": {"kind": "struct", "fields": {"head": req_str}},
                "lead-ans": {"kind": "union", "tag": "_tag", "variants": lead_vars}
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}},
            "checks": {"ci.green": {"input": "head-args"}},
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": states,
                    "start": "running",
                    "final": ["done"],
                    "data": "case-data",
                    "children": [],
                    "steps": steps
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        })
    }

    fn recovery_spec() -> InstallationSpec {
        let steps = json!([
            {"name": "finish", "from": "running", "to": "done",
             "needs": [answer(&["lead"], "lead-ans", &["Finish"]), ci_check(None)], "then": []},
            {"name": "escalate", "from": "running", "to": "running",
             "bound": {"max": 1, "onLimit": "lead"},
             "needs": [answer(&["lead"], "lead-ans", &["Escalate"])], "then": []},
            {"name": "ci-failed", "from": "running", "to": "failed",
             "needs": [ci_check(Some(false))], "then": []},
            {"name": "retry", "from": "failed", "to": "running",
             "bound": {"max": 3, "onLimit": "lead"},
             "needs": [answer(&["lead"], "lead-ans", &["Retry"])], "then": []}
        ]);
        let states = json!(["running", "failed", "done"]);
        InstallationSpec::from_json(&base_spec_json(&states, &steps).to_string()).unwrap()
    }

    fn manual_fail_spec() -> InstallationSpec {
        let steps = json!([
            {"name": "recover", "from": "running", "to": "done",
             "needs": [answer(&["lead"], "lead-ans", &["Retry"]), ci_check(Some(false))], "then": []},
            {"name": "escalate", "from": "running", "to": "running",
             "bound": {"max": 1, "onLimit": "lead"},
             "needs": [answer(&["lead"], "lead-ans", &["Escalate"])], "then": []}
        ]);
        let states = json!(["running", "done"]);
        InstallationSpec::from_json(&base_spec_json(&states, &steps).to_string()).unwrap()
    }

    fn computed_expect_false_spec() -> InstallationSpec {
        let req_str = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let cmp = json!({"kind": "check", "check": "cmp.eq",
            "args": {"left": {"$field": "repo"}, "right": {"$literal": "skip"}},
            "expect": false});
        let raw = json!({
            "format": "telar.spec/1",
            "name": "computed-expect-false",
            "schemas": {
                "empty": {"kind": "struct", "fields": {}},
                "cmp": {"kind": "struct", "fields": {"left": req_str, "right": req_str}},
                "case-data": {"kind": "struct", "fields": {"repo": req_str, "head": req_str}},
                "head-args": {"kind": "struct", "fields": {"head": req_str}}
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}},
            "checks": {
                "ci.green": {"input": "head-args"},
                "cmp.eq": {"input": "cmp", "evaluator": "telar.std/compare/1"}
            },
            "actions": {},
            "messages": {},
            "root": "work",
            "protocols": {
                "work": {
                    "states": ["running", "failed", "done"],
                    "start": "running",
                    "final": ["done"],
                    "data": "case-data",
                    "children": [],
                    "steps": [
                        {"name": "ci-failed", "from": "running", "to": "failed",
                         "needs": [ci_check(Some(false)), cmp], "then": []},
                        {"name": "finish", "from": "running", "to": "done",
                         "needs": [answer(&["lead"], "empty", &[])], "then": []},
                        {"name": "recover", "from": "failed", "to": "done",
                         "needs": [answer(&["lead"], "empty", &[])], "then": []}
                    ]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&raw.to_string()).unwrap()
    }

    fn new_engine(spec: InstallationSpec) -> Eng {
        Engine::new(
            spec,
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap()
    }

    fn seat_lead(eng: &mut Eng) -> SeatId {
        eng.bind_seat(RoleName::new("lead").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id
    }

    fn pay(eng: &mut Eng, case: &CaseId, seat: &SeatId, tag: &str) {
        let admitted = eng
            .admit_answer(case, seat, DebtSubject::State, &text(&[("_tag", tag)]))
            .unwrap();
        eng.submit_answer(seat, admitted).unwrap();
    }

    fn try_pay(eng: &mut Eng, case: &CaseId, seat: &SeatId, tag: &str) -> bool {
        let Ok(admitted) =
            eng.admit_answer(case, seat, DebtSubject::State, &text(&[("_tag", tag)]))
        else {
            return false;
        };
        eng.submit_answer(seat, admitted).is_ok()
    }

    fn state_debt<'a>(debts: &'a [OpenDebt], cid: &CaseId, role: &str) -> &'a OpenDebt {
        debts
            .iter()
            .find(|d| {
                d.case_id() == cid
                    && d.role().as_str() == role
                    && matches!(d.subject(), DebtSubject::State)
            })
            .unwrap()
    }

    fn assert_replay_matches(eng: &Eng, lead: &SeatId) {
        let replayed = replay_from_store(eng.store(), &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.awaited_checks(), eng.awaited_checks());
        assert_eq!(replayed.seat_debts(lead), eng.seat_debts(lead));
        assert_eq!(replayed.seat_brief(lead), eng.seat_brief(lead).as_ref());
    }

    #[test]
    fn default_expect_is_true_and_omitted_keeps_canonical_hash() {
        let steps_default = json!([
            {"name": "finish", "from": "running", "to": "done",
             "needs": [ci_check(None)], "then": []}
        ]);
        let steps_false = json!([
            {"name": "finish", "from": "running", "to": "done",
             "needs": [ci_check(Some(false))], "then": []}
        ]);
        let states = json!(["running", "done"]);
        let spec_default =
            InstallationSpec::from_json(&base_spec_json(&states, &steps_default).to_string())
                .unwrap();
        let spec_false =
            InstallationSpec::from_json(&base_spec_json(&states, &steps_false).to_string())
                .unwrap();

        let proto = spec_default
            .cases()
            .protocols()
            .get(&ProtocolName::new("work").unwrap())
            .unwrap();
        assert!(matches!(
            proto.steps[0].needs[0],
            NeedSpec::Check { expect: true, .. }
        ));
        assert!(
            !spec_default
                .cases()
                .canonical_cases_json()
                .contains("\"expect\"")
        );
        assert_ne!(
            spec_default.cases().cases_hash(),
            spec_false.cases().cases_hash()
        );
        let proto_false = spec_false
            .cases()
            .protocols()
            .get(&ProtocolName::new("work").unwrap())
            .unwrap();
        assert!(matches!(
            proto_false.steps[0].needs[0],
            NeedSpec::Check { expect: false, .. }
        ));
    }

    #[test]
    fn expect_false_auto_fires_on_failed_and_never_traps_awaited_on_passed() {
        let mut eng = new_engine(recovery_spec());
        let lead = seat_lead(&mut eng);
        let cid = eng
            .open_case(&ProtocolName::new("work").unwrap(), text(&[("head", "h1")]))
            .unwrap()
            .case_id;
        let ci = CheckId::new("ci.green").unwrap();
        let args = text(&[("head", "h1")]);

        assert_eq!(eng.awaited_checks().len(), 1);
        assert!(!state_debt(&eng.seat_debts(&lead), &cid, "lead").is_waiting());

        eng.observe_check(&ci, &args, CheckOutcome::Failed, None)
            .unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().state().as_str(), "failed");
        assert_eq!(eng.awaited_checks(), Vec::new());
        assert!(state_debt(&eng.seat_debts(&lead), &cid, "lead").is_waiting());
        assert_replay_matches(&eng, &lead);

        pay(&mut eng, &cid, &lead, "Retry");
        assert_eq!(eng.snapshot(&cid).unwrap().state().as_str(), "running");
        assert_eq!(eng.awaited_checks().len(), 1);
        assert!(!state_debt(&eng.seat_debts(&lead), &cid, "lead").is_waiting());

        eng.observe_check(&ci, &args, CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(eng.snapshot(&cid).unwrap().state().as_str(), "running");
        assert_eq!(eng.awaited_checks(), Vec::new());
        assert!(state_debt(&eng.seat_debts(&lead), &cid, "lead").is_waiting());
        assert_replay_matches(&eng, &lead);

        pay(&mut eng, &cid, &lead, "Finish");
        assert_eq!(eng.snapshot(&cid).unwrap().state().as_str(), "done");
        assert_replay_matches(&eng, &lead);
    }

    #[test]
    fn manual_expect_false_blocks_on_absent_or_passed_and_formats_brief() {
        let mut eng = new_engine(manual_fail_spec());
        let lead = seat_lead(&mut eng);
        let work = ProtocolName::new("work").unwrap();
        let c1 = eng
            .open_case(&work, text(&[("head", "h1")]))
            .unwrap()
            .case_id;
        let ci = CheckId::new("ci.green").unwrap();

        assert_eq!(eng.awaited_checks().len(), 1);
        assert!(!try_pay(&mut eng, &c1, &lead, "Retry"));
        assert_eq!(
            state_debt(&eng.seat_debts(&lead), &c1, "lead").variants(),
            Some(&["Escalate".to_owned()][..])
        );

        eng.observe_check(&ci, &text(&[("head", "h1")]), CheckOutcome::Passed, None)
            .unwrap();
        assert_eq!(eng.awaited_checks(), Vec::new());
        assert!(!try_pay(&mut eng, &c1, &lead, "Retry"));
        assert_replay_matches(&eng, &lead);

        let c2 = eng
            .open_case(&work, text(&[("head", "h2")]))
            .unwrap()
            .case_id;
        eng.observe_check(&ci, &text(&[("head", "h2")]), CheckOutcome::Failed, None)
            .unwrap();
        assert_eq!(eng.awaited_checks(), Vec::new());
        assert!(state_debt(&eng.seat_debts(&lead), &c2, "lead").is_waiting());
        let brief_after = eng.seat_brief(&lead).unwrap();
        let debt_c2 = brief_after
            .owes
            .as_ref()
            .unwrap()
            .iter()
            .find(|d| d.debt.case_id() == &c2)
            .unwrap();
        let recover = debt_c2
            .steps
            .iter()
            .find(|s| s.name.as_str() == "recover")
            .unwrap();
        assert_eq!(recover.conditions[0].detail, "ci.green failed (1 args)");
        assert!(recover.conditions[0].met);
        pay(&mut eng, &c2, &lead, "Retry");
        assert_eq!(eng.snapshot(&c2).unwrap().state().as_str(), "done");
        assert_replay_matches(&eng, &lead);
    }

    #[test]
    fn computed_expect_false_rules_out_when_true_and_fires_when_false() {
        let mut eng = Engine::new(
            computed_expect_false_spec(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(EqEval), None),
        )
        .unwrap();
        let work = ProtocolName::new("work").unwrap();
        let skipped = eng
            .open_case(&work, text(&[("repo", "skip"), ("head", "h1")]))
            .unwrap()
            .case_id;
        assert_eq!(eng.awaited_checks(), Vec::new());
        assert!(state_debt(&eng.debts(&skipped), &skipped, "lead").is_waiting());

        let active = eng
            .open_case(&work, text(&[("repo", "api"), ("head", "h2")]))
            .unwrap()
            .case_id;
        assert_eq!(eng.awaited_checks().len(), 1);
        assert!(!state_debt(&eng.debts(&active), &active, "lead").is_waiting());

        eng.observe_check(
            &CheckId::new("ci.green").unwrap(),
            &text(&[("head", "h2")]),
            CheckOutcome::Failed,
            None,
        )
        .unwrap();
        assert_eq!(eng.snapshot(&active).unwrap().state().as_str(), "failed");
        assert_eq!(eng.awaited_checks(), Vec::new());

        let mut replay_eval = EqEval;
        let replayed =
            replay_from_store_with(eng.store(), &ValidatorRegistry::new(), &mut replay_eval)
                .unwrap();
        assert_eq!(replayed.awaited_checks(), eng.awaited_checks());
        assert_eq!(
            replayed.cases().get(&active).unwrap().state().as_str(),
            "failed"
        );
    }

    fn mixed_polarity_spec() -> InstallationSpec {
        let req_str = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let check_a = |expect: Option<bool>| {
            let mut obj = json!({"kind": "check", "check": "cmp.eq",
                "args": {"left": {"$field": "a"}, "right": {"$literal": "yes"}}});
            if let Some(exp) = expect
                && let Some(map) = obj.as_object_mut()
            {
                map.insert(String::from("expect"), Value::Bool(exp));
            }
            obj
        };
        let check_b = json!({"kind": "check", "check": "cmp.eq",
            "args": {"left": {"$field": "b"}, "right": {"$literal": "yes"}}});
        let mixed = json!([{"kind": "any", "of": [check_a(None), check_b]}, check_a(Some(false))]);
        let raw = json!({
            "format": "telar.spec/1", "name": "mixed-polarity",
            "schemas": {
                "empty": {"kind": "struct", "fields": {}},
                "cmp": {"kind": "struct", "fields": {"left": req_str, "right": req_str}},
                "case-data": {"kind": "struct", "fields": {"a": req_str, "b": req_str}}
            },
            "classes": {}, "roles": {"lead": {"view": "all"}},
            "checks": {"cmp.eq": {"input": "cmp", "evaluator": "telar.std/compare/1"}},
            "actions": {}, "messages": {}, "root": "auto",
            "protocols": {
                "auto": {
                    "states": ["open", "done"], "start": "open", "final": ["done"],
                    "data": "case-data", "children": [],
                    "steps": [
                        {"name": "promote", "from": "open", "to": "done", "needs": mixed, "then": []},
                        {"name": "manual", "from": "open", "to": "done",
                         "needs": [answer(&["lead"], "empty", &[])], "then": []}
                    ]
                },
                "gated": {
                    "states": ["open", "done"], "start": "open", "final": ["done"],
                    "data": "case-data", "children": [],
                    "steps": [
                        {"name": "finish", "from": "open", "to": "done",
                         "needs": [answer(&["lead"], "empty", &[]),
                             {"kind": "any", "of": [check_a(None), check_b]},
                             check_a(Some(false))],
                         "then": []}
                    ]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&raw.to_string()).unwrap()
    }

    #[test]
    fn mixed_polarity_computed_checks_advance_admit_and_replay() {
        let mut eng = Engine::new(
            mixed_polarity_spec(),
            MemoryTrailStore::default(),
            ManualClock::new(TimestampMs::new(100)),
            ValidatorRegistry::new(),
            (Box::new(EqEval), None),
        )
        .unwrap();
        let lead = seat_lead(&mut eng);
        let auto = ProtocolName::new("auto").unwrap();
        let open = |e: &mut Eng, p: &ProtocolName, a: &str, b: &str| {
            e.open_case(p, text(&[("a", a), ("b", b)])).unwrap().case_id
        };
        let c_pass = open(&mut eng, &auto, "no", "yes");
        let c_both_true = open(&mut eng, &auto, "yes", "yes");
        let c_both_false = open(&mut eng, &auto, "no", "no");
        assert_eq!(eng.snapshot(&c_pass).unwrap().state().as_str(), "done");
        assert_eq!(eng.snapshot(&c_both_true).unwrap().state().as_str(), "open");
        assert_eq!(
            eng.snapshot(&c_both_false).unwrap().state().as_str(),
            "open"
        );

        let gated = ProtocolName::new("gated").unwrap();
        let c_gated = open(&mut eng, &gated, "no", "yes");
        let admitted = eng
            .admit_answer(&c_gated, &lead, DebtSubject::State, &DataMap::new())
            .unwrap();
        eng.submit_answer(&lead, admitted).unwrap();
        assert_eq!(eng.snapshot(&c_gated).unwrap().state().as_str(), "done");

        let mut replay_eval = EqEval;
        let replayed =
            replay_from_store_with(eng.store(), &ValidatorRegistry::new(), &mut replay_eval)
                .unwrap();
        let state = |cid: &CaseId| replayed.cases().get(cid).unwrap().state().as_str();
        assert_eq!(state(&c_pass), "done");
        assert_eq!(state(&c_both_true), "open");
        assert_eq!(state(&c_both_false), "open");
        assert_eq!(state(&c_gated), "done");
    }

    #[derive(Debug)]
    struct PluginGate(Option<bool>);

    impl CheckEvaluator for PluginGate {
        fn evaluate(
            &mut self,
            id: &EvaluatorId,
            _: &DataMap,
        ) -> Result<Evaluation, EvaluatorError> {
            let Some(ok) = self.0 else {
                return Err(EvaluatorError {
                    evaluator: id.clone(),
                    reason: String::from("replay must not invoke plugin"),
                });
            };
            Ok(if ok {
                Evaluation::pass(None)
            } else {
                Evaluation::fail(None)
            })
        }
    }

    fn plugin_expect_false_spec() -> InstallationSpec {
        let req_str = json!({"schema": {"kind": "string", "nonEmpty": true}});
        let raw = json!({
            "format": "telar.spec/1", "name": "plugin-expect-false",
            "schemas": {
                "empty": {"kind": "struct", "fields": {}},
                "gate-in": {"kind": "struct", "fields": {"tag": req_str}}
            },
            "classes": {}, "roles": {"lead": {"view": "all"}},
            "checks": {"acme.gate": {"input": "gate-in", "evaluator": "acme.gate"}},
            "actions": {}, "messages": {}, "root": "work",
            "protocols": {
                "work": {
                    "states": ["open", "failed", "done"], "start": "open", "final": ["done"],
                    "data": "gate-in", "children": [],
                    "steps": [
                        {"name": "auto-fail", "from": "open", "to": "failed",
                         "needs": [{"kind": "check", "check": "acme.gate",
                             "args": {"tag": {"$field": "tag"}}, "expect": false}],
                         "then": []},
                        {"name": "manual-done", "from": "open", "to": "done",
                         "needs": [answer(&["lead"], "empty", &[])], "then": []},
                        {"name": "recover", "from": "failed", "to": "done",
                         "needs": [answer(&["lead"], "empty", &[])], "then": []}
                    ]
                }
            },
            "roster": {"seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {}}
        });
        InstallationSpec::from_json(&raw.to_string()).unwrap()
    }

    #[test]
    fn replay_keeps_missing_plugin_check_distinct_from_false() {
        let work = ProtocolName::new("work").unwrap();
        let run_and_replay = |gate_ok: bool, tag: &str, expected_state: &str| {
            let mut eng = Engine::new(
                plugin_expect_false_spec(),
                MemoryTrailStore::default(),
                ManualClock::new(TimestampMs::new(100)),
                ValidatorRegistry::new(),
                (Box::new(PluginGate(Some(gate_ok))), None),
            )
            .unwrap();
            let cid = eng.open_case(&work, text(&[("tag", tag)])).unwrap().case_id;
            assert_eq!(eng.snapshot(&cid).unwrap().state().as_str(), expected_state);
            let mut replay_eval = PluginGate(None);
            let replayed =
                replay_from_store_with(eng.store(), &ValidatorRegistry::new(), &mut replay_eval)
                    .unwrap();
            assert_eq!(
                replayed.cases().get(&cid).unwrap().state().as_str(),
                expected_state
            );
        };
        run_and_replay(true, "ok", "open");
        run_and_replay(false, "bad", "failed");
    }
}
