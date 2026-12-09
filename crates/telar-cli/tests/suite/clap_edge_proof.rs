#[cfg(test)]
mod tests {
    use crate::support::Home;
    use assert_cmd::Command;
    use serde_json::Value;

    const VERBS: [&str; 18] = [
        "init", "use", "context", "pause", "resume", "retire", "update", "check", "host", "status",
        "query", "show", "read", "answer", "send", "build", "test", "replay",
    ];
    const MORE: [&str; 2] = ["explore", "upgrade"];

    struct Run {
        code: Option<i32>,
        stdout: String,
        stderr: String,
    }

    fn run(cmd: &mut Command) -> Run {
        let output = cmd.output().unwrap();
        Run {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    #[test]
    fn every_verb_has_help_with_usage_and_examples_on_stdout() {
        let home = Home::checkable("clap-proof-help");
        for verb in VERBS.iter().chain(MORE.iter()) {
            let out = run(home.telar().args([verb, "--help"]));
            assert_eq!(out.code, Some(0), "{verb}: {}", out.stderr);
            let lower = out.stdout.to_lowercase();
            assert!(lower.contains("usage"), "{verb}: {}", out.stdout);
            let examples = out
                .stdout
                .lines()
                .filter(|line| line.trim_start().starts_with(&format!("telar {verb}")))
                .count();
            assert!(
                examples >= 2,
                "{verb} shows {examples} example lines: {}",
                out.stdout
            );
            assert!(!out.stdout.contains('\u{1b}'), "{verb}: color on a pipe");
        }
        let top = run(home.telar().arg("--help"));
        assert_eq!(top.code, Some(0));
        for verb in VERBS.iter().chain(MORE.iter()) {
            assert!(top.stdout.contains(verb), "top help omits {verb}");
        }
    }

    #[test]
    fn version_flags_print_the_version_and_exit_0() {
        let home = Home::checkable("clap-proof-version");
        let expected = format!("telar {}\n", env!("CARGO_PKG_VERSION"));
        for flag in ["-v", "-V", "--version"] {
            let out = run(home.telar().arg(flag));
            assert_eq!(out.code, Some(0), "{flag}: {}", out.stderr);
            assert_eq!(out.stdout, expected, "{flag}");
        }
    }

    #[test]
    fn a_misspelled_verb_exits_2_and_suggests_the_verb() {
        let home = Home::checkable("clap-proof-typo-verb");
        let out = run(home.telar().arg("stauts"));
        assert_eq!(out.code, Some(2), "{}{}", out.stdout, out.stderr);
        let shown = format!("{}{}", out.stdout, out.stderr);
        assert!(shown.contains("stauts"), "{shown}");
        assert!(shown.contains("status"), "{shown}");
    }

    #[test]
    fn an_unknown_flag_exits_2_and_shows_the_verb_usage() {
        let home = Home::checkable("clap-proof-typo-flag");
        let out = run(home.telar().args(["status", "--bogus"]));
        assert_eq!(out.code, Some(2), "{}{}", out.stdout, out.stderr);
        let shown = format!("{}{}", out.stdout, out.stderr);
        assert!(shown.contains("--bogus"), "{shown}");
        assert!(shown.to_lowercase().contains("usage"), "{shown}");
    }

    #[test]
    fn explore_without_depth_keeps_exit_2() {
        let home = Home::checkable("clap-proof-explore");
        let out = run(home.telar().arg("explore"));
        assert_eq!(out.code, Some(2), "{}{}", out.stdout, out.stderr);
    }

    #[test]
    fn a_text_refusal_is_on_stdout_with_exit_1() {
        let home = Home::checkable("clap-proof-refusal-text");
        home.telar().args(["host", "--once"]).assert().success();
        let out = run(home.telar().args(["-i", "nosuch", "status"]));
        assert_eq!(out.code, Some(1), "{}", out.stderr);
        assert_eq!(out.stderr, "", "refusal leaked to stderr");
        assert!(out.stdout.starts_with("error: "), "{}", out.stdout);
        assert!(serde_json::from_str::<Value>(&out.stdout).is_err());
        for line in out.stdout.lines().skip(1) {
            assert!(line.starts_with("  try: "), "{line}");
        }
    }

    #[test]
    fn a_json_refusal_is_on_stdout_with_code_message_and_fix() {
        let home = Home::checkable("clap-proof-refusal-json");
        home.telar().args(["host", "--once"]).assert().success();
        let out = run(home.telar().args(["-i", "nosuch", "status", "--json"]));
        assert_eq!(out.code, Some(1), "{}", out.stderr);
        assert_eq!(out.stderr, "", "refusal leaked to stderr");
        let doc: Value = serde_json::from_str(&out.stdout).unwrap();
        let error = &doc["error"];
        assert!(error["code"].as_str().is_some_and(|c| !c.is_empty()));
        assert!(error["message"].as_str().is_some_and(|m| !m.is_empty()));
        assert!(error["fix"].is_string());
        assert_eq!(doc.as_object().unwrap().len(), 1);
    }

    #[test]
    fn a_pipe_gets_text_unless_json_is_asked_for() {
        let home = Home::checkable("clap-proof-pipe");
        home.telar().args(["host", "--once"]).assert().success();
        let text = run(home.telar().args(["query", "--all", "cases"]));
        assert_eq!(text.code, Some(0), "{}", text.stderr);
        assert!(
            serde_json::from_str::<Value>(&text.stdout).is_err(),
            "query --all on a pipe printed JSON: {}",
            text.stdout
        );
        let json = run(home.telar().args(["query", "--all", "--json", "cases"]));
        assert_eq!(json.code, Some(0), "{}", json.stderr);
        let doc: Value = serde_json::from_str(&json.stdout).unwrap();
        assert_eq!(doc["format"], "telar.view/1", "{}", json.stdout);
        assert_eq!(doc["view"], "cases", "{}", json.stdout);
    }

    #[test]
    fn color_never_and_no_color_leave_no_escapes() {
        let home = Home::checkable("clap-proof-color");
        home.telar().args(["host", "--once"]).assert().success();
        for args in [
            vec!["--color", "never", "status"],
            vec!["--color=never", "--help"],
        ] {
            let out = run(home.telar().args(&args));
            assert_eq!(out.code, Some(0), "{args:?}: {}", out.stderr);
            assert!(!out.stdout.contains('\u{1b}'), "{args:?}");
        }
        let out = run(home.telar().env("NO_COLOR", "1").arg("status"));
        assert_eq!(out.code, Some(0));
        assert!(!out.stdout.contains('\u{1b}'));
    }
}
