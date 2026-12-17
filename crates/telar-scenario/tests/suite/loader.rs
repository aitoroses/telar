#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::{ptr, sync::Barrier, thread};
    use telar_scenario::loader::{
        LoadedScenario, ScenarioInput, SpecAdmissionCache, load_pack_scenario,
        load_scenario_from_str, load_scenario_from_value_cached,
    };

    const SPEC: &str = include_str!("../../../../docs/design/examples/t2-gated-check.spec.json");
    const SCEN: &str =
        include_str!("../../../../docs/design/examples/t2-gated-check.scenario.json");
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
        let near_idx = steps(over_idx)
            .replace("9007199254740992", "1.0000000000000002")
            .replace("-1.0000000000000002", "1.0000000000000002");
        fail(&near_idx, "steps[0].bind.c.index,steps[0].bind.s.index");
        let f10_p = "steps[0].input.role,steps[0].input.case,steps[1].input.seat,steps[2].input.role,steps[3].input.case,steps[3].input.seat,steps[4].input.case,steps[4].input.seat,steps[4].input.toRole,steps[4].input.messageKind";
        fail(&steps(F10), f10_p);
        let bad_field = r#"[{"input":{"kind":"bind-seat","binding":"field","field":"project","role":"owner","as":"s1"}}]"#;
        fail(&steps(bad_field), "steps[0].input.value");
        let mut bad_inline = gated();
        bad_inline["spec"]["schemas"]["bad-lit"] = json!({"kind": "literal", "value": null});
        fail(&bad_inline.to_string(), "spec.schemas.bad-lit.value");
        assert!(!load(&steps(F13_Z)).steps[0].binds.is_empty());
        assert!(!load(&steps(F13_A)).steps[0].binds.is_empty());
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
        assert!(!load(&steps(acyclic_case)).steps[0].binds.is_empty());
        assert!(!load(&steps(F13_Z)).steps[0].binds.is_empty());
    }

    #[test]
    fn t5a_loader_decodes_full_surface_inputs_binds_world_seats_and_expects() {
        let mut s = gated();
        s["spec"]["messages"] = json!({"note-msg":{"payload":"release-data","template":"v={{version}}","ack":{"kind":"none"}}});
        s["world"] = json!({
            "seats": {
                "owner": [
                    { "onCase": "$r1", "onShape": "release-data", "payload": { "version": "1.0.0" } },
                    { "onShape": "bound-resolution", "payload": { "_tag": "Hold", "rationale": "ok" } }
                ]
            }
        });
        s["steps"] = json!([
            {
                "input": { "kind": "open", "protocol": "release", "scope": "alpha", "forRole": "owner", "data": { "version": "1.0.0" }, "as": "r1" },
                "bind": {
                    "c-neg": { "kind": "case", "protocol": "release", "index": -2 },
                    "s-pos": { "kind": "seat", "role": "owner", "case": "$r1", "index": 0 }
                }
            },
            { "input": { "kind": "bind-seat", "binding": "case", "role": "owner", "case": "$r1", "as": "s1" } },
            { "input": { "kind": "bind-seat", "binding": "field", "role": "owner", "field": "scope", "value": "alpha", "as": "s2" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "owner", "as": "s3" } },
            { "input": { "kind": "role-availability", "role": "owner", "available": false, "reason": "away" } },
            { "input": { "kind": "message", "case": "$r1", "seat": "$s1", "toRole": "owner", "messageKind": "note-msg", "payload": { "version": "1.0.0" } } },
            {
                "input": { "kind": "answer", "case": "$r1", "seat": "$s1", "payload": {} },
                "expect": {
                    "debts": { "$r1": { "owner": { "shape": "bound-resolution", "reason": "bound-reached" } } },
                    "seatDebts": { "$s1": [{ "case": "$r1", "shape": "bound-resolution", "reason": "bound-reached" }] },
                    "views": { "$s1": { "visibleCases": ["$r1"], "hiddenCases": [], "caseData": { "$r1": { "version": "1.0.0" } } } }
                }
            },
            { "input": { "kind": "close-seat", "seat": "$s1" } }
        ]);
        let loaded = load(&s.to_string());
        assert_eq!(loaded.world.seats.len(), 1);
        assert_eq!(loaded.steps.len(), 8);
        assert!(loaded.steps[0].binds.contains_key("c-neg"));
        assert!(
            loaded.steps[6]
                .expect
                .as_ref()
                .unwrap()
                .debts
                .contains_key("$r1")
        );
    }

    #[test]
    fn t5a_loader_rejects_bad_world_seats_and_message_kind() {
        let mut s = gated();
        s["world"] = json!({
            "seats": {
                "ghost": [{ "payload": {} }],
                "owner": [{ "onCase": "$missing", "onShape": "nope", "payload": {} }]
            }
        });
        fail(
            &s.to_string(),
            "world.seats.ghost,world.seats.owner[0].onCase,world.seats.owner[0].onShape",
        );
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

    #[test]
    fn pack_uses_the_admitted_installation_and_validates_each_scenario() {
        let config = json!({"name":"example"});
        let mut original = gated();
        original["config"] = config.clone();
        let admitted = load(&original.to_string());
        let load_pack = |value: &Value| {
            load_pack_scenario(value.as_object().unwrap().clone(), &admitted.spec, &config)
        };
        let mut pack = original.clone();
        pack["spec"] = json!("foreign.spec.json");
        pack["config"] = json!({"name":"foreign"});
        let loaded = load_pack(&pack).unwrap();
        assert!(ptr::eq(
            admitted.spec.cases().protocols(),
            loaded.spec.cases().protocols()
        ));
        assert_eq!(loaded.config, admitted.config);
        assert_eq!(loaded.steps, admitted.steps);
        for (field, invalid) in [
            ("title", json!(false)),
            ("steps", json!([{"input":{"kind":"unknown"}}])),
        ] {
            let mut bad = original.clone();
            bad[field] = invalid;
            let expected = load_scenario_from_str(&bad.to_string(), None, "").unwrap_err();
            assert_eq!(load_pack(&bad).unwrap_err(), expected);
        }
    }

    #[test]
    fn concurrent_scenarios_share_one_admitted_spec() {
        let cache = SpecAdmissionCache::new();
        let scenario = gated();
        let gate = Barrier::new(4);
        let load = || {
            gate.wait();
            load_scenario_from_value_cached(&scenario, &cache)
                .unwrap()
                .spec
        };
        thread::scope(|scope| {
            let workers = [scope.spawn(load), scope.spawn(load), scope.spawn(load)];
            let spec = load();
            for worker in workers {
                let other = worker.join().unwrap();
                assert!(ptr::eq(spec.cases().protocols(), other.cases().protocols()));
            }
        });
    }

    #[test]
    fn spec_admission_cache_deduplicates_valid_specs_and_still_refuses_invalid() {
        let cache = SpecAdmissionCache::new();
        let first_val = gated();
        let mut second_val = gated();
        second_val["id"] = json!("second-scenario");
        let first = load_scenario_from_value_cached(&first_val, &cache).unwrap();
        let second = load_scenario_from_value_cached(&second_val, &cache).unwrap();
        let uncached = load(&second_val.to_string());
        assert_eq!(
            first.spec.cases().cases_hash(),
            second.spec.cases().cases_hash()
        );
        assert_eq!(second.id, uncached.id);
        assert_eq!(second.steps, uncached.steps);

        let mut bad_title = gated();
        bad_title["title"] = json!(99);
        let errs = load_scenario_from_value_cached(&bad_title, &cache).unwrap_err();
        assert_eq!(errs[0].path, "title");

        let mut bad_spec = gated();
        bad_spec["spec"]["profile"] = json!("bogus");
        let errs = load_scenario_from_value_cached(&bad_spec, &cache).unwrap_err();
        assert_eq!(errs[0].path, "spec.profile");
        assert_eq!(
            load_scenario_from_value_cached(&bad_spec, &cache).unwrap_err(),
            errs
        );
    }
}
