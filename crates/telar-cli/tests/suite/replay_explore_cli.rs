#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::Value;
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_scenario::fixture;
    use telar_scratch::{Scratch, scratch};

    const EXPLORE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../telar-scenario/tests/fixtures/explore"
    );

    struct Team {
        root: Scratch,
        config: PathBuf,
    }

    impl Team {
        fn new(tag: &str, scenarios: &[&str]) -> Self {
            let root = scratch(tag).unwrap();
            let config = root.join("team");
            fs::create_dir_all(&config).unwrap();
            let inlined: Vec<Value> = scenarios.iter().map(|name| inline(name)).collect();
            fs::write(
                config.join("installation.mjs"),
                fixture::installation(&inlined),
            )
            .unwrap();
            let team = Self { root, config };
            team.telar(&team.config)
                .args(["init", "./installation.mjs"])
                .assert()
                .success();
            team
        }

        fn telar(&self, cwd: &Path) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(cwd)
                .env_clear()
                .env("PATH", "")
                .env("XDG_CONFIG_HOME", self.root.join("xdg-config"))
                .env("XDG_DATA_HOME", self.root.join("xdg-data"))
                .env("XDG_STATE_HOME", self.root.join("xdg-state"))
                .env("XDG_CACHE_HOME", self.root.join("xdg-cache"));
            cmd
        }

        fn home_trail(&self, scenario: &str) -> PathBuf {
            let data = self.root.join("xdg-data/telar/fixture");
            fs::create_dir_all(&data).unwrap();
            let trail = data.join("trail.sqlite");
            let path = PathBuf::from(format!("{EXPLORE}/{scenario}.scenario.json"));
            fixture::write_trail(&path, &trail, &[]).unwrap();
            trail
        }
    }

    fn inline(name: &str) -> Value {
        let read = |file: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(format!("{EXPLORE}/{file}")).unwrap()).unwrap()
        };
        let mut scenario = read(&format!("{name}.scenario.json"));
        if let Some(file) = scenario["spec"].as_str().map(ToOwned::to_owned) {
            scenario["spec"] = read(&file);
        }
        scenario
    }

    fn reports(stdout: &[u8]) -> Vec<Value> {
        String::from_utf8(stdout.to_vec())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[test]
    fn replay_reads_the_trail_of_the_configured_installation() {
        let team = Team::new("replay-config", &["clean"]);
        let trail = team.home_trail("clean");
        team.telar(&team.config)
            .arg("replay")
            .assert()
            .success()
            .stdout(contains(format!(
                "REPLAY_OK fixture ({}): 2 cases,",
                trail.display()
            )));
    }

    #[test]
    fn replay_under_a_seat_needs_no_configuration() {
        let team = Team::new("replay-seat", &["clean"]);
        team.home_trail("clean");
        team.telar(&team.root)
            .env("TELAR_SEAT", "fixture/s-000001")
            .arg("replay")
            .assert()
            .success()
            .stdout(contains("REPLAY_OK fixture"));
    }

    #[test]
    fn replay_refuses_a_home_with_no_trail_and_takes_no_arguments() {
        let team = Team::new("replay-none", &["clean"]);
        team.telar(&team.config)
            .arg("replay")
            .assert()
            .code(1)
            .stdout(contains("(NO_TRAIL)"));
        team.telar(&team.config)
            .args(["replay", "trail.sqlite"])
            .assert()
            .code(2)
            .stdout(contains("Usage: telar replay"));
    }

    #[test]
    fn explore_reports_each_scenario_of_the_installation() {
        let team = Team::new("explore-clean", &["clean", "blind-child"]);
        let output = team
            .telar(&team.config)
            .args(["explore", "--depth", "4"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let reports = reports(&output.stdout);
        let ids: Vec<&Value> = reports.iter().map(|r| &r["scenario"]).collect();
        assert_eq!(ids, ["explore/clean", "explore/blind-child"], "{reports:?}");
        assert!(reports.iter().all(|r| r["format"] == "telar.explore.v1"));
        assert!(
            reports
                .iter()
                .all(|r| r["violations"] == Value::Array(vec![]))
        );
    }

    #[test]
    fn explore_exits_one_when_a_scenario_strands_a_case() {
        let team = Team::new("explore-stranded", &["zero-part-split"]);
        let output = team
            .telar(&team.config)
            .args(["explore", "--depth", "4"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let [report] = &reports(&output.stdout)[..] else {
            panic!("one report expected: {output:?}");
        };
        assert_eq!(report["violations"][0]["code"], "STRANDED");
    }

    #[test]
    fn explore_needs_a_depth_and_takes_no_context_flags() {
        let team = Team::new("explore-usage", &["clean"]);
        for args in [
            &["explore"][..],
            &["explore", "--depth", "4", "--plugin", "x"],
            &["explore", "clean.scenario.json", "--depth", "4"],
        ] {
            team.telar(&team.config)
                .args(args)
                .assert()
                .code(2)
                .stdout(contains("Usage: telar explore"));
        }
    }
}
