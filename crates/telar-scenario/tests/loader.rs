#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_scenario::loader::load_scenario_from_str;

    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const GATED_SCENARIO_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.scenario.json");

    fn inlined_gated_scenario() -> Value {
        let mut scen: Value = serde_json::from_str(GATED_SCENARIO_JSON).unwrap();
        let spec: Value = serde_json::from_str(GATED_SPEC_JSON).unwrap();
        scen["spec"] = spec;
        scen
    }

    #[test]
    fn f5_invalid_world_stub_fails_load_and_valid_stub_loads_as_unsupported() {
        let mut bad = inlined_gated_scenario();
        bad["world"] = json!({ "checks": { "release.ci-green": { "default": "not-a-boolean" } } });
        let issues =
            load_scenario_from_str(&serde_json::to_string(&bad).unwrap(), None, "").unwrap_err();
        assert!(
            issues
                .iter()
                .any(|i| i.path == "world.checks.release.ci-green.default"),
            "got: {issues:?}"
        );

        let mut good = inlined_gated_scenario();
        good["world"] = json!({ "checks": { "release.ci-green": { "default": true } } });
        let loaded =
            load_scenario_from_str(&serde_json::to_string(&good).unwrap(), None, "").unwrap();
        assert!(
            loaded
                .world
                .unsupported_fields
                .iter()
                .any(|u| u.feature == "world.checks")
        );
    }

    #[test]
    fn b2_malformed_expect_fields_fail_load_with_field_paths() {
        let mut scen = inlined_gated_scenario();
        scen["steps"][0]["expect"] = json!({
            "debts": 123,
            "views": "bad",
            "extensions": { "guild.configErrors": [] },
            "world": { "calls": false }
        });
        let issues =
            load_scenario_from_str(&serde_json::to_string(&scen).unwrap(), None, "").unwrap_err();
        assert!(issues.iter().any(|i| i.path == "steps[0].expect.debts"));
        assert!(issues.iter().any(|i| i.path == "steps[0].expect.views"));
        assert!(
            issues
                .iter()
                .any(|i| i.path == "steps[0].expect.extensions.guild.configErrors")
        );
        assert!(
            issues
                .iter()
                .any(|i| i.path == "steps[0].expect.world.calls")
        );
    }
}
