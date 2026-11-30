#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use telar_core::protocol::ValidatorRegistry;
    use telar_core::world::EvaluatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::preflight;

    const SPEC: &str = include_str!("../../../../docs/design/examples/t2-gated-check.spec.json");
    const SCENARIO: &str =
        include_str!("../../../../docs/design/examples/t2-gated-check.scenario.json");

    fn gated() -> Value {
        let mut scen: Value = serde_json::from_str(SCENARIO).unwrap();
        scen["spec"] = serde_json::from_str(SPEC).unwrap();
        scen
    }

    fn unsupported(scen: &Value) -> Vec<(String, String)> {
        let loaded =
            load_scenario_from_str(&serde_json::to_string(scen).unwrap(), None, "").unwrap();
        preflight(
            &loaded,
            (&ValidatorRegistry::new(), &EvaluatorRegistry::new()),
            &BTreeSet::new(),
        )
        .into_iter()
        .map(|f| (f.path, f.feature))
        .collect()
    }

    fn reports(scen: &Value, path: &str, feature: &str) {
        let found = unsupported(scen);
        let want = (path.to_owned(), feature.to_owned());
        assert!(found.contains(&want), "{want:?} not in {found:?}");
    }

    #[test]
    fn a_registered_std_evaluator_is_supported_and_a_plugin_one_is_not() {
        let mut evaluators = EvaluatorRegistry::new();
        telar_std::register_evaluators(&mut evaluators);
        let features = |evaluator: &str| {
            let mut scen = gated();
            scen["spec"]["checks"]["release.ci-green"]["evaluator"] = json!(evaluator);
            let loaded =
                load_scenario_from_str(&serde_json::to_string(&scen).unwrap(), None, "").unwrap();
            preflight(
                &loaded,
                (&ValidatorRegistry::new(), &evaluators),
                &BTreeSet::new(),
            )
            .into_iter()
            .map(|f| f.feature)
            .collect::<Vec<_>>()
        };
        assert!(!features("telar.std/compare/1").contains(&"check.computed".to_owned()));
        assert!(features("telar.std/unknown/1").contains(&"check.computed".to_owned()));
        assert!(features("guild.majority").contains(&"check.computed".to_owned()));
    }

    #[test]
    fn a_computed_check_is_unsupported_for_std_and_plugin_evaluators() {
        for evaluator in ["telar.std/compare/1", "guild.majority"] {
            let mut scen = gated();
            scen["spec"]["checks"]["release.ci-green"]["evaluator"] = json!(evaluator);
            reports(
                &scen,
                "spec.checks.release.ci-green.evaluator",
                "check.computed",
            );
        }
    }

    #[test]
    fn seat_label_seat_cause_and_digest_of_are_supported() {
        let mut scen = gated();
        scen["spec"]["roles"]["owner"]["seatLabels"] = json!({ "rung": ["cheap"] });
        scen["spec"]["schemas"]["note"] = json!({ "kind": "struct", "fields": {} });
        scen["spec"]["schemas"]["release-data"]["fields"]["versionHash"] =
            json!({ "schema": { "kind": "string" }, "optional": true });
        scen["spec"]["schemas"]["release-data"]["fields"]["by"] =
            json!({ "schema": { "kind": "string" }, "optional": true });
        scen["spec"]["protocols"]["release"]["engineManagedFields"] =
            json!({ "versionHash": { "digestOf": "version", "allowFromParentEffect": false } });
        scen["spec"]["protocols"]["release"]["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "name": "note", "from": "boarded", "to": "verified",
                "needs": [{ "kind": "answer", "roles": ["owner"], "shape": "note",
                            "seatLabel": { "key": "rung", "values": ["cheap"] } }],
                "then": [{ "kind": "record-data", "mode": "set",
                          "targetField": "by", "value": { "$seat": "id" } },
                         { "kind": "record-data", "mode": "set",
                          "targetField": "by", "value": { "$cause": "fact" } }]
            }));
        assert_eq!(unsupported(&scen), Vec::new());
    }

    #[test]
    fn a_message_step_with_a_computed_check_is_unsupported() {
        let mut scen = gated();
        scen["spec"]["schemas"]["ping"] = json!({ "kind": "struct", "fields": {} });
        scen["spec"]["messages"] = json!({
            "ping": { "payload": "ping", "template": "ping", "ack": { "kind": "none" } }
        });
        scen["spec"]["checks"]["release.ci-green"]["evaluator"] = json!("telar.std/compare/1");
        scen["spec"]["protocols"]["release"]["steps"][0]["needs"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "kind": "message", "messageKind": "ping", "fromRoles": ["owner"] }));
        reports(
            &scen,
            "spec.protocols.release.steps[0].needs",
            "need.message.computed-check",
        );
    }
}
