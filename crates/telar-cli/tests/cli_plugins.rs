mod support;

#[cfg(test)]
mod tests {
    use super::support::Home;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_scenario::fixture::{self, Stdio};
    use telar_scenario::runner::ScenarioOutcome;
    use telar_scratch::scratch;

    const GATED_SPEC: &str = include_str!("../../../docs/design/examples/t2-gated-check.spec.json");

    fn files(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    fn assert_loads(dir: &Path, rel: &str) {
        let outcome = fixture::run(&dir.join(rel), None, &[]).unwrap();
        assert!(
            !matches!(outcome, ScenarioOutcome::Invalid { .. }),
            "{rel}: {outcome:?}"
        );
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

    #[test]
    fn canary_plugin_runs_once_replay_needs_none_and_missing_plugin_is_unsupported() {
        let home = Home::fixture("cli-plugin-e2e");
        let dir = &home.root;
        let canary = dir.join("launches.log");
        write_json(dir, "team.config.json", &json!({ "team": "alpha" }));
        let scen_path = write_json(
            dir,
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
        home.place(scenario, &[guild]);
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);

        home.telar()
            .arg("replay")
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"))
            .stdout(contains("0 cases, 1 entries"));
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);
    }

    #[test]
    fn files_power_expands_scenario_directories_sorted() {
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

        let paths = files(&dir).expand_scenario_paths("scenarios").unwrap();
        assert_eq!(
            paths,
            ["scenarios/a.scenario.json", "scenarios/b.scenario.json"]
        );
        for path in &paths {
            assert_loads(&dir, path);
        }
    }

    #[cfg(unix)]
    #[test]
    fn f6_directory_expansion_preserves_literal_unix_backslash_filenames() {
        let dir = scratch("cli-dir-backslash").unwrap();
        let cfg = json!({ "team": "alpha" });
        let file = r"backslash/a\b.scenario.json";
        write_json(
            &dir,
            file,
            &plugin_scenario("t4a/backslash", Some(cfg), "guild.config-check"),
        );

        let files = files(&dir);
        assert_eq!(files.expand_scenario_paths(file).unwrap(), [file]);
        assert_eq!(files.expand_scenario_paths("backslash").unwrap(), [file]);
        assert_loads(&dir, file);
    }
}
