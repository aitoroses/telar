#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::prelude::PredicateBooleanExt;
    use predicates::str::contains;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use telar_scratch::scratch;

    const GATED_SPEC: &str = include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const GATED_SCENARIO: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/design/examples/t2-gated-check.scenario.json"
    );
    const GATED_SCENARIO_JSON: &str =
        include_str!("../../../docs/design/examples/t2-gated-check.scenario.json");
    const VECTORS_JSON: &str = include_str!("../../../docs/design/examples/t2-spec-vectors.json");

    fn telar_cmd() -> Command {
        Command::cargo_bin("telar").unwrap()
    }

    fn write_json(dir: &Path, name: &str, value: &Value) -> String {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, serde_json::to_string_pretty(value).unwrap()).unwrap();
        path.to_str().unwrap().to_owned()
    }

    fn inlined_gated() -> Value {
        let mut scen: Value = serde_json::from_str(GATED_SCENARIO_JSON).unwrap();
        scen["spec"] = serde_json::from_str(GATED_SPEC).unwrap();
        scen
    }

    #[test]
    fn version_flag_prints_package_version_and_rejects_extra_args() {
        let expected = format!("telar {}\n", env!("CARGO_PKG_VERSION"));
        telar_cmd()
            .arg("--version")
            .assert()
            .code(0)
            .stdout(expected)
            .stderr("");

        telar_cmd()
            .args(["--version", "extra"])
            .assert()
            .code(1)
            .stdout("")
            .stderr(contains("usage:"));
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

    #[test]
    fn f1_answer_arg_inside_any_exits_two_unsupported_not_passed() {
        let dir = scratch("cli-f1").unwrap();
        let mut scen = inlined_gated();
        scen["spec"]["protocols"]["release"]["steps"][0]["needs"] = json!([{
            "kind": "any",
            "of": [
                { "kind": "check", "check": "release.ci-green", "args": { "version": { "$field": "version" } } },
                { "kind": "check", "check": "release.ci-green", "args": { "version": { "$answer": "version" } } }
            ]
        }]);
        let path = write_json(&dir, "f1.scenario.json", &scen);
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
            .stderr(contains(
                "spec.protocols.release.steps[0].needs[0].of[1].args.version",
            ))
            .stderr(contains("need.check.answer-arg"));
    }

    #[test]
    fn a_plugin_evaluator_validates_but_exits_two_unsupported() {
        let dir = scratch("cli-computed").unwrap();
        let mut scen = inlined_gated();
        scen["spec"]["checks"]["release.ci-green"]["evaluator"] = json!("guild.majority");
        let path = write_json(&dir, "computed.scenario.json", &scen);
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
            .stderr(contains("spec.checks.release.ci-green.evaluator"))
            .stderr(contains("check.computed"));
    }

    fn compare_gated() -> Value {
        let num = json!({ "schema": { "kind": "number" } });
        json!({
            "format": "telar.scenario/1", "id": "t7a/compare-gated", "title": "a std compare check gates a step",
            "spec": {
                "format": "telar.spec/1", "name": "compare-gated", "governedBy": "ops",
                "schemas": {
                    "data": { "kind": "struct", "fields": { "score": num, "limit": num } },
                    "cmp-args": { "kind": "struct", "fields": {
                        "left": num, "right": num,
                        "op": { "schema": { "kind": "enum", "values": ["eq", "ne", "lt", "le", "gt", "ge"] } }
                    } }
                },
                "classes": { "ops": { "authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false } },
                "roles": { "lead": { "view": "all" } },
                "checks": { "gate.over": { "input": "cmp-args", "evaluator": "telar.std/compare/1" } },
                "actions": {}, "messages": {}, "root": "gate",
                "protocols": { "gate": {
                    "states": ["checking", "passed"], "start": "checking", "final": ["passed"],
                    "data": "data", "openData": "data", "children": [],
                    "steps": [{ "name": "pass", "from": "checking", "to": "passed", "then": [],
                        "needs": [{ "kind": "check", "check": "gate.over", "args": {
                            "left": { "$field": "score" }, "op": { "$literal": "gt" }, "right": { "$field": "limit" }
                        } }] }]
                } },
                "roster": { "seating": {}, "caps": {}, "grants": {} }
            },
            "world": { "clockStart": "2026-01-01T00:00:00Z" },
            "steps": [
                { "input": { "kind": "open", "protocol": "gate", "data": { "score": 5, "limit": 3 }, "as": "g1" },
                  "expect": { "result": { "ok": true }, "states": { "$g1": "passed" }, "phases": { "$g1": "closed" },
                    "trail": { "sequence": [
                        { "kind": "check-observed", "case": "$g1", "check": "gate.over", "ok": true },
                        { "kind": "step-taken", "case": "$g1", "from": "checking", "to": "passed" }
                    ] } } },
                { "input": { "kind": "open", "protocol": "gate", "data": { "score": 1, "limit": 3 } },
                  "expect": { "result": { "ok": false, "code": "NO_DECISION" } } }
            ]
        })
    }

    #[test]
    fn a_compare_gated_step_passes_and_its_trail_replays_in_a_fresh_process() {
        let dir = scratch("cli-compare").unwrap();
        let path = write_json(&dir, "compare.scenario.json", &compare_gated());
        let trail = dir.join("compare.sqlite");
        telar_cmd()
            .args(["scenario", "run", "--trail", trail.to_str().unwrap(), &path])
            .assert()
            .code(0)
            .stdout(contains("PASSED"))
            .stdout(contains("replay ok"));
        telar_cmd()
            .args(["scenario", "replay", trail.to_str().unwrap()])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));
        let conn = Connection::open(&trail).unwrap();
        conn.execute_batch(
            "DROP TRIGGER facts_no_update; \
             UPDATE facts SET payload = replace(payload, '\"ok\":true', '\"ok\":false') \
             WHERE kind = 'check-observed';",
        )
        .unwrap();
        drop(conn);
        telar_cmd()
            .args(["scenario", "replay", trail.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("REPLAY_ERROR"));
    }

    #[test]
    fn f2_replay_rejects_missing_unrelated_and_flag_without_creating_files() {
        let dir = scratch("cli-f2").unwrap();
        let missing = dir.join("does-not-exist.sqlite");
        telar_cmd()
            .args(["scenario", "replay", missing.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("REPLAY_ERROR"));
        assert!(!missing.exists());

        let unrelated = dir.join("unrelated.sqlite");
        let conn = Connection::open(&unrelated).unwrap();
        conn.execute_batch("CREATE TABLE notes (body TEXT);")
            .unwrap();
        drop(conn);
        telar_cmd()
            .args(["scenario", "replay", unrelated.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("REPLAY_ERROR"));

        telar_cmd()
            .current_dir(&dir)
            .args(["scenario", "replay", "--help"])
            .assert()
            .code(1)
            .stderr(contains("unknown flag --help"));
        assert!(!dir.join("--help").exists());
    }

    #[test]
    fn f3_and_f4_replay_rejects_truncated_close_and_duplicate_payload_key() {
        let dir = scratch("cli-f3-f4").unwrap();
        let base_trail = dir.join("base.sqlite");
        telar_cmd()
            .args([
                "scenario",
                "run",
                GATED_SCENARIO,
                "--trail",
                base_trail.to_str().unwrap(),
            ])
            .assert()
            .code(0);

        let f3_trail = dir.join("f3.sqlite");
        fs::copy(&base_trail, &f3_trail).unwrap();
        let conn = Connection::open(&f3_trail).unwrap();
        conn.execute_batch(
            "DROP TRIGGER facts_no_delete; DELETE FROM facts WHERE kind = 'case-closed';",
        )
        .unwrap();
        drop(conn);
        telar_cmd()
            .args(["scenario", "replay", f3_trail.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("REPLAY_ERROR"));

        let f4_trail = dir.join("f4.sqlite");
        fs::copy(&base_trail, &f4_trail).unwrap();
        let conn = Connection::open(&f4_trail).unwrap();
        conn.execute_batch(
            "DROP TRIGGER facts_no_update; \
             UPDATE facts SET payload = replace(payload, '\"ok\":true', '\"ok\":false,\"ok\":true') \
             WHERE kind = 'check-observed' AND payload LIKE '%\"ok\":true%';",
        )
        .unwrap();
        drop(conn);
        telar_cmd()
            .args(["scenario", "replay", f4_trail.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("REPLAY_ERROR"))
            .stderr(contains("duplicate object key"));
    }

    #[test]
    fn f5_and_b2_malformed_world_stub_and_expect_fields_fail_check() {
        let dir = scratch("cli-f5-b2").unwrap();
        let mut f5 = inlined_gated();
        f5["world"] = json!({ "checks": { "release.ci-green": { "default": "not-a-boolean" } } });
        let f5_path = write_json(&dir, "f5.scenario.json", &f5);
        telar_cmd()
            .args(["check", "scenario", &f5_path])
            .assert()
            .code(1)
            .stderr(contains("world.checks.release.ci-green.default"));

        let mut b2 = inlined_gated();
        b2["steps"][0]["expect"] = json!({
            "debts": 123,
            "extensions": { "guild.configErrors": [] },
            "world": { "calls": false }
        });
        let b2_path = write_json(&dir, "b2.scenario.json", &b2);
        telar_cmd()
            .args(["check", "scenario", &b2_path])
            .assert()
            .code(1)
            .stderr(contains("steps[0].expect.debts"))
            .stderr(contains("steps[0].expect.extensions.guild.configErrors"))
            .stderr(contains("steps[0].expect.world.calls"));
    }

    #[test]
    fn b4_subdirectory_scenario_resolves_parent_relative_spec_within_cwd() {
        let dir = scratch("cli-b4").unwrap();
        let spec: Value = serde_json::from_str(GATED_SPEC).unwrap();
        write_json(&dir, "shared.spec.json", &spec);
        let mut scen: Value = serde_json::from_str(GATED_SCENARIO_JSON).unwrap();
        scen["spec"] = json!("../shared.spec.json");
        write_json(&dir, "sub/s.scenario.json", &scen);

        telar_cmd()
            .current_dir(&dir)
            .args(["check", "scenario", "sub/s.scenario.json"])
            .assert()
            .code(0)
            .stdout(contains("VALID"));
        telar_cmd()
            .current_dir(&dir)
            .args(["scenario", "run", "sub/s.scenario.json"])
            .assert()
            .code(0)
            .stdout(contains("PASSED"));
    }

    #[test]
    fn bn2_bounded_cycle_admits_on_check_and_passes_on_run() {
        let dir = scratch("cli-bn2").unwrap();
        let vectors: Value = serde_json::from_str(VECTORS_JSON).unwrap();
        let bounded = json!({
            "format": "telar.scenario/1",
            "id": "t2/bounded-cycle",
            "title": "bounded cycle admitted statically and executed in T5a",
            "spec": vectors["hashVectors"][2]["spec"].clone(),
            "steps": [
                { "input": { "kind": "open", "protocol": "release", "data": { "version": "1.0.0" }, "as": "r1" } }
            ]
        });
        let bounded_path = write_json(&dir, "bounded.scenario.json", &bounded);
        telar_cmd()
            .args(["check", "scenario", &bounded_path])
            .assert()
            .code(0);
        telar_cmd()
            .args(["scenario", "run", &bounded_path])
            .assert()
            .code(0)
            .stdout(contains("PASSED"));
    }

    #[test]
    fn future_fields_and_unsupported_inputs_list_reasons_loudly() {
        let dir = scratch("cli-unsupported").unwrap();
        let vectors: Value = serde_json::from_str(VECTORS_JSON).unwrap();
        let future = json!({
            "format": "telar.scenario/1",
            "id": "t2/loud-unsupported",
            "title": "lists remaining unsupported features and exits 2 by default",
            "spec": vectors["hashVectors"][6]["spec"].clone(),
            "steps": [
                { "input": { "kind": "open", "protocol": "release", "data": { "version": "1.0.0" }, "as": "r1" } },
                { "input": { "kind": "bind-seat", "binding": "case", "role": "owner", "case": "$r1", "as": "s1" } },
                { "input": { "kind": "answer", "case": "$r1", "seat": "$s1", "payload": {} } },
                { "input": { "kind": "guild.config-check", "target": "demo" } }
            ]
        });
        let future_path = write_json(&dir, "future.scenario.json", &future);
        telar_cmd()
            .args(["check", "scenario", &future_path])
            .assert()
            .code(0);
        telar_cmd()
            .args(["scenario", "run", &future_path])
            .assert()
            .code(2)
            .stderr(contains("spec.actions"))
            .stderr(contains("input.guild.config-check"));
    }

    #[test]
    fn rejected_admission_unbounded_cycle_and_corrupt_trail_fail_with_exit_one() {
        let dir = scratch("cli-errors").unwrap();
        let vectors: Value = serde_json::from_str(VECTORS_JSON).unwrap();
        let rejected = json!({
            "format": "telar.scenario/1",
            "id": "t2/rejected-pattern",
            "title": "string pattern disallowed in m1",
            "spec": vectors["rejectedAdmissionVectors"][0]["spec"].clone(),
            "steps": [
                { "input": { "kind": "open", "protocol": "release", "data": { "version": "1.0.0" }, "as": "r1" } }
            ]
        });
        let rejected_path = write_json(&dir, "rejected.scenario.json", &rejected);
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
        let unbounded = json!({
            "format": "telar.scenario/1",
            "id": "t2/unbounded-cycle",
            "title": "unbounded cycle fails static admission",
            "spec": unbounded_spec,
            "steps": [
                { "input": { "kind": "open", "protocol": "release", "data": { "version": "1.0.0" }, "as": "r1" } }
            ]
        });
        let unbounded_path = write_json(&dir, "unbounded.scenario.json", &unbounded);
        telar_cmd()
            .args(["check", "scenario", &unbounded_path])
            .assert()
            .code(1)
            .stderr(contains("spec.protocols.release.steps"));

        let corrupt = dir.join("corrupt.sqlite");
        fs::write(&corrupt, b"not a valid sqlite database").unwrap();
        telar_cmd()
            .args(["scenario", "replay", corrupt.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("REPLAY_ERROR"));
    }

    #[test]
    fn n2_cases_admission_failures_emit_no_spurious_roster_unknown_role() {
        let dir = scratch("cli-n2").unwrap();
        let mut ref_cycle = inlined_gated();
        ref_cycle["spec"]["schemas"]["a-ref"] = json!({ "kind": "ref", "schema": "b-ref" });
        ref_cycle["spec"]["schemas"]["b-ref"] = json!({ "kind": "ref", "schema": "a-ref" });
        ref_cycle["spec"]["roster"]["seating"] =
            json!({ "owner": { "provider": "p", "model": "m", "effort": "low" } });
        let cycle_path = write_json(&dir, "ref-cycle.scenario.json", &ref_cycle);
        telar_cmd()
            .args(["check", "scenario", &cycle_path])
            .assert()
            .code(1)
            .stderr(contains("spec.schemas.a-ref"))
            .stderr(contains("cyclic schema ref"))
            .stderr(contains("spec.roster.seating").not());

        let mut bad_profile = inlined_gated();
        bad_profile["spec"]["profile"] = json!("m2");
        bad_profile["spec"]["roster"]["seating"] =
            json!({ "owner": { "provider": "p", "model": "m", "effort": "low" } });
        let profile_path = write_json(&dir, "bad-profile.scenario.json", &bad_profile);
        telar_cmd()
            .args(["check", "scenario", &profile_path])
            .assert()
            .code(1)
            .stderr(contains("spec.profile"))
            .stderr(contains("spec.roster.seating").not());
    }

    #[test]
    fn f12_and_f13_non_integer_numbers_and_same_step_bind_order() {
        let dir = scratch("cli-f12-f13").unwrap();
        let mut with_count = inlined_gated();
        with_count["steps"][1]["expect"]["trail"]["counts"] =
            json!([{ "match": { "kind": "case-opened" }, "equals": 999 }]);
        let bad_count = dir.join("noninteger-count.json");
        let raw_count = with_count.to_string().replace("999", "1.00000000000000001");
        fs::write(&bad_count, raw_count).unwrap();
        telar_cmd()
            .args(["check", "scenario", bad_count.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("steps[1].expect.trail.counts[0].equals"));

        let bad_clock = dir.join("noninteger-clock.json");
        let raw_clock = inlined_gated()
            .to_string()
            .replace("5000", "0.99999999999999999");
        fs::write(&bad_clock, raw_clock).unwrap();
        telar_cmd()
            .args(["check", "scenario", bad_clock.to_str().unwrap()])
            .assert()
            .code(1)
            .stderr(contains("steps[3].input.advanceMs"));

        for (name, c, seat) in [
            ("z.json", "z-case", "a-seat"),
            ("a.json", "a-case", "z-seat"),
        ] {
            let mut scen = inlined_gated();
            scen["steps"] = json!([{
                "input": { "kind": "open", "protocol": "release", "data": { "version": "1.0.0" }, "as": "r1" },
                "bind": {
                    c: { "kind": "case", "protocol": "release" },
                    seat: { "kind": "seat", "role": "owner", "case": format!("${c}") }
                }
            }]);
            let p = write_json(&dir, name, &scen);
            telar_cmd()
                .args(["check", "scenario", &p])
                .assert()
                .code(0)
                .stdout(contains("VALID"));
        }
    }

    #[test]
    fn f14_integer_cap_enforced_at_cli_scenario_seam() {
        let dir = scratch("cli-f14").unwrap();
        let write_bound = |name: &str, raw_max: &str| {
            let mut scen = inlined_gated();
            scen["spec"]["protocols"]["release"]["steps"][0]["bound"] =
                json!({ "max": 777, "onLimit": "owner" });
            let p = dir.join(name);
            fs::write(&p, scen.to_string().replace("777", raw_max)).unwrap();
            p.to_str().unwrap().to_owned()
        };
        for (name, val) in [
            ("bound-a.json", "9007199254740992.0"),
            ("bound-b.json", "9007199254740993.0"),
        ] {
            let p = write_bound(name, val);
            telar_cmd()
                .args(["check", "scenario", &p])
                .assert()
                .code(1)
                .stderr(contains("spec.protocols.release.steps[0].bound.max"));
        }
        let ok_p = write_bound("bound-max.json", "9007199254740991");
        telar_cmd()
            .args(["check", "scenario", &ok_p])
            .assert()
            .code(0)
            .stdout(contains("VALID"));
        telar_cmd()
            .args(["scenario", "run", &ok_p])
            .assert()
            .code(0)
            .stdout(contains("PASSED"));
    }

    fn write_bind_step(dir: &Path, name: &str, bind: &Value) -> String {
        let mut scen = inlined_gated();
        scen["steps"] = json!([{
            "input": { "kind": "open", "protocol": "release", "data": { "version": "1.0.0" }, "as": "r1" },
            "bind": bind
        }]);
        write_json(dir, name, &scen)
    }

    #[test]
    fn f15_same_step_bind_cycles_rejected_and_acyclic_forward_refs_kept() {
        let dir = scratch("cli-f15").unwrap();
        let self_p = write_bind_step(
            &dir,
            "self.json",
            &json!({ "self": { "kind": "case", "protocol": "release", "parent": "$self" } }),
        );
        telar_cmd()
            .args(["check", "scenario", &self_p])
            .assert()
            .code(1)
            .stderr(contains("steps[0].bind.self.parent"));
        let mutual_p = write_bind_step(
            &dir,
            "mutual.json",
            &json!({
                "a": { "kind": "case", "protocol": "release", "parent": "$b" },
                "b": { "kind": "case", "protocol": "release", "parent": "$a" }
            }),
        );
        for args in [
            ["check", "scenario", &mutual_p],
            ["scenario", "run", &mutual_p],
        ] {
            telar_cmd()
                .args(args)
                .assert()
                .code(1)
                .stderr(contains("steps[0].bind.a.parent"))
                .stderr(contains("steps[0].bind.b.parent"));
        }
        let fwd_p = write_bind_step(
            &dir,
            "fwd.json",
            &json!({
                "a-child": { "kind": "case", "protocol": "release", "parent": "$z-parent" },
                "z-parent": { "kind": "case", "protocol": "release", "parent": "$r1" },
                "a-seat": { "kind": "seat", "role": "owner", "case": "$z-parent" }
            }),
        );
        telar_cmd()
            .args(["check", "scenario", &fwd_p])
            .assert()
            .code(0)
            .stdout(contains("VALID"));
    }

    fn brief_seats_scenario() -> Value {
        let parity: Value = serde_json::from_str(include_str!(
            "../../../docs/design/examples/std-brief-parity.json"
        ))
        .unwrap();
        json!({
            "format": "telar.scenario/1",
            "id": "t5a/cli-brief-seats",
            "title": "CLI std brief validator and scripted seats fresh replay",
            "spec": {
                "format": "telar.spec/1", "name": "cli-t5a", "governedBy": "ops",
                "schemas": {
                    "typed-ref": { "kind": "struct", "fields": { "kind": { "schema": { "kind": "string", "nonEmpty": true } }, "id": { "schema": { "kind": "string", "nonEmpty": true } }, "title": { "schema": { "kind": "string", "nonEmpty": true } } } },
                    "brief-opt": { "kind": "struct", "fields": { "id": { "schema": { "kind": "string", "nonEmpty": true } }, "label": { "schema": { "kind": "string", "nonEmpty": true } }, "consequence": { "schema": { "kind": "string", "nonEmpty": true } } } },
                    "std-brief": { "kind": "struct", "validator": "telar.std/brief/1", "fields": { "headline": { "schema": { "kind": "string", "nonEmpty": true } }, "context": { "schema": { "kind": "string", "nonEmpty": true } }, "ask": { "schema": { "kind": "string", "nonEmpty": true } }, "options": { "schema": { "kind": "array", "nonEmpty": true, "item": { "kind": "ref", "schema": "brief-opt" } } }, "recommendation": { "schema": { "kind": "struct", "fields": { "optionId": { "schema": { "kind": "string", "nonEmpty": true } }, "reason": { "schema": { "kind": "string", "nonEmpty": true } } } } }, "evidence": { "schema": { "kind": "array", "item": { "kind": "ref", "schema": "typed-ref" } } }, "urgency": { "schema": { "kind": "enum", "values": ["low", "normal", "blocking"] } } } },
                    "c-data": { "kind": "struct", "fields": { "title": { "schema": { "kind": "string", "nonEmpty": true } } } }
                },
                "classes": { "ops": { "authorizedRoles": ["owner"], "requires": [], "admitsImpossible": false } },
                "roles": { "owner": { "view": "all" } },
                "checks": {}, "actions": {}, "messages": {}, "root": "conv",
                "protocols": { "conv": { "states": ["open", "done"], "start": "open", "final": ["done"], "data": "c-data", "children": [], "steps": [{ "name": "submit", "from": "open", "to": "done", "needs": [{ "kind": "answer", "roles": ["owner"], "shape": "std-brief" }], "then": [] }] } },
                "roster": { "seating": {}, "caps": {}, "grants": {} }
            },
            "world": { "seats": { "owner": [{ "onCase": "$c1", "onShape": "std-brief", "payload": parity["valid"][0]["payload"] }] } },
            "steps": [
                { "input": { "kind": "open", "protocol": "conv", "data": { "title": "go" }, "as": "c1" } },
                { "input": { "kind": "bind-seat", "binding": "all", "role": "owner", "as": "s1" }, "expect": { "phases": { "$c1": "closed" } } }
            ]
        })
    }

    #[test]
    fn t5a_cli_runs_brief_and_scripted_seats_and_replays_fresh_process() {
        let dir = scratch("cli-t5a-brief").unwrap();
        let trail = dir.join("t5a.sqlite");
        let mut scen = brief_seats_scenario();
        let path = write_json(&dir, "t5a.scenario.json", &scen);
        telar_cmd()
            .args(["scenario", "run", &path, "--trail", trail.to_str().unwrap()])
            .assert()
            .code(0)
            .stdout(contains("PASSED"))
            .stdout(contains("replay ok"));
        telar_cmd()
            .args(["scenario", "replay", trail.to_str().unwrap()])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));
        scen["spec"]["schemas"]["std-brief"]["validator"] = json!("custom.unknown/check/1");
        let u_path = write_json(&dir, "unreg.scenario.json", &scen);
        telar_cmd()
            .args(["scenario", "run", &u_path])
            .assert()
            .code(2)
            .stderr(contains("UNSUPPORTED"))
            .stderr(contains("validator:custom.unknown/check/1"));
    }
}
