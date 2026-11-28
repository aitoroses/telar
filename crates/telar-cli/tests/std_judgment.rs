#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use telar_core::protocol::{canonicalize_json, sha256_hex};
    use telar_scratch::scratch;
    use telar_std::judgment::JudgmentSpec;

    const VECTORS: &str = include_str!("../../../docs/design/examples/std-judgment-vectors.json");

    fn full_spec(name: &str) -> Value {
        let doc: Value = serde_json::from_str(VECTORS).unwrap();
        let vector = doc["vectors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == name)
            .unwrap();
        let mut spec = doc["specShell"].clone();
        spec["root"] = vector["input"]["question"].clone();
        let input: JudgmentSpec = serde_json::from_value(vector["input"].clone()).unwrap();
        input.generate().unwrap().install_into(&mut spec).unwrap();
        spec
    }

    fn version() -> String {
        sha256_hex("question-version")
    }

    fn open(question: &str, input: &Value) -> Value {
        json!({ "input": { "kind": "open", "protocol": question, "as": "c", "data": {
            "question": question, "questionVersion": version(),
            "outcomes": ["yes", "no"], "input": input } } })
    }

    fn seat(alias: &str, role: &str, label: &str) -> Value {
        json!({ "input": { "kind": "bind-seat", "binding": "all", "role": role,
                           "labels": { "rung": label }, "as": alias } })
    }

    fn answer(seat: &str, (option, probability): (&str, f64), expect: &Value) -> Value {
        json!({ "input": { "kind": "answer", "case": "$c", "seat": format!("${seat}"),
                           "payload": { "option": option, "probability": probability,
                                        "cost": 0.5, "rationale": format!("{option} at {probability}") } },
                "expect": expect })
    }

    fn record(
        question: &str,
        input: &Value,
        (seat, rung): (&str, u32),
        pick: (&str, f64),
    ) -> Value {
        json!({ "question": question, "questionVersion": version(),
                "inputHash": sha256_hex(&canonicalize_json(input).unwrap()),
                "seat": format!("${seat}"), "rung": rung, "cost": 0.5,
                "option": pick.0, "probability": pick.1 })
    }

    fn drive(name: &str, spec: &Value, steps: &[Value]) {
        let dir = scratch(name).unwrap();
        let (file, trail) = (dir.join("s.scenario.json"), dir.join("t.sqlite"));
        let scenario = json!({ "format": "telar.scenario/1", "id": format!("std-judgment/{name}"),
                               "title": name, "spec": spec, "steps": steps });
        fs::write(&file, scenario.to_string()).unwrap();
        let telar = || Command::cargo_bin("telar").unwrap();
        telar()
            .args(["check", "scenario", file.to_str().unwrap()])
            .assert()
            .code(0)
            .stdout(contains("VALID"));
        telar()
            .args([
                "scenario",
                "run",
                "--trail",
                trail.to_str().unwrap(),
                file.to_str().unwrap(),
            ])
            .assert()
            .code(0)
            .stdout(contains("PASSED"))
            .stdout(contains("replay ok"));
        telar()
            .args(["scenario", "replay", trail.to_str().unwrap()])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));
    }

    fn ship_it_input() -> Value {
        json!({ "title": "ship it", "lines": 3 })
    }

    fn ship_it_seats() -> Vec<Value> {
        vec![
            open("ship-it", &ship_it_input()),
            seat("cheap", "screener", "cheap"),
            seat("medium", "judge", "medium"),
            seat("strong", "judge", "strong"),
        ]
    }

    #[test]
    fn a_three_rung_ladder_climbs_to_the_last_rung() {
        let input = ship_it_input();
        let wrong = json!({ "result": { "ok": false, "code": "WRONG_SEAT_LABEL" } });
        let at = |state: &str| json!({ "states": { "$c": state } });
        let settled = json!({ "states": { "$c": "settled-yes" }, "data": { "$c": {
            "settled": "yes", "settledRungIndex": 2, "lastRationale": "yes at 0.4",
            "answers": [
                record("ship-it", &input, ("cheap", 0), ("yes", 0.5)),
                record("ship-it", &input, ("medium", 1), ("no", 0.6)),
                record("ship-it", &input, ("strong", 2), ("yes", 0.4))
            ] } } });
        let mut steps = ship_it_seats();
        steps.extend([
            answer("cheap", ("yes", 0.5), &at("asking-1")),
            answer("medium", ("no", 0.6), &at("asking-2")),
            answer("medium", ("yes", 0.4), &wrong),
            answer("strong", ("yes", 0.4), &settled),
        ]);
        drive("climb", &full_spec("choice-struct-3"), &steps);
    }

    #[test]
    fn ladder_stops_at_first_confident_rung() {
        let input = ship_it_input();
        let settled = json!({ "states": { "$c": "settled-no" }, "data": { "$c": {
            "settled": "no", "settledRungIndex": 0,
            "answers": [record("ship-it", &input, ("cheap", 0), ("no", 0.95))] } } });
        let mut steps = ship_it_seats();
        steps.push(answer("cheap", ("no", 0.95), &settled));
        drive("stops-at-rung-0", &full_spec("choice-struct-3"), &steps);
    }

    #[test]
    fn a_one_rung_ladder_settles_on_its_only_answer() {
        let input = json!("which one");
        let settled = json!({ "states": { "$c": "settled-split" }, "data": { "$c": {
            "settled": "split", "settledRungIndex": 0,
            "answers": [record("pick-one", &input, ("strong", 0), ("split", 0.1))] } } });
        let mut open = open("pick-one", &input);
        open["input"]["data"]["outcomes"] = json!(["one", "split"]);
        let steps = vec![
            open,
            seat("strong", "judge", "strong"),
            answer("strong", ("split", 0.1), &settled),
        ];
        drive("one-rung", &full_spec("choice-string-1"), &steps);
    }

    #[test]
    fn kind_score_3_is_valid_but_its_evaluator_is_an_unfilled_plugin_point() {
        let dir = scratch("score").unwrap();
        let file = dir.join("score.scenario.json");
        let scenario = json!({ "format": "telar.scenario/1", "id": "std-judgment/score", "title": "score",
                               "spec": full_spec("kind-score-3"), "steps": [open("score-it", &json!("x"))] });
        fs::write(&file, scenario.to_string()).unwrap();
        let file = file.to_str().unwrap();
        let telar = || Command::cargo_bin("telar").unwrap();
        telar()
            .args(["check", "scenario", file])
            .assert()
            .code(0)
            .stdout(contains("VALID"));
        telar()
            .args(["scenario", "run", file])
            .assert()
            .code(2)
            .stderr(contains("spec.checks.score-it.policy.evaluator"))
            .stderr(contains("check.computed"));
    }
}
