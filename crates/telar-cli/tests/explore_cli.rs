#[cfg(test)]
mod tests {
    use predicates::str::contains;
    use serde_json::{Value, json};

    const FIXTURES: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../telar-scenario/tests/fixtures/explore"
    );

    fn explore(name: &str, extra: &[&str]) -> (i32, Value) {
        let output = assert_cmd::cargo::cargo_bin_cmd!("telar")
            .current_dir(FIXTURES)
            .args(["scenario", "explore", &format!("{name}.scenario.json")])
            .args(if extra.contains(&"--depth") {
                &[][..]
            } else {
                &["--depth", "4"][..]
            })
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

    const DENY_SECRET_GATE: &str = concat!(
        r#"printf '%s\n' '{"type":"declare","v":1,"name":"guild-send","fills":["hook:guild.send"]}';"#,
        r#"while IFS= read -r line; do "#,
        r#"id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p');"#,
        r#"case "$line" in *secret*) printf '{"type":"answer","id":"%s","value":{"allow":false,"reason":"held"}}\n' "$id";;"#,
        r#"*) printf '{"type":"answer","id":"%s","value":{"allow":true}}\n' "$id";; esac; done"#
    );

    #[test]
    fn a_receipt_whose_reader_left_keeps_the_case_live_until_its_miss() {
        let (code, report) = explore("clock-receipt", &[]);
        assert_eq!(code, 1, "{report:#}");
        let violations = report["violations"].as_array().unwrap();
        let [stranded] = violations.as_slice() else {
            panic!("one violation expected: {report:#}");
        };
        assert_eq!(
            (&stranded["code"], &stranded["state"]),
            (&Value::from("STRANDED"), &Value::from("asked"))
        );
        let [clock] = inputs(stranded)[..] else {
            panic!("the seed is live; the miss strands it: {stranded:#}");
        };
        assert_eq!(
            (&clock["kind"], &clock["advanceMs"]),
            (&Value::from("clock"), &Value::from(1001))
        );
    }

    #[test]
    fn a_brief_withheld_from_the_user_strands_nothing() {
        let gate = [
            "--plugin",
            "guild",
            "--exec",
            "/bin/sh",
            "--arg",
            "-c",
            "--arg",
            DENY_SECRET_GATE,
        ];
        let (code, report) = explore("withheld-brief", &gate);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(
            (&report["worlds"], &report["deepest"]),
            (&Value::from(2), &Value::from(1))
        );
        assert_cmd::cargo::cargo_bin_cmd!("telar")
            .current_dir(FIXTURES)
            .args([
                "scenario",
                "explore",
                "withheld-brief.scenario.json",
                "--depth",
                "1",
            ])
            .assert()
            .code(2)
            .stderr(contains("does not pass"));
    }

    #[test]
    fn a_missed_ack_for_lead_that_only_chief_answers_is_live_once_chief_is_seated() {
        let (code, report) = explore("missed-ack-for-lead", &[]);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["deepest"], 2, "two misses reach the missed-ack case");
        let gap = json!({"protocol": "missed-ack", "state": "open", "role": "chief", "shape": "empty", "variant": null, "count": 1});
        assert!(
            report["gaps"].as_array().unwrap().contains(&gap),
            "{report:#}"
        );
    }

    #[test]
    fn bad_usage_and_an_unreadable_seed_exit_two() {
        let cases = [
            (vec!["clean.scenario.json"], "usage: telar scenario explore"),
            (
                vec!["clean.scenario.json", "--depth", "x"],
                "--depth takes a whole number",
            ),
            (
                vec!["missing.scenario.json", "--depth", "1"],
                "INVALID missing.scenario.json",
            ),
        ];
        for (args, said) in cases {
            assert_cmd::cargo::cargo_bin_cmd!("telar")
                .current_dir(FIXTURES)
                .args(["scenario", "explore"])
                .args(args)
                .assert()
                .code(2)
                .stderr(contains(said));
        }
    }

    fn explore_to(name: &str, depth: &str, extra: &[&str]) -> (i32, Value) {
        let args = [&["--depth", depth][..], extra].concat();
        explore(name, &args)
    }

    fn only(report: &Value) -> &Value {
        let [found] = report["violations"].as_array().unwrap().as_slice() else {
            panic!("one violation expected: {report:#}");
        };
        found
    }

    #[test]
    fn a_seated_role_takes_the_label_of_the_step_that_can_move_the_case() {
        let (code, report) = explore_to("labelled-steps", "1", &[]);
        assert_eq!(code, 0, "{report:#}");
        let counts = (&report["worlds"], &report["edges"]);
        assert_eq!(counts, (&json!(2), &json!(1)), "{report:#}");
    }

    #[test]
    fn a_variant_no_active_seat_can_pay_is_seated_and_explored() {
        let (code, report) = explore_to("split-by-rung", "2", &[]);
        assert_eq!(code, 1, "{report:#}");
        let stranded = only(&report);
        assert_eq!(stranded["state"], "waiting-parts", "{report:#}");
        let [seat, answer] = inputs(stranded)[..] else {
            panic!("a strong lead is seated, then splits into no parts: {stranded:#}");
        };
        assert_eq!(
            (&seat["kind"], &seat["labels"]),
            (&json!("bind-seat"), &json!({"rung": "strong"}))
        );
        assert_eq!(answer["payload"], json!({"_tag": "None"}));
    }

    #[test]
    fn every_active_seat_answers_and_every_delivered_seat_reads() {
        let (code, report) = explore_to("two-leads", "1", &[]);
        assert_eq!((code, &report["edges"]), (0, &json!(2)), "{report:#}");
        let (code, report) = explore_to("two-readers", "1", &[]);
        assert_eq!((code, &report["edges"]), (0, &json!(3)), "{report:#}");
    }

    #[test]
    fn an_ack_is_paid_only_with_a_banked_payload_of_its_own_shape() {
        let (code, report) = explore_to("ack-shapes", "2", &[]);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["exemptions"], json!({}), "{report:#}");
        let gaps = report["gaps"].as_array().unwrap();
        let shapes: Vec<(&Value, &Value)> =
            gaps.iter().map(|g| (&g["shape"], &g["state"])).collect();
        assert_eq!(shapes, [(&json!("empty"), &json!("done"))], "{report:#}");
    }

    #[test]
    fn a_bound_hit_is_settled_and_a_banked_hold_keeps_its_variant() {
        let (code, report) = explore_to("bound-hold", "3", &[]);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["exemptions"], json!({}), "{report:#}");
        let gaps = report["gaps"].as_array().unwrap();
        let resolutions = gaps.iter().filter(|g| g["shape"] == "bound-resolution");
        let variants: Vec<&Value> = resolutions.map(|g| &g["variant"]).collect();
        assert_eq!(variants, [&json!("Abort")], "{report:#}");
    }

    #[test]
    fn one_world_that_strands_two_jobs_counts_once_and_names_both() {
        let (code, report) = explore_to("two-stranded", "2", &["--max-states", "1"]);
        assert_eq!(code, 1, "{report:#}");
        let stranded = only(&report);
        assert_eq!(stranded["worlds"], 1, "{report:#}");
        assert_eq!(
            stranded["cases"],
            json!(["c-000001", "c-000002"]),
            "{report:#}"
        );
    }

    #[test]
    fn a_case_waiting_on_a_message_a_live_seat_can_send_is_not_stranded() {
        let (code, report) = explore_to("live-seat", "5", &[]);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["deepest"], 2, "{report:#}");
    }

    fn stranded_at_the_seed(name: &str) {
        let (code, report) = explore_to(name, "2", &[]);
        assert_eq!(code, 1, "{report:#}");
        let stranded = only(&report);
        let found = (&stranded["code"], &stranded["state"], &stranded["path"]);
        assert_eq!(
            found,
            (&json!("STRANDED"), &json!("open"), &json!([])),
            "{report:#}"
        );
        assert_eq!(stranded["cases"], json!(["c-000001"]), "{report:#}");
    }

    #[test]
    fn a_send_its_locked_bound_refuses_does_not_keep_a_case_live() {
        stranded_at_the_seed("locked-message");
    }

    #[test]
    fn a_variant_the_rest_of_its_step_refuses_does_not_keep_a_case_live() {
        stranded_at_the_seed("conjoined-variants");
    }
}
