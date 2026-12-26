#[cfg(test)]
mod tests {
    use core::cmp::Ordering;
    use serde_json::{Value, json};
    use telar_core::protocol::{
        ExactJson, JsonInteger, JsonNumber, PatternMatcher, cmp_exact_json, parse_exact_json,
        parse_strict_json, validate_json_schema, validate_json_schema_with_patterns,
    };

    const SPEC_SCHEMA_JSON: &str =
        include_str!("../../../../docs/design/telar.spec.v1.schema.json");
    const GATED_SPEC_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-gated-check.spec.json");
    const STDIO_SCHEMA_JSON: &str =
        include_str!("../../../../docs/design/telar.stdio.v1.schema.json");
    const STDIO_FRAMES_JSON: &str =
        include_str!("../../../../docs/design/examples/t4a-stdio-frames.json");
    const VECTORS_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-spec-vectors.json");

    fn exact(value: &Value) -> ExactJson {
        parse_exact_json(&value.to_string()).unwrap()
    }

    #[test]
    fn published_schemas_validate_examples_and_catch_f5_b2_and_pattern() {
        let spec_schema = parse_exact_json(SPEC_SCHEMA_JSON).unwrap();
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
        let spec_schema = parse_exact_json(SPEC_SCHEMA_JSON).unwrap();
        let mut bad_lit = parse_strict_json(GATED_SPEC_JSON).unwrap();
        bad_lit["schemas"]["bad-lit"] = json!({ "kind": "literal", "value": null });
        let errs = validate_json_schema(&spec_schema, &[], &exact(&bad_lit));
        assert!(
            errs.iter().any(|e| e.path == "schemas.bad-lit.value"),
            "got: {errs:?}"
        );

        let s = parse_exact_json(r#"{"type":"object","required":["tag","item"],"properties":{"tag":{"$ref":"./t"},"item":{"oneOf":[{"type":"object","additionalProperties":false,"required":["mode","a"],"properties":{"mode":{"const":"a"},"a":{"type":"string"}}},{"type":"object","additionalProperties":false,"required":["mode","b"],"properties":{"mode":{"const":"b"},"b":{"type":"integer","minimum":0}}}]}}}"#).unwrap();
        let p: [(&str, PatternMatcher); 1] = [("^t-.+$", |v| v.starts_with("t-"))];
        let ext_doc = parse_exact_json(r#"{"type":"string","pattern":"^t-.+$"}"#).unwrap();
        let ext = [("./t", &ext_doc)];
        let b = exact(&json!({"tag":"x","item":{"mode":"b"}}));
        let e = validate_json_schema_with_patterns(&s, &ext, &p, &b);
        assert!(e.iter().any(|x| x.path == "tag") && e.iter().any(|x| x.path == "item.b"));
    }

    #[test]
    fn one_of_keeps_ambiguous_kinds_and_ignores_ref_siblings() {
        for (branch, value) in [
            (json!({"properties":{"kind":{"const":"x"}}}), json!({})),
            (
                json!({"properties":{"kind":{"const":1}}}),
                json!({"kind":1}),
            ),
            (
                json!({"properties":{"kind":{"const":"x"}}}),
                json!({"kind":"x"}),
            ),
            (
                json!({"$ref":"#/$defs/object","properties":{"kind":{"const":"y"}}}),
                json!({"kind":"x"}),
            ),
            (
                json!({"properties":{"kind":{"$ref":"#/$defs/text","const":"y"}}}),
                json!({"kind":"x"}),
            ),
        ] {
            let schema = exact(&json!({
                "$defs":{"object":{"type":"object"},"text":{"type":"string"}},
                "oneOf":[{},branch]
            }));
            let errors = validate_json_schema(&schema, &[], &exact(&value));
            assert_eq!(errors.len(), 1, "{branch} with {value}");
            assert_eq!(
                errors[0].message,
                "value matched multiple oneOf schema branches"
            );
        }
    }

    #[test]
    fn one_of_checks_payloads_even_when_kinds_match() {
        let schema = exact(&json!({"oneOf":[
            {"properties":{"kind":{"const":"other"}}},
            {"properties":{"kind":{"const":"x"},"payload":{"type":"string"}}},
            {"properties":{"kind":{"const":"x"},"payload":{"type":"integer"}}}
        ]}));
        let check = |payload: Value| {
            validate_json_schema(&schema, &[], &exact(&json!({"kind":"x","payload":payload})))
        };
        assert_eq!(check(json!(2)), vec![]);
        let errors = check(json!(false));
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].path, "payload");
    }

