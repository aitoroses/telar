#[cfg(test)]
mod tests {
    use crate::support::Home;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::PathBuf;
    use telar_core::case::{CHECKPOINT_FORMAT_VERSION, EngineCheckpoint};

    fn checkpoint_path(home: &Home) -> PathBuf {
        home.state_dir().join("engine-checkpoint.json")
    }

    fn configured_home(tag: &str, open_count: usize) -> Home {
        let home = Home::checkable(tag);
        let openings =
            vec!["{ kind: \"open\", protocol: \"job\", data: {} }"; open_count].join(", ");
        let cfg = format!(
            "import {{ fixture }} from \"./installation.mjs\";\nexport default fixture.config({{\n  name: \"fixture\",\n  initialCases: [{openings}],\n  seating: {{ roles: {{ lead: {{ manual: true }} }} }},\n}});\n"
        );
        fs::write(home.config.join("telar.config.ts"), cfg).unwrap();
        home
    }

    fn show_json(home: &Home, seat: &str) -> Value {
        let out = home
            .seat(seat)
            .args(["show", "--json"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).unwrap()
    }

    fn your_turn_cases(home: &Home) -> Vec<Value> {
        let out = home
            .telar()
            .args(["status", "--json"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let status: Value = serde_json::from_slice(&out).unwrap();
        status["yourTurn"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let mut cloned = row.clone();
                cloned.as_object_mut().unwrap().remove("ageMs");
                cloned
            })
            .collect()
    }

    fn read_ckpt(home: &Home) -> EngineCheckpoint {
        serde_json::from_str(&fs::read_to_string(checkpoint_path(home)).unwrap()).unwrap()
    }

    fn read_ckpt_json(home: &Home) -> Value {
        serde_json::from_str(&fs::read_to_string(checkpoint_path(home)).unwrap()).unwrap()
    }

    fn assert_recovers_after_bad_checkpoint(
        home: &Home,
        original: &EngineCheckpoint,
        expected_debts: &Value,
        expected_turn: &[Value],
    ) {
        let ckpt_path = checkpoint_path(home);
        let mut wrong_ver = read_ckpt_json(home);
        wrong_ver["format_version"] = json!(99);
        fs::write(&ckpt_path, wrong_ver.to_string()).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        assert_eq!(read_ckpt(home).format_version(), CHECKPOINT_FORMAT_VERSION);

        let mut wrong_trail = read_ckpt_json(home);
        wrong_trail["body"]["first_fact_digest"] = json!("0".repeat(64));
        fs::write(&ckpt_path, wrong_trail.to_string()).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        assert_eq!(
            read_ckpt(home).first_fact_digest(),
            original.first_fact_digest()
        );

        let mut damaged_body = read_ckpt_json(home);
        damaged_body["body"]["table"]["cases"]
            .as_object_mut()
            .unwrap()
            .clear();
        damaged_body["body"]["counters"][0] = json!(999);
        fs::write(&ckpt_path, damaged_body.to_string()).unwrap();
        assert_eq!(your_turn_cases(home), expected_turn);
        assert_eq!(&show_json(home, "s-000001")["debts"], expected_debts);
        home.telar().args(["host", "--once"]).assert().success();
        assert_eq!(read_ckpt(home).body_digest(), original.body_digest());
    }

    #[test]
    fn checkpoint_fallback_on_missing_corrupt_version_mismatch_and_replaced_trail() {
        let home = configured_home("cli-checkpoint-fallback", 1);
        home.telar().args(["host", "--once"]).assert().success();
        let ckpt_path = checkpoint_path(&home);
        assert!(ckpt_path.exists());
        let original = read_ckpt(&home);
        assert_eq!(original.format_version(), CHECKPOINT_FORMAT_VERSION);
        assert!(original.last_seq() >= 1);
        let expected_debts = show_json(&home, "s-000001")["debts"].clone();
        assert_ne!(expected_debts.as_array().unwrap().len(), 0);
        let expected_turn = your_turn_cases(&home);

        fs::remove_file(&ckpt_path).unwrap();
        assert_eq!(your_turn_cases(&home), expected_turn);
        assert!(!ckpt_path.exists());
        home.telar().args(["host", "--once"]).assert().success();
        assert!(ckpt_path.exists());

        fs::write(&ckpt_path, "{corrupt truncated").unwrap();
        assert_eq!(your_turn_cases(&home), expected_turn);
        assert_eq!(
            fs::read_to_string(&ckpt_path).unwrap(),
            "{corrupt truncated"
        );
        home.telar().args(["host", "--once"]).assert().success();
        assert_eq!(read_ckpt(&home).last_seq(), original.last_seq());

        assert_recovers_after_bad_checkpoint(&home, &original, &expected_debts, &expected_turn);

        let ans_path = home.root.join("answer.json");
        fs::write(&ans_path, "{}").unwrap();
        home.seat("s-000001")
            .args(["answer", "c-000001", ans_path.to_str().unwrap()])
            .assert()
            .success();
        assert!(read_ckpt(&home).last_seq() > original.last_seq());
        assert_eq!(
            show_json(&home, "s-000001")["debts"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
    }

    #[test]
    fn checkpoint_rejects_other_installation_with_matching_counter_ids() {
        let home_a = configured_home("cli-checkpoint-cross-a", 2);
        let home_b = configured_home("cli-checkpoint-cross-b", 2);
        home_a.telar().args(["host", "--once"]).assert().success();
        home_b.telar().args(["host", "--once"]).assert().success();

        let ans_a = home_a.root.join("answer.json");
        let ans_b = home_b.root.join("answer.json");
        fs::write(&ans_a, "{}").unwrap();
        fs::write(&ans_b, "{}").unwrap();
        home_a
            .seat("s-000001")
            .args(["answer", "c-000001", ans_a.to_str().unwrap()])
            .assert()
            .success();
        home_b
            .seat("s-000001")
            .args(["answer", "c-000002", ans_b.to_str().unwrap()])
            .assert()
            .success();

        let ckpt_a = read_ckpt(&home_a);
        let ckpt_b = read_ckpt(&home_b);
        assert_eq!(ckpt_a.last_seq(), ckpt_b.last_seq());
        assert_ne!(ckpt_a.last_fact_digest(), ckpt_b.last_fact_digest());

        let expected_turn_b = your_turn_cases(&home_b);
        assert_eq!(expected_turn_b.len(), 1);
        assert_eq!(expected_turn_b[0]["case"], json!("c-000001"));

        fs::copy(checkpoint_path(&home_a), checkpoint_path(&home_b)).unwrap();
        let turn_with_foreign = your_turn_cases(&home_b);
        assert_eq!(turn_with_foreign, expected_turn_b);
        assert_eq!(
            show_json(&home_b, "s-000001")["debts"][0]["case"],
            json!("c-000001")
        );

        home_b.telar().args(["host", "--once"]).assert().success();
        assert_eq!(
            read_ckpt(&home_b).last_fact_digest(),
            ckpt_b.last_fact_digest()
        );
    }

    #[test]
    fn checkpoint_ignored_by_telar_replay_and_never_modified() {
        let home = configured_home("cli-checkpoint-replay", 1);
        home.telar().args(["host", "--once"]).assert().success();
        let ckpt_path = checkpoint_path(&home);
        assert!(ckpt_path.exists());
        let garbage = "NOT VALID JSON AT ALL {{{";
        fs::write(&ckpt_path, garbage).unwrap();
        let before_mtime = fs::metadata(&ckpt_path).unwrap().modified().unwrap();

        let out = home
            .telar()
            .arg("replay")
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let stdout = String::from_utf8(out).unwrap();
        assert!(stdout.starts_with("REPLAY_OK "), "{stdout}");
        assert_eq!(fs::read_to_string(&ckpt_path).unwrap(), garbage);
        let after_mtime = fs::metadata(&ckpt_path).unwrap().modified().unwrap();
        assert_eq!(before_mtime, after_mtime);
    }

    fn strip_volatile(mut v: Value) -> Value {
        if let Some(arr) = v.get_mut("time").and_then(Value::as_array_mut) {
            arr.iter_mut()
                .filter_map(Value::as_object_mut)
                .for_each(|m| {
                    m.remove("durationMs");
                });
        }
        v
    }

    fn case_json(home: &Home, case: &str) -> Value {
        let out = home
            .telar()
            .args(["case", case, "--json"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        strip_volatile(serde_json::from_slice(&out).unwrap())
    }

    #[test]
    fn f1c1_v1_checkpoint_falls_back_and_rewrites_v2() {
        let home = configured_home("cli-f1c1-v1-fallback", 2);
        home.telar().args(["host", "--once"]).assert().success();
        let ckpt_path = checkpoint_path(&home);
        assert_eq!(read_ckpt(&home).format_version(), 2);
        let warm = case_json(&home, "c-000001");

        let mut v1 = read_ckpt_json(&home);
        v1["format_version"] = json!(1);
        fs::write(&ckpt_path, v1.to_string()).unwrap();
        assert_eq!(case_json(&home, "c-000001"), warm);
        home.telar().args(["host", "--once"]).assert().success();
        assert_eq!(read_ckpt(&home).format_version(), 2);

        let mut legacy = read_ckpt_json(&home);
        legacy["format_version"] = json!(1);
        let tbl = legacy["body"]["table"].as_object_mut().unwrap();
        tbl.remove("seat_acts");
        tbl.remove("recorded_work");
        fs::write(&ckpt_path, legacy.to_string()).unwrap();
        assert_eq!(case_json(&home, "c-000001"), warm);
        home.telar().args(["host", "--once"]).assert().success();
        assert_eq!(read_ckpt(&home).format_version(), 2);
    }
}
