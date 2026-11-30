mod support;

#[cfg(test)]
mod tests {
    use super::support::Home;
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_scenario::fixture::installation;

    const EXPLORE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../telar-scenario/tests/fixtures/explore"
    );

    fn checkable(tag: &str) -> Home {
        let read = |file: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(format!("{EXPLORE}/{file}")).unwrap()).unwrap()
        };
        let mut scenario = read("clean.scenario.json");
        scenario["spec"] = read("clean.spec.json");
        Home::installed(tag, "fixture", &installation(&[scenario]))
    }

    fn context(cmd: &mut Command) -> Value {
        let output = cmd.arg("context").assert().success().get_output().clone();
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn refusal_code(cmd: &mut Command) -> String {
        let output = cmd.assert().failure().get_output().clone();
        let refusal: Value = serde_json::from_slice(&output.stderr).unwrap();
        refusal["code"].as_str().unwrap().to_owned()
    }

    fn elsewhere(home: &Home) -> PathBuf {
        let dir = home.root.join("elsewhere/deeper");
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn in_dir(home: &Home, dir: &Path) -> Command {
        let mut cmd = home.telar();
        cmd.current_dir(dir);
        cmd
    }

    #[test]
    fn a_subdirectory_of_the_configuration_resolves_by_walking_up() {
        let home = checkable("context-walk");
        let nested = home.config.join("src/deep");
        fs::create_dir_all(&nested).unwrap();
        let found = context(&mut in_dir(&home, &nested));
        assert_eq!(found["instance"], json!("fixture"));
        assert_eq!(found["rule"], json!("config"));
        assert_eq!(
            found["configDir"],
            json!(home.config.canonicalize().unwrap())
        );
        in_dir(&home, &nested).arg("check").assert().success();
    }

    #[test]
    fn telar_seat_wins_over_the_configuration() {
        let home = Home::fixture("context-seat");
        let found = context(&mut home.seat("s-000001"));
        assert_eq!(found["rule"], json!("TELAR_SEAT"));
        assert_eq!(found["seat"], json!("s-000001"));
    }

    #[test]
    fn a_seat_of_another_instance_is_refused_inside_this_configuration() {
        let home = checkable("context-mismatch");
        let mut cmd = home.telar();
        cmd.env("TELAR_SEAT", "other/s-000001").arg("check");
        let output = cmd.assert().failure().get_output().clone();
        let refusal: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(refusal["code"], json!("CONFIG_MISMATCH"));
        let message = refusal["message"].as_str().unwrap();
        assert!(
            message.contains("other") && message.contains("fixture"),
            "{message}"
        );
    }

    #[test]
    fn with_no_rule_a_verb_is_refused_with_the_order() {
        let home = Home::fixture("context-none");
        let dir = elsewhere(&home);
        assert_eq!(
            refusal_code(in_dir(&home, &dir).arg("context")),
            "NO_INSTANCE"
        );
        assert_eq!(
            refusal_code(in_dir(&home, &dir).arg("check")),
            "NO_INSTANCE"
        );
    }

    #[test]
    fn the_active_instance_resolves_from_any_directory() {
        let home = checkable("context-active");
        let dir = elsewhere(&home);
        in_dir(&home, &dir)
            .args(["use", "fixture"])
            .assert()
            .success()
            .stdout("USING fixture\n");
        let found = context(&mut in_dir(&home, &dir));
        assert_eq!(found["rule"], json!("active"));
        assert_eq!(found["configDir"], json!(home.config));
        in_dir(&home, &dir).arg("check").assert().success();
    }

    #[test]
    fn the_configuration_wins_over_the_active_instance() {
        let home = Home::fixture("context-order");
        home.telar().args(["use", "fixture"]).assert().success();
        assert_eq!(context(&mut home.telar())["rule"], json!("config"));
    }

    #[test]
    fn an_instance_with_no_home_cannot_be_used() {
        let home = Home::fixture("context-unknown");
        assert_eq!(
            refusal_code(home.telar().args(["use", "nobody"])),
            "UNKNOWN_INSTANCE"
        );
        assert!(!home.root.join("xdg-config/telar/context.json").exists());
    }
}
