#[cfg(test)]
mod tests {
    use crate::support::Home;
    use core::time::Duration;
    use serde_json::Value;
    use std::fs::{self, File};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");

    fn base(tag: &str) -> Home {
        let home = Home::fixture(tag);
        home.place(Path::new(&format!("{FIXTURES}/base.scenario.json")), &[]);
        home
    }

    fn bin() -> PathBuf {
        PathBuf::from(env!("CARGO_BIN_EXE_telar"))
    }

    fn complete(home: &Home, args: &[&str]) -> String {
        let mut cmd = home.telar();
        cmd.env("COMPLETE", "fish")
            .arg("--")
            .arg("telar")
            .args(args);
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "spawns the compiled telar --watch binary in an integration test"
    )]
    fn spawn_watch(home: &Home, out_path: &Path, seat: Option<&str>, args: &[&str]) -> Child {
        let out_file = File::create(out_path).unwrap();
        let err_file = File::create(out_path.with_extension("err")).unwrap();
        let mut cmd = Command::new(bin());
        cmd.current_dir(&home.config)
            .env_clear()
            .env("XDG_CONFIG_HOME", home.root.join("xdg-config"))
            .env("XDG_DATA_HOME", home.root.join("xdg-data"))
            .env("XDG_STATE_HOME", home.root.join("xdg-state"))
            .args(args)
            .stdout(Stdio::from(out_file))
            .stderr(Stdio::from(err_file));
        if let Some(seat_env) = seat {
            cmd.env("TELAR_SEAT", seat_env);
        }
        cmd.spawn().unwrap()
    }

    fn wait_lines(path: &Path, count: usize) -> Vec<String> {
        let ok = telar_scratch::wait_until(Duration::from_secs(10), "watch lines", || {
            fs::read_to_string(path).is_ok_and(|s| s.lines().count() >= count)
        });
        let raw = fs::read_to_string(path).unwrap_or_default();
        assert!(
            ok.is_ok(),
            "expected >= {count} lines in {}: {raw}",
            path.display()
        );
        raw.lines().map(ToOwned::to_owned).collect()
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
        let bad = home.telar().args(["completion", "tcsh"]).output().unwrap();
        assert!(!bad.status.success());
        let hidden = home.telar().args(["__complete"]).output().unwrap();
        assert!(!hidden.status.success());
        let help = home.telar().arg("--help").output().unwrap();
        let help_text = String::from_utf8(help.stdout).unwrap();
        assert!(help_text.contains("\n  completion "), "{help_text}");
    }

    #[test]
    fn dynamic_completion_lists_cases_verbs_fields_and_is_silent_outside_instance() {
        let home = base("s5-comp-dynamic");
        let case_out = complete(&home, &["case", ""]);
        assert!(case_out.contains("c-000001\t"), "{case_out}");
        assert!(case_out.contains("c-000002\t"), "{case_out}");

        let verb_out = complete(&home, &["sta"]);
        assert!(
            verb_out.lines().any(|l| l.starts_with("status")),
            "{verb_out}"
        );

        let fields_out = complete(&home, &["cases", "--fields", ""]);
        for name in ["case", "title", "state"] {
            assert!(
                fields_out
                    .lines()
                    .any(|l| l.split('\t').next() == Some(name)),
                "missing {name} in {fields_out}"
            );
        }
        let comma_out = complete(&home, &["cases", "--fields", "case,"]);
        assert!(
            comma_out
                .lines()
                .any(|l| l.split('\t').next() == Some("case,title")),
            "{comma_out}"
        );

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
        assert!(
            out.stderr.is_empty(),
            "{:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        let empty_text = String::from_utf8(out.stdout).unwrap();
        assert!(
            !empty_text.contains("c-") && !empty_text.contains("error:"),
            "{empty_text}"
        );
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
    fn watch_case_exits_on_close_and_show_and_status_stream_ndjson() {
        let home = base("s5-watch-ndjson");
        let (case_out, show_out, status_out) = (
            home.root.join("case.ndjson"),
            home.root.join("show.ndjson"),
            home.root.join("status.ndjson"),
        );
        let mut case_child = spawn_watch(
            &home,
            &case_out,
            None,
            &["case", "c-000002", "--watch", "--json"],
        );
        let mut show_child = spawn_watch(
            &home,
            &show_out,
            Some("fixture/s-000002"),
            &["show", "--watch", "--json"],
        );
        let mut status_child =
            spawn_watch(&home, &status_out, None, &["status", "--watch", "--json"]);
        drop(wait_lines(&case_out, 1));
        drop(wait_lines(&show_out, 1));
        drop(wait_lines(&status_out, 1));

        answer_verdict(&home, "c-000002");

        let exited = telar_scratch::wait_until(Duration::from_secs(10), "case watch exit", || {
            case_child.try_wait().unwrap().is_some()
        });
        assert!(exited.is_ok(), "case --watch did not exit on close");
        assert!(case_child.wait().unwrap().success());

        let case_lines = wait_lines(&case_out, 2);
        let last_case: Value = serde_json::from_str(case_lines.last().unwrap()).unwrap();
        assert_eq!(last_case["state"], "done");
        let show_lines = wait_lines(&show_out, 2);
        let d0: Value = serde_json::from_str(&show_lines[0]).unwrap();
        let d1: Value = serde_json::from_str(show_lines.last().unwrap()).unwrap();
        assert_ne!(d0["digest"], d1["digest"]);
        for line in &wait_lines(&status_out, 2) {
            let parsed: Value = serde_json::from_str(line).unwrap();
            assert_eq!(parsed["format"], "telar.status/2");
        }
        stop_child(&mut show_child);
        stop_child(&mut status_child);
    }

    fn stop_child(child: &mut Child) {
        drop(child.kill());
        drop(child.wait());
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
