#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use telar_core::protocol::ValidatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{UnsupportedFeature, preflight};

    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const GATED_SCENARIO_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.scenario.json");

    fn gated() -> Value {
        let mut scen: Value = serde_json::from_str(GATED_SCENARIO_JSON).unwrap();
        scen["spec"] = serde_json::from_str(GATED_SPEC_JSON).unwrap();
        scen
    }

    fn with_answer_step(scen: &mut Value, effect_value: &Value) {
        scen["spec"]["schemas"]["note-answer"] = json!({
            "kind": "struct",
            "fields": { "text": { "schema": { "kind": "string", "nonEmpty": true } } }
        });
        scen["spec"]["roles"]["owner"]["seatLabels"] = json!({ "rung": ["cheap", "strong"] });
        scen["spec"]["protocols"]["release"]["steps"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "name": "note",
                "from": "boarded",
                "to": "verified",
                "needs": [{
                    "kind": "answer",
                    "roles": ["owner"],
                    "shape": "note-answer",
                    "seatLabel": { "key": "rung", "values": ["cheap"] }
                }],
                "then": [{
                    "kind": "record-data",
                    "mode": "set",
                    "targetField": "version",
                    "value": effect_value
                }]
            }));
    }

    fn unsupported(scen: &Value) -> Vec<UnsupportedFeature> {
        let loaded =
            load_scenario_from_str(&serde_json::to_string(scen).unwrap(), None, "").unwrap();
        preflight(&loaded, &ValidatorRegistry::new(), &BTreeSet::new())
    }

    fn reports(found: &[UnsupportedFeature], path: &str, feature: &str) -> bool {
        found.iter().any(|f| f.path == path && f.feature == feature)
    }

    #[test]
    fn the_gated_example_still_has_nothing_unsupported_from_t7a() {
        let found = unsupported(&gated());
        assert!(
            found
                .iter()
                .all(|f| !f.feature.starts_with("check.computed")
                    && !f.feature.starts_with("effect.arg")
                    && !f.feature.starts_with("need.answer")
                    && !f.feature.starts_with("engine-managed-field")),
            "{found:?}"
        );
    }

    #[test]
    fn a_computed_check_is_unsupported_for_std_and_plugin_evaluators() {
        for evaluator in ["telar.std/compare/1", "guild.majority"] {
            let mut scen = gated();
            scen["spec"]["checks"]["release.ci-green"]["evaluator"] = json!(evaluator);
            let found = unsupported(&scen);
            assert!(
                reports(
                    &found,
                    "spec.checks.release.ci-green.evaluator",
                    "check.computed"
                ),
                "{evaluator}: {found:?}"
            );
        }
    }

    #[test]
    fn seat_label_seat_and_cause_are_unsupported() {
        for (source, feature) in [
            (json!({ "$seat": "id" }), "effect.arg.seat"),
            (json!({ "$cause": "fact" }), "effect.arg.cause"),
        ] {
            let mut scen = gated();
            with_answer_step(&mut scen, &source);
            let found = unsupported(&scen);
            let step = "spec.protocols.release.steps[2]";
            assert!(
                reports(
                    &found,
                    &format!("{step}.needs[0].seatLabel"),
                    "need.answer.seat-label"
                ),
                "{found:?}"
            );
            assert!(
                reports(&found, &format!("{step}.then[0].value"), feature),
                "{found:?}"
            );
        }
    }

    #[test]
    fn digest_of_is_unsupported() {
        let mut scen = gated();
        scen["spec"]["schemas"]["release-data"]["fields"]["versionHash"] = json!({
            "schema": { "kind": "string" },
            "optional": true
        });
        scen["spec"]["protocols"]["release"]["engineManagedFields"] = json!({
            "versionHash": { "digestOf": "version", "allowFromParentEffect": false }
        });
        let found = unsupported(&scen);
        assert!(
            reports(
                &found,
                "spec.protocols.release.engineManagedFields.versionHash.digestOf",
                "engine-managed-field.digest-of"
            ),
            "{found:?}"
        );
    }
}
