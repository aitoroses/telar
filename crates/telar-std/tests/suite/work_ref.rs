#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use telar_core::protocol::{
        ExactJson, FieldProblem, TypeSchema, TypeSchemaKind, ValidatorId, ValidatorRegistry,
        check_value_problems,
    };

    const ISSUE: &str = "telar.std/issue-ref/1";
    const TARGET: &str = "telar.std/work-target/1";

    fn check(id: &str, value: &str) -> Vec<FieldProblem> {
        let schema = TypeSchema::new(TypeSchemaKind::String {
            brand: None,
            non_empty: false,
            max_length: None,
            validator: Some(ValidatorId::new(id).unwrap()),
        });
        let mut registry = ValidatorRegistry::new();
        telar_std::register_validators(&mut registry);
        check_value_problems(
            &schema,
            &ExactJson::String(value.to_owned()),
            &BTreeMap::new(),
            &registry,
            None,
        )
    }

    fn refused(id: &str, value: &str) {
        let problems = check(id, value);
        assert_eq!(problems.len(), 1, "{value:?}");
        assert_eq!(
            problems[0].code.to_string(),
            format!("validator:{id}"),
            "{value:?}"
        );
        assert!(problems[0].fix.as_str().contains("example/project#1"));
    }

    #[test]
    fn issue_and_group_use_the_same_qualified_reference() {
        for value in ["example/project#1", "other-owner/Test.repo_v2#123"] {
            assert_eq!(check(ISSUE, value), vec![]);
            assert_eq!(check(TARGET, &format!("group:{value}")), vec![]);
        }
        for value in [
            "",
            "1",
            "#1",
            "project#1",
            "/project#1",
            "example/#1",
            "example/repo/sub#1",
            "example/project#0",
            "example/project#01",
            "example/project#-1",
            "example/project#",
            "example/project#1#2",
            "example/project#1 ",
            "example/project #1",
            "example/..#1",
            "https://example.test/owner/project#1",
            "example/project#1\n",
        ] {
            refused(ISSUE, value);
            refused(TARGET, &format!("group:{value}"));
        }
    }

    #[test]
    fn a_work_target_accepts_a_case_id_or_qualified_group() {
        assert_eq!(check(TARGET, "case:c-000009"), vec![]);
        for value in [
            "case:",
            "case:  ",
            "case: c-1",
            "case:c-1\n",
            "example/project#1",
            "spec:example/project#1",
            "group:case:c-1",
        ] {
            refused(TARGET, value);
        }
    }
}
