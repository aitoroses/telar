#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::ValidatorRegistry;
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{
        ScenarioOutcome, run_loaded_scenario_in_memory, run_loaded_scenario_with_trail,
    };
    use telar_scratch::scratch;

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
    fn f1_answer_arg_inside_any_returns_unsupported_not_passed() {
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
        let outcome = run_loaded_scenario_in_memory(&loaded, ValidatorRegistry::new());
        let ScenarioOutcome::Unsupported { reasons } = outcome else {
            panic!("expected Unsupported, got {outcome:?}");
        };
        assert!(
            reasons.iter().any(|r| {
                r.path == "spec.protocols.release.steps[0].needs[0].of[1].args.version"
                    && r.feature == "need.check.answer-arg"
            }),
            "got: {reasons:?}"
        );
    }

    #[test]
    fn gated_check_passes_in_memory_and_with_persisted_trail_reopen() {
        let loaded = load_scenario_from_str(
            &serde_json::to_string(&inlined_gated_scenario()).unwrap(),
            None,
            "",
        )
        .unwrap();
        assert_eq!(
            run_loaded_scenario_in_memory(&loaded, ValidatorRegistry::new()),
            ScenarioOutcome::Passed { steps_run: 8 }
        );
        let dir = scratch("scenario_exec_trail").unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        assert_eq!(
            run_loaded_scenario_with_trail(
                &loaded,
                &files,
                "trail.sqlite",
                ValidatorRegistry::new()
            ),
            ScenarioOutcome::Passed { steps_run: 8 }
        );
    }
}
