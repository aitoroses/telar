#[cfg(test)]
mod tests {
    use telar_core::protocol::{
        ExactJson, JsonPointer, ProblemCode, ValidatorId, ValidatorRegistry, ValueValidator,
        parse_exact_json,
    };
    use telar_std::prose::{PROSE_VALIDATOR_ID, ProseValidator};

    const PROSE_PARITY_JSON: &str =
        include_str!("../../../../docs/design/examples/std-prose-parity.json");

    #[test]
    fn prose_refuses_bare_case_id_with_fix() {
        let mut reg = ValidatorRegistry::new();
        telar_std::register_validators(&mut reg);
        let validator = reg.get(PROSE_VALIDATOR_ID).unwrap();
        let val = ExactJson::String(String::from("See c-000001 for status."));
        let problems = validator.check(&val, &JsonPointer::root().child("headline"));
        assert_eq!(problems.len(), 1);
        let first = problems.first().unwrap();
        assert_eq!(first.path.as_str(), "/headline");
        assert_eq!(
            first.code,
            ProblemCode::Validator(ValidatorId::new(PROSE_VALIDATOR_ID).unwrap())
        );
        assert_eq!(
            first.fix.as_str(),
            "put \"c-000001\" in evidence as a typed ref { kind, id, title } and name it by its title"
        );
    }

    #[test]
    fn std_prose_parity_fixture_matches_validator() {
        let doc = parse_exact_json(PROSE_PARITY_JSON).unwrap();
        let validator = ProseValidator;
        let at = JsonPointer::root().child("body");
        for case in doc.get("valid").unwrap().as_array().unwrap() {
            let name = case.get("name").and_then(ExactJson::as_str).unwrap();
            let val = case.get("value").unwrap();
            let problems = validator.check(val, &at);
            assert!(problems.is_empty(), "valid case {name}: {problems:?}");
        }
        for case in doc.get("invalid").unwrap().as_array().unwrap() {
            let name = case.get("name").and_then(ExactJson::as_str).unwrap();
            let val = case.get("value").unwrap();
            let expected_fix = case.get("fix").and_then(ExactJson::as_str).unwrap();
            let problems = validator.check(val, &at);
            assert_eq!(problems.len(), 1, "invalid case {name}");
            assert_eq!(
                problems.first().unwrap().fix.as_str(),
                expected_fix,
                "fix mismatch for {name}"
            );
        }
    }
}
