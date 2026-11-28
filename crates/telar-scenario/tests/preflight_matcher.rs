#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};
    use telar_core::protocol::ValidatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::matcher::{matches_subset, substitute_aliases};
    use telar_scenario::runner::preflight;

    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const GATED_SCENARIO_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.scenario.json");

    fn inlined_gated_scenario() -> Value {
        let mut scen: Value = serde_json::from_str(GATED_SCENARIO_JSON).unwrap();
        let spec: Value = serde_json::from_str(GATED_SPEC_JSON).unwrap();
        scen["spec"] = spec;
        scen
    }

    #[test]
    fn f1_answer_arg_inside_any_check_need_is_reported_by_preflight() {
        let mut scen = inlined_gated_scenario();
        scen["spec"]["protocols"]["release"]["steps"][0]["needs"] = json!([{
            "kind": "any",
            "of": [
                {
                    "kind": "check",
                    "check": "release.ci-green",
                    "args": { "version": { "$field": "version" } }
                },
                {
                    "kind": "check",
                    "check": "release.ci-green",
                    "args": { "version": { "$answer": "version" } }
                }
            ]
        }]);
        let loaded =
            load_scenario_from_str(&serde_json::to_string(&scen).unwrap(), None, "").unwrap();
        let reasons = preflight(&loaded, &ValidatorRegistry::new(), &BTreeSet::new());
        assert!(
            reasons.iter().any(|r| {
                r.path == "spec.protocols.release.steps[0].needs[0].of[1].args.version"
                    && r.feature == "need.check.answer-arg"
            }),
            "got: {reasons:?}"
        );
    }

    #[test]
    fn valid_world_stub_reports_unsupported_in_preflight() {
        let mut good = inlined_gated_scenario();
        good["world"] = json!({ "checks": { "release.ci-green": { "default": true } } });
        let loaded =
            load_scenario_from_str(&serde_json::to_string(&good).unwrap(), None, "").unwrap();
        let reasons = preflight(&loaded, &ValidatorRegistry::new(), &BTreeSet::new());
        assert!(reasons.iter().any(|r| r.feature == "world.checks"));
    }

    #[test]
    fn matcher_handles_aliases_contains_and_absent() {
        let aliases = BTreeMap::from([(String::from("r"), String::from("case_0001"))]);
        let pat = substitute_aliases(
            &json!({
                "case": "$r",
                "reason": { "$contains": "timed" },
                "extra": { "$absent": true }
            }),
            &aliases,
        );
        assert!(matches_subset(
            &json!({ "case": "case_0001", "reason": "timed out", "other": 1 }),
            &pat
        ));
        assert!(!matches_subset(
            &json!({ "case": "case_0001", "reason": "timed out", "extra": 1 }),
            &pat
        ));
    }
}
