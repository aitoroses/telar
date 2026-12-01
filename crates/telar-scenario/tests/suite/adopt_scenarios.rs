#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::ValidatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

    const SPEC: &str = include_str!("../../../../docs/design/examples/t9a-ack.spec.json");

    fn v1() -> Value {
        let mut spec: Value = serde_json::from_str(SPEC).unwrap();
        spec.as_object_mut().unwrap().remove("hooks");
        spec
    }

    fn v2() -> Value {
        let mut spec = v1();
        let work = spec["protocols"]["work"].clone();
        spec["protocols"]["extra"] = work;
        spec
    }

    fn scenario(steps: &Value) -> String {
        json!({
            "format": "telar.scenario/1", "id": "adopt/inline", "title": "inline",
            "spec": v1(), "steps": steps
        })
        .to_string()
    }

    fn run(steps: &Value) -> ScenarioOutcome {
        let loaded = load_scenario_from_str(&scenario(steps), None, "").unwrap();
        run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new()))
    }

    fn open_extra() -> Value {
        json!({ "input": { "kind": "open", "protocol": "extra", "data": {}, "as": "x" },
                "expect": { "states": { "$x": "open" } } })
    }

    #[test]
    fn a_protocol_only_the_adopted_spec_declares_opens_after_the_adopt_step() {
        let steps = json!([
            { "input": { "kind": "bind-seat", "binding": "all", "role": "writer", "as": "w" } },
            { "input": { "kind": "adopt", "spec": v2() },
              "expect": { "trail": { "scope": "step", "contains": [{ "kind": "spec-adopted" }] } } },
            open_extra()
        ]);
        assert!(matches!(run(&steps), ScenarioOutcome::Passed { .. }));
    }

    #[test]
    fn a_protocol_the_spec_does_not_declare_yet_is_refused_at_load() {
        let steps = json!([open_extra(), { "input": { "kind": "adopt", "spec": v2() } }]);
        let errs = load_scenario_from_str(&scenario(&steps), None, "").unwrap_err();
        let paths: Vec<String> = errs.into_iter().map(|issue| issue.path).collect();
        assert_eq!(paths[0], "steps[0].input.protocol");
    }

    #[test]
    fn adopt_succeeds_without_any_seat_and_refuses_incompatible_send_hook() {
        let seatless = json!([
            { "input": { "kind": "adopt", "spec": v2() },
              "expect": { "trail": { "scope": "step", "contains": [{ "kind": "spec-adopted" }] } } },
            open_extra()
        ]);
        assert!(matches!(run(&seatless), ScenarioOutcome::Passed { .. }));

        let mut with_hook = v2();
        with_hook["hooks"] = json!({ "send": "guild.send" });
        let incompatible = json!([
            { "input": { "kind": "open", "protocol": "work", "data": {}, "as": "w" } },
            { "input": { "kind": "adopt", "spec": with_hook },
              "expect": { "result": { "ok": false, "code": "ADOPTION_REFUSED" } } }
        ]);
        assert!(matches!(run(&incompatible), ScenarioOutcome::Passed { .. }));
    }
}
