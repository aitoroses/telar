#[cfg(test)]
mod tests {
    use crate::support::Home;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");

    struct Run {
        code: Option<i32>,
        stdout: String,
        stderr: String,
    }

    fn base(tag: &str) -> Home {
        let home = Home::fixture(tag);
        home.place(Path::new(&format!("{FIXTURES}/base.scenario.json")), &[]);
        home
    }

    fn run(home: &Home, args: &[&str]) -> Run {
        let output = home.telar().args(args).output().unwrap();
        Run {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    #[test]
    fn cases_default_limit_and_fields() {
        let home = base("cases-cli-core");
        let default = run(&home, &["cases"]);
        assert_eq!(default.code, Some(0), "{}", default.stderr);
        let head = default.stdout.lines().next().unwrap();
        assert!(
            head.contains("CASE")
                && head.contains("STATE")
                && head.contains("WAITS ON")
                && head.contains("TITLE"),
            "{head}"
        );
        assert!(default.stdout.contains("c-000001") && default.stdout.contains("c-000002"));
        assert!(!default.stdout.contains('\u{1b}'));

        let limited = run(&home, &["cases", "--flat", "--limit", "1", "--json"]);
        assert_eq!(limited.code, Some(0), "{}", limited.stderr);
        let doc: Value = serde_json::from_str(&limited.stdout).unwrap();
        assert_eq!(doc["format"], "telar.cases/1");
        assert_eq!(doc["shown"], 1);
        assert_eq!(doc["total"], 3);
        assert_eq!(doc["overflow"]["hidden"], 2);

        let fields = run(&home, &["cases", "--fields", "case,title", "--json"]);
        assert_eq!(fields.code, Some(0), "{}", fields.stderr);
        let fdoc: Value = serde_json::from_str(&fields.stdout).unwrap();
        assert!(fdoc.get("format").is_none(), "{}", fields.stdout);
        assert_eq!(fdoc["fields"], json!(["case", "title"]));
        let row = fdoc["rows"][0].as_object().unwrap();
        assert_eq!(row.len(), 2);
        assert!(row.contains_key("case") && row.contains_key("title"));
    }

    #[test]
    fn cases_fields_validate_before_filtering_empty_results() {
        let home = base("cases-cli-empty-fields");
        let empty_field = run(
            &home,
            &["cases", "--since", "2999-01-01", "--fields", "case,head"],
        );
        assert_eq!(empty_field.code, Some(0), "{}", empty_field.stdout);
        assert!(empty_field.stdout.contains("No matching cases."));
        let empty_json = run(
            &home,
            &[
                "cases",
                "--since",
                "2999-01-01",
                "--fields",
                "case,head",
                "--json",
            ],
        );
        assert_eq!(empty_json.code, Some(0), "{}", empty_json.stdout);
        assert_eq!(
            serde_json::from_str::<Value>(&empty_json.stdout).unwrap(),
            json!({ "fields": ["case", "head"], "rows": [] })
        );
        let bad_empty = run(
            &home,
            &[
                "cases",
                "--since",
                "2999-01-01",
                "--fields",
                "case,nonesuch",
            ],
        );
        assert_eq!(bad_empty.code, Some(1), "{}", bad_empty.stdout);
        assert!(bad_empty.stdout.contains("UNKNOWN_FIELD"));
    }

    #[test]
    fn cases_refusals_suggestions_conflicts_and_empty_state() {
        let home = base("cases-cli-refusals");
        for (args, expected) in [
            (&["cases", "--protocol", "readin"][..], "reading"),
            (&["cases", "--state", "openx"][..], "open"),
            (&["cases", "--waiting-on", "readr"][..], "reader"),
            (&["cases", "--fields", "titlex"][..], "title"),
        ] {
            let out = run(&home, args);
            assert_eq!(out.code, Some(1), "{args:?}: {}", out.stdout);
            assert!(out.stdout.contains(expected), "{args:?}: {}", out.stdout);
        }
        assert_eq!(
            run(
                &home,
                &["-i", "fixture", "cases", "--under", "other/c-000001"]
            )
            .code,
            Some(2)
        );
        assert_eq!(run(&home, &["cases", "--closed", "--all"]).code, Some(2));
        let empty = run(&home, &["cases", "--since", "2999-01-01"]);
        assert_eq!(empty.code, Some(0));
        assert!(
            empty.stdout.contains("No matching cases.") && !empty.stdout.contains("CASE"),
            "{}",
            empty.stdout
        );
    }

    #[test]
    fn cases_respects_seat_view() {
        let home = base("cases-cli-seat");
        let seat_out = home
            .seat("s-000002")
            .args(["cases", "--all", "--json"])
            .output()
            .unwrap();
        assert!(seat_out.status.success());
        let sdoc: Value = serde_json::from_slice(&seat_out.stdout).unwrap();
        let ids: Vec<&str> = sdoc["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["case"].as_str().unwrap())
            .collect();
        assert!(
            ids.contains(&"c-000002") && !ids.contains(&"c-000003"),
            "{ids:?}"
        );

        let hidden = home
            .seat("s-000002")
            .args(["cases", "--under", "c-000003"])
            .output()
            .unwrap();
        assert_eq!(hidden.status.code(), Some(1));
        assert!(
            String::from_utf8(hidden.stdout)
                .unwrap()
                .contains("NOT_FOUND")
        );

        let hidden_seat = home
            .seat("s-000002")
            .args(["cases", "--waiting-on", "s-000003"])
            .output()
            .unwrap();
        assert_eq!(hidden_seat.status.code(), Some(1));
        let hs_out = String::from_utf8(hidden_seat.stdout).unwrap();
        assert!(hs_out.contains("UNKNOWN_WAITING_ON"), "{hs_out}");
        assert!(
            !hs_out.contains("try: telar cases --waiting-on s-000003"),
            "{hs_out}"
        );
    }

    fn two_instances(tag: &str) -> (Home, PathBuf) {
        let home = base(tag);
        let beta_cfg = home.root.join("beta");
        fs::create_dir_all(&beta_cfg).unwrap();
        let beta_host = home.root.join("xdg-config/telar/beta");
        fs::create_dir_all(&beta_host).unwrap();
        let host = json!({
            "format": "telar.home/1",
            "name": "beta",
            "configDir": beta_cfg.canonicalize().unwrap()
        });
        fs::write(beta_host.join("host.json"), format!("{host}\n")).unwrap();
        let beta_trail = home.root.join("xdg-data/telar/beta/trail.sqlite");
        fs::create_dir_all(beta_trail.parent().unwrap()).unwrap();
        fs::copy(home.trail(), &beta_trail).unwrap();
        let outside = home.root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        (home, outside)
    }

    #[test]
    fn cases_multi_instance_fallback_qualifies_ids() {
        let (home, outside) = two_instances("cases-cli-multi");
        let multi = home
            .telar()
            .current_dir(&outside)
            .args(["cases", "--flat"])
            .output()
            .unwrap();
        assert!(multi.status.success());
        let stdout = String::from_utf8(multi.stdout).unwrap();
        let stderr = String::from_utf8(multi.stderr).unwrap();
        assert!(
            stdout.contains("fixture/c-000001") && stdout.contains("beta/c-000001"),
            "{stdout}"
        );
        assert!(stderr.contains("no instance chosen"), "{stderr}");

        let amb = home
            .telar()
            .current_dir(&outside)
            .args(["cases", "--under", "c-000001"])
            .output()
            .unwrap();
        assert_eq!(amb.status.code(), Some(1));
        let amb_out = String::from_utf8(amb.stdout).unwrap();
        assert!(
            amb_out.contains("AMBIGUOUS_CASE")
                && amb_out.contains("beta/c-000001")
                && amb_out.contains("fixture/c-000001"),
            "{amb_out}"
        );
    }

    #[test]
    fn cases_single_instance_escape_keeps_instance_flag() {
        let (home, outside) = two_instances("cases-cli-escape");
        let scoped = home
            .telar()
            .current_dir(&outside)
            .args([
                "-i", "fixture", "cases", "--all", "--flat", "--limit", "1", "--json",
            ])
            .output()
            .unwrap();
        assert!(scoped.status.success());
        let sdoc: Value = serde_json::from_slice(&scoped.stdout).unwrap();
        let cmd = sdoc["overflow"]["command"].as_str().unwrap();
        assert!(cmd.contains("-i fixture"), "{cmd}");
        let args: Vec<&str> = cmd
            .strip_prefix("telar ")
            .unwrap()
            .split_whitespace()
            .collect();
        let replay = home
            .telar()
            .current_dir(&outside)
            .args(&args)
            .output()
            .unwrap();
        assert!(replay.status.success());
        let replay_out = String::from_utf8(replay.stdout).unwrap();
        assert!(
            replay_out.contains("c-000001") && !replay_out.contains("beta/"),
            "{replay_out}"
        );
    }
}
