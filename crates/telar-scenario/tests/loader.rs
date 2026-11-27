#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_scenario::loader::{ScenarioInput, load_scenario_from_str};

    const SPEC: &str = include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const SCEN: &str = include_str!("../../../docs/design/examples/t2-gated-check.scenario.json");
    const F10: &str = r#"[{"input":{"kind":"bind-seat","binding":"case","role":"missing","case":"$never","as":"s1"}},{"input":{"kind":"close-seat","seat":"$missing"}},{"input":{"kind":"role-availability","role":"missing","available":false}},{"input":{"kind":"answer","case":"$no-case","seat":"$no-seat","payload":{}}},{"input":{"kind":"message","case":"$no-case","seat":"$no-seat","toRole":"missing","messageKind":"m","payload":{}}}]"#;

    fn gated() -> Value {
        let mut s: Value = serde_json::from_str(SCEN).unwrap();
        s["spec"] = serde_json::from_str(SPEC).unwrap();
        s
    }

    fn err_paths(v: &Value, csv: &str) {
        let errs = load_scenario_from_str(&v.to_string(), None, "").unwrap_err();
        for p in csv.split(',') {
            assert!(errs.iter().any(|i| i.path == p), "missing {p}: {errs:?}");
        }
    }

    #[test]
    fn f5_b2_world_stubs_and_malformed_expect_fields_validated() {
        let mut s = gated();
        s["world"] = json!({"checks":{"release.ci-green":{"default":"bad"}}});
        err_paths(&s, "world.checks.release.ci-green.default");
        s["world"] = json!({"checks":{"release.ci-green":{"default":true}}});
        let ok = load_scenario_from_str(&s.to_string(), None, "").unwrap();
        assert!(
            ok.world
                .unsupported_fields
                .iter()
                .any(|u| u.feature == "world.checks")
        );
        s["steps"][0]["expect"] = json!({"debts":123,"views":"bad","extensions":{"guild.configErrors":[]},"world":{"calls":false}});
        err_paths(
            &s,
            "steps[0].expect.debts,steps[0].expect.views,steps[0].expect.extensions.guild.configErrors,steps[0].expect.world.calls",
        );
    }

    #[test]
    fn f8_f10_integral_floats_and_deferred_input_refs() {
        let mut s = gated();
        s["steps"][3]["input"]["advanceMs"] = json!(5000.0);
        s["steps"][3]["expect"] = json!({"world":{"calls":{"contains":[{"action":"a"}]}}});
        s["steps"][1]["expect"]["trail"]["counts"] =
            json!([{"match":{"kind":"case-opened"},"equals":2.0}]);
        let ok = load_scenario_from_str(&s.to_string(), None, "").unwrap();
        assert_eq!(ok.steps.len(), 8);
        assert_eq!(ok.steps[3].input, ScenarioInput::ClockAdvanceMs(5000));
        assert!(
            ok.steps[3]
                .expect
                .as_ref()
                .unwrap()
                .world
                .as_ref()
                .unwrap()
                .has_calls
        );
        assert_eq!(
            ok.steps[1]
                .expect
                .as_ref()
                .unwrap()
                .trail
                .as_ref()
                .unwrap()
                .counts[0]
                .equals,
            2
        );
        s["steps"][3]["input"]["advanceMs"] = json!(1e25);
        s["steps"][1]["expect"]["trail"]["counts"][0]["equals"] = json!(1e25);
        err_paths(
            &s,
            "steps[3].input.advanceMs,steps[1].expect.trail.counts[0].equals",
        );
        let mut bad = gated();
        bad["steps"] = serde_json::from_str(F10).unwrap();
        err_paths(
            &bad,
            "steps[0].input.role,steps[0].input.case,steps[1].input.seat,steps[2].input.role,steps[3].input.case,steps[3].input.seat,steps[4].input.case,steps[4].input.seat,steps[4].input.toRole",
        );
    }
}
