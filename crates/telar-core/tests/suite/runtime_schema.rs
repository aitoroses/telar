#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        ExactJson, JsonNumber, LiteralValue, SchemaName, StoredInstallationSpec, TypeSchema,
        TypeSchemaKind, ValidatorRegistry, parse_exact_json, parse_strict_json, validate_value,
    };

    const VECTORS_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-spec-vectors.json");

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

        let release_ref = TypeSchema::new(TypeSchemaKind::Ref(
            SchemaName::new("release-data").unwrap(),
        ));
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
        let (schemas, reg) = (BTreeMap::new(), ValidatorRegistry::new());
        let ok = |s: &TypeSchema, v: &str| validate_value(s, &ex(v), &schemas, &reg).is_empty();
        let num = |s| JsonNumber::parse(s).unwrap();
        let zero = TypeSchema::new(TypeSchemaKind::Literal(LiteralValue::Number(num("0.0"))));
        assert!(ok(&zero, "0") && ok(&zero, "-0.0") && !ok(&zero, "1e-17"));
        let one = TypeSchema::new(TypeSchemaKind::Literal(LiteralValue::Number(num("1"))));
        assert!(ok(&one, "10e-1") && !ok(&one, "1.0000000000000002"));
        let b_int = TypeSchema::new(TypeSchemaKind::Number {
            brand: None,
            integer: true,
            min: Some(num("1")),
            max: Some(num("9007199254740991")),
            exclusive_min: None,
            exclusive_max: None,
        });
        assert!(ok(&b_int, "10e-1") && ok(&b_int, "9007199254740991"));
        for bad in [
            "1.0000000000000002",
            "0.9999999999999999",
            "9007199254740992",
        ] {
            assert!(!ok(&b_int, bad), "{bad} should be rejected");
        }
        let b_flt = TypeSchema::new(TypeSchemaKind::Number {
            brand: None,
            integer: false,
            min: Some(num("1")),
            max: Some(num("1")),
            exclusive_min: None,
            exclusive_max: None,
        });
        assert!(!ok(&b_flt, "0.9999999999999999") && !ok(&b_flt, "1.0000000000000002"));
    }

    #[test]
    fn t5a_pr1_exclusive_numeric_bounds_enforced_strictly() {
        let schemas = BTreeMap::new();
        let reg = ValidatorRegistry::new();
        let num = |s| JsonNumber::parse(s).unwrap();
        let positive = TypeSchema::new(TypeSchemaKind::Number {
            integer: false,
            min: None,
            max: None,
            exclusive_min: Some(num("1")),
            exclusive_max: Some(num("10")),
            brand: None,
        });
        assert_eq!(validate_value(&positive, &ex("1"), &schemas, &reg).len(), 1);
        assert_eq!(
            validate_value(&positive, &ex("0.9999999999999999"), &schemas, &reg).len(),
            1
        );
        assert_eq!(
            validate_value(&positive, &ex("10"), &schemas, &reg).len(),
            1
        );
        assert_eq!(
            validate_value(&positive, &ex("10.000000000000002"), &schemas, &reg).len(),
            1
        );
        assert_eq!(
            validate_value(&positive, &ex("1.0000000000000002"), &schemas, &reg),
            vec![]
        );
        assert_eq!(
            validate_value(&positive, &ex("9.999999999999998"), &schemas, &reg),
            vec![]
        );
    }
}
