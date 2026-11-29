#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Output;
    use std::thread;
    use telar_scratch::scratch;

    fn telar_bin() -> Command {
        assert_cmd::cargo::cargo_bin_cmd!("telar")
    }

    fn spec_json() -> Value {
        let text = json!({ "kind": "string", "nonEmpty": true });
        json!({
            "format": "telar.spec/1", "name": "apply-cli", "governedBy": "ops",
            "schemas": {
                "d": { "kind": "struct", "fields": { "project": { "schema": text } } },
                "ans": { "kind": "struct", "fields": { "head": { "schema": text } } }
            },
            "classes": { "ops": { "authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false } },
            "roles": { "lead": { "view": "all" } },
            "checks": { "ci.green": { "input": "d" } },
            "actions": {}, "messages": {},
            "root": "p",
            "protocols": { "p": {
                "states": ["open", "built", "done"], "start": "open", "final": ["done"], "data": "d", "children": [],
                "steps": [
                    { "name": "build", "from": "open", "to": "built", "needs": [{ "kind": "answer", "roles": ["lead"], "shape": "ans" }], "then": [] },
                    { "name": "green", "from": "built", "to": "done", "needs": [{ "kind": "check", "check": "ci.green", "args": { "project": { "$field": "project" } } }], "then": [] }
                ]
            } },
            "roster": { "seating": {}, "caps": {}, "grants": {} }
        })
    }

    fn write_json(dir: &Path, name: &str, value: &Value) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, value.to_string()).unwrap();
        path
    }

    fn apply(trail: &Path, spec: Option<&Path>, inputs: &Path) -> Output {
        let mut cmd = telar_bin();
        cmd.arg("apply").arg("--trail").arg(trail);
        if let Some(spec) = spec {
            cmd.arg("--spec").arg(spec);
        }
        cmd.arg(inputs).output().unwrap()
    }

    fn lines(out: &Output) -> Vec<Value> {
        String::from_utf8(out.stdout.clone())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn open_inputs(projects: &[&str]) -> Value {
        let mut inputs: Vec<Value> = projects
            .iter()
            .map(|p| json!({ "kind": "open", "protocol": "p", "data": { "project": p } }))
            .collect();
        inputs.push(json!({ "kind": "bind-seat", "role": "lead", "binding": "all" }));
        Value::Array(inputs)
    }

    fn install(dir: &Path, projects: &[&str]) -> PathBuf {
        let trail = dir.join("trail.sqlite");
        let spec = write_json(dir, "spec.json", &spec_json());
        let inputs = write_json(dir, "open.json", &open_inputs(projects));
        let out = apply(&trail, Some(&spec), &inputs);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        trail
    }

    fn draft_answer(dir: &Path, trail: &Path, case: &str, name: &str) -> PathBuf {
        let path = dir.join(name);
        telar_bin()
            .args(["draft", "--trail"])
            .arg(trail)
            .args(["--seat", "s-000001", "--case", case, "--out"])
            .arg(&path)
            .assert()
            .success();
        let mut doc: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        doc["answer"]["head"] = json!(format!("head-of-{case}"));
        fs::write(&path, doc.to_string()).unwrap();
        path
    }

    fn answer(trail: &Path, draft: &Path) -> Output {
        telar_bin()
            .args(["answer", "--trail"])
            .arg(trail)
            .arg(draft)
            .output()
            .unwrap()
    }

    fn replay_ok(trail: &Path) {
        telar_bin()
            .args(["scenario", "replay"])
            .arg(trail)
            .assert()
            .success()
            .stdout(contains("REPLAY_OK"));
    }

    fn seqs(trail: &Path) -> Vec<i64> {
        let conn = rusqlite::Connection::open(trail).unwrap();
        let mut stmt = conn.prepare("SELECT seq FROM facts ORDER BY seq").unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn apply_drives_a_live_case_to_done_and_replays() {
        let dir = scratch("cli-apply-live").unwrap();
        let trail = install(&dir, &["alpha"]);
        let draft = draft_answer(&dir, &trail, "c-000001", "build.draft.json");
        let out = answer(&trail, &draft);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );

        let check = json!([
            { "kind": "world-event", "event": { "kind": "check", "check": "ci.green", "args": { "project": "alpha" }, "ok": true } },
            { "kind": "clock", "advanceMs": 0 }
        ]);
        let out = apply(&trail, None, &write_json(&dir, "check.json", &check));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let written = lines(&out);
        assert!(written.iter().any(|e| e["kind"] == "check-observed"));
        assert!(written.iter().any(|e| e["kind"] == "case-closed"
            && e["case"] == "c-000001"
            && e["state"] == "done"));

        let ats: Vec<i64> = {
            let conn = rusqlite::Connection::open(&trail).unwrap();
            let mut stmt = conn
                .prepare("SELECT at_ms FROM facts ORDER BY seq")
                .unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        assert!(ats.windows(2).all(|w| w[0] <= w[1]), "{ats:?}");
        assert!(ats[0] > 1_700_000_000_000, "wall clock, got {}", ats[0]);
        replay_ok(&trail);
    }

    #[test]
    fn apply_prints_new_ids_and_stops_at_the_first_refusal() {
        let dir = scratch("cli-apply-refuse").unwrap();
        let trail = install(&dir, &[]);
        let inputs = json!([
            { "kind": "open", "protocol": "p", "data": { "project": "beta" } },
            { "kind": "cancel", "case": "c-000009", "reason": "no such case" },
            { "kind": "open", "protocol": "p", "data": { "project": "never" } }
        ]);
        let out = apply(&trail, None, &write_json(&dir, "in.json", &inputs));
        assert_eq!(out.status.code(), Some(1));
        let written = lines(&out);
        assert!(
            written
                .iter()
                .any(|e| e["kind"] == "case-opened" && e["case"] == "c-000001")
        );
        assert!(!written.iter().any(|e| e["case"] == "c-000002"));
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.starts_with("UNKNOWN_CASE: inputs[1]:"), "{stderr}");
        replay_ok(&trail);
    }

    #[test]
    fn apply_reads_stdin_and_refuses_bad_input_before_writing() {
        let dir = scratch("cli-apply-stdin").unwrap();
        let trail = install(&dir, &[]);
        let before = seqs(&trail);
        telar_bin()
            .args(["apply", "--trail"])
            .arg(&trail)
            .arg("-")
            .write_stdin(
                r#"[{"kind":"open","protocol":"p","data":{"project":"x"}},{"kind":"guild.thing"}]"#,
            )
            .assert()
            .failure()
            .stderr(contains("INVALID_INPUT: inputs[1].kind"));
        assert_eq!(seqs(&trail), before);

        let spec = write_json(&dir, "spec.json", &spec_json());
        let out = apply(
            &trail,
            Some(&spec),
            &write_json(&dir, "none.json", &json!([])),
        );
        assert!(
            String::from_utf8(out.stderr)
                .unwrap()
                .starts_with("TRAIL_EXISTS:")
        );
    }

    #[test]
    fn two_answer_processes_on_one_trail_both_land() {
        let dir = scratch("cli-apply-two-writers").unwrap();
        let trail = install(&dir, &["alpha", "beta"]);
        let first = draft_answer(&dir, &trail, "c-000001", "a.draft.json");
        let second = draft_answer(&dir, &trail, "c-000002", "b.draft.json");
        let outs = thread::scope(|s| {
            let a = s.spawn(|| answer(&trail, &first));
            let b = s.spawn(|| answer(&trail, &second));
            [a.join().unwrap(), b.join().unwrap()]
        });
        for out in &outs {
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let all = seqs(&trail);
        assert_eq!(
            all,
            (1..=i64::try_from(all.len()).unwrap()).collect::<Vec<_>>()
        );
        replay_ok(&trail);
    }

    #[test]
    fn two_answers_to_one_debt_land_once() {
        let dir = scratch("cli-apply-one-debt").unwrap();
        let trail = install(&dir, &["alpha"]);
        let draft = draft_answer(&dir, &trail, "c-000001", "a.draft.json");
        let outs = thread::scope(|s| {
            let a = s.spawn(|| answer(&trail, &draft));
            let b = s.spawn(|| answer(&trail, &draft));
            [a.join().unwrap(), b.join().unwrap()]
        });
        let landed = outs.iter().filter(|o| o.status.success()).count();
        assert_eq!(landed, 1);
        let refused = outs.iter().find(|o| !o.status.success()).unwrap();
        assert!(String::from_utf8_lossy(&refused.stderr).starts_with("DEBT_NOT_OPEN"));
        replay_ok(&trail);
    }
}
