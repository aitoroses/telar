#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::ValidatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

    const SPEC: &str = r#"{"format":"telar.spec/1","name":"t7a-seats","governedBy":"ops","schemas":{"str":{"kind":"string","nonEmpty":true},"answer":{"kind":"struct","fields":{"text":{"schema":{"kind":"ref","schema":"str"}}}},"open":{"kind":"struct","fields":{"input":{"schema":{"kind":"ref","schema":"str"}}}},"data":{"kind":"struct","fields":{"input":{"schema":{"kind":"ref","schema":"str"}},"inputHash":{"schema":{"kind":"ref","schema":"str"}},"who":{"schema":{"kind":"ref","schema":"str"},"optional":true},"role":{"schema":{"kind":"ref","schema":"str"},"optional":true},"causes":{"schema":{"kind":"array","item":{"kind":"ref","schema":"str"}},"optional":true}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all","seatLabels":{"rung":["cheap","strong"]}},"other":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["asking","mid","done"],"start":"asking","final":["done"],"data":"data","openData":"open","engineManagedFields":{"inputHash":{"digestOf":"input","allowFromParentEffect":false}},"children":[],"steps":[{"name":"ask1","from":"asking","to":"mid","needs":[{"kind":"answer","roles":["lead"],"shape":"answer","seatLabel":{"key":"rung","values":["cheap"]}}],"then":[{"kind":"record-data","mode":"set","targetField":"who","value":{"$seat":"id"}},{"kind":"record-data","mode":"set","targetField":"role","value":{"$seat":"role"}},{"kind":"record-data","mode":"append","targetField":"causes","value":{"$cause":"fact"}}]},{"name":"ask2","from":"mid","to":"done","needs":[{"kind":"answer","roles":["lead"],"shape":"answer","seatLabel":{"key":"rung","values":["cheap","strong"]}}],"then":[{"kind":"record-data","mode":"append","targetField":"causes","value":{"$cause":"fact"}},{"kind":"record-data","mode":"set","targetField":"input","value":{"$answer":"text"}}]}]}},"roster":{"seating":{},"bindings":{"lead":{"by":"all"},"other":{"by":"all"}},"caps":{},"grants":{}}}"#;

    fn scenario(steps: &Value) -> String {
        json!({
            "format": "telar.scenario/1",
            "id": "t7a/seat-labels",
            "title": "seat labels",
            "spec": serde_json::from_str::<Value>(SPEC).unwrap(),
            "steps": steps
        })
        .to_string()
    }

    fn run(steps: &Value) -> ScenarioOutcome {
        let loaded = load_scenario_from_str(&scenario(steps), None, "").unwrap();
        run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new()))
    }

    fn bind(role: &str, labels: &Value, alias: &str) -> Value {
        json!({ "kind": "bind-seat", "binding": "all", "role": role, "labels": labels, "as": alias })
    }

    #[test]
    fn labelled_seats_gate_answers_and_record_the_answering_seat() {
        let steps = json!([
            { "input": { "kind": "open", "protocol": "p", "data": { "input": "alpha" }, "as": "c" } },
            { "input": bind("lead", &json!({}), "plain") },
            { "input": bind("lead", &json!({ "rung": "cheap" }), "cheap") },
            { "input": bind("lead", &json!({ "rung": "medium" }), "medium"),
              "expect": { "result": { "ok": false, "code": "INVALID_SEAT_BINDING" } } },
            { "input": bind("other", &json!({ "rung": "cheap" }), "other"),
              "expect": { "result": { "ok": false, "code": "INVALID_SEAT_BINDING" } } },
            { "input": { "kind": "answer", "case": "$c", "seat": "$plain", "payload": { "text": "x" } },
              "expect": { "result": { "ok": false, "code": "WRONG_SEAT_LABEL" } } },
            { "input": { "kind": "answer", "case": "$c", "seat": "$cheap", "payload": { "text": "x" } },
              "expect": { "states": { "$c": "mid" },
                          "views": { "$cheap": { "visibleCases": ["$c"],
                                                 "caseData": { "$c": { "role": "lead" } } } } } }
        ]);
        assert_eq!(run(&steps), ScenarioOutcome::Passed { steps_run: 7 });
    }
}
