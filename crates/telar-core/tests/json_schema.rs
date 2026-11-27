#[cfg(test)]
mod tests {
    use serde_json::json;
    use telar_core::protocol::{parse_strict_json, validate_json_schema};

    const SPEC_SCHEMA_JSON: &str = include_str!("../../../docs/design/telar.spec.v1.schema.json");
    const SCENARIO_SCHEMA_JSON: &str =
        include_str!("../../../docs/design/telar.scenario.v1.schema.json");
    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const GATED_SCENARIO_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.scenario.json");
    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");

    #[test]
    fn published_schemas_validate_examples_and_catch_f5_b2_and_pattern() {
        let spec_schema = parse_strict_json(SPEC_SCHEMA_JSON).unwrap();
        let scenario_schema = parse_strict_json(SCENARIO_SCHEMA_JSON).unwrap();
        let externals = [("./telar.spec.v1.schema.json", &spec_schema)];

        let gated_spec = parse_strict_json(GATED_SPEC_JSON).unwrap();
        assert_eq!(validate_json_schema(&spec_schema, &[], &gated_spec), vec![]);

        let gated_scenario = parse_strict_json(GATED_SCENARIO_JSON).unwrap();
        assert_eq!(
            validate_json_schema(&scenario_schema, &externals, &gated_scenario),
            vec![]
        );

        let vectors = parse_strict_json(VECTORS_JSON).unwrap();
        let rejected = &vectors["rejectedAdmissionVectors"][0]["spec"];
        let spec_errs = validate_json_schema(&spec_schema, &[], rejected);
        assert!(
            spec_errs
                .iter()
                .any(|e| e.path == "schemas.release-data.fields.version.schema.pattern"),
            "got: {spec_errs:?}"
        );

        let mut bad_world = gated_scenario.clone();
        bad_world["world"] =
            json!({ "checks": { "release.ci-green": { "default": "not-a-boolean" } } });
        let world_errs = validate_json_schema(&scenario_schema, &externals, &bad_world);
        assert!(
            world_errs
                .iter()
                .any(|e| e.path == "world.checks.release.ci-green.default"),
            "got: {world_errs:?}"
        );

        let mut bad_expect = gated_scenario;
        bad_expect["steps"][0]["expect"] = json!({
            "debts": 123,
            "extensions": { "guild.configErrors": [] },
            "world": { "calls": false }
        });
        let exp_errs = validate_json_schema(&scenario_schema, &externals, &bad_expect);
        assert!(exp_errs.iter().any(|e| e.path == "steps[0].expect.debts"));
        assert!(
            exp_errs
                .iter()
                .any(|e| e.path == "steps[0].expect.extensions.guild.configErrors")
        );
        assert!(
            exp_errs
                .iter()
                .any(|e| e.path == "steps[0].expect.world.calls")
        );
    }
}
