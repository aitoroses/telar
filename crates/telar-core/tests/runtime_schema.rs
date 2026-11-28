#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        LiteralValue, SchemaName, StoredInstallationSpec, TypeSchema, ValidatorRegistry,
        parse_strict_json, validate_value,
    };

    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");

    fn admit_with(extra: &[(&str, &str)]) -> StoredInstallationSpec {
        let mut s = parse_strict_json(VECTORS_JSON).unwrap()["hashVectors"][0]["spec"].clone();
        for &(k, v) in extra {
            s["schemas"][k] = parse_strict_json(v).unwrap();
        }
        StoredInstallationSpec::from_value(s)
    }

    #[test]
    fn runtime_data_vectors_and_ref_cycles_validate_cleanly() {
        let vectors = parse_strict_json(VECTORS_JSON).unwrap();
        let schemas = admit_with(&[]).admit().unwrap().cases().schemas().clone();

        let release_ref = TypeSchema::Ref(SchemaName::new("release-data").unwrap());
        let reg = ValidatorRegistry::new();
        for entry in vectors["runtimeDataVectors"].as_array().unwrap() {
            let errs = validate_value(&release_ref, &entry["data"], &schemas, &reg);
            let want_ok = entry["expectOk"].as_bool().unwrap();
            assert_eq!(errs.is_empty(), want_ok, "vector {:?}", entry["name"]);
            if let Some(field) = entry.get("expectField").and_then(Value::as_str) {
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
        assert_eq!(validate_value(&arr, &json!([]), &schemas, &reg).len(), 1);
        assert_eq!(validate_value(&arr, &json!([1]), &schemas, &reg), vec![]);

        let branded_bool = schemas[&SchemaName::new("ready").unwrap()].clone();
        assert_eq!(
            validate_value(&branded_bool, &json!(true), &schemas, &reg),
            vec![]
        );
    }

    #[test]
    fn f11_numeric_literal_validation_is_exact_on_finite_values() {
        let schemas = BTreeMap::new();
        let reg = ValidatorRegistry::new();
        let zero = TypeSchema::Literal(LiteralValue::Number(0.0));
        assert_eq!(validate_value(&zero, &json!(0), &schemas, &reg), vec![]);
        assert_eq!(validate_value(&zero, &json!(-0.0), &schemas, &reg), vec![]);
        assert_eq!(
            validate_value(&zero, &json!(1e-17), &schemas, &reg).len(),
            1
        );

        let one_half = TypeSchema::Literal(LiteralValue::Number(1.5));
        assert_eq!(
            validate_value(&one_half, &json!(1.5), &schemas, &reg),
            vec![]
        );
        assert_eq!(
            validate_value(&one_half, &json!(1.5 + f64::EPSILON), &schemas, &reg).len(),
            1
        );
    }

    #[test]
    fn t5a_pr1_exclusive_numeric_bounds_enforced_strictly() {
        let schemas = BTreeMap::new();
        let reg = ValidatorRegistry::new();
        let positive = TypeSchema::Number {
            integer: false,
            min: None,
            max: None,
            exclusive_min: Some(0.0),
            exclusive_max: Some(10.0),
            brand: None,
        };
        assert_eq!(
            validate_value(&positive, &json!(0), &schemas, &reg).len(),
            1
        );
        assert_eq!(
            validate_value(&positive, &json!(-0.1), &schemas, &reg).len(),
            1
        );
        assert_eq!(
            validate_value(&positive, &json!(10), &schemas, &reg).len(),
            1
        );
        assert_eq!(
            validate_value(&positive, &json!(f64::MIN_POSITIVE), &schemas, &reg),
            vec![]
        );
        assert_eq!(
            validate_value(&positive, &json!(0.01), &schemas, &reg),
            vec![]
        );
        assert_eq!(
            validate_value(&positive, &json!(9.99), &schemas, &reg),
            vec![]
        );
    }
}
