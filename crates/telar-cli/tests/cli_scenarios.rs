#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use telar_scratch::scratch;

    const GATED_SCENARIO: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/design/examples/t2-gated-check.scenario.json"
    );
    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");

    fn telar_cmd() -> Command {
        Command::cargo_bin("telar").unwrap()
    }

    fn write_json(dir: &Path, name: &str, value: &Value) -> String {
        let path = dir.join(name);
        fs::write(&path, serde_json::to_string_pretty(value).unwrap()).unwrap();
        path.to_str().unwrap().to_owned()
    }

    #[test]
    fn gated_check_example_validates_runs_and_replays_from_fresh_process() {
        let dir = scratch("cli-gated").unwrap();
        let trail = dir.join("trail.sqlite");

        telar_cmd()
            .args(["check", "scenario", GATED_SCENARIO])
            .assert()
            .code(0)
            .stdout(contains("VALID"))
            .stdout(contains("t2/check-gated-release"));

        telar_cmd()
            .args([
                "scenario",
                "run",
                GATED_SCENARIO,
                "--trail",
                trail.to_str().unwrap(),
            ])
            .assert()
            .code(0)
            .stdout(contains("PASSED"))
            .stdout(contains("replay ok"));

        telar_cmd()
            .args(["scenario", "replay", trail.to_str().unwrap()])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"))
            .stdout(contains("2 cases"));
    }

    fn any_check_scenario_json() -> Value {
        json!({
            "format": "telar.scenario/1",
            "id": "t2/any-check",
            "title": "any check step advances on second branch",
            "spec": {
                "format": "telar.spec/1",
                "name": "any-check-spec",
                "governedBy": "spec-change",
                "schemas": {
                    "d": { "kind": "struct", "fields": { "v": { "schema": { "kind": "string", "nonEmpty": true } } } }
                },
                "classes": { "spec-change": { "authorizedRoles": ["owner"], "requires": [], "admitsImpossible": false } },
                "roles": { "owner": { "view": "all" } },
                "checks": { "c1": { "input": "d" }, "c2": { "input": "d" } },
                "actions": {}, "messages": {}, "root": "p",
                "protocols": {
                    "p": {
                        "states": ["open", "done"], "start": "open", "final": ["done"], "data": "d", "children": [],
                        "steps": [{
                            "name": "finish", "from": "open", "to": "done",
                            "needs": [{
                                "kind": "any",
                                "of": [
                                    { "kind": "check", "check": "c1", "args": { "v": { "$field": "v" } } },
                                    { "kind": "check", "check": "c2", "args": { "v": { "$field": "v" } } }
                                ]
                            }],
                            "then": []
                        }]
                    }
                },
                "roster": { "seating": {}, "caps": {}, "grants": {} }
            },
            "steps": [
                { "input": { "kind": "open", "protocol": "p", "data": { "v": "1" }, "as": "k" } },
                {
                    "input": { "kind": "world-event", "event": { "kind": "check", "check": "c2", "args": { "v": "1" }, "ok": true } },
                    "expect": { "states": { "$k": "done" }, "phases": { "$k": "closed" } }
                }
            ]
        })
    }

    #[test]
    fn any_check_scenario_passes_and_replays_from_fresh_process() {
        let dir = scratch("cli-any").unwrap();
        let trail = dir.join("any.sqlite");
        let path = write_json(&dir, "any.scenario.json", &any_check_scenario_json());
        telar_cmd()
            .args(["scenario", "run", &path, "--trail", trail.to_str().unwrap()])
            .assert()
            .code(0)
            .stdout(contains("PASSED"));
        telar_cmd()
            .args(["scenario", "replay", trail.to_str().unwrap()])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));
    }

    #[test]
    fn bn2_bounded_cycle_admits_on_check_and_reports_unsupported_on_run() {
        let dir = scratch("cli-bn2").unwrap();
        let vectors: Value = serde_json::from_str(VECTORS_JSON).unwrap();
        let bounded_spec = vectors["hashVectors"][2]["spec"].clone();
        let scenario = json!({
            "format": "telar.scenario/1",
            "id": "t2/bounded-cycle",
            "title": "bounded cycle admitted statically, refused as unsupported at runtime",
            "spec": bounded_spec,
            "steps": [
                { "input": { "kind": "open", "protocol": "release", "data": { "version": "1.0.0" }, "as": "r1" } }
            ]
        });
        let path = write_json(&dir, "bounded.scenario.json", &scenario);

        telar_cmd()
            .args(["check", "scenario", &path])
            .assert()
            .code(0)
            .stdout(contains("VALID"));
        telar_cmd()
            .args(["scenario", "run", &path])
            .assert()
            .code(2)
            .stderr(contains("UNSUPPORTED"))
            .stderr(contains("step.bound"));
        telar_cmd()
            .args(["scenario", "run", "--allow-unsupported", &path])
            .assert()
            .code(0);
    }

    #[test]
    fn future_field_vector_and_unsupported_inputs_list_every_reason_loudly() {
        let dir = scratch("cli-unsupported").unwrap();
        let vectors: Value = serde_json::from_str(VECTORS_JSON).unwrap();
        let future_spec = vectors["hashVectors"][6]["spec"].clone();
        let scenario = json!({
            "format": "telar.scenario/1",
            "id": "t2/loud-unsupported",
            "title": "lists every unsupported feature and exits 2 by default",
            "spec": future_spec,
            "steps": [
                { "input": { "kind": "open", "protocol": "release", "data": { "version": "1.0.0" }, "as": "r1" } },
                { "input": { "kind": "bind-seat", "binding": "case", "role": "owner", "case": "$r1", "as": "s1" } },
                { "input": { "kind": "answer", "case": "$r1", "seat": "$s1", "payload": {} } },
                { "input": { "kind": "guild.config-check", "target": "demo" } }
            ]
        });
        let path = write_json(&dir, "unsupported.scenario.json", &scenario);

        telar_cmd()
            .args(["check", "scenario", &path])
            .assert()
            .code(0);
        telar_cmd()
            .args(["scenario", "run", &path])
            .assert()
            .code(2)
            .stderr(contains("UNSUPPORTED"))
            .stderr(contains("spec.actions"))
            .stderr(contains("protocol.roleViews"))
            .stderr(contains("input.answer"))
            .stderr(contains("input.guild.config-check"));
        telar_cmd()
            .args(["scenario", "run", "--allow-unsupported", &path])
            .assert()
            .code(0);
    }

    #[test]
    fn invalid_scenarios_fail_with_field_paths_and_exit_one() {
        let dir = scratch("cli-invalid").unwrap();
        let bad_json = dir.join("malformed.scenario.json");
        fs::write(&bad_json, "{ not json").unwrap();
        telar_cmd()
            .args(["check", "scenario", bad_json.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("INVALID"));

        let dup_keys = dir.join("dup.scenario.json");
        fs::write(
            &dup_keys,
            r#"{"format":"telar.scenario/1","format":"telar.scenario/1"}"#,
        )
        .unwrap();
        telar_cmd()
            .args(["check", "scenario", dup_keys.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("duplicate object key"));

        let vectors: Value = serde_json::from_str(VECTORS_JSON).unwrap();
        let base_spec = vectors["hashVectors"][0]["spec"].clone();
        let bad_refs = json!({
            "format": "telar.scenario/1",
            "id": "t2/bad-refs",
            "title": "unknown state and unbound alias",
            "spec": base_spec,
            "steps": [
                { "input": { "kind": "open", "protocol": "release", "data": { "version": "1.0.0" }, "as": "r1" } },
                {
                    "input": { "kind": "cancel", "case": "$missing", "reason": "nope" },
                    "expect": { "states": { "$r1": "no-such-state" } }
                }
            ]
        });
        let bad_path = write_json(&dir, "bad-refs.scenario.json", &bad_refs);
        telar_cmd()
            .args(["check", "scenario", &bad_path])
            .assert()
            .code(1)
            .stderr(contains("steps[1].input.case"))
            .stderr(contains("steps[1].expect.states.$r1"));
    }

    #[test]
    fn rejected_admission_and_unbounded_cycle_fail_check_scenario() {
        let dir = scratch("cli-rejected-admit").unwrap();
        let vectors: Value = serde_json::from_str(VECTORS_JSON).unwrap();
        let rejected_spec = vectors["rejectedAdmissionVectors"][0]["spec"].clone();
        let rejected_scenario = json!({
            "format": "telar.scenario/1",
            "id": "t2/rejected-pattern",
            "title": "string pattern disallowed in m1",
            "spec": rejected_spec,
            "steps": [
                { "input": { "kind": "open", "protocol": "release", "data": { "version": "1.0.0" }, "as": "r1" } }
            ]
        });
        let rejected_path = write_json(&dir, "rejected-pattern.scenario.json", &rejected_scenario);
        telar_cmd()
            .args(["check", "scenario", &rejected_path])
            .assert()
            .code(1)
            .stderr(contains(
                "spec.schemas.release-data.fields.version.schema.pattern",
            ));

        let mut unbounded_spec = vectors["hashVectors"][2]["spec"].clone();
        unbounded_spec["protocols"]["release"]["steps"][2]
            .as_object_mut()
            .unwrap()
            .remove("bound");
        let unbounded_scenario = json!({
            "format": "telar.scenario/1",
            "id": "t2/unbounded-cycle",
            "title": "unbounded cycle fails static admission",
            "spec": unbounded_spec,
            "steps": [
                { "input": { "kind": "open", "protocol": "release", "data": { "version": "1.0.0" }, "as": "r1" } }
            ]
        });
        let unbounded_path = write_json(&dir, "unbounded.scenario.json", &unbounded_scenario);
        telar_cmd()
            .args(["check", "scenario", &unbounded_path])
            .assert()
            .code(1)
            .stderr(contains("spec.protocols.release.steps"));
    }

    #[test]
    fn corrupt_trail_file_fails_replay_cli_with_exit_one() {
        let dir = scratch("cli-corrupt-trail").unwrap();
        let corrupt = dir.join("corrupt.sqlite");
        fs::write(&corrupt, b"not a valid sqlite database").unwrap();
        telar_cmd()
            .args(["scenario", "replay", corrupt.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("REPLAY_ERROR"));
    }
}
