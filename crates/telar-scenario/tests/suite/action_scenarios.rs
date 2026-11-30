#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::ValidatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

    const SPEC: &str = include_str!("../../../../docs/design/examples/t9a-ack.spec.json");

    fn spec() -> Value {
        let mut spec: Value = serde_json::from_str(SPEC).unwrap();
        spec.as_object_mut().unwrap().remove("hooks");
        spec["actions"] = json!({ "work.notify": { "input": "note", "output": "note" } });
        spec["protocols"]["work"]["steps"][0]["then"] = json!([
            { "kind": "call-action", "action": "work.notify", "args": { "text": { "$literal": "hi" } } }
        ]);
        spec
    }

    fn scenario(actions: &Value, finishes: usize, last: &Value) -> String {
        let mut steps = vec![
            json!({ "input": { "kind": "bind-seat", "binding": "all", "role": "writer", "as": "w" } }),
        ];
        for n in 0..finishes {
            steps.push(json!({ "input": { "kind": "open", "protocol": "work", "data": {}, "as": format!("c{n}") } }));
            steps.push(json!({ "input": { "kind": "answer", "case": format!("$c{n}"), "seat": "$w", "payload": {} } }));
        }
        if let Some(step) = steps.last_mut() {
            step["expect"] = last.clone();
        }
        json!({
            "format": "telar.scenario/1", "id": "actions/inline", "title": "inline",
            "spec": spec(), "world": { "actions": actions }, "steps": steps
        })
        .to_string()
    }

    fn run(raw: &str) -> ScenarioOutcome {
        let loaded = load_scenario_from_str(raw, None, "").unwrap();
        run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new()))
    }

    fn completed(text: &str) -> Value {
        json!({ "trail": { "scope": "step", "contains": [{ "kind": "action-completed", "output": { "text": text } }] } })
    }

    #[test]
    fn a_stub_answers_the_action_with_its_args_filled_in() {
        let actions = json!({ "work.notify": { "returns": { "text": "sent {{args.text}}" } } });
        let outcome = run(&scenario(&actions, 1, &completed("sent hi")));
        assert!(
            matches!(outcome, ScenarioOutcome::Passed { .. }),
            "{outcome:?}"
        );
    }

    #[test]
    fn a_by_args_match_wins_over_the_static_return() {
        let actions = json!({ "work.notify": {
            "byArgs": [{ "match": { "text": "hi" }, "returns": { "text": "matched" } }],
            "returns": { "text": "default" }
        } });
        let outcome = run(&scenario(&actions, 1, &completed("matched")));
        assert!(
            matches!(outcome, ScenarioOutcome::Passed { .. }),
            "{outcome:?}"
        );
    }

    #[test]
    fn a_call_past_the_sequence_fails_the_step_at_the_stub() {
        let actions = json!({ "work.notify": { "returnsSequence": [{ "text": "first" }] } });
        let outcome = run(&scenario(&actions, 2, &json!({})));
        let ScenarioOutcome::Failed { failures } = outcome else {
            panic!("expected a failure, got {outcome:?}");
        };
        assert_eq!(failures[0].step_index, 4);
        assert_eq!(failures[0].check, "world.actions.work.notify");
    }

    #[test]
    fn a_stub_for_an_action_the_spec_does_not_declare_is_refused_at_load() {
        let actions = json!({ "work.unknown": { "returns": {} } });
        let errs =
            load_scenario_from_str(&scenario(&actions, 1, &json!({})), None, "").unwrap_err();
        assert_eq!(errs[0].path, "world.actions.work.unknown");
    }
}
