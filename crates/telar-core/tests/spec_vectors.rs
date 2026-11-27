#[cfg(test)]
mod tests {
    use serde_json::Value;
    use telar_core::protocol::{
        CasesSpec, DataMap, InstallationSpec, ProtocolName, RoleName, SpecProblemKind,
        StoredInstallationSpec, ValidatorRegistry, canonicalize_json, parse_strict_json,
        validate_data_map,
    };
    use telar_core::seat::ViewKind;

    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");

    fn load_vectors() -> Value {
        parse_strict_json(VECTORS_JSON).unwrap()
    }

    #[test]
    fn jcs_byte_vectors_match_rfc_8785() {
        let root = load_vectors();
        let vectors = root["jcsByteVectors"].as_array().unwrap();
        assert_eq!(vectors.len(), 3);
        for vec_entry in vectors {
            let name = vec_entry["name"].as_str().unwrap();
            let expected = vec_entry["expectedCanonical"].as_str().unwrap();
            let value = vec_entry
                .get("rawJson")
                .and_then(Value::as_str)
                .map_or_else(
                    || vec_entry["input"].clone(),
                    |raw| parse_strict_json(raw).unwrap(),
                );
            let actual = canonicalize_json(&value).unwrap();
            assert_eq!(actual, expected, "mismatch on vector {name}");
        }
    }

    #[test]
    fn jcs_orders_keys_by_utf16_code_units_not_unicode_code_points() {
        let raw = r#"{"\uE000":"bmp-pua","😀":"supplementary"}"#;
        let value = parse_strict_json(raw).unwrap();
        let canonical = canonicalize_json(&value).unwrap();
        assert_eq!(
            canonical,
            "{\"😀\":\"supplementary\",\"\u{E000}\":\"bmp-pua\"}"
        );
    }

    #[test]
    fn raw_admission_rejects_duplicate_object_keys_and_lone_surrogates() {
        let dup_top = r#"{"a":1,"a":2}"#;
        assert!(parse_strict_json(dup_top).is_err());

        let dup_nested = r#"{"outer":{"k":"one","k":"two"}}"#;
        assert!(parse_strict_json(dup_nested).is_err());

        let lone_high = r#"{"text":"\uD800"}"#;
        assert!(parse_strict_json(lone_high).is_err());

        let lone_low = r#"{"text":"\uDFFF"}"#;
        assert!(parse_strict_json(lone_low).is_err());

        assert!(InstallationSpec::from_json(dup_top).is_err());
        assert!(InstallationSpec::from_json(lone_high).is_err());
    }

    #[test]
    fn all_published_hash_vectors_match_and_cases_roundtrip() {
        let root = load_vectors();
        let vectors = root["hashVectors"].as_array().unwrap();
        assert_eq!(vectors.len(), 7);
        for vec_entry in vectors {
            let name = vec_entry["name"].as_str().unwrap();
            let spec_val = vec_entry["spec"].clone();
            let admitted = StoredInstallationSpec::from_value(spec_val)
                .admit()
                .unwrap_or_else(|e| panic!("vector {name} failed admission: {e:?}"));
            let expected = &vec_entry["expected"];
            assert_eq!(
                admitted.version().cases().as_str(),
                expected["casesHash"].as_str().unwrap(),
                "casesHash mismatch on {name}"
            );
            assert_eq!(
                admitted.version().roster().as_str(),
                expected["rosterHash"].as_str().unwrap(),
                "rosterHash mismatch on {name}"
            );
            assert_eq!(
                admitted.version().spec().as_str(),
                expected["specHash"].as_str().unwrap(),
                "specHash mismatch on {name}"
            );

            let re_admitted =
                CasesSpec::from_canonical_json(admitted.cases().canonical_cases_json()).unwrap();
            assert_eq!(re_admitted.cases_hash(), admitted.version().cases());

            if name == "action-with-revert-and-role-views" {
                let release = ProtocolName::new("release").unwrap();
                let reviewer = RoleName::new("reviewer").unwrap();
                let proto = admitted.cases().protocols().get(&release).unwrap();
                let effective = proto
                    .effective_view(&reviewer, admitted.cases().roles())
                    .unwrap();
                assert_eq!(effective.kind(), ViewKind::Blind);
            }
        }
    }

    #[test]
    fn rejected_admission_vectors_fail_with_expected_field_path() {
        let root = load_vectors();
        let rejected = root["rejectedAdmissionVectors"].as_array().unwrap();
        assert_eq!(rejected.len(), 1);
        for vec_entry in rejected {
            let expected_field = vec_entry["expectInvalidField"].as_str().unwrap();
            let problems = StoredInstallationSpec::from_value(vec_entry["spec"].clone())
                .admit()
                .unwrap_err();
            assert!(
                problems.iter().any(|p| p.path == expected_field),
                "expected problem at {expected_field}, got {problems:?}"
            );
        }
    }

    #[test]
    fn runtime_data_vectors_validate_against_admitted_schema() {
        let root = load_vectors();
        let base_spec = StoredInstallationSpec::from_value(root["hashVectors"][0]["spec"].clone())
            .admit()
            .unwrap();
        let registry = ValidatorRegistry::new();
        let data_vectors = root["runtimeDataVectors"].as_array().unwrap();
        assert_eq!(data_vectors.len(), 4);
        for vec_entry in data_vectors {
            let name = vec_entry["name"].as_str().unwrap();
            let proto_name = ProtocolName::new(vec_entry["protocol"].as_str().unwrap()).unwrap();
            let proto = base_spec.cases().protocols().get(&proto_name).unwrap();
            let map: DataMap = vec_entry["data"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let result = validate_data_map(
                &proto.data_schema,
                &map,
                base_spec.cases().schemas(),
                &registry,
            );
            if vec_entry["expectOk"].as_bool().unwrap() {
                assert!(result.is_ok(), "vector {name} should pass: {result:?}");
            } else {
                let err = result.unwrap_err();
                assert_eq!(
                    err.field(),
                    vec_entry["expectField"].as_str().unwrap(),
                    "vector {name} wrong field"
                );
            }
        }
    }

    #[test]
    fn unbounded_cycle_is_rejected_while_bounded_cycle_is_admitted() {
        let root = load_vectors();
        let mut unbounded = root["hashVectors"][2]["spec"].clone();
        unbounded["protocols"]["release"]["steps"][2]
            .as_object_mut()
            .unwrap()
            .remove("bound");
        let problems = StoredInstallationSpec::from_value(unbounded)
            .admit()
            .unwrap_err();
        assert!(
            problems
                .iter()
                .any(|p| p.kind == SpecProblemKind::UnboundedCycle),
            "expected UnboundedCycle, got {problems:?}"
        );

        let bounded =
            StoredInstallationSpec::from_value(root["hashVectors"][2]["spec"].clone()).admit();
        assert!(
            bounded.is_ok(),
            "bounded cycle must be admitted: {bounded:?}"
        );
    }
}
