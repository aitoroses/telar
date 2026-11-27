#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_scenario::loader::{LoadedScenario, ScenarioInput, load_scenario_from_str};

    const SPEC: &str = include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const SCEN: &str = include_str!("../../../docs/design/examples/t2-gated-check.scenario.json");
    const F10: &str = r#"[{"input":{"kind":"bind-seat","binding":"case","role":"missing","case":"$never","as":"s1"}},{"input":{"kind":"close-seat","seat":"$missing"}},{"input":{"kind":"role-availability","role":"missing","available":false}},{"input":{"kind":"answer","case":"$no-case","seat":"$no-seat","payload":{}}},{"input":{"kind":"message","case":"$no-case","seat":"$no-seat","toRole":"missing","messageKind":"m","payload":{}}}]"#;
    const F13_Z: &str = r#"[{"input":{"kind":"open","protocol":"release","data":{"version":"1.0.0"},"as":"r1"},"bind":{"z-case":{"kind":"case","protocol":"release"},"a-seat":{"kind":"seat","role":"owner","case":"$z-case"}}}]"#;
    const F13_A: &str = r#"[{"input":{"kind":"open","protocol":"release","data":{"version":"1.0.0"},"as":"r1"},"bind":{"a-case":{"kind":"case","protocol":"release"},"z-seat":{"kind":"seat","role":"owner","case":"$a-case"}}}]"#;
    const F13_BAD: &str = r#"[{"input":{"kind":"open","protocol":"release","data":{"version":"1.0.0"},"as":"r1"},"bind":{"a-seat":{"kind":"seat","role":"owner","case":"$missing"}}}]"#;

    fn gated() -> Value {
        let mut s: Value = serde_json::from_str(SCEN).unwrap();
        s["spec"] = serde_json::from_str(SPEC).unwrap();
        s
    }

    fn load(raw: &str) -> LoadedScenario {
        load_scenario_from_str(raw, None, "").unwrap()
    }

    fn steps(raw: &str) -> String {
        let mut s = gated();
        s["steps"] = serde_json::from_str(raw).unwrap();
        s.to_string()
    }

    fn fail(raw: &str, csv: &str) {
        let errs = load_scenario_from_str(raw, None, "").unwrap_err();
        for p in csv.split(',') {
            assert!(errs.iter().any(|i| i.path == p), "missing {p}: {errs:?}");
        }
    }

    #[test]
    fn f5_b2_world_stubs_and_malformed_expect_fields_validated() {
        let mut s = gated();
        s["world"] = json!({"checks":{"release.ci-green":{"default":"bad"}}});
        fail(&s.to_string(), "world.checks.release.ci-green.default");
        s["world"] = json!({"checks":{"release.ci-green":{"default":true}}});
        let ok = load(&s.to_string());
        let unsup = &ok.world.unsupported_fields;
        assert!(unsup.iter().any(|u| u.feature == "world.checks"));
        s["steps"][0]["expect"] = json!({"debts":123,"views":"bad","extensions":{"guild.configErrors":[]},"world":{"calls":false}});
        let paths = "steps[0].expect.debts,steps[0].expect.views,steps[0].expect.extensions.guild.configErrors,steps[0].expect.world.calls";
        fail(&s.to_string(), paths);
    }

    #[test]
    fn f8_f10_f12_f13_exact_integers_deferred_refs_and_same_step_binds() {
        let mut s = gated();
        s["steps"][3]["input"]["advanceMs"] = json!(5000.0);
        s["steps"][3]["expect"] = json!({"world":{"calls":{"contains":[{"action":"a"}]}}});
        s["steps"][1]["expect"]["trail"]["counts"] =
            json!([{"match":{"kind":"case-opened"},"equals":2.0}]);
        let raw = s.to_string();
        let ok = load(&raw);
        assert_eq!(ok.steps[3].input, ScenarioInput::ClockAdvanceMs(5000));
        let e3 = ok.steps[3].expect.as_ref().unwrap();
        assert!(e3.world.as_ref().unwrap().has_calls);
        let e1 = ok.steps[1].expect.as_ref().unwrap();
        assert_eq!(e1.trail.as_ref().unwrap().counts[0].equals, 2);
        let r1 = raw.replace("2.0", "1.00000000000000001");
        fail(&r1, "steps[1].expect.trail.counts[0].equals");
        let r2 = raw.replace("5000.0", "0.99999999999999999");
        fail(&r2, "steps[3].input.advanceMs");
        let r3 = raw
            .replace("5000.0", "9007199254740992")
            .replace("2.0", "9007199254740992");
        let p3 = "steps[3].input.advanceMs,steps[1].expect.trail.counts[0].equals";
        fail(&r3, p3);
        let over_idx = r#"[{"input":{"kind":"open","protocol":"release","data":{"version":"1.0.0"},"as":"r1"},"bind":{"c":{"kind":"case","protocol":"release","index":9007199254740992},"s":{"kind":"seat","role":"owner","index":-9007199254740992}}}]"#;
        fail(
            &steps(over_idx),
            "steps[0].bind.c.index,steps[0].bind.s.index",
        );
        let f10_p = "steps[0].input.role,steps[0].input.case,steps[1].input.seat,steps[2].input.role,steps[3].input.case,steps[3].input.seat,steps[4].input.case,steps[4].input.seat,steps[4].input.toRole,steps[4].input.messageKind";
        fail(&steps(F10), f10_p);
        let bad_scope =
            r#"[{"input":{"kind":"bind-seat","binding":"scope","role":"owner","as":"s1"}}]"#;
        fail(&steps(bad_scope), "steps[0].input.scope");
        let mut bad_inline = gated();
        bad_inline["spec"]["schemas"]["bad-lit"] = json!({"kind": "literal", "value": null});
        fail(&bad_inline.to_string(), "spec.schemas.bad-lit.value");
        assert!(load(&steps(F13_Z)).steps[0].has_bind);
        assert!(load(&steps(F13_A)).steps[0].has_bind);
        fail(&steps(F13_BAD), "steps[0].bind.a-seat.case");
    }

    #[test]
    fn f15_same_step_bind_rejects_self_parent_and_cycles_keeps_acyclic_forward_refs() {
        let self_parent = r#"[{"input":{"kind":"open","protocol":"release","data":{"version":"1.0.0"},"as":"r1"},"bind":{"self":{"kind":"case","protocol":"release","parent":"$self"}}}]"#;
        fail(&steps(self_parent), "steps[0].bind.self.parent");

        let mutual = r#"[{"input":{"kind":"open","protocol":"release","data":{"version":"1.0.0"},"as":"r1"},"bind":{"a":{"kind":"case","protocol":"release","parent":"$b"},"b":{"kind":"case","protocol":"release","parent":"$a"}}}]"#;
        fail(
            &steps(mutual),
            "steps[0].bind.a.parent,steps[0].bind.b.parent",
        );

        let three_cycle = r#"[{"input":{"kind":"open","protocol":"release","data":{"version":"1.0.0"},"as":"r1"},"bind":{"a":{"kind":"case","protocol":"release","parent":"$b"},"b":{"kind":"case","protocol":"release","parent":"$c"},"c":{"kind":"case","protocol":"release","parent":"$a"}}}]"#;
        fail(
            &steps(three_cycle),
            "steps[0].bind.a.parent,steps[0].bind.b.parent,steps[0].bind.c.parent",
        );

        let acyclic_case = r#"[{"input":{"kind":"open","protocol":"release","data":{"version":"1.0.0"},"as":"r1"},"bind":{"a-child":{"kind":"case","protocol":"release","parent":"$z-parent"},"z-parent":{"kind":"case","protocol":"release","parent":"$r1"}}}]"#;
        assert!(load(&steps(acyclic_case)).steps[0].has_bind);
        assert!(load(&steps(F13_Z)).steps[0].has_bind);
    }

    #[test]
    fn inline_spec_shape_errors_aggregate_and_block_semantic_checks() {
        let mut both_shape = gated();
        both_shape["spec"]["profile"] = json!("bogus");
        both_shape["title"] = json!(42);
        let errs = load_scenario_from_str(&both_shape.to_string(), None, "").unwrap_err();
        let paths: Vec<&str> = errs.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(paths, vec!["spec.profile", "title"]);

        let mut shape_and_semantic = gated();
        shape_and_semantic["spec"]["profile"] = json!("bogus");
        shape_and_semantic["steps"][0]["input"]["protocol"] = json!("!");
        let errs = load_scenario_from_str(&shape_and_semantic.to_string(), None, "").unwrap_err();
        let paths: Vec<&str> = errs.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(paths, vec!["spec.profile"]);
    }
}
