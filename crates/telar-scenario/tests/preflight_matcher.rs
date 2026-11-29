#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};
    use telar_core::protocol::{
        Namespace, ValidatorRegistry, parse_exact_json, validate_json_schema,
    };
    use telar_core::world::EvaluatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::matcher::{matches_subset, substitute_aliases};
    use telar_scenario::runner::preflight;

    const GATED_SPEC_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const GATED_SCENARIO_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.scenario.json");
    const SCENARIO_SCHEMA_JSON: &str =
        include_str!("../../../docs/design/telar.scenario.v1.schema.json");
    const BOUND_PARITY_JSON: &str =
        include_str!("../../../docs/design/examples/bound-resolution-parity.json");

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
        let reasons = preflight(
            &loaded,
            (&ValidatorRegistry::new(), &EvaluatorRegistry::new()),
            &BTreeSet::new(),
        );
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
        let reasons = preflight(
            &loaded,
            (&ValidatorRegistry::new(), &EvaluatorRegistry::new()),
            &BTreeSet::new(),
        );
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

    #[test]
    fn t5a_preflight_accepts_shared_protocol_bounds() {
        let mut scen = inlined_gated_scenario();
        scen["spec"]["protocols"]["release"]["bounds"] = json!({
            "retries": { "max": 2, "onLimit": "owner" }
        });
        scen["spec"]["protocols"]["release"]["steps"][0]["bound"] = json!({ "ref": "retries" });
        let loaded =
            load_scenario_from_str(&serde_json::to_string(&scen).unwrap(), None, "").unwrap();
        let reasons = preflight(
            &loaded,
            (&ValidatorRegistry::new(), &EvaluatorRegistry::new()),
            &BTreeSet::new(),
        );
        assert_eq!(reasons, vec![]);
    }

    #[test]
    fn t9a_preflight_reports_read_and_answer_acks_until_the_engine_runs_them() {
        let mut scen = inlined_gated_scenario();
        let miss = json!([{ "kind": "redeliver" }]);
        scen["spec"]["schemas"]["t9a-note"] = json!({ "kind": "struct", "fields": {} });
        scen["spec"]["messages"] = json!({
            "seen": { "payload": "t9a-note", "template": "x", "ack": { "kind": "read", "within": 10, "onMiss": miss } },
            "quiet": { "payload": "t9a-note", "template": "x", "ack": { "kind": "none" } }
        });
        scen["spec"]["protocols"]["release"]["acks"] = json!({
            "quiet": { "kind": "answer", "shape": "ack", "within": 10, "onMiss": miss }
        });
        let loaded =
            load_scenario_from_str(&serde_json::to_string(&scen).unwrap(), None, "").unwrap();
        let reasons = preflight(
            &loaded,
            (&ValidatorRegistry::new(), &EvaluatorRegistry::new()),
            &BTreeSet::new(),
        );
        let got: Vec<(&str, &str)> = reasons
            .iter()
            .map(|r| (r.path.as_str(), r.feature.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("spec.messages.seen.ack", "message.ack.read"),
                ("spec.protocols.release.acks.quiet", "message.ack.answer"),
            ]
        );
    }

    #[test]
    fn t5a_pr1_oq2_bound_resolution_parity_and_debt_reason_enum() {
        let root_schema = parse_exact_json(SCENARIO_SCHEMA_JSON).unwrap();
        let br_schema = root_schema
            .get("$defs")
            .unwrap()
            .get("boundResolution")
            .unwrap();
        let parity = parse_exact_json(BOUND_PARITY_JSON).unwrap();
        for case in parity.get("valid").unwrap().as_array().unwrap() {
            let errs = validate_json_schema(br_schema, &[], case.get("payload").unwrap());
            assert_eq!(errs, vec![], "case {:?}", case.get("name"));
        }
        for case in parity.get("invalid").unwrap().as_array().unwrap() {
            let errs = validate_json_schema(br_schema, &[], case.get("payload").unwrap());
            assert!(!errs.is_empty(), "case {:?} should fail", case.get("name"));
        }

        let mut bad_reason = inlined_gated_scenario();
        bad_reason["steps"][0]["expect"]["debts"] = json!({
            "$r": { "owner": { "shape": "bound-resolution", "reason": "unknown-reason" } }
        });
        assert!(
            load_scenario_from_str(&serde_json::to_string(&bad_reason).unwrap(), None, "").is_err()
        );
    }

    #[test]
    fn t6a_pr1_preflight_reports_unregistered_string_validator_and_hooks_send() {
        let mut scen = inlined_gated_scenario();
        scen["spec"]["schemas"]["prose-line"] = json!({
            "kind": "string",
            "nonEmpty": true,
            "validator": "telar.std/prose/1"
        });
        scen["spec"]["hooks"] = json!({ "send": "guild.send" });
        let loaded =
            load_scenario_from_str(&serde_json::to_string(&scen).unwrap(), None, "").unwrap();
        let without_plugins = preflight(
            &loaded,
            (&ValidatorRegistry::new(), &EvaluatorRegistry::new()),
            &BTreeSet::new(),
        );
        assert!(
            without_plugins
                .iter()
                .any(|r| r.path == "spec.hooks.send" && r.feature == "hook:guild.send"),
            "got: {without_plugins:?}"
        );
        let plugins = BTreeSet::from([Namespace::new("guild").unwrap()]);
        let reasons = preflight(
            &loaded,
            (&ValidatorRegistry::new(), &EvaluatorRegistry::new()),
            &plugins,
        );
        assert!(
            reasons.iter().any(|r| {
                r.path == "spec.schemas.prose-line.validator"
                    && r.feature == "validator:telar.std/prose/1"
            }),
            "got: {reasons:?}"
        );
        assert!(
            !reasons.iter().any(|r| r.path == "spec.hooks.send"),
            "got: {reasons:?}"
        );
    }
}
