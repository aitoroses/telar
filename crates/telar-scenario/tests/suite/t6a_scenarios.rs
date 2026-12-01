#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::ValidatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

    const SPEC_JSON: &str = r#"{"format":"telar.spec/1","name":"t6a-scen","governedBy":"ops","schemas":{"d":{"kind":"struct","fields":{}},"ans":{"kind":"union","tag":"_tag","variants":{"Note":{"kind":"struct","fields":{"_tag":{"schema":{"kind":"literal","value":"Note"}},"headline":{"schema":{"kind":"string","nonEmpty":true,"maxLength":5,"description":"One-line summary","audience":"person"}}}}}}},"classes":{"ops":{"authorizedRoles":["actor"],"requires":[],"admitsImpossible":false}},"roles":{"actor":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"finish","from":"open","to":"done","needs":[{"kind":"answer","roles":["actor"],"shape":"ans","variants":["Note"]}],"then":[]}]}},"roster":{"seating":{},"bindings":{"actor":{"by":"all"}},"caps":{},"grants":{}}}"#;

    fn scenario_with(expect_result: &Value, expect_inst: &Value) -> String {
        let spec: Value = serde_json::from_str(SPEC_JSON).unwrap();
        json!({
            "format": "telar.scenario/1",
            "id": "t6a-pr2-fields",
            "title": "Field problems and debt instructions",
            "spec": spec,
            "steps": [
                {
                    "input": { "kind": "open", "protocol": "p", "data": {}, "as": "c" },
                    "expect": { "debts": { "$c": { "actor": { "shape": "ans", "variants": ["Note"], "instructions": expect_inst } } } }
                },
                { "input": { "kind": "bind-seat", "binding": "all", "role": "actor", "as": "s" } },
                {
                    "input": { "kind": "answer", "case": "$c", "seat": "$s", "payload": { "_tag": "Note", "headline": "too-long-text" } },
                    "expect": { "result": expect_result }
                }
            ]
        })
        .to_string()
    }

    #[test]
    fn scenario_matches_exact_field_problems_with_fix_and_debt_instructions() {
        let good = scenario_with(
            &json!({
                "ok": false, "code": "INVALID_ANSWER_SHAPE",
                "fields": [{ "path": "/headline", "code": "too-long", "fix": "shorten to at most 5 characters" }]
            }),
            &json!({ "fields": [{ "path": "/headline", "description": "One-line summary", "audience": "person" }] }),
        );
        let loaded = load_scenario_from_str(&good, None, "").unwrap();
        assert_eq!(
            run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new())),
            ScenarioOutcome::Passed { steps_run: 3 }
        );

        let wrong_fix = scenario_with(
            &json!({
                "ok": false, "code": "INVALID_ANSWER_SHAPE",
                "fields": [{ "path": "/headline", "code": "too-long", "fix": "wrong fix text" }]
            }),
            &json!({ "fields": [{ "path": "/headline" }] }),
        );
        let loaded_bad = load_scenario_from_str(&wrong_fix, None, "").unwrap();
        assert!(matches!(
            run_loaded_scenario(&loaded_bad, RunOptions::in_memory(ValidatorRegistry::new())),
            ScenarioOutcome::Failed { ref failures } if failures.iter().any(|f| f.check == "result.fields")
        ));

        let wrong_desc = scenario_with(
            &json!({
                "ok": false, "code": "INVALID_ANSWER_SHAPE",
                "fields": [{ "path": "/headline", "code": "too-long" }]
            }),
            &json!({ "fields": [{ "path": "/headline", "description": "Wrong desc" }] }),
        );
        let loaded_desc = load_scenario_from_str(&wrong_desc, None, "").unwrap();
        assert!(matches!(
            run_loaded_scenario(&loaded_desc, RunOptions::in_memory(ValidatorRegistry::new())),
            ScenarioOutcome::Failed { ref failures } if failures.iter().any(|f| f.check == "debts.$c.actor")
        ));
    }
}
