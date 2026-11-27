#[cfg(test)]
mod tests {
    use serde_json::Value;
    use telar_core::protocol::{canonicalize_json, parse_strict_json, sha256_hex};

    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");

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
        ] {
            assert!(parse_strict_json(bad).is_err(), "expected error for {bad}");
        }
    }
}
