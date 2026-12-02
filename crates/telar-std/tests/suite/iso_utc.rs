#[cfg(test)]
mod tests {
    use serde_json::json;
    use telar_core::protocol::{
        ExactJson, JsonPointer, ProblemCode, SchemaName, StoredInstallationSpec, ValidatorId,
        ValidatorRegistry, ValueValidator, check_value_problems, parse_exact_json,
    };
    use telar_std::iso_utc::{ISO_UTC_VALIDATOR_ID, IsoUtcValidator};

    #[test]
    fn iso_utc_accepts_valid_utc_timestamps() {
        let mut reg = ValidatorRegistry::new();
        telar_std::register_validators(&mut reg);
        let validator = reg.get(ISO_UTC_VALIDATOR_ID).unwrap();
        let at = JsonPointer::root().child("after");
        let valid = [
            "2026-12-02T14:00:00Z",
            "2026-12-02T14:00:00.1Z",
            "2026-12-02T14:00:00.123Z",
            "2026-12-02T14:00:00.123456789Z",
            "2024-02-29T23:59:59Z",
            "2000-02-29T00:00:00Z",
            "1970-01-01T00:00:00Z",
        ];
        for raw in valid {
            let problems = validator.check(&ExactJson::String(raw.to_owned()), &at);
            assert!(problems.is_empty(), "valid timestamp {raw:?}: {problems:?}");
        }
    }

    #[test]
    fn iso_utc_rejects_invalid_timestamps_with_validator_code() {
        let validator = IsoUtcValidator;
        let at = JsonPointer::root().child("after");
        let expected_code = ProblemCode::Validator(ValidatorId::new(ISO_UTC_VALIDATOR_ID).unwrap());
        let invalid = [
            "",
            "now",
            "2026-12-02 14:00:00Z",
            "2026-12-02T14:00:00",
            "2026-12-02T14:00:00+02:00",
            "2026-12-02T14:00:00+00:00",
            "2026-12-02T14:00:00-00:00",
            "2026-12-02T14:00:00z",
            "2026-12-02t14:00:00Z",
            "2026-02-30T00:00:00Z",
            "2025-02-29T00:00:00Z",
            "1900-02-29T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-00-01T00:00:00Z",
            "2026-01-00T00:00:00Z",
            "2026-12-02T24:00:00Z",
            "2026-12-02T14:60:00Z",
            "2026-12-02T14:00:60Z",
            "2026-12-02T14:00:00.Z",
            "2026-12-02T14:00:00.1234567890Z",
            " 2026-12-02T14:00:00Z",
            "2026-12-02T14:00:00Z ",
        ];
        for raw in invalid {
            let problems = validator.check(&ExactJson::String(raw.to_owned()), &at);
            assert_eq!(problems.len(), 1, "invalid timestamp {raw:?}");
            let first = &problems[0];
            assert_eq!(first.path.as_str(), "/after");
            assert_eq!(first.code, expected_code, "code for {raw:?}");
            assert_eq!(first.code.to_string(), "validator:telar.std/iso-utc/1");
            assert!(first.message.as_str().contains("UTC ISO-8601"));
            assert!(first.fix.as_str().contains("2026-12-02T14:00:00Z"));
        }
    }

    #[test]
    fn iso_utc_rejects_non_string_values() {
        let validator = IsoUtcValidator;
        let at = JsonPointer::root().child("after");
        for raw in ["null", "true", "42", "[]", "{}"] {
            let val = parse_exact_json(raw).unwrap();
            let problems = validator.check(&val, &at);
            assert_eq!(problems.len(), 1, "non-string {raw}");
            assert_eq!(problems[0].path.as_str(), "/after");
            assert_eq!(problems[0].code, ProblemCode::WrongType);
        }
    }

    #[test]
    fn iso_utc_validates_through_core_schema_seam() {
        let spec_json = json!({
            "format": "telar.spec/1",
            "name": "iso-utc-test",
            "schemas": {
                "d": {
                    "kind": "struct",
                    "fields": {
                        "after": {
                            "schema": {
                                "kind": "string",
                                "validator": ISO_UTC_VALIDATOR_ID
                            }
                        }
                    }
                }
            },
            "classes": { "ops": { "authorizedRoles": ["owner"], "requires": [], "admitsImpossible": false } },
            "roles": { "owner": { "view": "all" } },
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "p",
            "protocols": { "p": { "states": ["open", "done"], "start": "open", "final": ["done"], "data": "d", "children": [], "steps": [{ "name": "go", "from": "open", "to": "done", "needs": [], "then": [] }] } },
            "roster": { "seating": {}, "caps": {}, "grants": {} }
        });
        let spec = StoredInstallationSpec::from_json_str(&spec_json.to_string())
            .unwrap()
            .admit()
            .unwrap();
        let schemas = spec.cases().schemas();
        let schema = schemas.get(&SchemaName::new("d").unwrap()).unwrap();
        let mut reg = ValidatorRegistry::new();
        telar_std::register_validators(&mut reg);

        let ok = parse_exact_json(r#"{"after":"2026-12-02T14:00:00.123Z"}"#).unwrap();
        assert_eq!(
            check_value_problems(schema, &ok, schemas, &reg, None),
            vec![]
        );

        let bad = parse_exact_json(r#"{"after":"2026-02-30T00:00:00Z"}"#).unwrap();
        let problems = check_value_problems(schema, &bad, schemas, &reg, None);
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].path.as_str(), "/after");
        assert_eq!(
            problems[0].code.to_string(),
            "validator:telar.std/iso-utc/1"
        );
    }
}
