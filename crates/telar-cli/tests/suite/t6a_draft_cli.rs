#[cfg(test)]
mod tests {
    use crate::support::{Home, send_hook_installation};
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use std::process::Output;
    use telar_scenario::fixture::{Stdio, installation};

    fn scenario_json(with_hook: &str) -> Value {
        let mut spec = json!({
            "format": "telar.spec/1", "name": "draft-cli",            "schemas": {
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
            "roster": { "seating": {}, "bindings": { "lead": { "by": "all" } }, "caps": {}, "grants": {} }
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

    const LEAD: &str = "s-000001";
    const CASE: &str = "c-000001";

    fn seed(tag: &str, scenario: &Value, module: Option<&str>) -> Home {
        let home = module.map_or_else(
            || Home::new(tag, "t6a"),
            |module| Home::installed(tag, "guild", module),
        );
        let allow = Stdio {
            namespace: "guild",
            exec: "/bin/sh",
            args: &["-c", ALLOW_SCRIPT],
        };
        home.place_value(scenario, &[allow]);
        home
    }

    fn draft_as(home: &Home, case: &str, seat: &str, out: &Path) -> Output {
        let printed = home.seat(seat).args(["answer", case]).output().unwrap();
        if printed.status.success() {
            fs::write(out, &printed.stdout).unwrap();
        }
        printed
    }

    fn run_draft(home: &Home, out: &Path) -> Output {
        draft_as(home, CASE, LEAD, out)
    }

    fn fact_count(trail: &Path) -> i64 {
        rusqlite::Connection::open(trail)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM facts", [], |row| row.get(0))
            .unwrap()
    }

    fn answer_file(home: &Home, file: &Path, extra: &[&str]) -> Output {
        home.seat(LEAD)
            .args(["answer", CASE])
            .arg(file)
            .args(extra)
            .output()
            .unwrap()
    }

    fn dry_run(home: &Home, file: &Path) -> Output {
        answer_file(home, file, &["--dry-run"])
    }

    fn replay(home: &Home) {
        home.seat(LEAD)
            .arg("replay")
            .assert()
            .success()
            .stdout(contains("REPLAY_OK"));
    }

    fn only_merge(scenario: &mut Value) {
        scenario["spec"]["protocols"]["p"]["steps"][0]["needs"][0]["variants"] = json!(["Merge"]);
    }

    fn assert_bad_prose_check(home: &Home, draft_path: &Path, doc: &mut Value) {
        doc["answer"]["head"] = json!("main");
        doc["answer"]["summary"] = json!("Blocked by c-000001");
        fs::write(draft_path, doc.to_string()).unwrap();
        let bad_out = dry_run(home, draft_path);
        assert!(!bad_out.status.success());
        let check_json: Value = serde_json::from_slice(&bad_out.stdout).unwrap();
        let fields = check_json["fields"].as_array().unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0]["path"], "/summary");
        assert_eq!(fields[0]["code"], "validator:telar.std/prose/1");
        assert!(fields[0]["fix"].as_str().unwrap().contains("c-000001"));
    }

    fn read_doc(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    fn stderr(out: &Output) -> String {
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    fn stdout(out: &Output) -> String {
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn draft_check_answer_round_trip_on_scenario_trail() {
        let mut scenario = scenario_json("");
        only_merge(&mut scenario);
        let home = seed("t6a-cli-roundtrip", &scenario, None);
        let trail = home.trail();
        let facts = fact_count(&trail);
        let draft_path = home.root.join("merge.draft.json");
        assert!(run_draft(&home, &draft_path).status.success());

        let mut doc = read_doc(&draft_path);
        assert_eq!(doc["format"], "telar.draft/1");
        assert_eq!(doc["debt"]["variants"], json!(["Merge"]));
        assert_eq!(
            doc["answer"],
            json!({ "_tag": "Merge", "head": null, "summary": null })
        );
        assert_bad_prose_check(&home, &draft_path, &mut doc);

        doc["answer"]["summary"] = json!("Ready to merge after green verification.");
        fs::write(&draft_path, doc.to_string()).unwrap();
        assert!(dry_run(&home, &draft_path).status.success());

        let mut extra = doc.clone();
        extra["answer"]["unexpected"] = json!(1);
        let extra_path = home.root.join("extra.draft.json");
        fs::write(&extra_path, extra.to_string()).unwrap();
        for refused in [
            dry_run(&home, &extra_path),
            answer_file(&home, &extra_path, &[]),
        ] {
            assert_eq!(refused.status.code(), Some(1));
            let problems: Value = serde_json::from_slice(&refused.stdout).unwrap();
            assert_eq!(problems["fields"][0]["path"], "/unexpected", "{problems}");
        }
        assert_eq!(fact_count(&trail), facts);

        let answered = answer_file(&home, &draft_path, &[]);
        assert!(answered.status.success(), "{}", stderr(&answered));
        assert!(String::from_utf8_lossy(&answered.stdout).starts_with("ANSWER_RECORDED"));
        assert!(fact_count(&trail) > facts);
        replay(&home);

        let closed = dry_run(&home, &draft_path);
        assert!(!closed.status.success());
        assert!(stdout(&closed).contains("DEBT_NOT_OPEN"));
    }

    const BLIND_SPEC: &str = r#"{"format":"telar.spec/1","name":"blind-draft","schemas":{"str":{"kind":"string","nonEmpty":true},"ans":{"kind":"struct","fields":{"text":{"schema":{"kind":"ref","schema":"str"}}}},"d":{"kind":"struct","fields":{}}},"classes":{"ops":{"authorizedRoles":["architect"],"requires":[],"admitsImpossible":false}},"roles":{"architect":{"view":"all"},"verifier":{"view":"blind"}},"checks":{},"actions":{},"messages":{},"root":"outcome","protocols":{"outcome":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":["reading"],"steps":[{"name":"end","from":"open","to":"done","needs":[{"kind":"answer","roles":["architect"],"shape":"ans"}],"then":[]}]},"reading":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"roleViews":{"architect":{"view":"blind"}},"steps":[{"name":"judge","from":"open","to":"done","needs":[{"kind":"answer","roles":["architect","verifier"],"shape":"ans"}],"then":[]}]}},"roster":{"seating":{},"bindings":{"architect":{"by":"all"},"verifier":{"by":"ancestor","protocol":"outcome"}},"caps":{},"grants":{}}}"#;

    #[test]
    fn on_a_blind_case_only_the_case_bound_seat_drafts_and_answers() {
        let spec: Value = serde_json::from_str(BLIND_SPEC).unwrap();
        let scenario = json!({
            "format": "telar.scenario/1",
            "id": "t6a/blind-draft",
            "title": "Blind reading with All, Ancestor and Case seats",
            "spec": spec,
            "steps": [
                { "input": { "kind": "open", "protocol": "outcome", "scope": "alpha", "data": {}, "as": "o" } },
                { "input": { "kind": "open", "protocol": "reading", "parent": "$o", "scope": "alpha", "data": {}, "as": "r" } },
                { "input": { "kind": "bind-seat", "role": "architect", "binding": "all", "as": "all" } },
                { "input": { "kind": "bind-seat", "role": "verifier", "binding": "ancestor", "protocol": "outcome", "case": "$o", "as": "under" } },
                { "input": { "kind": "bind-seat", "role": "architect", "binding": "case", "case": "$r", "as": "reader" } }
            ]
        });
        let home = seed("t6a-cli-blind", &scenario, None);
        let trail = home.trail();
        let facts = fact_count(&trail);
        for seat in ["s-000001", "s-000002"] {
            let out = home.root.join(format!("{seat}.draft.json"));
            let refused = draft_as(&home, "c-000002", seat, &out);
            assert!(!refused.status.success());
            assert!(stdout(&refused).contains("DEBT_NOT_OPEN"));
            assert_eq!(String::from_utf8_lossy(&refused.stderr), "");
            assert!(!out.exists());
        }
        assert_eq!(fact_count(&trail), facts);

        let draft_path = home.root.join("reader.draft.json");
        let drafted = draft_as(&home, "c-000002", "s-000003", &draft_path);
        assert!(drafted.status.success(), "{drafted:?}");
        let mut doc = read_doc(&draft_path);
        doc["answer"]["text"] = json!("Read blind and ready.");
        fs::write(&draft_path, doc.to_string()).unwrap();
        let answered = home
            .seat("s-000003")
            .args(["answer", "c-000002"])
            .arg(&draft_path)
            .output()
            .unwrap();
        assert!(answered.status.success(), "{answered:?}");
        assert!(fact_count(&trail) > facts);
    }

    const ALLOW_SCRIPT: &str = concat!(
        r#"printf '%s\n' '{"type":"declare","v":1,"name":"guild-send","fills":["hook:guild.send"]}';"#,
        r#"while IFS= read -r line; do id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p');"#,
        r#"printf '{"type":"answer","id":"%s","value":{"allow":true}}\n' "$id"; done"#
    );

    const ALLOW: &str = "() => ({ allow: true })";
    const DENY: &str = r#"() => ({ allow: false, reason: "policy blocks draft" })"#;
    const DENY_DEFER: &str = r#"frame => JSON.stringify(frame).includes('"variant":"Defer"') ? { allow: false, reason: "no defer" } : { allow: true }"#;

    #[test]
    fn draft_denied_by_hook_writes_no_file() {
        let scenario = scenario_json("guild.send");
        let unplugged = seed("t6a-cli-hook-unplugged", &scenario, None);
        let draft_path = unplugged.root.join("blocked.draft.json");

        let no_plug = run_draft(&unplugged, &draft_path);
        assert!(!no_plug.status.success());
        assert!(stdout(&no_plug).contains("PLUGIN_REQUIRED"));
        assert!(!draft_path.exists());

        let missing = unplugged.root.join("does-not-exist.draft.json");
        let check_no_plug = dry_run(&unplugged, &missing);
        assert!(!check_no_plug.status.success());
        assert!(stdout(&check_no_plug).contains("PLUGIN_REQUIRED"));

        let denying = seed(
            "t6a-cli-hook-deny",
            &scenario,
            Some(&send_hook_installation(DENY)),
        );
        let draft_path = denying.root.join("blocked.draft.json");
        let denied = run_draft(&denying, &draft_path);
        assert!(!denied.status.success());
        let stdout = stdout(&denied);
        assert!(stdout.contains("SEND_DENIED") && stdout.contains("policy blocks draft"));
        assert_eq!(String::from_utf8_lossy(&denied.stderr), "");
        assert!(!draft_path.exists());
    }

    fn write_answer(draft_path: &Path, answer: Value) {
        let mut doc = read_doc(draft_path);
        doc["answer"] = answer;
        fs::write(draft_path, doc.to_string()).unwrap();
    }

    #[test]
    fn check_gives_the_same_field_problems_as_a_scenario_answer_step() {
        let mut scenario = scenario_json("");
        let home = seed("t6a-cli-conformance", &scenario, None);
        let draft_path = home.root.join("bad.draft.json");
        assert!(run_draft(&home, &draft_path).status.success());
        let payload = json!({ "_tag": "Merge", "head": "", "summary": "Blocked by c-000001" });
        write_answer(&draft_path, payload.clone());
        let out = dry_run(&home, &draft_path);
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
        let team = Home::installed(
            "t6a-cli-conformance-team",
            "fixture",
            &installation(&[scenario]),
        );
        team.telar()
            .arg("test")
            .assert()
            .success()
            .stdout(contains("PASSED test 0 (t6a/cli-draft"));
    }

    #[test]
    fn a_plugin_without_the_hook_fill_is_refused_before_the_draft_is_read() {
        let module = send_hook_installation(ALLOW);
        let unfilled = module.replace(
            r#"fills: ["hook:guild.send"]"#,
            r#"fills: ["input:guild.other"]"#,
        );
        assert_ne!(module, unfilled);
        let home = seed(
            "t6a-cli-unfilled",
            &scenario_json("guild.send"),
            Some(&unfilled),
        );
        let out = dry_run(&home, &home.root.join("does-not-exist.json"));
        let stderr = stdout(&out);
        assert!(!out.status.success());
        assert!(
            stderr.contains("PLUGIN_REQUIRED") && !stderr.contains("READ_ERROR"),
            "{stderr}"
        );
    }

    #[test]
    fn answer_through_an_installed_send_hook_records_and_replays() {
        let home = seed(
            "t6a-cli-hooked-answer",
            &scenario_json("guild.send"),
            Some(&send_hook_installation(ALLOW)),
        );
        let draft_path = home.root.join("merge.draft.json");
        assert!(run_draft(&home, &draft_path).status.success());
        write_answer(
            &draft_path,
            json!({ "_tag": "Merge", "head": "main", "summary": "Ready to merge." }),
        );
        let out = answer_file(&home, &draft_path, &[]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("ANSWER_RECORDED"));
        replay(&home);
    }

    #[test]
    fn the_hook_judges_the_variant_of_the_submitted_answer() {
        let home = seed(
            "t6a-cli-variant",
            &scenario_json("guild.send"),
            Some(&send_hook_installation(DENY_DEFER)),
        );
        let draft_path = home.root.join("merge.draft.json");
        let drafted = run_draft(&home, &draft_path);
        assert!(drafted.status.success(), "{}", stderr(&drafted));
        write_answer(
            &draft_path,
            json!({ "_tag": "Defer", "reason": "Need a follow-up" }),
        );
        let out = dry_run(&home, &draft_path);
        assert!(
            stdout(&out).contains("error: no defer (SEND_DENIED)"),
            "{out:?}"
        );
        let submitted = answer_file(&home, &draft_path, &[]);
        assert!(stdout(&submitted).contains("error: no defer (SEND_DENIED)"));
        write_answer(
            &draft_path,
            json!({ "_tag": "Merge", "head": "main", "summary": "Ready to merge." }),
        );
        assert!(dry_run(&home, &draft_path).status.success());
    }

    #[test]
    fn draft_skeleton_uses_the_resolved_tag_and_literal_field_keys() {
        let mut scenario = scenario_json("");
        only_merge(&mut scenario);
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
        let home = seed("t6a-cli-skeleton", &scenario, None);
        let draft_path = home.root.join("merge.draft.json");
        assert!(run_draft(&home, &draft_path).status.success());
        let doc = read_doc(&draft_path);
        assert_eq!(
            doc["answer"],
            json!({ "decision": "Merge", "head": null, "summary": null, "a/b~c": null })
        );
        write_answer(
            &draft_path,
            json!({ "decision": "Merge", "head": "main", "summary": "Ready.", "a/b~c": "x" }),
        );
        let out = dry_run(&home, &draft_path);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    #[test]
    fn check_and_answer_give_the_same_refusal_for_a_variant_the_debt_cannot_pay() {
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
        let home = seed("t6a-cli-unpayable", &scenario, None);
        let draft_path = home.root.join("draft.json");
        let out = run_draft(&home, &draft_path);
        assert!(out.status.success(), "{}", stderr(&out));
        write_answer(
            &draft_path,
            json!({ "_tag": "Defer", "reason": "Wait for a child." }),
        );
        let check = dry_run(&home, &draft_path);
        let answer = answer_file(&home, &draft_path, &[]);
        let first_line = |o: &Output| stdout(o).lines().next().map(str::to_owned);
        assert_eq!(check.status.code(), Some(1));
        assert_eq!(answer.status.code(), Some(1));
        assert!(first_line(&check).unwrap().ends_with("(UNSATISFIED_NEED)"));
        assert_eq!(first_line(&check), first_line(&answer));
    }

    const COMPUTED_SCENARIO: &str = r#"{"format":"telar.scenario/1","id":"t6a/cli-computed","title":"an answer step gated by a std and a plugin check","spec":{"format":"telar.spec/1","name":"cli-computed","schemas":{"data":{"kind":"struct","fields":{"score":{"schema":{"kind":"number"}},"limit":{"schema":{"kind":"number"}}}},"cmp":{"kind":"struct","fields":{"left":{"schema":{"kind":"number"}},"right":{"schema":{"kind":"number"}},"op":{"schema":{"kind":"enum","values":["gt"]}}}},"none":{"kind":"struct","fields":{}},"ans":{"kind":"struct","fields":{"text":{"schema":{"kind":"string","nonEmpty":true}}}}},"classes":{"ops":{"authorizedRoles":["lead"],"requires":[],"admitsImpossible":false}},"roles":{"lead":{"view":"all"}},"checks":{"gate.over":{"input":"cmp","evaluator":"telar.std/compare/1"},"guild.majority":{"input":"none","evaluator":"guild/evaluator/majority/1"}},"actions":{},"messages":{},"root":"p","protocols":{"p":{"states":["open","done"],"start":"open","final":["done"],"data":"data","openData":"data","children":[],"steps":[{"name":"go","from":"open","to":"done","then":[],"needs":[{"kind":"answer","roles":["lead"],"shape":"ans"},{"kind":"check","check":"gate.over","args":{"left":{"$field":"score"},"op":{"$literal":"gt"},"right":{"$field":"limit"}}},{"kind":"check","check":"guild.majority","args":{}}]}]}},"roster":{"seating":{},"bindings":{"lead":{"by":"all"}},"caps":{},"grants":{}}},"steps":[{"input":{"kind":"open","protocol":"p","data":{"score":5,"limit":3}}},{"input":{"kind":"open","protocol":"p","data":{"score":1,"limit":3}}},{"input":{"kind":"bind-seat","role":"lead","binding":"all","as":"s"}}]}"#;

    const MAJORITY_INSTALLATION: &str = r#"export const guild = { config: (settings) => settings };
export const declare = { type: "declare", v: 1, name: "guild", capabilities: [], opens: [], fills: ["evaluator:guild/evaluator/majority/1"], wraps: [] };
export function call(frame) {
  const answer = (value) => ({ type: "answer", id: frame.id, value });
  if (frame.point === "install:admit" || frame.point === "install:pack") return answer([]);
  if (frame.point === "install:spec") return answer(null);
  if (frame.point === "install:test") return answer([]);
  if (frame.point === "evaluator:guild/evaluator/majority/1") return answer({ holds: true });
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
"#;

    #[test]
    fn check_and_answer_run_the_std_and_plugin_checks_the_pinned_spec_uses() {
        let scenario = serde_json::from_str(COMPUTED_SCENARIO).unwrap();
        let home = seed("t6a-cli-computed", &scenario, None);
        let draft = |case: &str| {
            let out = home.root.join(format!("{case}.draft.json"));
            let drafted = draft_as(&home, case, LEAD, &out);
            assert!(drafted.status.success(), "{}", stderr(&drafted));
            write_answer(&out, json!({ "text": "ready" }));
            out
        };
        let over = draft("c-000001");
        let under = home.root.join("c-000002.draft.json");
        let refused = draft_as(&home, "c-000002", LEAD, &under);
        assert!(
            stdout(&refused).contains("(DEBT_NOT_OPEN)"),
            "{}",
            stderr(&refused)
        );
        let check = |case: &str, file: &Path| {
            home.seat(LEAD)
                .args(["answer", case])
                .arg(file)
                .arg("--dry-run")
                .output()
                .unwrap()
        };
        assert!(stdout(&check("c-000001", &over)).contains("EVALUATOR_FAILED"));

        fs::write(home.config.join("installation.mjs"), MAJORITY_INSTALLATION).unwrap();
        home.telar()
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        assert!(stdout(&check("c-000002", &over)).contains("(DEBT_NOT_OPEN)"));
        assert!(check("c-000001", &over).status.success());
        let answered = home
            .seat(LEAD)
            .args(["answer", "c-000001"])
            .arg(&over)
            .output()
            .unwrap();
        assert!(answered.status.success(), "{}", stderr(&answered));
        replay(&home);
    }

    fn bound_reached_scenario() -> Value {
        json!({
            "format": "telar.scenario/1",
            "id": "t6a/cli-bound-reached",
            "title": "CLI bound-reached persistence",
            "spec": {
                "format": "telar.spec/1", "name": "bound-cli",                "schemas": {
                    "d": { "kind": "struct", "fields": { "project": { "schema": { "kind": "string", "nonEmpty": true } } } },
                    "ans": {
                        "kind": "union", "tag": "_tag",
                        "variants": {
                            "Reopen": { "kind": "struct", "fields": { "_tag": { "schema": { "kind": "literal", "value": "Reopen" } } } },
                            "LoopEscalation": { "kind": "struct", "fields": {
                                "_tag": { "schema": { "kind": "literal", "value": "LoopEscalation" } },
                                "note": { "schema": { "kind": "string", "nonEmpty": true } }
                            } },
                            "Close": { "kind": "struct", "fields": { "_tag": { "schema": { "kind": "literal", "value": "Close" } } } }
                        }
                    }
                },
                "classes": { "ops": { "authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false } },
                "roles": { "lead": { "view": "all" } },
                "checks": {}, "actions": {}, "messages": {},
                "root": "p",
                "protocols": { "p": {
                    "states": ["working", "escalated", "done"], "start": "working", "final": ["escalated", "done"],
                    "data": "d", "children": [],
                    "steps": [
                        { "name": "reopen", "from": "working", "to": "working", "bound": { "max": 1, "onLimit": "lead" }, "needs": [{ "kind": "answer", "roles": ["lead"], "shape": "ans", "variants": ["Reopen"] }], "then": [] },
                        { "name": "loop-escalation", "from": "working", "to": "escalated", "needs": [{ "kind": "bound-reached", "step": "reopen" }, { "kind": "answer", "roles": ["lead"], "shape": "ans", "variants": ["LoopEscalation"] }], "then": [] },
                        { "name": "close", "from": "working", "to": "done", "needs": [{ "kind": "answer", "roles": ["lead"], "shape": "ans", "variants": ["Close"] }], "then": [] }
                    ]
                } },
                "roster": { "seating": {}, "bindings": { "lead": { "by": "all" } }, "caps": {}, "grants": {} }
            },
            "steps": [
                { "input": { "kind": "open", "protocol": "p", "scope": "alpha", "data": { "project": "alpha" }, "as": "c" } },
                { "input": { "kind": "bind-seat", "role": "lead", "binding": "all", "as": "l" } }
            ]
        })
    }

    fn show_variants(home: &Home) -> Vec<String> {
        let out = home.seat(LEAD).arg("show").output().unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        let view: Value = serde_json::from_slice(&out.stdout).unwrap();
        view["debts"][0]["variants"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    }

    fn bound_fact_count(trail: &Path) -> i64 {
        rusqlite::Connection::open(trail)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM facts WHERE kind = 'bound-limit-reached'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    #[test]
    fn bound_reached_commits_fact_and_unlocks_escalation_while_dry_run_does_not() {
        let home = seed("t6a-cli-bound-reached", &bound_reached_scenario(), None);
        let trail = home.trail();
        let reopen_path = home.root.join("reopen.json");
        fs::write(&reopen_path, json!({ "_tag": "Reopen" }).to_string()).unwrap();

        assert!(!show_variants(&home).contains(&String::from("LoopEscalation")));

        let first = answer_file(&home, &reopen_path, &[]);
        assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
        assert!(String::from_utf8_lossy(&first.stdout).contains("ANSWER_RECORDED"));
        let facts_after_first = fact_count(&trail);
        assert!(show_variants(&home).contains(&String::from("LoopEscalation")));

        let dry = dry_run(&home, &reopen_path);
        assert_eq!(dry.status.code(), Some(1));
        assert!(stdout(&dry).contains("BOUND_REACHED"), "{}", stdout(&dry));
        assert_eq!(fact_count(&trail), facts_after_first);
        assert_eq!(bound_fact_count(&trail), 0);

        let second = answer_file(&home, &reopen_path, &[]);
        assert_eq!(second.status.code(), Some(1));
        assert!(
            stdout(&second).contains("BOUND_REACHED"),
            "{}",
            stderr(&second)
        );
        assert_eq!(fact_count(&trail), facts_after_first + 1);
        assert_eq!(bound_fact_count(&trail), 1);

        let after_hit = show_variants(&home);
        assert!(after_hit.contains(&String::from("LoopEscalation")));
        assert!(!after_hit.contains(&String::from("Reopen")));

        let esc_path = home.root.join("escalate.json");
        fs::write(
            &esc_path,
            json!({ "_tag": "LoopEscalation", "note": "hit max reopen" }).to_string(),
        )
        .unwrap();
        let escalated = answer_file(&home, &esc_path, &[]);
        assert_eq!(escalated.status.code(), Some(0), "{}", stderr(&escalated));
        assert!(String::from_utf8_lossy(&escalated.stdout).contains("ANSWER_RECORDED"));
        replay(&home);
    }

    #[test]
    fn bound_reached_allows_direct_escalation_without_failing_reopen() {
        let home = seed("t6a-cli-bound-direct", &bound_reached_scenario(), None);
        let trail = home.trail();
        let reopen_path = home.root.join("reopen.json");
        fs::write(&reopen_path, json!({ "_tag": "Reopen" }).to_string()).unwrap();
        assert!(answer_file(&home, &reopen_path, &[]).status.success());
        assert!(show_variants(&home).contains(&String::from("LoopEscalation")));

        let esc_path = home.root.join("escalate.json");
        fs::write(
            &esc_path,
            json!({ "_tag": "LoopEscalation", "note": "direct at limit" }).to_string(),
        )
        .unwrap();
        let escalated = answer_file(&home, &esc_path, &[]);
        assert_eq!(escalated.status.code(), Some(0), "{}", stderr(&escalated));
        assert!(String::from_utf8_lossy(&escalated.stdout).contains("ANSWER_RECORDED"));
        assert_eq!(bound_fact_count(&trail), 0);
        replay(&home);
    }

    fn iso_utc_bound_scenario() -> Value {
        json!({
            "format": "telar.scenario/1", "id": "t6a/cli-iso-utc-bound",
            "title": "CLI iso-utc validator refusal preserves state and bound",
            "spec": {
                "format": "telar.spec/1", "name": "iso-utc-cli",
                "schemas": {
                    "d": { "kind": "struct", "fields": { "project": { "schema": { "kind": "string", "nonEmpty": true } } } },
                    "ans": {
                        "kind": "union", "tag": "_tag",
                        "variants": { "Schedule": { "kind": "struct", "fields": {
                            "_tag": { "schema": { "kind": "literal", "value": "Schedule" } },
                            "after": { "schema": { "kind": "string", "nonEmpty": true, "validator": "telar.std/iso-utc/1" } }
                        } } }
                    }
                },
                "classes": { "ops": { "authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false } },
                "roles": { "lead": { "view": "all" } },
                "checks": {}, "actions": {}, "messages": {}, "root": "p",
                "protocols": { "p": {
                    "states": ["open", "done"], "start": "open", "final": ["done"], "data": "d", "children": [],
                    "steps": [{
                        "name": "schedule", "from": "open", "to": "done",
                        "bound": { "max": 1, "onLimit": "lead" },
                        "needs": [{ "kind": "answer", "roles": ["lead"], "shape": "ans", "variants": ["Schedule"] }],
                        "then": []
                    }]
                } },
                "roster": { "seating": {}, "bindings": { "lead": { "by": "all" } }, "caps": {}, "grants": {} }
            },
            "steps": [
                { "input": { "kind": "open", "protocol": "p", "scope": "alpha", "data": { "project": "alpha" }, "as": "c" } },
                { "input": { "kind": "bind-seat", "role": "lead", "binding": "all", "as": "l" } }
            ]
        })
    }

    fn show_case_state(home: &Home) -> String {
        let out = home.seat(LEAD).arg("show").output().unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        let view: Value = serde_json::from_slice(&out.stdout).unwrap();
        view["cases"][0]["state"].as_str().unwrap().to_owned()
    }

    #[test]
    fn iso_utc_validator_refuses_bad_answer_before_transition_or_bound_charge() {
        let home = seed("t6a-cli-iso-utc", &iso_utc_bound_scenario(), None);
        let trail = home.trail();
        let initial_facts = fact_count(&trail);
        let draft_path = home.root.join("schedule.draft.json");
        assert!(run_draft(&home, &draft_path).status.success());

        for bad in ["now", "2026-12-02T14:00:00", "2026-02-30T00:00:00Z"] {
            write_answer(&draft_path, json!({ "_tag": "Schedule", "after": bad }));
            let refused = answer_file(&home, &draft_path, &[]);
            assert_eq!(refused.status.code(), Some(1), "bad value {bad}");
            let body: Value = serde_json::from_slice(&refused.stdout).unwrap();
            let fields = body["fields"].as_array().unwrap();
            assert_eq!(fields.len(), 1, "{body}");
            assert_eq!(fields[0]["path"], "/after");
            assert_eq!(fields[0]["code"], "validator:telar.std/iso-utc/1");
            assert_eq!(fact_count(&trail), initial_facts);
            assert_eq!(bound_fact_count(&trail), 0);
            assert_eq!(show_case_state(&home), "open");
        }

        write_answer(
            &draft_path,
            json!({ "_tag": "Schedule", "after": "2026-12-02T14:00:00.123Z" }),
        );
        let accepted = answer_file(&home, &draft_path, &[]);
        assert_eq!(accepted.status.code(), Some(0), "{}", stderr(&accepted));
        assert!(String::from_utf8_lossy(&accepted.stdout).starts_with("ANSWER_RECORDED"));
        assert!(fact_count(&trail) > initial_facts);
        assert_eq!(bound_fact_count(&trail), 0);
        assert_eq!(show_case_state(&home), "done");
        replay(&home);
    }

    #[test]
    fn show_lists_only_the_required_variant_and_the_draft_offers_the_optional_one_too() {
        let mut scenario: Value = serde_json::from_str(include_str!(
            "../../../telar-scenario/tests/fixtures/optional-step-debts.scenario.json"
        ))
        .unwrap();
        scenario["steps"].as_array_mut().unwrap().truncate(2);
        let home = Home::new("t6a-optional-draft", "t6a");
        home.place_value(&scenario, &[]);
        let shown = home.seat(LEAD).arg("show").output().unwrap();
        let shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
        let listed: Vec<&Value> = shown["debts"].as_array().unwrap().iter().collect();
        assert_eq!(
            listed.iter().map(|d| &d["variants"]).collect::<Vec<_>>(),
            [&json!(["Build"])],
            "{shown}"
        );
        let draft = home.seat(LEAD).args(["answer", CASE]).output().unwrap();
        assert!(draft.status.success(), "{draft:?}");
        let draft: Value = serde_json::from_slice(&draft.stdout).unwrap();
        assert_eq!(
            (
                &draft["debt"]["variants"],
                &draft["instructions"]["variants"]
            ),
            (&json!(["Build", "Stop"]), &json!(["Build", "Stop"])),
            "{draft}"
        );
    }
}
