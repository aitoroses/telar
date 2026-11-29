#[cfg(test)]
mod tests {
    use predicates::str::contains;
    use serde_json::Value;

    const FIXTURES: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../telar-scenario/tests/fixtures/explore"
    );

    fn explore(name: &str, extra: &[&str]) -> (i32, Value) {
        let output = assert_cmd::cargo::cargo_bin_cmd!("telar")
            .current_dir(FIXTURES)
            .args(["scenario", "explore", &format!("{name}.scenario.json")])
            .args(["--depth", "4"])
            .args(extra)
            .output()
            .unwrap();
        let report = serde_json::from_slice(&output.stdout).unwrap();
        (output.status.code().unwrap(), report)
    }

    fn inputs(violation: &Value) -> Vec<&Value> {
        let path = violation["path"].as_array().unwrap();
        path.iter().map(|step| &step["input"]).collect()
    }

    #[test]
    fn a_clean_installation_exits_zero_with_every_world_counted() {
        let (code, report) = explore("clean", &[]);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["format"], "telar.explore.v1");
        assert_eq!(report["violations"], Value::Array(Vec::new()));
        assert_eq!(
            (&report["worlds"], &report["edges"]),
            (&Value::from(2), &Value::from(1))
        );
    }

    #[test]
    fn a_banked_split_into_no_parts_strands_its_job_in_waiting_parts() {
        let (code, report) = explore("zero-part-split", &[]);
        assert_eq!(code, 1, "{report:#}");
        let violations = report["violations"].as_array().unwrap();
        let [stranded] = violations.as_slice() else {
            panic!("one violation expected: {report:#}");
        };
        assert_eq!(stranded["code"], "STRANDED");
        assert_eq!(
            (&stranded["protocol"], &stranded["state"]),
            (&Value::from("job"), &Value::from("waiting-parts"))
        );
        let [answer] = inputs(stranded)[..] else {
            panic!("the seed is live; one answer strands it: {stranded:#}");
        };
        assert_eq!(
            (&answer["kind"], &answer["payload"]["_tag"]),
            (&Value::from("answer"), &Value::from("None"))
        );
    }

    #[test]
    fn a_blind_child_with_no_bound_seat_is_seated_and_finishes() {
        let (code, report) = explore("blind-child", &[]);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["gaps"], Value::Array(Vec::new()));
        assert_eq!(report["deepest"], 1);
    }

    #[test]
    fn bad_usage_and_an_unreadable_seed_exit_two() {
        let telar = || {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(FIXTURES);
            cmd
        };
        let no_depth = ["scenario", "explore", "clean.scenario.json"];
        telar()
            .args(no_depth)
            .assert()
            .code(2)
            .stderr(contains("usage: telar scenario explore"));
        let bad_depth = ["scenario", "explore", "clean.scenario.json", "--depth", "x"];
        telar()
            .args(bad_depth)
            .assert()
            .code(2)
            .stderr(contains("--depth takes a whole number"));
        let unplugged = [
            "scenario",
            "explore",
            "withheld-brief.scenario.json",
            "--depth",
            "1",
        ];
        telar()
            .args(unplugged)
            .assert()
            .code(2)
            .stderr(contains("does not pass"));
    }
}
