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

    fn at_ms(trail: &Path) -> Vec<i64> {
        let conn = rusqlite::Connection::open(trail).unwrap();
        let mut stmt = conn
            .prepare("SELECT at_ms FROM facts ORDER BY seq")
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn assert_ok(out: &Output) {
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn printed_seqs(written: &[Value]) -> Vec<Value> {
        written.iter().map(|e| e["seq"].clone()).collect()
    }

    fn seqs_after(trail: &Path, before: &[i64]) -> Vec<Value> {
        seqs(trail)[before.len()..]
            .iter()
            .map(|&n| json!(n))
            .collect()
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
        let before = seqs(&trail);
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
        assert_eq!(seqs_after(&trail, &before), printed_seqs(&written));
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

    #[test]
    fn a_stale_clock_tick_writes_no_earlier_timestamp() {
        let dir = scratch("cli-apply-stale-clock").unwrap();
        let trail = install(&dir, &[]);
        let floor = *at_ms(&trail).last().unwrap();
        let inputs = json!([
            { "kind": "clock", "at": "2020-01-01T00:00:00Z" },
            { "kind": "open", "protocol": "p", "data": { "project": "late" } }
        ]);
        let out = apply(&trail, None, &write_json(&dir, "stale.json", &inputs));
        assert_ok(&out);
        let ats = at_ms(&trail);
        assert!(ats.windows(2).all(|w| w[0] <= w[1]), "{ats:?}");
        assert!(ats.iter().all(|&at| at >= ats[0]), "{ats:?}");
        assert!(*ats.last().unwrap() > floor, "{ats:?}");
        replay_ok(&trail);
    }

    #[test]
    fn a_later_invocation_keeps_the_trail_floor() {
        let dir = scratch("cli-apply-floor").unwrap();
        let trail = install(&dir, &[]);
        let future = json!([{ "kind": "clock", "at": "2100-01-01T00:00:00Z" }]);
        assert_ok(&apply(
            &trail,
            None,
            &write_json(&dir, "future.json", &future),
        ));
        let prev = *at_ms(&trail).last().unwrap();
        assert!(prev >= 4_102_444_800_000, "{prev}");
        let open = json!([{ "kind": "open", "protocol": "p", "data": { "project": "next" } }]);
        assert_ok(&apply(&trail, None, &write_json(&dir, "next.json", &open)));
        assert_eq!(*at_ms(&trail).last().unwrap(), prev + 1);
        replay_ok(&trail);
    }

    fn bound_spec() -> Value {
        let empty = json!({ "kind": "struct", "fields": {} });
        let answer = |variant: &str| json!([{ "kind": "answer", "roles": ["lead"], "shape": "pick", "variants": [variant] }]);
        json!({
            "format": "telar.spec/1", "name": "bound-hold", "governedBy": "ops",
            "schemas": {
                "empty": empty,
                "pick": { "kind": "union", "tag": "_tag", "variants": { "Again": empty, "Finish": empty } }
            },
            "classes": { "ops": { "authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false } },
            "roles": { "lead": { "view": "all" } },
            "checks": {}, "actions": {}, "messages": {},
            "root": "loop",
            "protocols": { "loop": {
                "states": ["open", "done"], "start": "open", "final": ["done"], "data": "empty", "children": [],
                "steps": [
                    { "name": "again", "from": "open", "to": "open", "bound": { "max": 1, "onLimit": "lead" }, "needs": answer("Again"), "then": [] },
                    { "name": "finish", "from": "open", "to": "done", "needs": answer("Finish"), "then": [] }
                ]
            } },
            "roster": { "seating": {}, "caps": {}, "grants": {} }
        })
    }

    #[test]
    fn a_bound_hit_is_accepted_and_the_next_input_runs() {
        let dir = scratch("cli-apply-bound").unwrap();
        let trail = dir.join("trail.sqlite");
        let spec = write_json(&dir, "spec.json", &bound_spec());
        let init = json!([
            { "kind": "bind-seat", "binding": "all", "role": "lead" },
            { "kind": "open", "protocol": "loop", "data": {} }
        ]);
        assert_ok(&apply(
            &trail,
            Some(&spec),
            &write_json(&dir, "init.json", &init),
        ));
        let installed = seqs(&trail);
        let again = json!({ "kind": "answer", "case": "c-000001", "seat": "s-000001", "payload": { "_tag": "Again" } });
        let inputs = json!([again, again, { "kind": "open", "protocol": "loop", "data": {} }]);
        let out = apply(&trail, None, &write_json(&dir, "again.json", &inputs));
        assert_ok(&out);
        let written = lines(&out);
        let kinds: Vec<&str> = written
            .iter()
            .map(|e| e["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "answer-recorded",
                "step-taken",
                "bound-limit-reached",
                "case-opened"
            ]
        );
        let mut batches: Vec<&str> = written
            .iter()
            .map(|e| e["batchId"].as_str().unwrap())
            .collect();
        batches.dedup();
        assert_eq!(batches.len(), 3, "{batches:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.starts_with("notice: BOUND_REACHED: inputs[1]:"),
            "{stderr}"
        );
        assert_eq!(seqs_after(&trail, &installed), printed_seqs(&written));
        replay_ok(&trail);
    }

    #[test]
    fn a_supplied_parent_of_the_wrong_type_is_refused_before_any_write() {
        let dir = scratch("cli-apply-bad-parent").unwrap();
        let trail = install(&dir, &[]);
        let before = seqs(&trail);
        let inputs = json!([{ "kind": "open", "protocol": "p", "parent": 12, "data": { "project": "gamma" } }]);
        let out = apply(&trail, None, &write_json(&dir, "parent.json", &inputs));
        assert_eq!(out.status.code(), Some(1));
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.starts_with("INVALID_INPUT: inputs[0].parent"),
            "{stderr}"
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "");
        assert_eq!(seqs(&trail), before);
    }

    fn kinds_after(trail: &Path, before: &[i64]) -> Vec<String> {
        let conn = rusqlite::Connection::open(trail).unwrap();
        let mut stmt = conn
            .prepare("SELECT kind FROM facts WHERE seq > ?1 ORDER BY seq")
            .unwrap();
        stmt.query_map([before.last().unwrap()], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn apply_waits_for_an_answer_that_holds_the_trail() {
        use std::io::Write as _;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;
        use telar_scratch::wait_until;

        let dir = scratch("cli-apply-lock").unwrap();
        let trail = install(&dir, &["alpha"]);
        let draft = draft_answer(&dir, &trail, "c-000001", "a.draft.json");
        let fifo = dir.join("answer.fifo");
        Command::new("mkfifo").arg(&fifo).assert().success();
        let open = json!([{ "kind": "open", "protocol": "p", "data": { "project": "new" } }]);
        let open = write_json(&dir, "open.json", &open);
        let applied = AtomicBool::new(false);
        let before = thread::scope(|s| {
            let held = s.spawn(|| answer(&trail, &fifo));
            let mut pipe = fs::OpenOptions::new().write(true).open(&fifo).unwrap();
            let before = seqs(&trail);
            let waiting = s.spawn(|| {
                let out = apply(&trail, None, &open);
                applied.store(true, Ordering::SeqCst);
                out
            });
            let early = wait_until(Duration::from_millis(400), "apply", || {
                applied.load(Ordering::SeqCst)
            });
            assert!(early.is_err(), "apply ran while answer held the trail");
            assert_eq!(seqs(&trail), before);
            pipe.write_all(&fs::read(&draft).unwrap()).unwrap();
            drop(pipe);
            assert_ok(&held.join().unwrap());
            let out = waiting.join().unwrap();
            assert_ok(&out);
            assert_eq!(seqs_after(&trail, &before)[2..], printed_seqs(&lines(&out)));
            before
        });
        assert_eq!(
            kinds_after(&trail, &before),
            ["answer-recorded", "step-taken", "case-opened"]
        );
        replay_ok(&trail);
    }
}
