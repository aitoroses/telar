#![cfg(test)]

mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::{
        FieldName, InstallationSpec, ProtocolName, RoleBinding, RoleName, SpecProblem,
        StoredInstallationSpec,
    };

    const SPEC: &str = include_str!("../fixtures/guild-like.spec.json");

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
    fn an_ancestor_seat_may_owe_on_a_miss_case_no_protocol_lists_as_a_child() {
        let mut missed = spec(json!({"lead": {"by": "ancestor", "protocol": "conv"}}));
        let open = json!({"kind": "open", "protocol": "missed", "forRole": "lead", "dataMap": {}});
        let ack = json!({"kind": "read", "within": 10, "onMiss": [open]});
        missed["messages"]["ask-brief"]["ack"] = ack;
        let settle = json!({"name": "settle", "from": "open", "to": "done", "then": [],
            "needs": [{"kind": "answer", "roles": ["lead"], "shape": "reopen-ans"}]});
        missed["protocols"]["missed"] = json!({"states": ["open", "done"], "start": "open",
            "final": ["done"], "data": "empty", "children": [], "steps": [settle]});
        missed["schemas"]["empty"] = json!({"kind": "struct", "fields": {}});
        let admitted = admit(&missed).unwrap();
        let protocols = admitted.cases().protocols();
        let listed = |p: &str| protocols[&ProtocolName::new(p).unwrap()].children.clone();
        assert!(
            ["conv", "outcome", "missed"]
                .iter()
                .all(|p| listed(p).contains(&ProtocolName::new("missed").unwrap()))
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
        let message = &problems
            .iter()
            .find(|p| p.kind.code() == "BINDING_ANCESTOR_NOT_ABOVE")
            .unwrap()
            .message;
        assert!(message.contains("conv -> side"), "{problems:?}");
        assert!(
            message.contains("fix: open side only under outcome"),
            "{problems:?}"
        );

        let inclusive = spec(json!({"lead": {"by": "ancestor", "protocol": "outcome"}}));
        admit(&inclusive).unwrap();
    }
}
