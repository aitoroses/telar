#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use telar_scratch::scratch;

    const SPEC: &str = include_str!("../../../docs/design/examples/t7a-plugin-check.spec.json");

    fn script(canary: &str) -> String {
        format!(
            concat!(
                "echo x >> '{}';",
                r#"echo '{{"type":"declare","v":1,"name":"maj","fills":["check:guild.majority"]}}';"#,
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

    fn telar() -> Command {
        Command::cargo_bin("telar").unwrap()
    }

    #[test]
    fn cli_plugin_filled_check_gates_a_step_and_replays_without_the_plugin() {
        let dir = scratch("cli-plugin-check").unwrap();
        let (canary, trail) = (dir.join("launches.log"), dir.join("out.sqlite"));
        let scen = dir.join("s.scenario.json");
        fs::write(&scen, scenario().to_string()).unwrap();
        let scen = scen.to_str().unwrap();
        telar()
            .args(["scenario", "run", scen])
            .assert()
            .code(2)
            .stderr(contains("check.computed"));
        let plugin = script(canary.to_str().unwrap());
        telar()
            .args(["scenario", "run", "--plugin", "guild", "--exec", "/bin/sh"])
            .args(["--arg", "-c", "--arg", &plugin])
            .args(["--trail", trail.to_str().unwrap(), "--", scen])
            .assert()
            .code(0)
            .stdout(contains("PASSED"))
            .stdout(contains("replay ok"));
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);
        telar()
            .args(["scenario", "replay", trail.to_str().unwrap()])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);
    }
}
