#[cfg(test)]
mod tests {
    use crate::support::Home;
    use core::time::Duration;
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{BufRead, BufReader};
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");

    fn base(tag: &str) -> Home {
        let home = Home::fixture(tag);
        home.place(Path::new(&format!("{FIXTURES}/base.scenario.json")), &[]);
        home
    }

    fn bin() -> PathBuf {
        PathBuf::from(env!("CARGO_BIN_EXE_telar"))
    }

    struct WatchPipe {
        child: Child,
        lines: Receiver<Option<String>>,
        reader: Option<JoinHandle<()>>,
    }

    fn pump_stdout(stdout: ChildStdout, tx: &Sender<Option<String>>) {
        let mut buf = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            let Ok(n) = buf.read_line(&mut line) else {
                drop(tx.send(None));
                break;
            };
            if n == 0 {
                drop(tx.send(None));
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
            if tx.send(Some(trimmed)).is_err() {
                break;
            }
        }
    }

    impl WatchPipe {
        #[expect(
            clippy::disallowed_methods,
            reason = "spawns the compiled telar --watch binary with piped stdout in an integration test"
        )]
        fn spawn(home: &Home, seat: Option<&str>, args: &[&str]) -> Self {
            let mut cmd = Command::new(bin());
            cmd.current_dir(&home.config)
                .env_clear()
                .env("XDG_CONFIG_HOME", home.root.join("xdg-config"))
                .env("XDG_DATA_HOME", home.root.join("xdg-data"))
                .env("XDG_STATE_HOME", home.root.join("xdg-state"))
                .args(args)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(seat_env) = seat {
                cmd.env("TELAR_SEAT", seat_env);
            }
            let mut child = cmd.spawn().unwrap();
            let stdout = child.stdout.take().unwrap();
            let (tx, rx) = mpsc::channel();
            let reader = thread::spawn(move || pump_stdout(stdout, &tx));
            Self {
                child,
                lines: rx,
                reader: Some(reader),
            }
        }

        fn next_line(&self) -> String {
            self.lines
                .recv_timeout(Duration::from_secs(10))
                .expect("timed out waiting for watch line")
                .expect("watch stdout closed unexpectedly")
        }

        fn expect_eof(&mut self) {
            let item = self
                .lines
                .recv_timeout(Duration::from_secs(10))
                .expect("timed out waiting for watch EOF");
            assert_eq!(item, None, "expected EOF, got extra line: {item:?}");
            let status = self.child.wait().unwrap();
            assert!(status.success(), "watch process failed: {status}");
            if let Some(handle) = self.reader.take() {
                handle.join().unwrap();
            }
        }

        fn stop(&mut self) {
            drop(self.child.kill());
            drop(self.child.wait());
            if let Some(handle) = self.reader.take() {
                handle.join().unwrap();
            }
        }
    }

    impl Drop for WatchPipe {
        fn drop(&mut self) {
            self.stop();
        }
    }

    fn complete(home: &Home, seat: Option<&str>, args: &[&str]) -> String {
        let mut cmd = home.telar();
        if let Some(seat_env) = seat {
            cmd.env("TELAR_SEAT", seat_env);
        }
        cmd.env("COMPLETE", "fish")
            .arg("--")
            .arg("telar")
            .args(args);
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn answer_verdict(home: &Home, case_id: &str) {
        let ans_file = home.root.join("verdict.json");
        fs::write(&ans_file, "{}").unwrap();
        let ans = home
            .seat("s-000002")
            .args(["answer", case_id, ans_file.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(ans.status.success(), "{ans:?}");
    }

    #[test]
    fn completion_scripts_print_for_supported_shells_with_no_hidden_verb() {
        let home = base("s5-comp-scripts");
        for shell in ["zsh", "bash", "fish"] {
            let out = home.telar().args(["completion", shell]).output().unwrap();
            assert!(out.status.success(), "{shell}: {out:?}");
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(text.lines().count() > 5, "{shell} too short:\n{text}");
        }
        assert!(
            !home
                .telar()
                .args(["completion", "tcsh"])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(
            !home
                .telar()
                .args(["__complete"])
                .output()
                .unwrap()
                .status
                .success()
        );
        let help = home.telar().arg("--help").output().unwrap();
        let help_text = String::from_utf8(help.stdout).unwrap();
        assert!(help_text.contains("\n  completion "), "{help_text}");
    }

    fn assert_silent_outside_instance() {
        let empty = telar_scratch::scratch("s5-comp-empty").unwrap();
        let out = assert_cmd::cargo::cargo_bin_cmd!("telar")
            .current_dir(&empty)
            .env_clear()
            .env("COMPLETE", "fish")
            .env("XDG_CONFIG_HOME", empty.join("cfg"))
            .env("XDG_DATA_HOME", empty.join("data"))
            .env("XDG_STATE_HOME", empty.join("state"))
            .args(["--", "telar", "case", ""])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stderr, Vec::<u8>::new());
        let empty_text = String::from_utf8(out.stdout).unwrap();
        assert!(
            !empty_text.contains("c-") && !empty_text.contains("error:"),
            "{empty_text}"
        );
    }

    #[test]
    fn dynamic_completion_respects_cursor_fields_and_silence_outside_instance() {
        let home = base("s5-comp-dynamic");
        let case_out = complete(&home, None, &["case", ""]);
        assert!(
            case_out.contains("c-000001\t") && case_out.contains("c-000002\t"),
            "{case_out}"
        );

        let mid_cursor = home
            .telar()
            .env("COMPLETE", "zsh")
            .env("_CLAP_COMPLETE_INDEX", "2")
            .args(["--", "telar", "case", "c-000", "--fields", "title"])
            .output()
            .unwrap();
        assert!(mid_cursor.status.success(), "{mid_cursor:?}");
        let mid_text = String::from_utf8(mid_cursor.stdout).unwrap();
        assert!(
            mid_text.contains("c-000001") && mid_text.contains("c-000002"),
            "cursor completion before trailing flags failed: {mid_text}"
        );

        let verb_out = complete(&home, None, &["sta"]);
        assert!(
            verb_out.lines().any(|l| l.starts_with("status")),
            "{verb_out}"
        );

        let fields_out = complete(&home, None, &["cases", "--fields", ""]);
        for name in ["case", "title", "state"] {
            assert!(
                fields_out
                    .lines()
                    .any(|l| l.split('\t').next() == Some(name)),
                "missing {name} in {fields_out}"
            );
        }
        let comma_out = complete(&home, None, &["cases", "--fields", "case,"]);
        assert!(
            comma_out
                .lines()
                .any(|l| l.split('\t').next() == Some("case,title")),
            "{comma_out}"
        );
        assert_silent_outside_instance();
    }

    fn setup_blind_fixture() -> Home {
        let module = r#"
export const fixture = { config: (settings) => settings };
export const declare = { type: "declare", v: 1, name: "fixture", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  const answer = (value) => ({ type: "answer", id: frame.id, value });
  if (frame.point === "install:admit" || frame.point === "install:pack" || frame.point === "install:test") return answer([]);
  if (frame.point === "install:spec") return answer(null);
  if (frame.point === "install:views") return answer({ views: [{ name: "factlog", summary: "Fact lookup", args: [{ name: "fact", completes: "fact" }], columns: { id: "id" }, show: ["id"] }] });
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
"#;
        let home = Home::installed("s5-comp-blind", "fixture", module);
        let mut spec: Value = serde_json::from_str(
            &fs::read_to_string(format!("{FIXTURES}/show.spec.json")).unwrap(),
        )
        .unwrap();
        spec["roles"]["secret-auditor"] = json!({"view": "lineage"});
        spec["roster"]["bindings"]["secret-auditor"] = json!({"by": "case"});
        spec["protocols"]["secret-case"] = json!({
            "states": ["open", "done"],
            "start": "open",
            "final": ["done"],
            "data": "reading-data",
            "children": [],
            "steps": [{"name": "end", "from": "open", "to": "done", "needs": [{"kind": "answer", "roles": ["secret-auditor"], "shape": "verdict"}], "then": []}]
        });
        drop(home.apply(
            Some(&spec),
            &[
                json!({"kind": "open", "protocol": "outcome", "data": {"head": "abc123"}}),
                json!({"kind": "open", "protocol": "reading", "parent": "c-000001", "data": {}}),
                json!({"kind": "open", "protocol": "reading", "parent": "c-000001", "data": {}}),
                json!({"kind": "open", "protocol": "secret-case", "data": {}}),
                json!({"kind": "bind-seat", "binding": "case", "case": "c-000002", "role": "reader"}),
                json!({"kind": "bind-seat", "binding": "case", "case": "c-000003", "role": "reader"}),
                json!({"kind": "bind-seat", "binding": "case", "case": "c-000004", "role": "secret-auditor"}),
            ],
        ));
        home
    }

    #[test]
    fn blind_seat_completion_leaks_no_out_of_view_ids_roles_seats_or_facts() {
        let home = setup_blind_fixture();
        let blind = Some("fixture/s-000001");

        let blind_cases = complete(&home, blind, &["case", ""]);
        assert!(blind_cases.contains("c-000002\t"), "{blind_cases}");
        assert!(
            !blind_cases.contains("c-000003") && !blind_cases.contains("c-000004"),
            "blind seat saw out-of-view case: {blind_cases}"
        );
        let blind_roles = complete(&home, blind, &["send", "c-000002", "--role", ""]);
        assert!(
            !blind_roles.contains("secret-auditor"),
            "blind seat saw out-of-view role: {blind_roles}"
        );
        let blind_seats = complete(&home, blind, &["show", "--seat", ""]);
        assert!(
            !blind_seats.contains("s-000002") && !blind_seats.contains("s-000003"),
            "blind seat saw out-of-view seat: {blind_seats}"
        );
        let all_facts = complete(&home, None, &["query", "factlog", ""]);
        let blind_facts = complete(&home, blind, &["query", "factlog", ""]);
        let opened_facts: Vec<&str> = all_facts
            .lines()
            .filter(|l| l.ends_with("\tcase-opened"))
            .filter_map(|l| l.split('\t').next())
            .collect();
        assert!(opened_facts.len() >= 4, "{opened_facts:?}");
        assert!(
            !blind_facts.contains(opened_facts[0]),
            "blind seat saw out-of-view secret_case fact {}: {blind_facts}",
            opened_facts[0]
        );
    }

    fn large_trail_spec() -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "large-comp",
            "schemas": {
                "str": {"kind": "string", "nonEmpty": true},
                "data": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}},
                "ans": {"kind": "struct", "fields": {"title": {"schema": {"kind": "ref", "schema": "str"}}}}
            },
            "classes": {},
            "roles": {"lead": {"view": "all"}},
            "checks": {},
            "actions": {},
            "messages": {},
            "root": "item",
            "protocols": {
                "item": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "data",
                    "display": {"title": "{{title}}"},
                    "children": [],
                    "steps": [{
                        "name": "finish",
                        "from": "open",
                        "to": "done",
                        "needs": [{"kind": "answer", "roles": ["lead"], "shape": "ans"}],
                        "then": [{"kind": "record-data", "targetField": "title", "mode": "set", "fromAnswerField": "title"}]
                    }]
                }
            },
            "roster": {"bindings": {"lead": {"by": "all"}}, "seating": {}, "caps": {}, "grants": {}}
        })
    }

    fn large_title(i: u32) -> String {
        if i == 180 {
            String::from("Recorded closed title 180")
        } else {
            format!("Item {i}")
        }
    }

    fn build_large_trail(home: &Home) {
        let spec = large_trail_spec();
        let mut inputs = vec![json!({"kind": "bind-seat", "binding": "all", "role": "lead"})];
        for i in 1..=210_u32 {
            inputs.push(
                json!({"kind": "open", "protocol": "item", "data": {"title": format!("Item {i}")}}),
            );
            if i > 1 && i < 210 {
                inputs.push(json!({
                    "kind": "answer",
                    "seat": "s-000001",
                    "case": format!("c-{i:06}"),
                    "payload": {"title": large_title(i)}
                }));
            }
        }
        drop(home.apply(Some(&spec), &inputs));
    }

    #[test]
    fn completion_over_200_cases_returns_open_then_newest_with_recorded_titles_under_300ms() {
        let home = Home::fixture("s5-comp-210");
        build_large_trail(&home);

        let start = Instant::now();
        let all_out = complete(&home, None, &["case", ""]);
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(300),
            "D17 completion took {elapsed:?} (>= 300ms)"
        );
        let ids: Vec<&str> = all_out
            .lines()
            .filter_map(|l| l.split('\t').next())
            .filter(|id| id.starts_with("c-"))
            .collect();
        assert_eq!(ids.first().copied(), Some("c-000210"), "{ids:?}");
        assert_eq!(ids.get(1).copied(), Some("c-000001"), "{ids:?}");
        assert_eq!(ids.get(2).copied(), Some("c-000209"), "{ids:?}");
        assert!(
            all_out.contains("c-000180\tRecorded closed title 180"),
            "closed-case recorded title lost past 50 ids: {all_out}"
        );

        let pref_out = complete(&home, None, &["case", "c-000"]);
        let pref_ids: Vec<&str> = pref_out
            .lines()
            .filter_map(|l| l.split('\t').next())
            .filter(|id| id.starts_with("c-"))
            .collect();
        assert_eq!(pref_ids.first().copied(), Some("c-000210"), "{pref_ids:?}");
        assert_eq!(pref_ids.get(1).copied(), Some("c-000001"), "{pref_ids:?}");
        assert_eq!(pref_ids.get(2).copied(), Some("c-000209"), "{pref_ids:?}");
    }

    #[test]
    fn watch_streams_exactly_one_line_per_change_ignores_heartbeat_and_exits_on_close() {
        let home = base("s5-watch-ndjson");
        let state_dir = home.state_dir();
        fs::create_dir_all(&state_dir).unwrap();
        fs::write(
            state_dir.join("last-pass.json"),
            "{\"at\":1700000000000,\"pass\":1}\n",
        )
        .unwrap();

        let mut case_watch =
            WatchPipe::spawn(&home, None, &["case", "c-000002", "--watch", "--json"]);
        let show_watch = WatchPipe::spawn(
            &home,
            Some("fixture/s-000002"),
            &["show", "--watch", "--json"],
        );
        let status_watch = WatchPipe::spawn(&home, None, &["status", "--watch", "--json"]);

        let case_0: Value = serde_json::from_str(&case_watch.next_line()).unwrap();
        let show_0: Value = serde_json::from_str(&show_watch.next_line()).unwrap();
        let status_0: Value = serde_json::from_str(&status_watch.next_line()).unwrap();
        assert_eq!(case_0["state"], "asked");
        assert_eq!(status_0["format"], "telar.status/2");

        let tmp = state_dir.join("last-pass.json.tmp");
        fs::write(&tmp, "{\"at\":1700000005000,\"pass\":2}\n").unwrap();
        fs::rename(&tmp, state_dir.join("last-pass.json")).unwrap();

        answer_verdict(&home, "c-000002");

        let case_1: Value = serde_json::from_str(&case_watch.next_line()).unwrap();
        assert_eq!(case_1["state"], "done");
        case_watch.expect_eof();

        let show_1: Value = serde_json::from_str(&show_watch.next_line()).unwrap();
        assert_ne!(show_0["digest"], show_1["digest"]);

        let status_1: Value = serde_json::from_str(&status_watch.next_line()).unwrap();
        assert_eq!(status_1["format"], "telar.status/2");
        let status_1_text = status_1.to_string();
        assert!(
            !status_1_text.contains("c-000002"),
            "idle heartbeat emitted a stale frame before the answer change: {status_1}"
        );
    }

    #[test]
    fn pipe_case_never_emits_osc8_even_when_telar_hyperlinks_is_1() {
        let home = base("s5-pipe-osc8");
        let out = home
            .telar()
            .env("TELAR_HYPERLINKS", "1")
            .args(["case", "c-000001"])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(
            !out.stdout.contains(&0x1b),
            "pipe output must never emit escapes: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
}
