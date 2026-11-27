#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        SchemaName, TypeSchema, ValidatorRegistry, decode_type_schema, find_schema_ref_issues,
        parse_strict_json, validate_value,
    };

    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");

    #[test]
    fn runtime_data_vectors_and_ref_cycles_validate_cleanly() {
        let vectors = parse_strict_json(VECTORS_JSON).unwrap();
        let base_schemas = vectors["hashVectors"][0]["spec"]["schemas"]
            .as_object()
            .unwrap();
        let mut schemas: BTreeMap<SchemaName, TypeSchema> = BTreeMap::new();
        for (name, raw) in base_schemas {
            schemas.insert(
                SchemaName::new(name).unwrap(),
                decode_type_schema(raw).unwrap(),
            );
        }
        assert_eq!(find_schema_ref_issues(&schemas), vec![]);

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

        let mut cyclic: BTreeMap<SchemaName, TypeSchema> = BTreeMap::new();
        cyclic.insert(
            SchemaName::new("a-ref").unwrap(),
            decode_type_schema(&json!({ "kind": "ref", "schema": "b-ref" })).unwrap(),
        );
        cyclic.insert(
            SchemaName::new("b-ref").unwrap(),
            decode_type_schema(&json!({ "kind": "ref", "schema": "a-ref" })).unwrap(),
        );
        let cycle_errs = find_schema_ref_issues(&cyclic);
        assert_eq!(cycle_errs.len(), 2);
    }

    #[test]
    fn type_schema_wire_contract_enforces_non_empty_brand_and_denies_unknown_fields() {
        let arr = decode_type_schema(&json!({
            "kind": "array",
            "item": { "kind": "number", "brand": "Count", "integer": true },
            "nonEmpty": true
        }))
        .unwrap();
        let schemas = BTreeMap::new();
        let reg = ValidatorRegistry::new();
        assert_eq!(validate_value(&arr, &json!([]), &schemas, &reg).len(), 1);
        assert_eq!(validate_value(&arr, &json!([1]), &schemas, &reg), vec![]);

        let branded_bool =
            decode_type_schema(&json!({ "kind": "boolean", "brand": "Ready" })).unwrap();
        assert_eq!(
            validate_value(&branded_bool, &json!(true), &schemas, &reg),
            vec![]
        );

        assert!(
            decode_type_schema(
                &json!({ "kind": "array", "item": { "kind": "string" }, "minItems": 1 })
            )
            .is_err()
        );
        assert!(
            decode_type_schema(
                &json!({ "kind": "array", "item": { "kind": "string" }, "unique": true })
            )
            .is_err()
        );
        assert!(decode_type_schema(&json!({ "kind": "ref", "target": "x" })).is_err());
    }
}
