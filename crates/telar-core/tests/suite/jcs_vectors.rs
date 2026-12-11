#[cfg(test)]
mod tests {
    use serde_json::Value;
    use telar_core::protocol::{
        JsonInteger, JsonNumber, StrictJsonError, canonicalize_exact, canonicalize_json,
        parse_exact_json, parse_strict_json, sha256_hex,
    };

    const VECTORS_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-spec-vectors.json");

    #[test]
    fn jcs_byte_vectors_and_utf16_key_order_match_rfc_8785() {
        let doc: Value = parse_strict_json(VECTORS_JSON).unwrap();
        let vectors = doc["jcsByteVectors"].as_array().unwrap();
        assert_eq!(vectors.len(), 3);
        for vec_entry in vectors {
            let expected = vec_entry["expectedCanonical"].as_str().unwrap();
            let input_val = vec_entry
                .get("rawJson")
                .and_then(Value::as_str)
                .map_or_else(
                    || vec_entry["input"].clone(),
                    |raw_json| parse_strict_json(raw_json).unwrap(),
                );
            assert_eq!(canonicalize_json(&input_val).unwrap(), expected);
        }

        let ordered = parse_strict_json(r#"{"\uE000":1,"\uD83D\uDE00":2}"#).unwrap();
        assert_eq!(
            canonicalize_json(&ordered).unwrap(),
            "{\"😀\":2,\"\u{E000}\":1}"
        );
        assert_eq!(
            sha256_hex("hello"),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn strict_json_rejects_duplicate_keys_and_lone_surrogates() {
        for bad in [
            r#"{"a":1,"a":2}"#,
            r#"{"nested":{"x":1,"x":2}}"#,
            r#"{"a":1,"\u0061":2}"#,
            r#"{"s":"\uD800"}"#,
            r#"{"s":"\uDC00"}"#,
            r#"{"s":"\uDC00\uD800"}"#,
            r#"{"n":1e400}"#,
            r#"{"n":01}"#,
        ] {
            assert!(parse_strict_json(bad).is_err(), "expected error for {bad}");
        }
        let exact =
            parse_exact_json(r#"{"a":1.0000000000000002,"b":0.9999999999999999,"c":5000.0}"#)
                .unwrap();
        assert_eq!(
            exact.get("a").unwrap().as_number().unwrap().as_str(),
            "1.0000000000000002"
        );
        assert_eq!(
            exact.get("b").unwrap().as_number().unwrap().as_str(),
            "0.9999999999999999"
        );
        assert_eq!(
            exact.get("c").unwrap().as_number().unwrap().as_str(),
            "5000.0"
        );
    }

    #[test]
    fn runtime_exact_json_enforces_canonical_number_roundtrip_with_path() {
        for raw in ["1e-324", "0.30000000000000001", "1e400"] {
            let doc = format!(r#"{{"payload":{{"operation":{{"maxUsd":{raw}}}}}}}"#);
            let err = parse_exact_json(&doc).unwrap_err();
            assert_eq!(
                err.path(),
                "payload.operation.maxUsd",
                "raw={raw} err={err}"
            );
            assert!(
                err.to_string().contains("payload.operation.maxUsd"),
                "raw={raw} err={err}"
            );
            assert!(JsonNumber::parse(raw).is_err(), "raw={raw}");
        }
        for raw in ["1e-324", "0.30000000000000001"] {
            let err = parse_exact_json(&format!(r#"{{"n":{raw}}}"#)).unwrap_err();
            assert!(
                matches!(err, StrictJsonError::NonCanonicalNumber { ref path, .. } if path == "n"),
                "expected NonCanonicalNumber at n for {raw}, got {err:?}"
            );
        }
        for ok in ["0.1", "5000.0", "5e-324"] {
            let parsed = parse_exact_json(&format!(r#"{{"n":{ok}}}"#)).unwrap();
            assert_eq!(parsed.get("n").unwrap().as_number().unwrap().as_str(), ok);
        }
    }

    #[test]
    fn json_number_constructors_preserve_canonical_roundtrip_invariant() {
        assert_eq!(
            JsonNumber::from_u64(9_007_199_254_740_993),
            Err(StrictJsonError::NonCanonicalNumber {
                path: String::new(),
                raw: String::from("9007199254740993"),
            })
        );
        for ok in [0_u64, 42, 9_007_199_254_740_991, 9_007_199_254_740_992] {
            let num = JsonNumber::from_u64(ok).unwrap();
            assert_eq!(num.as_str(), ok.to_string());
            assert_eq!(JsonNumber::parse(num.as_str()).unwrap(), num);
        }
        for raw_int in [
            JsonInteger::MIN,
            -42,
            0,
            1,
            42,
            i64::try_from(JsonInteger::MAX).unwrap(),
        ] {
            let int = JsonInteger::from_i64(raw_int).unwrap();
            let num = JsonNumber::from_json_integer(int);
            assert_eq!(JsonNumber::from(int), num);
            assert_eq!(JsonNumber::parse(&raw_int.to_string()).unwrap(), num);
        }
    }

    #[test]
    fn canonicalize_exact_matches_canonicalize_json_for_fast_and_fallback_inputs() {
        for raw in [
            r#"{"z":1,"a":0,"m":-42,"arr":[true,false,null,"plain","esc\n\t\"\\\u0007"]}"#,
            r#"{"\uE000":1,"\uD83D\uDE00":2}"#,
            r#"{"f":5000.0,"neg":-0,"small":0.1,"big":9007199254740991}"#,
            r#"{"nested":{"b":[1,2,3],"a":{"k":"v"}}}"#,
        ] {
            let exact = parse_exact_json(raw).unwrap();
            assert_eq!(
                canonicalize_exact(&exact).unwrap(),
                canonicalize_json(&exact.to_value()).unwrap(),
                "mismatch for {raw}"
            );
        }
    }
}
