#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Output;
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

    fn seed_trail(dir: &Path, with_hook: &str, plugin_script: Option<&str>) -> PathBuf {
        let scen = dir.join("seed.scenario.json");
        let trail = dir.join("trail.sqlite");
        fs::write(&scen, scenario_json(with_hook).to_string()).unwrap();
        let mut cmd = telar_bin();
        cmd.args(["scenario", "run", "--trail"]).arg(&trail);
        if let Some(script) = plugin_script {
            cmd.args([
                "--plugin", "guild", "--exec", "/bin/sh", "--arg", "-c", "--arg", script,
            ]);
        }
        cmd.arg(&scen).assert().success();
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

    fn run_file_cmd(sub: &str, trail: &Path, file: &Path) -> Output {
        telar_bin()
            .args([sub, "--trail"])
            .arg(trail)
            .arg(file)
            .output()
            .unwrap()
    }

    fn assert_bad_prose_check(trail: &Path, draft_path: &Path, doc: &mut Value) {
        doc["answer"]["head"] = json!("main");
        doc["answer"]["summary"] = json!("Blocked by c-000001");
        fs::write(draft_path, doc.to_string()).unwrap();
        let bad_out = run_file_cmd("check", trail, draft_path);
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
        let trail = seed_trail(&dir, "", None);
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
        assert!(run_file_cmd("check", &trail, &draft_path).status.success());

        let mut extra = doc.clone();
        extra["unexpected"] = json!(1);
        let extra_path = dir.join("extra.draft.json");
        fs::write(&extra_path, extra.to_string()).unwrap();
        assert!(!run_file_cmd("check", &trail, &extra_path).status.success());

        assert!(run_file_cmd("answer", &trail, &draft_path).status.success());
        telar_bin()
            .args(["scenario", "replay"])
            .arg(&trail)
            .assert()
            .success();

        let closed = run_file_cmd("check", &trail, &draft_path);
        assert!(!closed.status.success());
        assert!(String::from_utf8_lossy(&closed.stderr).contains("DEBT_NOT_OPEN"));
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
        let trail = seed_trail(&dir, "guild.send", Some(ALLOW_SCRIPT));
        let draft_path = dir.join("blocked.draft.json");

        let no_plug = run_draft(&trail, &draft_path, None);
        assert!(!no_plug.status.success());
        assert!(String::from_utf8_lossy(&no_plug.stderr).contains("PLUGIN_REQUIRED"));
        assert!(!draft_path.exists());

        let check_no_plug = run_file_cmd("check", &trail, &dir.join("does-not-exist.draft.json"));
        assert!(!check_no_plug.status.success());
        assert!(String::from_utf8_lossy(&check_no_plug.stderr).contains("PLUGIN_REQUIRED"));

        let denied = run_draft(&trail, &draft_path, Some(DENY_SCRIPT));
        assert!(!denied.status.success());
        let stderr = String::from_utf8_lossy(&denied.stderr);
        assert!(stderr.contains("SEND_DENIED") && stderr.contains("policy blocks draft"));
        assert!(!draft_path.exists());
    }
}
