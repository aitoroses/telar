#[cfg(test)]
mod tests {
    use core::str::FromStr;
    use serde_json::{Value, json};
    use telar_core::protocol::{
        ExactJson, JsonInteger, PatternMatcher, parse_exact_json, parse_strict_json,
        validate_json_schema, validate_json_schema_with_patterns,
    };

    const SPEC_SCHEMA_JSON: &str = include_str!("../../../docs/design/telar.spec.v1.schema.json");
    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");

    fn exact(value: &Value) -> ExactJson {
        parse_exact_json(&value.to_string()).unwrap()
    }

    #[test]
    fn published_schemas_validate_examples_and_catch_f5_b2_and_pattern() {
        let spec_schema = parse_strict_json(SPEC_SCHEMA_JSON).unwrap();
        let gated_spec = parse_exact_json(GATED_SPEC_JSON).unwrap();
        assert_eq!(validate_json_schema(&spec_schema, &[], &gated_spec), vec![]);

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
    }

    #[test]
    fn array_valued_type_and_const_branch_scoring_and_integer_conversion() {
        let spec_schema = parse_strict_json(SPEC_SCHEMA_JSON).unwrap();
        let mut bad_lit = parse_strict_json(GATED_SPEC_JSON).unwrap();
        bad_lit["schemas"]["bad-lit"] = json!({ "kind": "literal", "value": null });
        let errs = validate_json_schema(&spec_schema, &[], &exact(&bad_lit));
        assert!(
            errs.iter().any(|e| e.path == "schemas.bad-lit.value"),
            "got: {errs:?}"
        );

        let s = parse_strict_json(r#"{"type":"object","required":["tag","item"],"properties":{"tag":{"$ref":"./t"},"item":{"oneOf":[{"type":"object","additionalProperties":false,"required":["mode","a"],"properties":{"mode":{"const":"a"},"a":{"type":"string"}}},{"type":"object","additionalProperties":false,"required":["mode","b"],"properties":{"mode":{"const":"b"},"b":{"type":"integer","minimum":0}}}]}}}"#).unwrap();
        let p: [(&str, PatternMatcher); 1] = [("^t-.+$", |v| v.starts_with("t-"))];
        let ext = [("./t", &json!({ "type": "string", "pattern": "^t-.+$" }))];
        let b = exact(&json!({"tag":"x","item":{"mode":"b"}}));
        let e = validate_json_schema_with_patterns(&s, &ext, &p, &b);
        assert!(e.iter().any(|x| x.path == "tag") && e.iter().any(|x| x.path == "item.b"));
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
    }
}
