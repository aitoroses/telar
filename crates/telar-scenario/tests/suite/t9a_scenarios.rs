#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::ValidatorRegistry;
    use telar_scenario::loader::{StepBind, load_scenario_from_str};
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

    const SPEC: &str = include_str!("../../../../docs/design/examples/t9a-ack.spec.json");

    fn scenario(spec: &Value, steps: &Value) -> String {
        json!({
            "format": "telar.scenario/1", "id": "t9a/inline", "title": "inline",
            "spec": spec, "steps": steps
        })
        .to_string()
    }

    fn open_spec() -> Value {
        let mut spec: Value = serde_json::from_str(SPEC).unwrap();
        spec.as_object_mut().unwrap().remove("hooks");
        spec
    }

    fn run(spec: &Value, steps: &Value) -> ScenarioOutcome {
        let loaded = load_scenario_from_str(&scenario(spec, steps), None, "").unwrap();
        run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new()))
    }

    fn load_paths(steps: &Value) -> Vec<String> {
        let errs = load_scenario_from_str(&scenario(&open_spec(), steps), None, "").unwrap_err();
        errs.into_iter().map(|issue| issue.path).collect()
    }

    fn setup() -> Vec<Value> {
        vec![
            json!({ "input": { "kind": "open", "protocol": "work", "data": {}, "as": "c" } }),
            json!({ "input": { "kind": "bind-seat", "binding": "all", "role": "writer", "as": "w" } }),
            json!({ "input": { "kind": "bind-seat", "binding": "all", "role": "lead", "as": "l" } }),
        ]
    }

    fn with(mut steps: Vec<Value>, more: &[Value]) -> Value {
        steps.extend(more.iter().cloned());
        Value::Array(steps)
    }

    fn ask_step() -> Value {
        json!({
            "input": { "kind": "message", "case": "$c", "seat": "$w", "toRole": "lead", "messageKind": "ask", "payload": { "text": "ok?" } },
            "bind": { "m1": { "kind": "message", "messageKind": "ask" } }
        })
    }

    #[test]
    fn a_read_or_answer_of_an_unbound_message_alias_fails_at_load() {
        let read = with(
            setup(),
            &[json!({ "input": { "kind": "read", "seat": "$l", "message": "$ghost" } })],
        );
        assert_eq!(load_paths(&read), vec!["steps[3].input.message"]);

        let answer = with(
            setup(),
            &[
                json!({ "input": { "kind": "answer", "case": "$c", "seat": "$l", "message": "$c", "payload": {} } }),
            ],
        );
        assert_eq!(load_paths(&answer), vec!["steps[3].input.message"]);

        let debt = with(
            setup(),
            &[
                json!({ "input": { "kind": "clock", "advanceMs": 1 }, "expect": { "debts": { "$c": { "lead": { "message": "$ghost", "shape": "ack" } } } } }),
            ],
        );
        assert_eq!(
            load_paths(&debt),
            vec!["steps[3].expect.debts.$c.lead.message"]
        );

        let bind = with(
            setup(),
            &[
                json!({ "input": { "kind": "clock", "advanceMs": 1 }, "bind": { "m": { "kind": "message", "messageKind": "nope" } } }),
            ],
        );
        assert_eq!(load_paths(&bind), vec!["steps[3].bind.m.messageKind"]);
    }

    #[test]
    fn a_message_bind_loads_with_its_kind_case_and_index() {
        let mut step = ask_step();
        step["bind"]["m1"]["case"] = json!("$c");
        step["bind"]["m1"]["index"] = json!(0);
        let loaded =
            load_scenario_from_str(&scenario(&open_spec(), &with(setup(), &[step])), None, "")
                .unwrap();
        let StepBind::Message { kind, case, index } = &loaded.steps[3].binds["m1"] else {
            panic!("a message bind");
        };
        assert_eq!(
            (kind.as_str(), case.as_deref(), *index),
            ("ask", Some("$c"), 0)
        );
    }

    #[test]
    fn a_role_owing_a_state_debt_and_an_ack_debt_lists_both_and_an_ack_pays_only_its_own() {
        let mut spec = open_spec();
        spec["protocols"]["work"]["steps"][0]["needs"][0]["roles"] = json!(["writer", "lead"]);
        let both = json!({ "writer": { "shape": "done-ans" }, "lead": [
            { "shape": "done-ans" }, { "message": "$m1", "shape": "ack" }
        ] });
        let state_only =
            json!({ "writer": { "shape": "done-ans" }, "lead": { "shape": "done-ans" } });
        let steps = |after_ack: &Value| {
            with(
                setup(),
                &[
                    json!({ "input": ask_step()["input"], "bind": ask_step()["bind"], "expect": { "debts": { "$c": both } } }),
                    json!({
                        "input": { "kind": "answer", "case": "$c", "seat": "$l", "message": "$m1", "payload": { "_tag": "Understood" } },
                        "expect": { "debts": { "$c": after_ack }, "seatDebts": { "$l": [{ "case": "$c", "shape": "done-ans" }] } }
                    }),
                ],
            )
        };
        assert_eq!(
            run(&spec, &steps(&state_only)),
            ScenarioOutcome::Passed { steps_run: 5 }
        );
        let merged = json!({ "writer": { "shape": "done-ans" }, "lead": { "message": "$m1", "shape": "ack" } });
        assert!(matches!(
            run(&spec, &steps(&merged)),
            ScenarioOutcome::Failed { .. }
        ));
    }

    #[test]
    fn answers_and_reads_go_through_the_engine_refusals() {
        let steps = with(
            setup(),
            &[
                ask_step(),
                json!({
                    "input": { "kind": "answer", "case": "$c", "seat": "$l", "message": "$m1", "payload": { "_tag": "Cannot" } },
                    "expect": { "result": { "ok": false, "code": "INVALID_ANSWER_SHAPE" } }
                }),
                json!({
                    "input": { "kind": "answer", "case": "$c", "seat": "$w", "message": "$m1", "payload": { "_tag": "Understood" } },
                    "expect": { "result": { "ok": false, "code": "WRONG_ROLE" } }
                }),
                json!({
                    "input": { "kind": "read", "seat": "$w", "message": "$m1" },
                    "expect": { "result": { "ok": false, "code": "WRONG_ROLE" } }
                }),
            ],
        );
        assert_eq!(
            run(&open_spec(), &steps),
            ScenarioOutcome::Passed { steps_run: 7 }
        );
    }
}
