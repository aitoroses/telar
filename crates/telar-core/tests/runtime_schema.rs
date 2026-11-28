#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        ExactJson, JsonNumber, LiteralValue, SchemaName, StoredInstallationSpec, TypeSchema,
        ValidatorRegistry, parse_exact_json, parse_strict_json, validate_value,
    };

    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");

    fn admit_with(extra: &[(&str, &str)]) -> StoredInstallationSpec {
        let mut s = parse_strict_json(VECTORS_JSON).unwrap()["hashVectors"][0]["spec"].clone();
        for &(k, v) in extra {
            s["schemas"][k] = parse_strict_json(v).unwrap();
        }
        StoredInstallationSpec::from_json_str(&s.to_string()).unwrap()
    }

    fn ex(raw: &str) -> ExactJson {
        parse_exact_json(raw).unwrap()
    }

    #[test]
    fn runtime_data_vectors_and_ref_cycles_validate_cleanly() {
        let vectors = parse_exact_json(VECTORS_JSON).unwrap();
        let schemas = admit_with(&[]).admit().unwrap().cases().schemas().clone();

        let release_ref = TypeSchema::Ref(SchemaName::new("release-data").unwrap());
        let reg = ValidatorRegistry::new();
        for entry in vectors
            .get("runtimeDataVectors")
            .unwrap()
            .as_array()
            .unwrap()
        {
            let errs = validate_value(&release_ref, entry.get("data").unwrap(), &schemas, &reg);
            let want_ok = entry.get("expectOk").unwrap().as_bool().unwrap();
            assert_eq!(errs.is_empty(), want_ok, "vector {:?}", entry.get("name"));
            if let Some(field) = entry.get("expectField").and_then(ExactJson::as_str) {
                assert!(
                    errs.iter().any(|e| e.path == field),
                    "expected field {field}, got {errs:?}"
                );
            }
        }

        let a = ("a-ref", r#"{"kind":"ref","schema":"b-ref"}"#);
        let b = ("b-ref", r#"{"kind":"ref","schema":"a-ref"}"#);
        assert_eq!(admit_with(&[a, b]).admit().unwrap_err().len(), 2);
    }

    #[test]
    fn type_schema_wire_contract_enforces_non_empty_brand_and_denies_unknown_fields() {
        let a = r#"{"kind":"array","item":{"kind":"number","brand":"Count","integer":true},"nonEmpty":true}"#;
        let r = ("ready", r#"{"kind":"boolean","brand":"Ready"}"#);
        let inst = admit_with(&[("arr", a), r]).admit().unwrap();
        let schemas = inst.cases().schemas().clone();
        let arr = schemas[&SchemaName::new("arr").unwrap()].clone();
        let reg = ValidatorRegistry::new();
        assert_eq!(validate_value(&arr, &ex("[]"), &schemas, &reg).len(), 1);
        assert_eq!(validate_value(&arr, &ex("[1]"), &schemas, &reg), vec![]);

        let branded_bool = schemas[&SchemaName::new("ready").unwrap()].clone();
        assert_eq!(
            validate_value(&branded_bool, &ex("true"), &schemas, &reg),
            vec![]
        );
    }

    #[test]
    fn f11_b1_n4_exact_integer_bound_and_literal_validation() {
        let schemas = BTreeMap::new();
        let reg = ValidatorRegistry::new();
        let zero = TypeSchema::Literal(LiteralValue::Number(JsonNumber::parse("0.0").unwrap()));
        assert_eq!(validate_value(&zero, &ex("0"), &schemas, &reg), vec![]);
        assert_eq!(validate_value(&zero, &ex("-0.0"), &schemas, &reg), vec![]);
        assert_eq!(validate_value(&zero, &ex("1e-17"), &schemas, &reg).len(), 1);

        let one = TypeSchema::Literal(LiteralValue::Number(JsonNumber::parse("1").unwrap()));
        assert_eq!(validate_value(&one, &ex("10e-1"), &schemas, &reg), vec![]);
        assert_eq!(
            validate_value(&one, &ex("1.00000000000000001"), &schemas, &reg).len(),
            1
        );

        let bounded_int = TypeSchema::Number {
            brand: None,
            integer: true,
            min: Some(JsonNumber::parse("1").unwrap()),
            max: Some(JsonNumber::parse("9007199254740991").unwrap()),
        };
        assert_eq!(
            validate_value(&bounded_int, &ex("10e-1"), &schemas, &reg),
            vec![]
        );
        assert_eq!(
            validate_value(&bounded_int, &ex("9007199254740991"), &schemas, &reg),
            vec![]
        );
        for bad in [
            "1.00000000000000001",
            "0.99999999999999999",
            "9007199254740992",
        ] {
            assert!(
                !validate_value(&bounded_int, &ex(bad), &schemas, &reg).is_empty(),
                "{bad} should be rejected"
            );
        }

        let bounded_float = TypeSchema::Number {
            brand: None,
            integer: false,
            min: Some(JsonNumber::parse("1").unwrap()),
            max: Some(JsonNumber::parse("1").unwrap()),
        };
        assert_eq!(
            validate_value(&bounded_float, &ex("0.99999999999999999"), &schemas, &reg).len(),
            1
        );
        assert_eq!(
            validate_value(&bounded_float, &ex("1.00000000000000001"), &schemas, &reg).len(),
            1
        );
    }
}