    fn int_from(raw: &str) -> Option<JsonInteger> {
        JsonInteger::from_number(&JsonNumber::parse(raw).unwrap())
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
            assert_eq!(int_from(raw).unwrap().to_u64(), want, "{raw}");
        }
        assert!(int_from("1").unwrap().is_positive());
        assert!(!int_from("-1").unwrap().is_positive());
        for non_int in [
            "1.5",
            "1.0000000000000002",
            "0.9999999999999999",
            "5e-324",
            "100e-3",
        ] {
            assert!(int_from(non_int).is_none(), "{non_int}");
        }
        for non_canon in ["1.00000000000000001", "0.99999999999999999", "1e-400"] {
            assert!(JsonNumber::parse(non_canon).is_err(), "{non_canon}");
        }
    }

    #[test]
    fn f14_json_integer_caps_values_at_safe_ieee754_range() {
        assert_eq!(
            int_from("9007199254740991").unwrap().to_u64(),
            Some(9_007_199_254_740_991)
        );
        assert_eq!(
            int_from("9007199254740991.0").unwrap().to_u64(),
            Some(9_007_199_254_740_991)
        );
        assert!(int_from("-9007199254740991").is_some());
        for out_of_range in [
            "9007199254740992",
            "9007199254740992.0",
            "-9007199254740992",
            "1e25",
        ] {
            assert!(
                int_from(out_of_range).is_none(),
                "{out_of_range} should be rejected"
            );
        }
        assert!(JsonNumber::parse("9007199254740993.0").is_err());
        let tiny_schema = parse_exact_json(r#"{"type":"number","minimum":1e-10}"#).unwrap();
        let tiny_admitted = parse_exact_json("5e-324").unwrap();
        assert_eq!(
            validate_json_schema(&tiny_schema, &[], &tiny_admitted).len(),
            1
        );
        assert!(parse_exact_json("1e-10000").is_err());
        assert!(parse_exact_json("0.0001e-170141183460469231731687303715884105727").is_err());
    }

    #[test]
    fn n4_exact_reader_refuses_out_of_range_exponents_at_field_path() {
        let rev_a = "1e-1000000000000000000000000000000000000000";
        let rev_b = "1e-1000000000000000000000000000000000000001";
        for bad in [
            rev_a,
            rev_b,
            "1e-10001",
            "0.1e-10000",
            "1e10001",
            "1e-10000",
        ] {
            let doc = format!(r#"{{"steps":[{{"input":{{"args":{{"n":{bad}}}}}}}]}}"#);
            let err = parse_exact_json(&doc).unwrap_err();
            assert_eq!(err.path(), "steps[0].input.args.n", "bad={bad} err={err}");
            assert!(JsonNumber::parse(bad).is_err(), "bad={bad}");
        }
        let tiny = parse_exact_json("1e-320").unwrap();
        let tenth = parse_exact_json("0.1").unwrap();
        let huge = parse_exact_json("1e308").unwrap();
        assert_eq!(cmp_exact_json(&tiny, &tenth), Ordering::Less);
        assert_eq!(cmp_exact_json(&tenth, &huge), Ordering::Less);
        assert_eq!(cmp_exact_json(&tiny, &huge), Ordering::Less);
        assert_eq!(
            cmp_exact_json(&tiny, &parse_exact_json("10e-321").unwrap()),
            Ordering::Equal
        );
        assert_eq!(
            cmp_exact_json(&tenth, &parse_exact_json("1e-1").unwrap()),
            Ordering::Equal
        );
        assert_eq!(
            cmp_exact_json(&huge, &parse_exact_json("0.1e309").unwrap()),
            Ordering::Equal
        );
        assert_eq!(
            cmp_exact_json(
                &parse_exact_json("5e-324").unwrap(),
                &parse_exact_json("50e-325").unwrap()
            ),
            Ordering::Equal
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
            r#"{"v":1.0000000000000002}"#,
            r#"{"v":0.9999999999999999}"#,
            r#"{"v":1,"e":1.0000000000000002}"#,
        ] {
            let errs = validate_json_schema(&schema, &[], &parse_exact_json(bad).unwrap());
            assert!(!errs.is_empty(), "{bad} unexpectedly passed");
        }
        assert_eq!(
            parse_exact_json(r#"{"v":1.00000000000000001}"#)
                .unwrap_err()
                .path(),
            "v"
        );
        assert_eq!(
            parse_exact_json(r#"{"v":1,"e":1.00000000000000001}"#)
                .unwrap_err()
                .path(),
            "e"
        );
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
