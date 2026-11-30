#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use telar_core::protocol::{canonicalize_json, sha256_hex};
    use telar_scenario::fixture::{installation, run, write_trail};
    use telar_scenario::runner::ScenarioOutcome;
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
        write_trail(&file, &trail, &[]).unwrap();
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
        let telar = || {
            let mut cmd = Command::cargo_bin("telar").unwrap();
            cmd.current_dir(&dir).env("PATH", "");
            cmd
        };
        telar()
            .args(["check", "scenario", file.to_str().unwrap()])
            .assert()
            .code(0)
            .stdout(contains("VALID"));
        fs::write(dir.join("installation.mjs"), installation(&[scenario])).unwrap();
        telar()
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        telar()
            .arg("test")
            .assert()
            .code(2)
            .stderr(contains("UNSUPPORTED test 0 (std-judgment/score):"))
            .stderr(contains("spec.checks.score-it.policy.evaluator"))
            .stderr(contains("check.computed"));
    }

    fn telar() -> Command {
        Command::cargo_bin("telar").unwrap()
    }

    fn write_scenario(dir: &Path, name: &str, spec: &Value, steps: &[Value]) -> String {
        let file = dir.join(format!("{name}.scenario.json"));
        let scenario = json!({ "format": "telar.scenario/1", "id": format!("std-judgment/{name}"),
                               "title": name, "spec": spec, "steps": steps });
        fs::write(&file, scenario.to_string()).unwrap();
        file.to_str().unwrap().to_owned()
    }

    #[test]
    fn a_trail_cut_before_the_deciding_check_fails_replay() {
        let dir = scratch("cut-deciding").unwrap();
        let mut steps = ship_it_seats();
        steps.push(answer(
            "cheap",
            ("yes", 0.95),
            &json!({ "states": { "$c": "settled-yes" } }),
        ));
        let file = write_scenario(&dir, "cut", &full_spec("choice-struct-3"), &steps);
        let trail = dir.join("t.sqlite");
        write_trail(Path::new(&file), &trail, &[]).unwrap();
        let trail = trail.to_str().unwrap();
        let conn = Connection::open(trail).unwrap();
        let first_check: i64 = conn
            .query_row(
                "SELECT MIN(seq) FROM facts WHERE kind = 'check-observed'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        conn.execute_batch(&format!(
            "DROP TRIGGER facts_no_delete; DELETE FROM facts WHERE seq >= {first_check};"
        ))
        .unwrap();
        drop(conn);
        telar()
            .args(["scenario", "replay", trail])
            .assert()
            .code(1)
            .stderr(contains("REPLAY_ERROR"))
            .stderr(contains("not taken"));
    }

    const REVIEW: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/review2");

    #[test]
    fn a_trail_live_could_never_write_fails_replay() {
        let dir = scratch("never-written").unwrap();
        for (name, reason) in [
            ("exclusive-altered", "hold together"),
            ("blocked-true-altered", "no exit of deciding state"),
            ("memo-any-conflict", "answered differently"),
        ] {
            let trail = dir.join(format!("{name}.sqlite"));
            fs::copy(format!("{REVIEW}/{name}.sqlite"), &trail).unwrap();
            telar()
                .args(["scenario", "replay", trail.to_str().unwrap()])
                .assert()
                .code(1)
                .stderr(contains("REPLAY_ERROR"))
                .stderr(contains(reason));
        }
    }

    #[test]
    fn a_ladder_with_string_or_extra_thresholds_is_invalid_before_play() {
        for (name, reason) in [("ladder-typed", "only numbers"), ("ladder-extra", "got 3")] {
            let file = format!("{REVIEW}/{name}.scenario.json");
            telar()
                .args(["check", "scenario"])
                .arg(&file)
                .assert()
                .code(1)
                .stderr(contains("INVALID"))
                .stderr(contains(reason));
            assert_invalid_before_play(&file, reason);
        }
    }

    fn assert_invalid_before_play(file: &str, reason: &str) {
        let outcome = run(Path::new(file), None, &[]).unwrap();
        let ScenarioOutcome::Invalid { errors } = outcome else {
            panic!("{file} played: {outcome:?}");
        };
        assert!(format!("{errors:?}").contains(reason), "{errors:?}");
    }

    fn strip_thresholds(value: &mut Value) {
        match value {
            Value::Object(map) => {
                if let Some(t) = map.get_mut("thresholds") {
                    *t = json!([]);
                }
                map.values_mut().for_each(strip_thresholds);
            }
            Value::Array(items) => items.iter_mut().for_each(strip_thresholds),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }

    #[test]
    fn a_ladder_with_too_few_thresholds_is_invalid_before_play() {
        let dir = scratch("short-thresholds").unwrap();
        let mut spec = full_spec("choice-struct-3");
        strip_thresholds(&mut spec["protocols"]);
        let mut steps = ship_it_seats();
        steps.push(answer(
            "cheap",
            ("yes", 0.95),
            &json!({ "states": { "$c": "settled-yes" } }),
        ));
        let file = write_scenario(&dir, "short", &spec, &steps);
        telar()
            .args(["check", "scenario"])
            .arg(&file)
            .assert()
            .code(1)
            .stderr(contains("INVALID"))
            .stderr(contains("needs 2 thresholds"));
        assert_invalid_before_play(&file, "needs 2 thresholds");
    }

    fn as_child(name: &str, outcomes: &Value, input: &Value) -> (Value, Value) {
        let mut spec = full_spec(name);
        let question = spec["root"].as_str().unwrap().to_owned();
        let role = serde_json::from_str::<Value>(VECTORS).unwrap()["vectors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == name)
            .unwrap()["input"]["rungs"][0]["role"]
            .clone();
        spec["schemas"]["outer-data"] = json!({ "kind": "struct", "fields": {} });
        spec["protocols"]["outer"] = json!({
            "states": ["start", "waiting", "done"], "start": "start", "final": ["done"],
            "data": "outer-data", "children": [question],
            "steps": [
                { "name": "spawn", "from": "start", "to": "waiting", "needs": [],
                  "then": [{ "kind": "open-child", "protocol": question, "forRole": role, "dataMap": {
                      "question": { "$literal": question }, "questionVersion": { "$literal": version() },
                      "outcomes": { "$literal": outcomes }, "input": { "$literal": input } } }] },
                { "name": "finish", "from": "waiting", "to": "done", "then": [],
                  "needs": [{ "kind": "children", "protocol": question, "condition": "ended", "allowEmpty": false }] }
            ] });
        let open = json!({ "input": { "kind": "open", "protocol": "outer", "data": {}, "as": "p" },
            "bind": { "ch": { "kind": "case", "protocol": question, "parent": "$p" } },
            "expect": { "result": { "ok": true }, "states": { "$ch": "asking-0" }, "data": { "$ch": {
                "inputHash": sha256_hex(&canonicalize_json(input).unwrap()) } } } });
        (spec, open)
    }

    #[test]
    fn every_published_vector_opens_as_a_child_with_its_input_hash_filled() {
        let (spec, open) = as_child("choice-struct-3", &json!(["yes", "no"]), &ship_it_input());
        drive("child-struct-3", &spec, &[open]);
        let (spec, open) = as_child("choice-string-1", &json!(["one", "split"]), &json!("which"));
        drive("child-string-1", &spec, &[open]);
        let dir = scratch("child-score-3").unwrap();
        let (spec, open) = as_child("kind-score-3", &json!(["agreed", "decided"]), &json!("x"));
        let file = write_scenario(&dir, "score", &spec, &[open]);
        telar()
            .args(["check", "scenario", &file])
            .assert()
            .code(0)
            .stdout(contains("VALID"));
    }
}
