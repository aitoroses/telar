#[cfg(test)]
mod tests {
    use crate::support::Home;
    use crate::support::parse_refusal;
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");
    const LINE: &str =
        "no instance chosen; showing all 2 (fixture, other). Pick one with telar use <instance>.\n";

    struct Run {
        code: Option<i32>,
        stdout: Vec<u8>,
        stderr: String,
    }

    fn home(tag: &str) -> Home {
        let home = Home::checkable(tag);
        home.place(Path::new(&format!("{FIXTURES}/base.scenario.json")), &[]);
        home
    }

    fn register(home: &Home, name: &str, host: &str) {
        let dir = home.root.join("xdg-config/telar").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("host.json"), host).unwrap();
    }

    fn register_other(home: &Home) {
        let host = json!({"format": "telar.home/1", "name": "other", "configDir": home.config});
        register(home, "other", &format!("{host}\n"));
    }

    fn outside(home: &Home) -> PathBuf {
        let dir = home.root.join("outside");
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn telar(home: &Home, args: &[&str]) -> Command {
        let mut cmd = home.telar();
        cmd.current_dir(outside(home)).args(args);
        cmd
    }

    fn run(home: &Home, args: &[&str]) -> Run {
        let output = telar(home, args).output().unwrap();
        Run {
            code: output.status.code(),
            stdout: output.stdout,
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn refusal(run: &Run) -> Value {
        assert_eq!(run.code, Some(1), "{}", run.stderr);
        parse_refusal(&run.stdout)
    }

    fn snapshot(dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                snapshot(&path, files);
            } else {
                files.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }

    fn tree(home: &Home) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        snapshot(&home.root, &mut files);
        files
    }

    fn strip_volatile_ages(value: &mut Value) {
        match value {
            Value::Object(map) => {
                map.remove("ageMs");
                map.remove("lastPassAgeMs");
                for v in map.values_mut() {
                    strip_volatile_ages(v);
                }
            }
            Value::Array(items) => {
                for item in items {
                    strip_volatile_ages(item);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }

    fn assert_runs_as_all(home: &Home, verb: &[&str], all: &[&str]) {
        let fallback = run(home, verb);
        let explicit = run(home, all);
        assert_eq!(fallback.code, explicit.code, "{verb:?}");
        if verb.contains(&"--json") {
            let mut a: Value = serde_json::from_slice(&fallback.stdout).unwrap();
            let mut b: Value = serde_json::from_slice(&explicit.stdout).unwrap();
            strip_volatile_ages(&mut a);
            strip_volatile_ages(&mut b);
            assert_eq!(a, b, "{verb:?}");
        } else {
            assert_eq!(fallback.stdout, explicit.stdout, "{verb:?}");
        }
        assert!(!fallback.stdout.is_empty(), "{verb:?}");
        assert_eq!(fallback.stderr, LINE, "{verb:?}");
        assert!(!explicit.stderr.contains("no instance chosen"), "{all:?}");
    }

    #[test]
    fn with_two_registered_and_none_chosen_status_runs_as_all() {
        let home = home("no-instance-status");
        register_other(&home);
        assert_runs_as_all(&home, &["status"], &["status", "--all"]);
        assert_runs_as_all(&home, &["status", "--json"], &["status", "--all", "--json"]);
        assert_eq!(run(&home, &["status"]).code, Some(0));
    }

    #[test]
    fn with_two_registered_and_none_chosen_query_and_check_run_as_all() {
        let home = home("no-instance-query");
        register_other(&home);
        assert_runs_as_all(&home, &["query", "cases"], &["query", "--all", "cases"]);
        assert_runs_as_all(&home, &["check"], &["check", "--all"]);
    }

    #[test]
    fn with_two_registered_and_none_chosen_other_verbs_refuse_and_write_nothing() {
        let home = home("no-instance-refuse");
        register_other(&home);
        let draft = home.root.join("draft.json");
        fs::write(&draft, r#"{"to":"lead","kind":"note","payload":{}}"#).unwrap();
        let draft = draft.to_str().unwrap();
        let before = tree(&home);
        let verbs: [&[&str]; 9] = [
            &["show"],
            &["read", "f-000001"],
            &["answer", "c-000001"],
            &["send", "c-000001", draft],
            &["update"],
            &["test"],
            &["replay"],
            &["explore", "--depth", "1"],
            &["host", "--once"],
        ];
        for verb in verbs {
            let refused = refusal(&run(&home, verb));
            assert_eq!(refused["code"], json!("NO_INSTANCE"), "{verb:?}");
            assert_eq!(
                refused["message"],
                json!("no instance resolves from this directory; registered: fixture, other"),
                "{verb:?}"
            );
            assert_eq!(
                refused["fix"],
                json!("Pick one with telar use <instance>, or pass -i <instance>."),
                "{verb:?}"
            );
        }
        assert_eq!(tree(&home), before);
    }

    #[test]
    fn the_only_registered_instance_resolves_for_every_verb() {
        let home = home("no-instance-only");
        let found: Value = serde_json::from_slice(&run(&home, &["context"]).stdout).unwrap();
        assert_eq!(found["instance"], json!("fixture"));
        assert_eq!(found["rule"], json!("only"));
        let status = run(&home, &["status"]);
        assert_eq!(status.code, Some(0), "{}", status.stderr);
        assert_eq!(status.stderr, "");
        assert_eq!(
            status.stdout,
            run(&home, &["-i", "fixture", "status"]).stdout
        );
        telar(&home, &["update"])
            .assert()
            .success()
            .stdout(contains("UPDATED telar.lock"));
    }

    #[test]
    fn an_invalid_registration_beside_the_only_valid_one_does_not_resolve() {
        let home = home("no-instance-invalid");
        register(&home, "broken", "not json\n");
        let refused = refusal(&run(&home, &["context"]));
        assert_eq!(refused["code"], json!("NO_INSTANCE"));
        assert_eq!(
            refused["message"],
            json!("no instance resolves from this directory; registered: broken, fixture")
        );
    }

    #[test]
    fn with_none_registered_status_refuses_with_the_init_fix() {
        let home = home("no-instance-zero");
        fs::remove_file(home.root.join("xdg-config/telar/fixture/host.json")).unwrap();
        let refused = refusal(&run(&home, &["status"]));
        assert_eq!(refused["code"], json!("NO_INSTANCE"));
        assert_eq!(
            refused["message"],
            json!("no instance resolves from this directory; none registered")
        );
        assert_eq!(
            refused["fix"],
            json!("Start one with telar init <installation>.")
        );
    }

    #[test]
    fn an_active_instance_wins_and_status_does_not_fall_back() {
        let home = home("no-instance-active");
        register_other(&home);
        telar(&home, &["use", "fixture"]).assert().success();
        let status = run(&home, &["status"]);
        assert_eq!(status.code, Some(0), "{}", status.stderr);
        assert_eq!(status.stderr, "");
        assert_eq!(
            status.stdout,
            run(&home, &["-i", "fixture", "status"]).stdout
        );
    }
}
