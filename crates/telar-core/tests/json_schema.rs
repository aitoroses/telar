#[cfg(test)]
mod tests {
    use core::str::FromStr;
    use serde_json::{Value, json};
    use telar_core::protocol::{
        ExactJson, JsonInteger, JsonSchemaError, PatternMatcher, is_identifier, parse_exact_json,
        parse_strict_json, validate_json_schema, validate_json_schema_with_patterns,
    };

    const SPEC_SCHEMA_JSON: &str = include_str!("../../../docs/design/telar.spec.v1.schema.json");
    const SCENARIO_SCHEMA_JSON: &str =
        include_str!("../../../docs/design/telar.scenario.v1.schema.json");
    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const GATED_SCENARIO_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.scenario.json");
    const STDIO_SCHEMA_JSON: &str = include_str!("../../../docs/design/telar.stdio.v1.schema.json");
    const STDIO_FRAMES_JSON: &str =
        include_str!("../../../docs/design/examples/t4a-stdio-frames.json");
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

    fn validate_scenario(value: &ExactJson) -> Vec<JsonSchemaError> {
        let spec_schema = parse_exact_json(SPEC_SCHEMA_JSON).unwrap();
        let scenario_schema = parse_exact_json(SCENARIO_SCHEMA_JSON).unwrap();
        let externals = [("./telar.spec.v1.schema.json", &spec_schema)];
        let patterns: [(&str, PatternMatcher); 2] = [
            ("^[a-z0-9][a-z0-9/_.-]*$", is_scenario_id),
            ("^[a-z][a-z0-9-]*\\.[a-z][a-z0-9-]*$", is_namespaced_kind),
        ];
        validate_json_schema_with_patterns(&scenario_schema, &externals, &patterns, value)
    }

    fn exact(value: &Value) -> ExactJson {
        parse_exact_json(&value.to_string()).unwrap()
    }

    #[test]
    fn published_schemas_validate_examples_and_catch_f5_b2_and_pattern() {
        let spec_schema = parse_exact_json(SPEC_SCHEMA_JSON).unwrap();
        let gated_spec = parse_exact_json(GATED_SPEC_JSON).unwrap();
        assert_eq!(validate_json_schema(&spec_schema, &[], &gated_spec), vec![]);

        let gated_scenario = parse_exact_json(GATED_SCENARIO_JSON).unwrap();
        assert_eq!(validate_scenario(&gated_scenario), vec![]);

        let vectors = parse_exact_json(VECTORS_JSON).unwrap();
        let rejected = &vectors
            .get("rejectedAdmissionVectors")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .get("spec")
            .unwrap();
        let spec_errs = validate_json_schema(&spec_schema, &[], rejected);
        assert!(
            spec_errs
                .iter()
                .any(|e| e.path == "schemas.release-data.fields.version.schema.pattern"),
            "got: {spec_errs:?}"
        );

        let mut bad_world = parse_strict_json(GATED_SCENARIO_JSON).unwrap();
        bad_world["world"] =
            json!({ "checks": { "release.ci-green": { "default": "not-a-boolean" } } });
        let world_errs = validate_scenario(&exact(&bad_world));
        assert!(
            world_errs
                .iter()
                .any(|e| e.path == "world.checks.release.ci-green.default"),
            "got: {world_errs:?}"
        );

        let mut bad_expect = parse_strict_json(GATED_SCENARIO_JSON).unwrap();
        bad_expect["steps"][0]["expect"] = json!({
            "debts": 123,
            "extensions": { "guild.configErrors": [] },
            "world": { "calls": false }
        });
        let exp_errs = validate_scenario(&exact(&bad_expect));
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
        let spec_schema = parse_exact_json(SPEC_SCHEMA_JSON).unwrap();
        let mut bad_lit = parse_strict_json(GATED_SPEC_JSON).unwrap();
        bad_lit["schemas"]["bad-lit"] = json!({ "kind": "literal", "value": null });
        let errs = validate_json_schema(&spec_schema, &[], &exact(&bad_lit));
        assert!(
            errs.iter().any(|e| e.path == "schemas.bad-lit.value"),
            "got: {errs:?}"
        );

        let mut bad_scope_seat = parse_strict_json(GATED_SCENARIO_JSON).unwrap();
        bad_scope_seat["steps"] = json!([{
            "input": { "kind": "bind-seat", "binding": "scope", "role": "owner", "as": "s1" }
        }]);
        let scope_errs = validate_scenario(&exact(&bad_scope_seat));
        assert!(
            scope_errs.iter().any(|e| e.path == "steps[0].input.scope"),
            "got: {scope_errs:?}"
        );
    }

