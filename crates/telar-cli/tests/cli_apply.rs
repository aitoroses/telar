mod support;

#[cfg(test)]
mod tests {
    use super::support::Home;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Output;
    use std::thread;
    use telar_scenario::fixture::apply;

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
            "roster": { "seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {} }
        })
    }

    fn open_inputs(projects: &[&str]) -> Vec<Value> {
        let mut inputs: Vec<Value> = projects
            .iter()
            .map(|p| json!({ "kind": "open", "protocol": "p", "data": { "project": p } }))
            .collect();
        inputs.push(json!({ "kind": "bind-seat", "role": "lead", "binding": "all" }));
        inputs
    }

    fn install(tag: &str, projects: &[&str]) -> Home {
        let home = Home::fixture(tag);
        home.apply(Some(&spec_json()), &open_inputs(projects));
        home
    }

    fn draft_answer(home: &Home, case: &str, name: &str) -> PathBuf {
        let printed = home
            .seat("s-000001")
            .args(["answer", case])
            .assert()
            .success();
        let mut doc: Value = serde_json::from_slice(&printed.get_output().stdout).unwrap();
        doc["answer"]["head"] = json!(format!("head-of-{case}"));
        let path = home.root.join(name);
        fs::write(&path, doc.to_string()).unwrap();
        path
    }

    fn answer(home: &Home, case: &str, draft: &Path) -> Output {
        home.seat("s-000001")
            .args(["answer", case])
            .arg(draft)
            .output()
            .unwrap()
    }

    fn replay_ok(home: &Home) {
        home.telar()
            .arg("replay")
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

    fn entry_seqs(written: &[Value]) -> Vec<Value> {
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
    fn live_inputs_drive_a_case_to_done_and_replay() {
        let home = install("cli-apply-live", &["alpha"]);
        let draft = draft_answer(&home, "c-000001", "build.draft.json");
        assert_ok(&answer(&home, "c-000001", &draft));

        let check = [
            json!({ "kind": "world-event", "event": { "kind": "check", "check": "ci.green", "args": { "project": "alpha" }, "ok": true } }),
            json!({ "kind": "clock", "advanceMs": 0 }),
        ];
        let written = home.apply(None, &check).entries;
        assert!(written.iter().any(|e| e["kind"] == "check-observed"));
        assert!(written.iter().any(|e| e["kind"] == "case-closed"
            && e["case"] == "c-000001"
            && e["state"] == "done"));

        let ats = at_ms(&home.trail());
        assert!(ats.windows(2).all(|w| w[0] <= w[1]), "{ats:?}");
        assert!(ats[0] > 1_700_000_000_000, "wall clock, got {}", ats[0]);
        replay_ok(&home);
    }

    #[test]
    fn apply_returns_new_ids_and_stops_at_the_first_refusal() {
        let home = install("cli-apply-refuse", &[]);
        let trail = home.trail();
        let before = seqs(&trail);
        let inputs = [
            json!({ "kind": "open", "protocol": "p", "data": { "project": "beta" } }),
            json!({ "kind": "cancel", "case": "c-000009", "reason": "no such case" }),
            json!({ "kind": "open", "protocol": "p", "data": { "project": "never" } }),
        ];
        let applied = apply(&trail, None, &inputs, &[]).unwrap();
        let written = &applied.entries;
        assert!(
            written
                .iter()
                .any(|e| e["kind"] == "case-opened" && e["case"] == "c-000001")
        );
        assert!(!written.iter().any(|e| e["case"] == "c-000002"));
        assert_eq!(seqs_after(&trail, &before), entry_seqs(written));
        let refusal = applied.refusal.unwrap();
        assert!(refusal.starts_with("UNKNOWN_CASE: inputs[1]:"), "{refusal}");
        replay_ok(&home);
    }

    #[test]
    fn apply_refuses_bad_input_before_writing() {
        let home = install("cli-apply-bad-input", &[]);
        let trail = home.trail();
        let before = seqs(&trail);
        let inputs = [
            json!({ "kind": "open", "protocol": "p", "data": { "project": "x" } }),
            json!({ "kind": "guild.thing" }),
        ];
        let err = apply(&trail, None, &inputs, &[]).unwrap_err();
        assert!(err.contains("inputs[1].kind"), "{err}");
        assert_eq!(seqs(&trail), before);
    }

    #[test]
    fn two_answer_processes_on_one_trail_both_land() {
        let home = install("cli-apply-two-writers", &["alpha", "beta"]);
        let first = draft_answer(&home, "c-000001", "a.draft.json");
        let second = draft_answer(&home, "c-000002", "b.draft.json");
        let outs = thread::scope(|s| {
            let a = s.spawn(|| answer(&home, "c-000001", &first));
            let b = s.spawn(|| answer(&home, "c-000002", &second));
            [a.join().unwrap(), b.join().unwrap()]
        });
        for out in &outs {
            assert_ok(out);
        }
        let all = seqs(&home.trail());
        assert_eq!(
            all,
            (1..=i64::try_from(all.len()).unwrap()).collect::<Vec<_>>()
        );
        replay_ok(&home);
    }

    #[test]
    fn two_answers_to_one_debt_land_once() {
        let home = install("cli-apply-one-debt", &["alpha"]);
        let draft = draft_answer(&home, "c-000001", "a.draft.json");
        let outs = thread::scope(|s| {
            let a = s.spawn(|| answer(&home, "c-000001", &draft));
            let b = s.spawn(|| answer(&home, "c-000001", &draft));
            [a.join().unwrap(), b.join().unwrap()]
        });
        let landed = outs.iter().filter(|o| o.status.success()).count();
        assert_eq!(landed, 1);
        let refused = outs.iter().find(|o| !o.status.success()).unwrap();
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.starts_with("DEBT_NOT_OPEN"), "{stderr}");
        replay_ok(&home);
    }

    #[test]
    fn a_stale_clock_tick_writes_no_earlier_timestamp() {
        let home = install("cli-apply-stale-clock", &[]);
        let trail = home.trail();
        let floor = *at_ms(&trail).last().unwrap();
        home.apply(
            None,
            &[
                json!({ "kind": "clock", "at": "2020-01-01T00:00:00Z" }),
                json!({ "kind": "open", "protocol": "p", "data": { "project": "late" } }),
            ],
        );
        let ats = at_ms(&trail);
        assert!(ats.windows(2).all(|w| w[0] <= w[1]), "{ats:?}");
        assert!(ats.iter().all(|&at| at >= ats[0]), "{ats:?}");
        assert!(*ats.last().unwrap() > floor, "{ats:?}");
        replay_ok(&home);
    }

    #[test]
    fn a_later_invocation_keeps_the_trail_floor() {
        let home = install("cli-apply-floor", &[]);
        let trail = home.trail();
        home.apply(
            None,
            &[json!({ "kind": "clock", "at": "2100-01-01T00:00:00Z" })],
        );
        let prev = *at_ms(&trail).last().unwrap();
        assert!(prev >= 4_102_444_800_000, "{prev}");
        home.apply(
            None,
            &[json!({ "kind": "open", "protocol": "p", "data": { "project": "next" } })],
        );
        assert_eq!(*at_ms(&trail).last().unwrap(), prev + 1);
        replay_ok(&home);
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
            "roster": { "seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": {} }
        })
    }

    #[test]
    fn a_bound_hit_is_accepted_and_the_next_input_runs() {
        let home = Home::fixture("cli-apply-bound");
        let trail = home.trail();
        home.apply(
            Some(&bound_spec()),
            &[
                json!({ "kind": "bind-seat", "binding": "all", "role": "lead" }),
                json!({ "kind": "open", "protocol": "loop", "data": {} }),
            ],
        );
        let installed = seqs(&trail);
        let again = json!({ "kind": "answer", "case": "c-000001", "seat": "s-000001", "payload": { "_tag": "Again" } });
        let applied = home.apply(
            None,
            &[
                again.clone(),
                again,
                json!({ "kind": "open", "protocol": "loop", "data": {} }),
            ],
        );
        let written = &applied.entries;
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
        assert_eq!(applied.notices.len(), 1, "{:?}", applied.notices);
        assert!(
            applied.notices[0].starts_with("BOUND_REACHED: inputs[1]:"),
            "{:?}",
            applied.notices
        );
        assert_eq!(seqs_after(&trail, &installed), entry_seqs(written));
        replay_ok(&home);
    }

    #[test]
    fn a_supplied_parent_of_the_wrong_type_is_refused_before_any_write() {
        let home = install("cli-apply-bad-parent", &[]);
        let trail = home.trail();
        let before = seqs(&trail);
        let inputs = [
            json!({ "kind": "open", "protocol": "p", "parent": 12, "data": { "project": "gamma" } }),
        ];
        let err = apply(&trail, None, &inputs, &[]).unwrap_err();
        assert!(err.contains("inputs[0].parent"), "{err}");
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

        let home = install("cli-apply-lock", &["alpha"]);
        let trail = home.trail();
        let draft = draft_answer(&home, "c-000001", "a.draft.json");
        let fifo = home.root.join("answer.fifo");
        assert_cmd::Command::new("mkfifo")
            .arg(&fifo)
            .assert()
            .success();
        let open = [json!({ "kind": "open", "protocol": "p", "data": { "project": "new" } })];
        let applied = AtomicBool::new(false);
        let before = thread::scope(|s| {
            let held = s.spawn(|| answer(&home, "c-000001", &fifo));
            let mut pipe = fs::OpenOptions::new().write(true).open(&fifo).unwrap();
            let before = seqs(&trail);
            let waiting = s.spawn(|| {
                let out = apply(&trail, None, &open, &[]);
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
            let out = waiting.join().unwrap().unwrap();
            assert_eq!(out.refusal, None, "{out:?}");
            assert_eq!(seqs_after(&trail, &before)[2..], entry_seqs(&out.entries));
            before
        });
        assert_eq!(
            kinds_after(&trail, &before),
            ["answer-recorded", "step-taken", "case-opened"]
        );
        replay_ok(&home);
    }
}
