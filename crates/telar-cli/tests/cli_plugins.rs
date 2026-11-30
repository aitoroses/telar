#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use telar_scenario::fixture::{self, Stdio};
    use telar_scenario::runner::ScenarioOutcome;
    use telar_scratch::scratch;

    const GATED_SPEC: &str = include_str!("../../../docs/design/examples/t2-gated-check.spec.json");

    fn telar_cmd() -> Command {
        Command::cargo_bin("telar").unwrap()
    }

    fn write_json(dir: &Path, name: &str, value: &Value) -> String {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, serde_json::to_string_pretty(value).unwrap()).unwrap();
        path.to_str().unwrap().to_owned()
    }

    fn plugin_scenario(id: &str, config: Option<Value>, kind: &str) -> Value {
        let mut s = json!({
            "format": "telar.scenario/1",
            "id": id,
            "title": "cli stdio plugin test",
            "spec": serde_json::from_str::<Value>(GATED_SPEC).unwrap(),
            "steps": [{
                "input": { "kind": kind, "rawConfig": { "ok": true } },
                "expect": { "extensions": { "guild.config-errors": [], "guild.team": "alpha" } }
            }]
        });
        if let Some(c) = config {
            s["config"] = c;
        }
        s
    }

    fn canary_script(canary: &Path) -> String {
        format!(
            concat!(
                "echo x >> '{}';",
                r#"echo '{{"type":"declare","v":1,"name":"guild-config","capabilities":[],"opens":[],"fills":["input:guild.config-check"],"wraps":[]}}';"#,
                r#"while IFS= read -r line; do "#,
                r#"case "$line" in *'"team":"alpha"'*) echo '{{"type":"answer","id":"s-1","value":{{"extensions":{{"guild.config-errors":[],"guild.team":"alpha"}}}}}}' ;; "#,
                r#"*) echo '{{"type":"error","id":"s-1","code":"BAD_CFG","message":"missing team"}}' ;; esac; done"#
            ),
            canary.display()
        )
    }

    type FlagCase<'a> = (&'a [&'a str], &'a str);

    #[test]
    fn cli_plugin_flag_parse_matrix_rejects_malformed_groups() {
        let cases: &[FlagCase<'_>] = &[
            (
                &[
                    "scenario", "explore", "--plugin", "Guild", "--exec", "node", "s.json",
                ],
                "invalid --plugin namespace",
            ),
            (
                &["scenario", "explore", "--plugin", "guild", "s.json"],
                "requires --exec",
            ),
            (
                &["scenario", "explore", "--exec", "node", "s.json"],
                "--exec requires a preceding --plugin",
            ),
            (
                &["scenario", "explore", "--arg", "x", "s.json"],
                "--arg requires a preceding --plugin",
            ),
            (
                &[
                    "scenario", "explore", "--plugin", "guild", "--exec", "", "s.json",
                ],
                "invalid --exec",
            ),
            (
                &[
                    "scenario", "explore", "--plugin", "guild", "--exec", "a", "--plugin", "guild",
                    "--exec", "b", "s.json",
                ],
                "duplicate --plugin namespace",
            ),
        ];
        for (args, expected) in cases {
            telar_cmd()
                .args(*args)
                .assert()
                .code(2)
                .stderr(contains(*expected));
        }
    }

    #[test]
    fn canary_plugin_runs_once_replay_needs_none_and_missing_plugin_is_unsupported() {
        let dir = scratch("cli-plugin-e2e").unwrap();
        let canary = dir.join("launches.log");
        let trail = dir.join("out.sqlite");
        write_json(&dir, "team.config.json", &json!({ "team": "alpha" }));
        let scen_path = write_json(
            &dir,
            "s.scenario.json",
            &plugin_scenario(
                "t4a/cli-canary",
                Some(json!("team.config.json")),
                "guild.config-check",
            ),
        );

        let scenario = Path::new(&scen_path);
        let outcome = fixture::run(scenario, None, &[]).unwrap();
        let ScenarioOutcome::Unsupported { reasons } = outcome else {
            panic!("expected unsupported without the plugin, got {outcome:?}");
        };
        let reasons = format!("{reasons:?}");
        assert!(reasons.contains("input.guild.config-check"), "{reasons}");

        let script = canary_script(&canary);
        let guild = Stdio {
            namespace: "guild",
            exec: "/bin/sh",
            args: &["-c", &script],
        };
        fixture::write_trail(scenario, &trail, &[guild]).unwrap();
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);

        telar_cmd()
            .args(["scenario", "replay", trail.to_str().unwrap()])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"))
            .stdout(contains("0 cases, 1 entries"));
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);
    }

    #[test]
    fn cli_expands_scenario_directories_sorted_through_files_power() {
        let dir = scratch("cli-dir-expand").unwrap();
        let cfg = json!({ "team": "alpha" });
        write_json(
            &dir,
            "scenarios/b.scenario.json",
            &plugin_scenario("t4a/dir-b", Some(cfg.clone()), "guild.config-check"),
        );
        write_json(
            &dir,
            "scenarios/a.scenario.json",
            &plugin_scenario("t4a/dir-a", Some(cfg), "guild.config-check"),
        );
        fs::write(dir.join("scenarios/README.txt"), "ignored").unwrap();

        let check_out = telar_cmd()
            .current_dir(&dir)
            .args(["check", "scenario", "scenarios"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let check_text = String::from_utf8(check_out).unwrap();
        let pos_a = check_text.find("t4a/dir-a").unwrap();
        let pos_b = check_text.find("t4a/dir-b").unwrap();
        assert!(pos_a < pos_b, "expected sorted order, got:\n{check_text}");
    }

    #[cfg(unix)]
    #[test]
    fn f6_directory_expansion_preserves_literal_unix_backslash_filenames() {
        let dir = scratch("cli-dir-backslash").unwrap();
        let cfg = json!({ "team": "alpha" });
        write_json(
            &dir,
            r"backslash/a\b.scenario.json",
            &plugin_scenario("t4a/backslash", Some(cfg), "guild.config-check"),
        );

        telar_cmd()
            .current_dir(&dir)
            .args(["check", "scenario", r"backslash/a\b.scenario.json"])
            .assert()
            .code(0)
            .stdout(contains("VALID"))
            .stdout(contains("t4a/backslash"));

        telar_cmd()
            .current_dir(&dir)
            .args(["check", "scenario", "backslash"])
            .assert()
            .code(0)
            .stdout(contains("VALID"))
            .stdout(contains("t4a/backslash"));
    }
}
