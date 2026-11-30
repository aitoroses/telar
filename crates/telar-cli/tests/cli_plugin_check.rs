mod support;

#[cfg(test)]
mod tests {
    use super::support::Home;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use telar_scenario::fixture::{self, Stdio};
    use telar_scenario::runner::ScenarioOutcome;
    use telar_scratch::scratch;

    const SPEC: &str = include_str!("../../../docs/design/examples/t7a-plugin-check.spec.json");

    fn script(canary: &str) -> String {
        format!(
            concat!(
                "echo x >> '{}';",
                r#"echo '{{"type":"declare","v":1,"name":"maj","fills":["evaluator:guild/evaluator/majority/1"]}}';"#,
                r#"while IFS= read -r line; do id=${{line#*'"id":"'}}; id=${{id%%'"'*}}; "#,
                r#"case "$line" in *'"tag":"ok"'*) h=true;; *) h=false;; esac; "#,
                r#"echo "{{\"type\":\"answer\",\"id\":\"$id\",\"value\":{{\"holds\":$h}}}}"; done"#
            ),
            canary
        )
    }

    fn scenario() -> Value {
        let answer = |case: &str, expect: Value| json!({ "input": { "kind": "answer", "case": case, "seat": "$s", "payload": { "text": "x" } }, "expect": expect });
        json!({
            "format": "telar.scenario/1",
            "id": "t7a/cli-plugin-check",
            "title": "plugin-filled check gates a step",
            "spec": serde_json::from_str::<Value>(SPEC).unwrap(),
            "steps": [
                { "input": { "kind": "open", "protocol": "p", "data": { "tag": "no" }, "as": "refused" } },
                { "input": { "kind": "open", "protocol": "p", "data": { "tag": "ok" }, "as": "held" } },
                { "input": { "kind": "bind-seat", "binding": "all", "role": "lead", "as": "s" } },
                answer("$refused", json!({ "result": { "ok": false, "code": "UNSATISFIED_NEED" } })),
                answer("$held", json!({ "states": { "$held": "done" } }))
            ]
        })
    }

    #[test]
    fn cli_plugin_filled_check_gates_a_step_and_replays_without_the_plugin() {
        let dir = scratch("cli-plugin-check").unwrap();
        let canary = dir.join("launches.log");
        let scen = dir.join("s.scenario.json");
        fs::write(&scen, scenario().to_string()).unwrap();
        let outcome = fixture::run(&scen, None, &[]).unwrap();
        let ScenarioOutcome::Unsupported { reasons } = outcome else {
            panic!("expected unsupported without the plugin, got {outcome:?}");
        };
        let reasons = format!("{reasons:?}");
        assert!(reasons.contains("check.computed"), "{reasons}");
        let plugin = script(canary.to_str().unwrap());
        let guild = Stdio {
            namespace: "guild",
            exec: "/bin/sh",
            args: &["-c", &plugin],
        };
        let home = Home::new("cli-plugin-check-home", "plugin-check");
        let trail = home.place(&scen, &[guild]);
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);
        home.seat("s-000001")
            .arg("replay")
            .assert()
            .code(0)
            .stdout(contains(format!(
                "REPLAY_OK plugin-check ({}): 2 cases,",
                trail.display()
            )));
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);
    }
}
