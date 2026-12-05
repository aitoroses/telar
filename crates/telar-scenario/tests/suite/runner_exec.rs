#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::case::replay_from_store;
    use telar_core::protocol::ValidatorRegistry;
    use telar_core::trail::TrailStore;
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario, seed_trail};
    use telar_scratch::scratch;

    const GATED_SPEC_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-gated-check.spec.json");
    const GATED_SCENARIO_JSON: &str =
        include_str!("../../../../docs/design/examples/t2-gated-check.scenario.json");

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
        let outcome = run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new()));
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
            run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new())),
            ScenarioOutcome::Passed { steps_run: 8 }
        );
        let dir = scratch("scenario_exec_trail").unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        assert_eq!(
            run_loaded_scenario(
                &loaded,
                RunOptions::in_memory(ValidatorRegistry::new()).with_trail(&files, "trail.sqlite"),
            ),
            ScenarioOutcome::Passed { steps_run: 8 }
        );
    }

    #[test]
    fn f8_non_roundtrippable_spec_numbers_rejected_and_roundtrippable_replays() {
        let mut base = inlined_gated_scenario();
        base["steps"] = json!([{"input":{"kind":"open","protocol":"release","data":{"version":1}},"expect":{"result":{"ok":true}}}]);
        let make = |sch: Value, n: &str| {
            let mut s = base.clone();
            s["spec"]["schemas"]["release-data"]["fields"]["version"]["schema"] = sch;
            serde_json::to_string(&s).unwrap().replace("999", n)
        };
        let bad = "0.99999999999999999";
        let (min_s, lit_s) = (
            json!({"kind":"number","min":999}),
            json!({"kind":"literal","value":999}),
        );
        let mut arg_s = base.clone();
        arg_s["spec"]["protocols"]["release"]["steps"][0]["needs"][0]["args"]["version"] =
            json!({"$literal":999});
        let arg_raw = serde_json::to_string(&arg_s).unwrap().replace("999", bad);
        for (raw, path) in [
            (
                make(min_s.clone(), bad),
                "spec.schemas.release-data.fields.version.schema.min",
            ),
            (
                make(lit_s.clone(), bad),
                "spec.schemas.release-data.fields.version.schema.value",
            ),
            (
                arg_raw,
                "spec.protocols.release.steps[0].needs[0].args.version.$literal",
            ),
        ] {
            let errs = load_scenario_from_str(&raw, None, "").unwrap_err();
            assert!(errs.iter().any(|i| i.path == path), "got {errs:?}");
        }
        for sch in [min_s, lit_s] {
            let ok = make(sch, "0.9999999999999999")
                .replace("\"version\":1", "\"version\":0.9999999999999999");
            let loaded = load_scenario_from_str(&ok, None, "").unwrap();
            assert_eq!(
                run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new())),
                ScenarioOutcome::Passed { steps_run: 1 }
            );
        }
    }

    #[test]
    fn a_seed_trail_holds_the_checked_entries_of_a_scenario_that_passes() {
        let loaded =
            load_scenario_from_str(&inlined_gated_scenario().to_string(), None, "").unwrap();
        let seed = seed_trail(&loaded, RunOptions::in_memory(ValidatorRegistry::new())).unwrap();
        let replayed = replay_from_store(&seed.trail, &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.entries(), seed.entries.as_slice());
        assert_eq!(seed.trail.read_all().unwrap().len(), seed.entries.len());
        let mut failing = inlined_gated_scenario();
        failing["steps"][0]["expect"] = json!({"result": {"ok": false, "code": "NOPE"}});
        let loaded = load_scenario_from_str(&failing.to_string(), None, "").unwrap();
        let refused = seed_trail(&loaded, RunOptions::in_memory(ValidatorRegistry::new()));
        assert!(refused.is_err());
    }

    #[test]
    fn a_seed_trail_carries_the_rules_artifacts_so_it_replays() {
        let mut scen = inlined_gated_scenario();
        let rules = json!({"conventions": {"tone": "plain"}, "users": ["ana"]});
        scen["spec"]["rules"] = rules.clone();
        let loaded = load_scenario_from_str(&scen.to_string(), None, "").unwrap();
        let seed = seed_trail(&loaded, RunOptions::in_memory(ValidatorRegistry::new())).unwrap();
        let artifacts = seed.trail.read_rules_artifacts().unwrap();
        assert_eq!(artifacts.len(), 1);
        let stored: Value = serde_json::from_str(&artifacts[0].canonical_json).unwrap();
        assert_eq!(stored, rules);
        let replayed = replay_from_store(&seed.trail, &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.entries(), seed.entries.as_slice());
    }
}