    #[test]
    fn f12_exact_json_integer_rejects_inexact_floats_at_field_paths() {
        for (raw, want) in [
            ("5000", Some(5000)),
            ("5000.0", Some(5000)),
            ("2.0", Some(2)),
            ("0.0", Some(0)),
            ("-0.0", Some(0)),
            ("1.5e1", Some(15)),
            ("100e-2", Some(1)),
            ("4294967296", Some(4_294_967_296)),
            ("9007199254740991.0", Some(9_007_199_254_740_991)),
            ("-1", None),
        ] {
            assert_eq!(JsonInteger::from_str(raw).unwrap().to_u64(), want, "{raw}");
        }
        assert!(JsonInteger::from_str("1").unwrap().is_positive());
        assert!(!JsonInteger::from_str("-1").unwrap().is_positive());
        for non_int in [
            "1.5",
            "1.00000000000000001",
            "0.99999999999999999",
            "1e-400",
            "100e-3",
        ] {
            assert!(JsonInteger::from_str(non_int).is_err(), "{non_int}");
        }
        let non_int_clock = GATED_SCENARIO_JSON.replace("5000", "0.99999999999999999");
        let clock_errs = validate_scenario(&parse_exact_json(&non_int_clock).unwrap());
        assert!(
            clock_errs
                .iter()
                .any(|e| e.path == "steps[3].input.advanceMs"),
            "got: {clock_errs:?}"
        );
    }

    #[test]
    fn f14_json_integer_caps_values_at_safe_ieee754_range() {
        assert_eq!(
            JsonInteger::from_str("9007199254740991").unwrap().to_u64(),
            Some(9_007_199_254_740_991)
        );
        assert_eq!(
            JsonInteger::from_str("9007199254740991.0")
                .unwrap()
                .to_u64(),
            Some(9_007_199_254_740_991)
        );
        assert!(JsonInteger::from_str("-9007199254740991").is_ok());
        for out_of_range in [
            "9007199254740992",
            "9007199254740992.0",
            "9007199254740993.0",
            "-9007199254740992",
            "1e25",
        ] {
            assert!(
                JsonInteger::from_str(out_of_range).is_err(),
                "{out_of_range} should be rejected"
            );
        }
        let over_clock = GATED_SCENARIO_JSON.replace("5000", "9007199254740992");
        let errs = validate_scenario(&parse_exact_json(&over_clock).unwrap());
        assert!(
            errs.iter().any(|e| e.path == "steps[3].input.advanceMs"),
            "got: {errs:?}"
        );
    }

    #[test]
    fn f5_schema_const_and_enum_use_exact_numeric_equality() {
        let schema = parse_exact_json(
            r#"{"type":"object","properties":{"v":{"type":"integer","const":1},"e":{"enum":[1,2]}},"required":["v"]}"#,
        )
        .unwrap();
        for ok in [
            r#"{"v":1,"e":1.0}"#,
            r#"{"v":1.0,"e":2e0}"#,
            r#"{"v":1e0}"#,
            r#"{"v":10e-1}"#,
        ] {
            let errs = validate_json_schema(&schema, &[], &parse_exact_json(ok).unwrap());
            assert!(errs.is_empty(), "{ok} failed: {errs:?}");
        }
        for bad in [
            r#"{"v":1.5}"#,
            r#"{"v":1.00000000000000001}"#,
            r#"{"v":0.99999999999999999}"#,
            r#"{"v":1,"e":1.00000000000000001}"#,
        ] {
            let errs = validate_json_schema(&schema, &[], &parse_exact_json(bad).unwrap());
            assert!(!errs.is_empty(), "{bad} unexpectedly passed");
        }
        let stdio_schema = parse_exact_json(STDIO_SCHEMA_JSON).unwrap();
        let fixtures = parse_exact_json(STDIO_FRAMES_JSON).unwrap();
        for case in fixtures.get("validFrames").unwrap().as_array().unwrap() {
            let name = case.get("name").unwrap().as_str().unwrap();
            let errs = validate_json_schema(&stdio_schema, &[], case.get("frame").unwrap());
            assert!(errs.is_empty(), "valid fixture {name} failed: {errs:?}");
        }
        for case in fixtures.get("invalidFrames").unwrap().as_array().unwrap() {
            let name = case.get("name").unwrap().as_str().unwrap();
            let errs = validate_json_schema(&stdio_schema, &[], case.get("frame").unwrap());
            assert!(!errs.is_empty(), "invalid fixture {name} passed");
        }
    }
}
