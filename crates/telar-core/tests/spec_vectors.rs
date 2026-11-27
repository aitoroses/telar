#[cfg(test)]
mod tests {
    use serde_json::Value;
    use telar_core::protocol::{CasesSpec, StoredInstallationSpec, parse_strict_json};

    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");

    #[test]
    fn all_published_hash_vectors_match_and_cases_roundtrip() {
        let doc: Value = parse_strict_json(VECTORS_JSON).unwrap();
        let vectors = doc["hashVectors"].as_array().unwrap();
        assert_eq!(vectors.len(), 7);
        for entry in vectors {
            let name = entry["name"].as_str().unwrap();
            let expected = &entry["expected"];
            let installed = StoredInstallationSpec::from_value(entry["spec"].clone())
                .admit()
                .unwrap_or_else(|e| panic!("vector {name} failed admission: {e:?}"));
            assert_eq!(
                installed.version().cases_hash().as_str(),
                expected["casesHash"].as_str().unwrap(),
                "casesHash mismatch on {name}"
            );
            assert_eq!(
                installed.version().roster_hash().as_str(),
                expected["rosterHash"].as_str().unwrap(),
                "rosterHash mismatch on {name}"
            );
            assert_eq!(
                installed.version().spec_hash().as_str(),
                expected["specHash"].as_str().unwrap(),
                "specHash mismatch on {name}"
            );
            let roundtrip =
                CasesSpec::from_canonical_json(installed.cases().canonical_cases_json()).unwrap();
            assert_eq!(roundtrip.cases_hash(), installed.cases().cases_hash());
        }
    }

    #[test]
    fn rejected_admission_vector_reports_exact_field_path_without_spurious_roster_errors() {
        let doc: Value = parse_strict_json(VECTORS_JSON).unwrap();
        let rejected = &doc["rejectedAdmissionVectors"][0];
        let errs = StoredInstallationSpec::from_value(rejected["spec"].clone())
            .admit()
            .unwrap_err();
        let expected_field = rejected["expectInvalidField"].as_str().unwrap();
        assert!(
            errs.iter().any(|e| e.path == expected_field),
            "got {errs:?}"
        );
        assert!(
            !errs.iter().any(|e| e.path.starts_with("roster.")),
            "spurious roster diagnostic: {errs:?}"
        );
    }
}
