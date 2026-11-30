#![cfg(test)]

mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::{
        FieldName, InstallationSpec, RoleBinding, RoleName, SpecProblem, StoredInstallationSpec,
    };

    const SPEC: &str = include_str!("fixtures/guild-like.spec.json");

    fn spec(bindings: Value) -> Value {
        let mut spec: Value = serde_json::from_str(SPEC).unwrap();
        spec["roster"]["bindings"] = bindings;
        spec
    }

    fn admit(spec: &Value) -> Result<InstallationSpec, Vec<SpecProblem>> {
        StoredInstallationSpec::from_json_str(&spec.to_string())?.admit()
    }

    fn refused(spec: &Value, code: &str, path: &str, fix: &str) {
        let problems = admit(spec).unwrap_err();
        let found = problems.iter().any(|p| {
            p.kind.code() == code && p.path == path && p.message.contains(&format!("fix: {fix}"))
        });
        assert!(
            found,
            "expected {code} at {path} with fix {fix:?}, got {problems:?}"
        );
    }

    #[test]
    fn a_role_binding_is_admitted_into_the_roster() {
        let ok = spec(json!({"lead": {"by": "field", "field": "project"}, "cos": {"by": "all"}}));
        let admitted = admit(&ok).unwrap();
        let lead = admitted
            .roster()
            .bindings
            .get(&RoleName::new("lead").unwrap());
        let project = FieldName::new("project").unwrap();
        assert_eq!(lead, Some(&RoleBinding::Field { field: project }));
    }

    #[test]
    fn each_binding_refusal_names_its_code_path_and_fix() {
        refused(
            &spec(json!({"ghost": {"by": "case"}})),
            "UNKNOWN_REFERENCE",
            "roster.bindings.ghost",
            "declare role ghost",
        );
        refused(
            &spec(json!({"lead": {"by": "ancestor", "protocol": "ghost"}})),
            "UNKNOWN_REFERENCE",
            "roster.bindings.lead.protocol",
            "name a protocol",
        );
        refused(
            &spec(json!({"lead": {"by": "all"}})),
            "BINDING_ALL_NEEDS_ALL_VIEW",
            "roster.bindings.lead",
            "give lead view all",
        );
        refused(
            &spec(json!({"lead": {"by": "field", "field": "area"}})),
            "BINDING_FIELD_NOT_REQUIRED_STRING",
            "roster.bindings.lead.field",
            "add area as a required string to protocols.outcome.data",
        );
        refused(
            &spec(json!({"owner": {"by": "ancestor", "protocol": "outcome"}})),
            "BINDING_ANCESTOR_ROOT",
            "roster.bindings.owner.protocol",
            "make conv a child of outcome",
        );
    }

    #[test]
    fn a_key_field_written_after_open_is_refused() {
        let mut written = spec(json!({"lead": {"by": "field", "field": "project"}}));
        written["protocols"]["outcome"]["engineManagedFields"]["project"] =
            json!({"allowFromParentEffect": true});
        refused(
            &written,
            "BINDING_FIELD_WRITTEN",
            "protocols.outcome.engineManagedFields.project",
            "keep project fixed at open",
        );
    }

    #[test]
    fn an_ancestor_must_sit_on_every_path_to_where_the_role_owes() {
        let mut side = spec(json!({"lead": {"by": "ancestor", "protocol": "outcome"}}));
        side["protocols"]["side"] = side["protocols"]["outcome"].clone();
        side["protocols"]["side"]["children"] = json!([]);
        side["protocols"]["conv"]["children"] = json!(["outcome", "side"]);
        let problems = admit(&side).unwrap_err();
        let route = problems
            .iter()
            .find(|p| p.kind.code() == "BINDING_ANCESTOR_NOT_ABOVE");
        let message = route.map(|p| p.message.as_str()).unwrap_or_default();
        assert!(message.contains("conv -> side"), "{problems:?}");
        assert!(
            message.contains("fix: open side only under outcome"),
            "{problems:?}"
        );

        let inclusive = spec(json!({"lead": {"by": "ancestor", "protocol": "outcome"}}));
        admit(&inclusive).unwrap();
    }
}
