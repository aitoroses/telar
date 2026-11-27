#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::{
        JsonSchemaError, PatternMatcher, is_identifier, json_integer_u64, parse_strict_json,
        validate_json_schema, validate_json_schema_with_patterns,
    };

    const SPEC_SCHEMA_JSON: &str = include_str!("../../../docs/design/telar.spec.v1.schema.json");
    const SCENARIO_SCHEMA_JSON: &str =
        include_str!("../../../docs/design/telar.scenario.v1.schema.json");
    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const GATED_SCENARIO_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.scenario.json");
    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");

    fn is_scenario_id(value: &str) -> bool {
        let mut bytes = value.bytes();
        let Some(first) = bytes.next() else {
            return false;
        };
        (first.is_ascii_lowercase() || first.is_ascii_digit())
            && bytes.all(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'/' | b'_' | b'.' | b'-')
            })
    }

    fn is_namespaced_kind(value: &str) -> bool {
        value
            .split_once('.')
            .is_some_and(|(ns, rest)| is_identifier(ns) && is_identifier(rest))
    }

    fn validate_scenario(value: &Value) -> Vec<JsonSchemaError> {
        let spec_schema = parse_strict_json(SPEC_SCHEMA_JSON).unwrap();
        let scenario_schema = parse_strict_json(SCENARIO_SCHEMA_JSON).unwrap();
        let externals = [("./telar.spec.v1.schema.json", &spec_schema)];
        let patterns: [(&str, PatternMatcher); 2] = [
            ("^[a-z0-9][a-z0-9/_.-]*$", is_scenario_id),
            ("^[a-z][a-z0-9-]*\\.[a-z][a-z0-9-]*$", is_namespaced_kind),
        ];
        validate_json_schema_with_patterns(&scenario_schema, &externals, &patterns, value)
    }

    #[test]
    fn published_schemas_validate_examples_and_catch_f5_b2_and_pattern() {
        let spec_schema = parse_strict_json(SPEC_SCHEMA_JSON).unwrap();
        let gated_spec = parse_strict_json(GATED_SPEC_JSON).unwrap();
        assert_eq!(validate_json_schema(&spec_schema, &[], &gated_spec), vec![]);

        let gated_scenario = parse_strict_json(GATED_SCENARIO_JSON).unwrap();
        assert_eq!(validate_scenario(&gated_scenario), vec![]);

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
        let world_errs = validate_scenario(&bad_world);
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
        let exp_errs = validate_scenario(&bad_expect);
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

    #[test]
    fn array_valued_type_and_const_branch_scoring_and_integer_conversion() {
        let spec_schema = parse_strict_json(SPEC_SCHEMA_JSON).unwrap();
        let mut bad_lit = parse_strict_json(GATED_SPEC_JSON).unwrap();
        bad_lit["schemas"]["bad-lit"] = json!({ "kind": "literal", "value": null });
        let errs = validate_json_schema(&spec_schema, &[], &bad_lit);
        assert!(
            errs.iter().any(|e| e.path == "schemas.bad-lit.value"),
            "got: {errs:?}"
        );

        let mut bad_scope_seat = parse_strict_json(GATED_SCENARIO_JSON).unwrap();
        bad_scope_seat["steps"] = json!([{
            "input": { "kind": "bind-seat", "binding": "scope", "role": "owner", "as": "s1" }
        }]);
        let scope_errs = validate_scenario(&bad_scope_seat);
        assert!(
            scope_errs.iter().any(|e| e.path == "steps[0].input.scope"),
            "got: {scope_errs:?}"
        );

        assert_eq!(json_integer_u64(&json!(5000)), Some(5000));
        assert_eq!(json_integer_u64(&json!(5000.0)), Some(5000));
        assert_eq!(json_integer_u64(&json!(2.0)), Some(2));
        assert_eq!(json_integer_u64(&json!(0.0)), Some(0));
        assert_eq!(json_integer_u64(&json!(-0.0)), Some(0));
        assert_eq!(
            json_integer_u64(&json!(4_294_967_296_u64)),
            Some(4_294_967_296)
        );
        assert_eq!(json_integer_u64(&json!(1.5)), None);
        assert_eq!(json_integer_u64(&json!(-1)), None);
        assert_eq!(json_integer_u64(&json!(1e25)), None);
    }
}
