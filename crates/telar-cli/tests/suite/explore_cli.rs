#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use assert_cmd::assert::Assert;
    use core::slice;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use telar_scenario::fixture;
    use telar_scratch::{Scratch, scratch};

    const FIXTURES: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../telar-scenario/tests/fixtures/explore"
    );

    fn deny_secret_installation(scenario: &Value) -> String {
        format!(
            r#"const spec = {spec};
const tests = [{{ scenario: {scenario} }}];
export const guild = {{ config: (settings) => settings }};
export const declare = {{ type: "declare", v: 1, name: "guild", capabilities: [], opens: [], fills: ["hook:guild.send"], wraps: [] }};
export function call(frame) {{
  const answer = (value) => ({{ type: "answer", id: frame.id, value }});
  if (frame.point === "install:admit" || frame.point === "install:pack") return answer([]);
  if (frame.point === "install:spec") return answer(spec);
  if (frame.point === "install:test") return answer(tests);
  if (frame.point === "hook:guild.send") {{
    return answer(JSON.stringify(frame).includes("secret") ? {{ allow: false, reason: "held" }} : {{ allow: true }});
  }}
  return {{ type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point }};
}}
"#,
            spec = scenario["spec"],
        )
    }

    fn installed(tag: &str, module: &str) -> Scratch {
        let dir = scratch(tag).unwrap();
        fs::write(dir.join("installation.mjs"), module).unwrap();
        telar(&dir)
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        dir
    }

    fn telar(dir: &Scratch) -> Command {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
        cmd.current_dir(dir)
            .env_clear()
            .env("PATH", "")
            .env("XDG_CONFIG_HOME", dir.join("xdg-config"))
            .env("XDG_DATA_HOME", dir.join("xdg-data"))
            .env("XDG_STATE_HOME", dir.join("xdg-state"))
            .env("XDG_CACHE_HOME", dir.join("xdg-cache"));
        cmd
    }

    fn inline(name: &str) -> Value {
        let read = |file: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(format!("{FIXTURES}/{file}")).unwrap())
                .unwrap()
        };
        let mut scenario = read(&format!("{name}.scenario.json"));
        if let Some(file) = scenario["spec"].as_str().map(ToOwned::to_owned) {
            scenario["spec"] = read(&file);
        }
        scenario
    }

    fn explore_with(module: &str, tag: &str, args: &[&str]) -> (i32, Value) {
        let dir = installed(tag, module);
        let output = telar(&dir).arg("explore").args(args).output().unwrap();
        let stdout = String::from_utf8(output.stdout.clone()).unwrap();
        let [line] = stdout.lines().collect::<Vec<_>>()[..] else {
            panic!("one report expected: {stdout:?} {output:?}");
        };
        (
            output.status.code().unwrap(),
            serde_json::from_str(line).unwrap(),
        )
    }

    fn explore_to(name: &str, depth: &str, extra: &[&str]) -> (i32, Value) {
        let module = fixture::installation(slice::from_ref(&inline(name)));
        let args = [&["--depth", depth][..], extra].concat();
        explore_with(&module, &format!("explore-{name}"), &args)
    }

    fn explore(name: &str) -> (i32, Value) {
        explore_to(name, "4", &[])
    }

    fn inputs(violation: &Value) -> Vec<&Value> {
        let path = violation["path"].as_array().unwrap();
        path.iter().map(|step| &step["input"]).collect()
    }

    #[test]
    fn a_clean_installation_exits_zero_with_every_world_counted() {
        let (code, report) = explore("clean");
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["format"], "telar.explore.v1");
        assert_eq!(report["violations"], Value::Array(Vec::new()));
        assert_eq!(
            (&report["roots"], &report["worlds"], &report["edges"]),
            (&Value::from(4), &Value::from(5), &Value::from(2))
        );
    }

    #[test]
    fn a_banked_split_into_no_parts_strands_its_job_in_waiting_parts() {
        let (code, report) = explore("zero-part-split");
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
        let seeded = (&stranded["root"], &stranded["path"]);
        assert_eq!(seeded, (&json!("b-000007"), &json!([])), "{report:#}");
        let cases = json!(["c-000001", "c-000003", "c-000004"]);
        assert_eq!(stranded["cases"], cases, "{report:#}");
    }

    #[test]
    fn a_blind_child_with_no_bound_seat_is_seated_and_finishes() {
        let (code, report) = explore("blind-child");
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["gaps"], Value::Array(Vec::new()));
        assert_eq!(report["deepest"], 1);
    }

    #[test]
    fn a_receipt_whose_reader_left_keeps_the_case_live_until_its_miss() {
        let (code, report) = explore("clock-receipt");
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
        let scenario = inline("withheld-brief");
        let module = deny_secret_installation(&scenario);
        let (code, report) = explore_with(&module, "explore-withheld", &["--depth", "4"]);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(
            (&report["worlds"], &report["deepest"]),
            (&Value::from(8), &Value::from(1))
        );
        let ungated = installed(
            "explore-withheld-ungated",
            &fixture::installation(slice::from_ref(&scenario)),
        );
        telar(&ungated)
            .args(["explore", "--depth", "1"])
            .assert()
            .code(2)
            .stderr(contains("UNSUPPORTED test 0 (explore/withheld-brief)"))
            .stderr(contains("requires the guild plugin"));
    }

    #[test]
    fn a_missed_ack_for_lead_that_only_chief_answers_is_live_once_chief_is_seated() {
        let (code, report) = explore("missed-ack-for-lead");
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["deepest"], 2, "two misses reach the missed-ack case");
        let gap = json!({"protocol": "missed-ack", "state": "open", "role": "chief", "shape": "empty", "variant": null, "count": 1});
        assert!(
            report["gaps"].as_array().unwrap().contains(&gap),
            "{report:#}"
        );
    }

    fn explore_args(dir: &Scratch, args: &[&str]) -> Assert {
        telar(dir).arg("explore").args(args).assert()
    }

    #[test]
    fn bad_usage_and_an_unreadable_seed_exit_two() {
        let dir = installed("explore-usage", &fixture::installation(&[inline("clean")]));
        explore_args(&dir, &["--depth", "x"])
            .code(2)
            .stdout(contains("invalid value 'x' for '--depth <N>'"));
        let unreadable = json!({"format": "telar.scenario/1", "id": "explore/unreadable"});
        let dir = installed("explore-unreadable", &fixture::installation(&[unreadable]));
        explore_args(&dir, &["--depth", "1"])
            .code(2)
            .stderr(contains("INVALID test 0"));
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
        assert_eq!(counts, (&json!(6), &json!(2)), "{report:#}");
    }

    #[test]
    fn a_variant_no_active_seat_can_pay_is_seated_and_explored() {
        let (code, report) = explore_to("split-by-rung", "2", &[]);
        assert_eq!(code, 1, "{report:#}");
        let stranded = only(&report);
        assert_eq!(stranded["state"], "waiting-parts", "{report:#}");
        let cases = json!(["c-000001", "c-000003", "c-000004"]);
        assert_eq!(stranded["cases"], cases, "{report:#}");
    }

    #[test]
    fn every_active_seat_answers_and_every_delivered_seat_reads() {
        let (code, report) = explore_to("two-leads", "1", &[]);
        assert_eq!((code, &report["edges"]), (0, &json!(4)), "{report:#}");
        let (code, report) = explore_to("two-readers", "1", &[]);
        assert_eq!((code, &report["edges"]), (0, &json!(4)), "{report:#}");
    }

    #[test]
    fn an_ack_is_paid_only_with_a_banked_payload_of_its_own_shape() {
        let (code, report) = explore_to("ack-shapes", "2", &[]);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["exemptions"], json!({}), "{report:#}");
        let gaps = report["gaps"].as_array().unwrap();
        let shapes: Vec<(&Value, &Value)> =
            gaps.iter().map(|g| (&g["shape"], &g["state"])).collect();
        let done = json!("done");
        let (ack, empty) = ((&json!("ack"), &done), (&json!("empty"), &done));
        assert_eq!(shapes, [ack, ack, empty], "{report:#}");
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
        let (code, report) = explore_to("two-stranded", "0", &[]);
        assert_eq!(code, 1, "{report:#}");
        let stranded = only(&report);
        assert_eq!(stranded["worlds"], 3, "{report:#}");
        assert_eq!(
            stranded["cases"],
            json!(["c-000001", "c-000002"]),
            "{report:#}"
        );
    }

    #[test]
    fn a_parent_and_child_that_wait_only_on_each_other_are_stranded() {
        let (code, report) = explore_to("parent-cycle", "2", &[]);
        assert_eq!(code, 1, "{report:#}");
        let found: Vec<Value> = report["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| json!([v["code"], v["protocol"], v["cases"], v["path"]]))
            .collect();
        assert_eq!(
            found,
            [
                json!(["STRANDED", "consult", ["c-000002"], []]),
                json!(["STRANDED", "work", ["c-000001"], []])
            ],
            "{report:#}"
        );
    }

    #[test]
    fn a_child_a_live_case_can_release_is_not_stranded_while_it_also_awaits_its_parent() {
        let (code, report) = explore_to("parent-gate", "2", &[]);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["violations"], json!([]), "{report:#}");
    }

    #[test]
    fn a_case_waiting_on_a_payable_gate_is_not_stranded() {
        let (code, report) = explore_to("direct-gate", "2", &[]);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["violations"], json!([]), "{report:#}");
    }

    #[test]
    fn a_child_released_through_a_relay_on_a_live_gate_is_not_stranded() {
        let (code, report) = explore_to("two-hop", "2", &[]);
        assert_eq!(code, 0, "{report:#}");
        assert_eq!(report["violations"], json!([]), "{report:#}");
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
