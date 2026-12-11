#[cfg(test)]
mod tests {
    use crate::support::Home;
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::symlink;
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

    const PTY_80_PY: &str = r#"
import fcntl, os, pty, select, struct, subprocess, sys, termios
m, s = pty.openpty()
fcntl.ioctl(s, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
p = subprocess.Popen(sys.argv[1:], stdin=s, stdout=s, stderr=s, close_fds=True)
os.close(s)
buf = bytearray()
while True:
    r, _, _ = select.select([m], [], [], 0.2)
    if r:
        try:
            chunk = os.read(m, 4096)
            if not chunk:
                break
            buf.extend(chunk)
        except OSError:
            break
    elif p.poll() is not None:
        break
os.close(m)
sys.stdout.buffer.write(buf)
sys.exit(p.wait())
"#;

    fn run_pty_80(home: &Home, cwd: &Path, args: &[&str]) -> String {
        let mut cmd = Command::new("python3");
        cmd.args(["-c", PTY_80_PY, env!("CARGO_BIN_EXE_telar")])
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("TERM", "xterm")
            .env("XDG_CONFIG_HOME", home.root.join("xdg-config"))
            .env("XDG_DATA_HOME", home.root.join("xdg-data"))
            .env("XDG_STATE_HOME", home.root.join("xdg-state"))
            .env("XDG_CACHE_HOME", home.root.join("xdg-cache"));
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().replace('\r', "")
    }

    fn run_shell_escape(home: &Home, cwd: &Path, bin_dir: &Path, escape: &str) -> String {
        let replay = Command::new("/bin/sh")
            .args(["-c", escape])
            .current_dir(cwd)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", bin_dir.display()))
            .env("XDG_CONFIG_HOME", home.root.join("xdg-config"))
            .env("XDG_DATA_HOME", home.root.join("xdg-data"))
            .env("XDG_STATE_HOME", home.root.join("xdg-state"))
            .env("XDG_CACHE_HOME", home.root.join("xdg-cache"))
            .output()
            .unwrap();
        assert!(
            replay.status.success(),
            "escape failed:\n{escape}\n{replay:?}"
        );
        String::from_utf8(replay.stdout).unwrap()
    }

    #[test]
    fn cases_80_column_overflow_escape_runs_and_lists_same_instance() {
        let (home, outside) = two_instances("cases-cli-80col-escape");
        let bin_dir = home.root.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        symlink(env!("CARGO_BIN_EXE_telar"), bin_dir.join("telar")).unwrap();
        let args = [
            "cases",
            "-i",
            "fixture",
            "--limit",
            "1",
            "--all",
            "--protocol",
            "reading",
            "--match",
            "reading",
            "--match",
            "reading",
            "--match",
            "reading",
            "--color",
            "never",
        ];
        let text = run_pty_80(&home, &outside, &args);
        assert!(text.lines().all(|l| l.len() <= 80), "{text}");
        assert!(!text.contains("hidden at 80 columns:"), "{text}");
        let escape = text
            .lines()
            .skip_while(|l| !l.starts_with('…'))
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            escape.contains("telar cases")
                && escape.contains("-i fixture")
                && escape.contains("--limit 0"),
            "missing runnable escape in:\n{text}"
        );
        let replay_out = run_shell_escape(&home, &outside, &bin_dir, &escape);
        assert!(
            replay_out.contains("c-000002")
                && replay_out.contains("c-000003")
                && !replay_out.contains("beta/"),
            "{replay_out}"
        );
    }

    #[test]
    fn cases_80_column_wide_footer_replays_instance_and_filters() {
        let (home, outside) = two_instances("cases-cli-wide-footer");
        let bin_dir = home.root.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        symlink(env!("CARGO_BIN_EXE_telar"), bin_dir.join("telar")).unwrap();
        let fields = "case,protocol,state,phase,openedAt,stateSince,age,cost,title";
        let args = [
            "-i", "fixture", "cases", "--all", "--state", "open", "--fields", fields, "--color",
            "never",
        ];
        let text = run_pty_80(&home, &outside, &args);
        assert!(text.lines().all(|l| l.len() <= 80), "{text}");
        assert!(text.contains("hidden at 80 columns:"), "{text}");
        let footer: Vec<&str> = text
            .lines()
            .skip_while(|l| !l.contains("hidden at 80 columns:"))
            .collect();
        let joined = footer
            .first()
            .and_then(|l| l.split_once("telar cases"))
            .map_or_else(
                || {
                    footer
                        .iter()
                        .skip(1)
                        .copied()
                        .collect::<Vec<_>>()
                        .join("\n")
                },
                |(_, rest)| format!("telar cases{rest}"),
            );
        assert!(
            joined.contains("-i fixture")
                && joined.contains("--state open")
                && joined.contains("--wide"),
            "wide footer dropped instance/filters:\n{text}"
        );
        let replay_out = run_shell_escape(&home, &outside, &bin_dir, &joined);
        assert!(
            replay_out.contains("COST")
                && replay_out.contains("PROTOCOL")
                && replay_out.contains("c-000001")
                && !replay_out.contains("c-000002")
                && !replay_out.contains("beta/"),
            "{replay_out}"
        );
    }

    #[test]
    fn cases_80_column_tabbed_match_escape_fits_and_runs() {
        let (home, outside) = two_instances("cases-cli-tab-match");
        let bin_dir = home.root.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        symlink(env!("CARGO_BIN_EXE_telar"), bin_dir.join("telar")).unwrap();
        let tabbed = vec!["reading"; 13].join("\t");
        let args = [
            "-i",
            "fixture",
            "cases",
            "--all",
            "--flat",
            "--protocol",
            "reading",
            "--limit",
            "1",
            "--match",
            &tabbed,
            "--color",
            "never",
        ];
        let text = run_pty_80(&home, &outside, &args);
        assert!(!text.contains('\t'), "literal tab in output:\n{text}");
        assert!(text.lines().all(|l| l.len() <= 80), "{text}");
        let escape = text
            .lines()
            .skip_while(|l| !l.starts_with('…'))
            .skip(1)
            .collect::<Vec<_>>()
            .join("\n");
        let replay_out = run_shell_escape(&home, &outside, &bin_dir, &escape);
        assert!(
            replay_out.contains("c-000002")
                && replay_out.contains("c-000003")
                && !replay_out.contains("beta/"),
            "{replay_out}"
        );
    }
}
