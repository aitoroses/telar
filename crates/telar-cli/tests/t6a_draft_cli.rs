#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Output;
    use telar_scenario::fixture::{Stdio, installation, write_trail};
    use telar_scratch::scratch;

    fn telar_bin() -> Command {
        assert_cmd::cargo::cargo_bin_cmd!("telar")
    }

    fn scenario_json(with_hook: &str) -> Value {
        let mut spec = json!({
            "format": "telar.spec/1", "name": "draft-cli", "governedBy": "ops",
            "schemas": {
                "d": { "kind": "struct", "fields": { "project": { "schema": { "kind": "string", "nonEmpty": true } } } },
                "ans": {
                    "kind": "union", "tag": "_tag",
                    "variants": {
                        "Merge": {
                            "kind": "struct",
                            "fields": {
                                "_tag": { "schema": { "kind": "literal", "value": "Merge" } },
                                "head": { "schema": { "kind": "string", "nonEmpty": true, "description": "Branch head", "audience": "agent" } },
                                "summary": { "schema": { "kind": "string", "nonEmpty": true, "validator": "telar.std/prose/1", "description": "Person summary", "audience": "person" } }
                            }
                        },
                        "Defer": {
                            "kind": "struct",
                            "fields": {
                                "_tag": { "schema": { "kind": "literal", "value": "Defer" } },
                                "reason": { "schema": { "kind": "string", "nonEmpty": true } }
                            }
                        }
                    }
                }
            },
            "classes": { "ops": { "authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false } },
            "roles": { "lead": { "view": "all" } },
            "checks": {}, "actions": {}, "messages": {},
            "root": "p",
            "protocols": { "p": {
                "states": ["open", "done"], "start": "open", "final": ["done"], "data": "d", "children": [],
                "steps": [{ "name": "finish", "from": "open", "to": "done", "needs": [{ "kind": "answer", "roles": ["lead"], "shape": "ans", "variants": ["Merge", "Defer"] }], "then": [] }]
            } },
            "roster": { "seating": {}, "caps": {}, "grants": {} }
        });
        if !with_hook.is_empty() {
            spec["hooks"] = json!({ "send": with_hook });
        }
        json!({
            "format": "telar.scenario/1",
            "id": "t6a/cli-draft",
            "title": "CLI draft scenario",
            "spec": spec,
            "steps": [
                { "input": { "kind": "open", "protocol": "p", "scope": "alpha", "data": { "project": "alpha" }, "as": "c" } },
                { "input": { "kind": "bind-seat", "role": "lead", "binding": "all", "as": "l" } }
            ]
        })
    }

    fn seed_trail(dir: &Path, scenario: &Value, plugin_script: Option<&str>) -> PathBuf {
        let scen = dir.join("seed.scenario.json");
        let trail = dir.join("trail.sqlite");
        fs::write(&scen, scenario.to_string()).unwrap();
        let args = plugin_script.map(|script| ["-c", script]);
        let plugins: Vec<Stdio<'_>> = args
            .as_ref()
            .map(|args| Stdio {
                namespace: "guild",
                exec: "/bin/sh",
                args,
            })
            .into_iter()
            .collect();
        write_trail(&scen, &trail, &plugins).unwrap();
        trail
    }

    fn run_draft(trail: &Path, out: &Path, plugin: Option<&str>) -> Output {
        let mut cmd = telar_bin();
        cmd.args(["draft", "--trail"])
            .arg(trail)
            .args([
                "--seat",
                "s-000001",
                "--case",
                "c-000001",
                "--variant",
                "Merge",
                "--out",
            ])
            .arg(out);
        if let Some(script) = plugin {
            cmd.args([
                "--plugin", "guild", "--exec", "/bin/sh", "--arg", "-c", "--arg", script,
            ]);
        }
        cmd.output().unwrap()
    }

    fn fact_count(trail: &Path) -> i64 {
        rusqlite::Connection::open(trail)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM facts", [], |row| row.get(0))
            .unwrap()
    }

    fn run_file_cmd(sub: &str, trail: &Path, file: &Path, extra: &[&str]) -> Output {
        telar_bin()
            .args([sub, "--trail"])
            .arg(trail)
            .args(extra)
            .arg(file)
            .output()
            .unwrap()
    }

    fn assert_bad_prose_check(trail: &Path, draft_path: &Path, doc: &mut Value) {
        doc["answer"]["head"] = json!("main");
        doc["answer"]["summary"] = json!("Blocked by c-000001");
        fs::write(draft_path, doc.to_string()).unwrap();
        let bad_out = run_file_cmd("check", trail, draft_path, &[]);
        assert!(!bad_out.status.success());
        let check_json: Value = serde_json::from_slice(&bad_out.stdout).unwrap();
        let fields = check_json["fields"].as_array().unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0]["path"], "/summary");
        assert_eq!(fields[0]["code"], "validator:telar.std/prose/1");
        assert!(fields[0]["fix"].as_str().unwrap().contains("c-000001"));
    }

    #[test]
    fn draft_check_answer_round_trip_on_scenario_trail() {
        let dir = scratch("t6a-cli-roundtrip").unwrap();
        let trail = seed_trail(&dir, &scenario_json(""), None);
        let facts = fact_count(&trail);
        let draft_path = dir.join("merge.draft.json");
        assert!(run_draft(&trail, &draft_path, None).status.success());

        let mut doc: Value =
            serde_json::from_str(&fs::read_to_string(&draft_path).unwrap()).unwrap();
        assert_eq!(doc["format"], "telar.draft/1");
        assert_eq!(doc["debt"]["variants"], json!(["Merge"]));
        assert_eq!(
            doc["answer"],
            json!({ "_tag": "Merge", "head": null, "summary": null })
        );
        assert_bad_prose_check(&trail, &draft_path, &mut doc);

        doc["answer"]["summary"] = json!("Ready to merge after green verification.");
        fs::write(&draft_path, doc.to_string()).unwrap();
        assert!(
            run_file_cmd("check", &trail, &draft_path, &[])
                .status
                .success()
        );

        let mut extra = doc.clone();
        extra["unexpected"] = json!(1);
        let extra_path = dir.join("extra.draft.json");
        fs::write(&extra_path, extra.to_string()).unwrap();
        assert!(
            !run_file_cmd("check", &trail, &extra_path, &[])
                .status
                .success()
        );
        assert!(
            !run_file_cmd("answer", &trail, &extra_path, &[])
                .status
                .success()
        );
        assert_eq!(fact_count(&trail), facts);

        assert!(
            run_file_cmd("answer", &trail, &draft_path, &[])
                .status
                .success()
        );
        assert!(fact_count(&trail) > facts);
        telar_bin()
            .args(["scenario", "replay"])
            .arg(&trail)
            .assert()
            .success();

        let closed = run_file_cmd("check", &trail, &draft_path, &[]);
        assert!(!closed.status.success());
        assert!(String::from_utf8_lossy(&closed.stderr).contains("DEBT_NOT_OPEN"));
    }

    const BLIND_SPEC: &str = r#"{"format":"telar.spec/1","name":"blind-draft","governedBy":"ops","schemas":{"str":{"kind":"string","nonEmpty":true},"ans":{"kind":"struct","fields":{"text":{"schema":{"kind":"ref","schema":"str"}}}},"d":{"kind":"struct","fields":{}}},"classes":{"ops":{"authorizedRoles":["architect"],"requires":[],"admitsImpossible":false}},"roles":{"architect":{"view":"all"},"verifier":{"view":"blind"}},"checks":{},"actions":{},"messages":{},"root":"outcome","protocols":{"outcome":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":["reading"],"steps":[{"name":"end","from":"open","to":"done","needs":[{"kind":"answer","roles":["architect"],"shape":"ans"}],"then":[]}]},"reading":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"roleViews":{"architect":{"view":"blind"}},"steps":[{"name":"judge","from":"open","to":"done","needs":[{"kind":"answer","roles":["architect","verifier"],"shape":"ans"}],"then":[]}]}},"roster":{"seating":{},"caps":{},"grants":{}}}"#;

    fn draft_as(trail: &Path, case: &str, seat: &str, out: &Path) -> Output {
        telar_bin()
            .args(["draft", "--trail"])
            .arg(trail)
            .args(["--case", case, "--seat", seat, "--out"])
            .arg(out)
            .output()
            .unwrap()
    }

    #[test]
    fn on_a_blind_case_only_the_case_bound_seat_drafts_and_answers() {
        let dir = scratch("t6a-cli-blind").unwrap();
        let spec: Value = serde_json::from_str(BLIND_SPEC).unwrap();
        let scenario = json!({
            "format": "telar.scenario/1",
            "id": "t6a/blind-draft",
            "title": "Blind reading with All, Scope and Case seats",
            "spec": spec,
            "steps": [
                { "input": { "kind": "open", "protocol": "outcome", "scope": "alpha", "data": {}, "as": "o" } },
                { "input": { "kind": "open", "protocol": "reading", "parent": "$o", "scope": "alpha", "data": {}, "as": "r" } },
                { "input": { "kind": "bind-seat", "role": "architect", "binding": "all", "as": "all" } },
                { "input": { "kind": "bind-seat", "role": "verifier", "binding": "scope", "scope": "alpha", "as": "scoped" } },
                { "input": { "kind": "bind-seat", "role": "architect", "binding": "case", "case": "$r", "as": "reader" } }
            ]
        });
        let trail = seed_trail(&dir, &scenario, None);
        let facts = fact_count(&trail);
        for seat in ["s-000001", "s-000002"] {
            let out = dir.join(format!("{seat}.draft.json"));
            let refused = draft_as(&trail, "c-000002", seat, &out);
            assert!(!refused.status.success());
            assert!(String::from_utf8_lossy(&refused.stderr).contains("DEBT_NOT_OPEN"));
            assert!(!out.exists());
        }
        assert_eq!(fact_count(&trail), facts);

        let draft_path = dir.join("reader.draft.json");
        let drafted = draft_as(&trail, "c-000002", "s-000003", &draft_path);
        assert!(drafted.status.success(), "{drafted:?}");
        let mut doc: Value =
            serde_json::from_str(&fs::read_to_string(&draft_path).unwrap()).unwrap();
        doc["answer"]["text"] = json!("Read blind and ready.");
        fs::write(&draft_path, doc.to_string()).unwrap();
        let answered = run_file_cmd("answer", &trail, &draft_path, &[]);
        assert!(answered.status.success(), "{answered:?}");
        assert!(fact_count(&trail) > facts);
    }

    const ALLOW_SCRIPT: &str = concat!(
        r#"printf '%s\n' '{"type":"declare","v":1,"name":"guild-send","fills":["hook:guild.send"]}';"#,
        r#"while IFS= read -r line; do id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p');"#,
        r#"printf '{"type":"answer","id":"%s","value":{"allow":true}}\n' "$id"; done"#
    );

    const DENY_SCRIPT: &str = concat!(
        r#"printf '%s\n' '{"type":"declare","v":1,"name":"guild-send","fills":["hook:guild.send"]}';"#,
        r#"while IFS= read -r line; do id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p');"#,
        r#"printf '{"type":"answer","id":"%s","value":{"allow":false,"reason":"policy blocks draft"}}\n' "$id"; done"#
    );

    #[test]
    fn draft_denied_by_hook_writes_no_file() {
        let dir = scratch("t6a-cli-hook-deny").unwrap();
        let trail = seed_trail(&dir, &scenario_json("guild.send"), Some(ALLOW_SCRIPT));
        let draft_path = dir.join("blocked.draft.json");

        let no_plug = run_draft(&trail, &draft_path, None);
        assert!(!no_plug.status.success());
        assert!(String::from_utf8_lossy(&no_plug.stderr).contains("PLUGIN_REQUIRED"));
        assert!(!draft_path.exists());

        let check_no_plug =
            run_file_cmd("check", &trail, &dir.join("does-not-exist.draft.json"), &[]);
        assert!(!check_no_plug.status.success());
        assert!(String::from_utf8_lossy(&check_no_plug.stderr).contains("PLUGIN_REQUIRED"));

        let denied = run_draft(&trail, &draft_path, Some(DENY_SCRIPT));
        assert!(!denied.status.success());
        let stderr = String::from_utf8_lossy(&denied.stderr);
        assert!(stderr.contains("SEND_DENIED") && stderr.contains("policy blocks draft"));
        assert!(!draft_path.exists());
    }

    fn plugin(script: &str) -> [&str; 8] {
        [
            "--plugin", "guild", "--exec", "/bin/sh", "--arg", "-c", "--arg", script,
        ]
    }

    fn write_answer(draft_path: &Path, answer: Value) {
        let mut doc: Value =
            serde_json::from_str(&fs::read_to_string(draft_path).unwrap()).unwrap();
        doc["answer"] = answer;
        fs::write(draft_path, doc.to_string()).unwrap();
    }

    const UNFILLED_SCRIPT: &str = concat!(
        r#"printf '%s\n' '{"type":"declare","v":1,"name":"guild-send","fills":["input:guild.other"]}';"#,
        r#"while IFS= read -r line; do :; done"#
    );

    const SHUTDOWN_NOISE_SCRIPT: &str = concat!(
        r#"printf '%s\n' '{"type":"declare","v":1,"name":"guild-send","fills":["hook:guild.send"]}';"#,
        r#"while IFS= read -r line; do id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p');"#,
        r#"printf '{"type":"answer","id":"%s","value":{"allow":true}}\n' "$id"; done; printf '%s\n' unexpected"#
    );

    const DENY_DEFER_SCRIPT: &str = concat!(
        r#"printf '%s\n' '{"type":"declare","v":1,"name":"guild-send","fills":["hook:guild.send"]}';"#,
        r#"while IFS= read -r line; do id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p');"#,
        r#"case "$line" in *'"variant":"Defer"'*) v='{"allow":false,"reason":"no defer"}';; *) v='{"allow":true}';; esac;"#,
        r#"printf '{"type":"answer","id":"%s","value":%s}\n' "$id" "$v"; done"#
    );

    #[test]
    fn check_gives_the_same_field_problems_as_a_scenario_answer_step() {
        let dir = scratch("t6a-cli-conformance").unwrap();
        let mut scenario = scenario_json("");
        let trail = seed_trail(&dir, &scenario, None);
        let draft_path = dir.join("bad.draft.json");
        assert!(run_draft(&trail, &draft_path, None).status.success());
        let payload = json!({ "_tag": "Merge", "head": "", "summary": "Blocked by c-000001" });
        write_answer(&draft_path, payload.clone());
        let out = run_file_cmd("check", &trail, &draft_path, &["--"]);
        assert_eq!(out.status.code(), Some(1));
        let fields: Vec<Value> = serde_json::from_slice::<Value>(&out.stdout).unwrap()["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| json!({ "path": f["path"], "code": f["code"], "fix": f["fix"] }))
            .collect();
        assert_eq!(fields.len(), 2);
        scenario["steps"].as_array_mut().unwrap().push(json!({
            "input": { "kind": "answer", "case": "$c", "seat": "$l", "payload": payload },
            "expect": { "result": { "ok": false, "code": "INVALID_ANSWER_SHAPE", "fields": fields } }
        }));
        let team = dir.join("conformance");
        fs::create_dir(&team).unwrap();
        fs::write(team.join("installation.mjs"), installation(&[scenario])).unwrap();
        telar_bin()
            .current_dir(&team)
            .env("PATH", "")
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        telar_bin()
            .current_dir(&team)
            .env("PATH", "")
            .arg("test")
            .assert()
            .success()
            .stdout(contains("PASSED test 0 (t6a/cli-draft"));
    }

    #[test]
    fn a_plugin_without_the_hook_fill_is_refused_before_the_draft_is_read() {
        let dir = scratch("t6a-cli-unfilled").unwrap();
        let trail = seed_trail(&dir, &scenario_json("guild.send"), Some(ALLOW_SCRIPT));
        let out = run_file_cmd(
            "check",
            &trail,
            &dir.join("does-not-exist.json"),
            &plugin(UNFILLED_SCRIPT),
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success());
        assert!(
            stderr.contains("PLUGIN_REQUIRED") && !stderr.contains("READ_ERROR"),
            "{stderr}"
        );
    }

    #[test]
    fn answer_reports_success_when_the_plugin_fails_only_at_shutdown() {
        let dir = scratch("t6a-cli-shutdown").unwrap();
        let trail = seed_trail(&dir, &scenario_json("guild.send"), Some(ALLOW_SCRIPT));
        let draft_path = dir.join("merge.draft.json");
        assert!(
            run_draft(&trail, &draft_path, Some(ALLOW_SCRIPT))
                .status
                .success()
        );
        write_answer(
            &draft_path,
            json!({ "_tag": "Merge", "head": "main", "summary": "Ready to merge." }),
        );
        let mut extra = plugin(SHUTDOWN_NOISE_SCRIPT).to_vec();
        extra.push("--");
        let out = run_file_cmd("answer", &trail, &draft_path, &extra);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("ANSWER_RECORDED"));
        assert!(String::from_utf8_lossy(&out.stderr).contains("WARNING"));
        telar_bin()
            .args(["scenario", "replay"])
            .arg(&trail)
            .assert()
            .success();
    }

    #[test]
    fn the_hook_judges_the_variant_of_the_submitted_answer() {
        let dir = scratch("t6a-cli-variant").unwrap();
        let trail = seed_trail(&dir, &scenario_json("guild.send"), Some(ALLOW_SCRIPT));
        let draft_path = dir.join("merge.draft.json");
        assert!(
            run_draft(&trail, &draft_path, Some(DENY_DEFER_SCRIPT))
                .status
                .success()
        );
        write_answer(
            &draft_path,
            json!({ "_tag": "Defer", "reason": "Need a follow-up" }),
        );
        let out = run_file_cmd("check", &trail, &draft_path, &plugin(DENY_DEFER_SCRIPT));
        assert!(String::from_utf8_lossy(&out.stderr).contains("SEND_DENIED: no defer"));
    }

    #[test]
    fn draft_skeleton_uses_the_resolved_tag_and_literal_field_keys() {
        let dir = scratch("t6a-cli-skeleton").unwrap();
        let mut scenario = scenario_json("");
        let schemas = &mut scenario["spec"]["schemas"];
        let mut target = schemas["ans"].clone();
        target["tag"] = json!("decision");
        for (name, variant) in target["variants"].as_object_mut().unwrap() {
            let fields = variant["fields"].as_object_mut().unwrap();
            fields.remove("_tag");
            fields.insert(
                "decision".into(),
                json!({ "schema": { "kind": "literal", "value": name } }),
            );
        }
        target["variants"]["Merge"]["fields"]["a/b~c"] = json!({ "schema": { "kind": "string" } });
        schemas["target"] = target;
        schemas["ans"] = json!({ "kind": "ref", "schema": "target" });
        let trail = seed_trail(&dir, &scenario, None);
        let draft_path = dir.join("merge.draft.json");
        assert!(run_draft(&trail, &draft_path, None).status.success());
        let doc: Value = serde_json::from_str(&fs::read_to_string(&draft_path).unwrap()).unwrap();
        assert_eq!(
            doc["answer"],
            json!({ "decision": "Merge", "head": null, "summary": null, "a/b~c": null })
        );
        write_answer(
            &draft_path,
            json!({ "decision": "Merge", "head": "main", "summary": "Ready.", "a/b~c": "x" }),
        );
        let out = run_file_cmd("check", &trail, &draft_path, &[]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    #[test]
    fn check_and_answer_give_the_same_refusal_for_a_variant_the_debt_cannot_pay() {
        let dir = scratch("t6a-cli-unpayable").unwrap();
        let mut scenario = scenario_json("");
        let p = &mut scenario["spec"]["protocols"]["p"];
        let finish = p["steps"][0].clone();
        let (mut merge, mut defer) = (finish.clone(), finish.clone());
        merge["name"] = json!("merge");
        merge["needs"][0]["variants"] = json!(["Merge"]);
        defer["name"] = json!("defer");
        defer["needs"][0]["variants"] = json!(["Defer"]);
        defer["needs"].as_array_mut().unwrap().push(json!(
            { "kind": "children", "protocol": "child", "condition": "ended", "allowEmpty": false }
        ));
        p["children"] = json!(["child"]);
        p["steps"] = json!([merge, defer]);
        scenario["spec"]["protocols"]["child"] = json!({
            "states": ["open", "done"], "start": "open", "final": ["done"], "data": "d",
            "children": [], "steps": [finish]
        });
        let trail = seed_trail(&dir, &scenario, None);
        let draft_path = dir.join("draft.json");
        let out = telar_bin()
            .args(["draft", "--trail"])
            .arg(&trail)
            .args(["--seat", "s-000001", "--case", "c-000001", "--out"])
            .arg(&draft_path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        write_answer(
            &draft_path,
            json!({ "_tag": "Defer", "reason": "Wait for a child." }),
        );
        let check = run_file_cmd("check", &trail, &draft_path, &[]);
        let answer = run_file_cmd("answer", &trail, &draft_path, &[]);
        let first_line = |o: &Output| {
            String::from_utf8_lossy(&o.stderr)
                .lines()
                .next()
                .map(str::to_owned)
        };
        assert_eq!(check.status.code(), Some(1));
        assert_eq!(answer.status.code(), Some(1));
        assert!(first_line(&check).unwrap().starts_with("UNSATISFIED_NEED"));
        assert_eq!(first_line(&check), first_line(&answer));
    }

    const COMPUTED_SCENARIO: &str = r#"{"format":"telar.scenario/1","id":"t6a/cli-computed","title":"an answer step gated by a std and a plugin check","spec":{"format":"telar.spec/1","name":"cli-computed","governedBy":"ops","schemas":{"data":{"kind":"struct","fields":{"score":{"schema":{"kind":"number"}},"limit":{"schema":{"kind":"number"}}}},"cmp":{"kind":"struct","fields":{"left":{"schema":{"kind":"number"}},"right":{"schema":{"kind":"number"}},"op":{"schema":{"kind":"enum","values":["gt"]}}}},"none":{"kind":"struct","fields":{}},"ans":{"kind":"struct","fields":{"text":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"}},"checks":{"gate.over":{"input":"cmp","evaluator":"telar.std/compare/1"},"guild.majority":{"input":"none","evaluator":"guild.majority"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"data","openData":"data","children":[],"steps":[{"name":"go","from":"open","to":"done","then":[],"needs":[{"kind":"answer","roles":["lead"],"shape":"ans"},{"kind":"check","check":"gate.over","args":{"left":{"$field":"score"},"op":{"$literal":"gt"},"right":{"$field":"limit"}}},{"kind":"check","check":"guild.majority","args":{}}]}]}},"roster":{"seating":{},"caps":{},"grants":{}}},"steps":[{"input":{"kind":"open","protocol":"p","data":{"score":5,"limit":3}}},{"input":{"kind":"open","protocol":"p","data":{"score":1,"limit":3}}},{"input":{"kind":"bind-seat","role":"lead","binding":"all","as":"s"}}]}"#;
    const MAJORITY_SCRIPT: &str = r#"printf '%s\n' '{"type":"declare","v":1,"name":"maj","fills":["check:guild.majority"]}'; while IFS= read -r line; do id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p'); printf '{"type":"answer","id":"%s","value":{"holds":true}}\n' "$id"; done"#;

    #[test]
    fn check_and_answer_run_the_std_and_plugin_checks_the_pinned_spec_uses() {
        let dir = scratch("t6a-cli-computed").unwrap();
        let scenario = serde_json::from_str(COMPUTED_SCENARIO).unwrap();
        let trail = seed_trail(&dir, &scenario, Some(MAJORITY_SCRIPT));
        let draft = |case: &str| {
            let out = dir.join(format!("{case}.draft.json"));
            let args = ["draft", "--seat", "s-000001", "--case", case, "--out"];
            telar_bin()
                .args(args)
                .arg(&out)
                .arg("--trail")
                .arg(&trail)
                .assert()
                .success();
            write_answer(&out, json!({ "text": "ready" }));
            out
        };
        let (over, under, with) = (
            draft("c-000001"),
            draft("c-000002"),
            plugin(MAJORITY_SCRIPT),
        );
        let stderr = |sub, file, extra| {
            String::from_utf8_lossy(&run_file_cmd(sub, &trail, file, extra).stderr).into_owned()
        };
        assert!(stderr("check", &under, &with).contains("UNSATISFIED_NEED"));
        assert!(stderr("check", &over, &[]).contains("EVALUATOR_FAILED"));
        assert!(run_file_cmd("check", &trail, &over, &with).status.success());
        assert!(
            run_file_cmd("answer", &trail, &over, &with)
                .status
                .success()
        );
        telar_bin()
            .args(["scenario", "replay"])
            .arg(&trail)
            .assert()
            .success();
    }
}
