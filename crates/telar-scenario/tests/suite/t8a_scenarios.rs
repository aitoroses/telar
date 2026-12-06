#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::ValidatorRegistry;
    use telar_core::world::EvaluatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"t8a-rounds","schemas":{"str":{"kind":"string","nonEmpty":true},"out-open":{"kind":"struct","fields":{"project":{"schema":{"kind":"ref","schema":"str"}},"head":{"schema":{"kind":"ref","schema":"str"}}}},"out-data":{"kind":"struct","fields":{"project":{"schema":{"kind":"ref","schema":"str"}},"head":{"schema":{"kind":"ref","schema":"str"}},"seenBy":{"schema":{"kind":"enum","values":["none","check","judgment"]}}}},"read-data":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"out-ans":{"kind":"union","tag":"_tag","variants":{"Read":{"kind":"struct","fields":{"head":{"schema":{"kind":"ref","schema":"str"}}}},"Merge":{"kind":"struct","fields":{}}}},"read-ans":{"kind":"union","tag":"_tag","variants":{"Ready":{"kind":"struct","fields":{}},"Reopen":{"kind":"struct","fields":{}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"},"reader":{"view":"lineage"}},"checks":{},"actions":{},"messages":{},"root":"outcome","protocols":{"reading":{"states":["open","ready","reopen"],"start":"open","final":["ready","reopen"],"data":"read-data","children":[],"steps":[{"name":"ok","from":"open","to":"ready","needs":[{"kind":"answer","roles":["reader"],"shape":"read-ans","variants":["Ready"]}],"then":[]},{"name":"bad","from":"open","to":"reopen","needs":[{"kind":"answer","roles":["reader"],"shape":"read-ans","variants":["Reopen"]}],"then":[]}]},"outcome":{"states":["working","merged"],"start":"working","final":["merged"],"data":"out-data","openData":"out-open","engineManagedFields":{"seenBy":{"byField":{"field":"project","values":{"alpha":"check"}},"default":"none","allowFromParentEffect":false}},"children":["reading"],"steps":[{"name":"start-read","from":"working","to":"working","bound":{"max":3,"onLimit":"lead"},"needs":[{"kind":"answer","roles":["lead"],"shape":"out-ans","variants":["Read"]}],"then":[{"kind":"record-data","mode":"set","targetField":"head","fromAnswerField":"head"},{"kind":"open-child","protocol":"reading","forRole":"reader","dataMap":{"head":{"$answer":"head"}}}]},{"name":"merge","from":"working","to":"merged","needs":[{"kind":"answer","roles":["lead"],"shape":"out-ans","variants":["Merge"]},{"kind":"children","protocol":"reading","condition":"ended-in","state":"ready","where":{"childField":"head","parentField":"head"},"allowEmpty":false}],"then":[]}]}},"roster":{"seating":{},"bindings":{"lead":{"by":"all"}},"caps":{},"grants":{}}}"#;

    #[test]
    fn two_reading_rounds_count_only_second_round() {
        let spec: Value = serde_json::from_str(SPEC).unwrap();
        let steps = json!([
            { "input": { "kind": "open", "protocol": "outcome", "data": { "project": "alpha", "head": "h0" }, "as": "o1" }, "expect": { "data": { "$o1": { "seenBy": "check" } } } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "lead", "as": "l" } },
            {
                "input": { "kind": "answer", "case": "$o1", "seat": "$l", "payload": { "_tag": "Read", "head": "a" } },
                "bind": { "ra": { "kind": "case", "protocol": "reading", "parent": "$o1", "index": -1 } }
            },
            { "input": { "kind": "bind-seat", "binding": "case", "role": "reader", "case": "$ra", "as": "sra" } },
            { "input": { "kind": "answer", "case": "$ra", "seat": "$sra", "payload": { "_tag": "Reopen" } }, "expect": { "states": { "$ra": "reopen" } } },
            { "input": { "kind": "answer", "case": "$o1", "seat": "$l", "payload": { "_tag": "Merge" } }, "expect": { "result": { "ok": false, "code": "UNSATISFIED_NEED" } } },
            {
                "input": { "kind": "answer", "case": "$o1", "seat": "$l", "payload": { "_tag": "Read", "head": "b" } },
                "bind": { "rb": { "kind": "case", "protocol": "reading", "parent": "$o1", "index": -1 } }
            },
            { "input": { "kind": "bind-seat", "binding": "case", "role": "reader", "case": "$rb", "as": "srb" } },
            { "input": { "kind": "answer", "case": "$rb", "seat": "$srb", "payload": { "_tag": "Ready" } }, "expect": { "states": { "$rb": "ready" } } },
            { "input": { "kind": "answer", "case": "$o1", "seat": "$l", "payload": { "_tag": "Merge" } }, "expect": { "phases": { "$o1": "closed" }, "states": { "$o1": "merged" } } }
        ]);
        let scen = json!({
            "format": "telar.scenario/1",
            "id": "t8a/two-reading-rounds",
            "title": "Two reading rounds filter by head",
            "spec": spec,
            "world": {},
            "steps": steps
        });
        let loaded = load_scenario_from_str(&scen.to_string(), None, "").unwrap();
        assert_eq!(
            run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new())),
            ScenarioOutcome::Passed { steps_run: 10 }
        );
    }

    #[test]
    fn linked_limit_without_a_takeable_remedy_keeps_a_payable_bound_resolution() {
        for raw in [
            include_str!("../fixtures/t8a-gated-same-state-remedy.scenario.json"),
            include_str!("../fixtures/t8a-gated-same-state-hold.scenario.json"),
            include_str!("../fixtures/t8a-wrong-state-hold.scenario.json"),
        ] {
            let loaded = load_scenario_from_str(raw, None, "").unwrap();
            let outcome =
                run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new()));
            assert!(
                matches!(outcome, ScenarioOutcome::Passed { .. }),
                "{outcome:?}"
            );
        }
    }

    #[test]
    fn a_step_the_case_data_rules_out_is_listed_in_the_batch_that_changes_the_data() {
        let raw = include_str!("../fixtures/ruled-out-std-need.scenario.json");
        let loaded = load_scenario_from_str(raw, None, "").unwrap();
        let mut evaluators = EvaluatorRegistry::new();
        telar_std::register_evaluators(&mut evaluators);
        let options = RunOptions::in_memory(ValidatorRegistry::new()).with_evaluators(evaluators);
        assert_eq!(
            run_loaded_scenario(&loaded, options),
            ScenarioOutcome::Passed { steps_run: 6 }
        );
    }

    #[test]
    fn an_optional_step_is_never_listed_and_its_answer_still_moves_the_case() {
        let raw = include_str!("../fixtures/optional-step-debts.scenario.json");
        let loaded = load_scenario_from_str(raw, None, "").unwrap();
        assert_eq!(
            run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new())),
            ScenarioOutcome::Passed { steps_run: 4 }
        );
    }
}
