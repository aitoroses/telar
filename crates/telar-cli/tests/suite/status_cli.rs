#[cfg(test)]
mod tests {
    use crate::support::Home;
    use crate::support::parse_refusal;
    use assert_cmd::Command;
    use serde_json::Value;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs::{self, OpenOptions};
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use telar_core::protocol::{parse_exact_json, validate_json_schema};
    use telar_core::world::TimestampMs;
    use telar_view::build::iso;

    const CASES_V1_SCHEMA: &str =
        include_str!("../../../../docs/design/telar.cases.v1.schema.json");
    const STATUS_V2_SCHEMA: &str =
        include_str!("../../../../docs/design/telar.status.v2.schema.json");
    const PUBLISHED_V670_CASES_ROW_KEYS: &[&str] = &[
        "instance",
        "case",
        "protocol",
        "state",
        "phase",
        "parent",
        "depth",
        "openedAt",
        "stateSince",
        "ageMs",
        "waitingOn",
        "missing",
        "gateBroken",
        "title",
        "cost",
        "data",
    ];

    fn assert_cases_json_matches_v670_contract(doc: &Value) {
        let schema = parse_exact_json(CASES_V1_SCHEMA).unwrap();
        let raw = serde_json::to_string(doc).unwrap();
        let errs = validate_json_schema(&schema, &[], &parse_exact_json(&raw).unwrap());
        assert!(errs.is_empty(), "{raw}: {errs:?}");
        let allowed: BTreeSet<&str> = PUBLISHED_V670_CASES_ROW_KEYS.iter().copied().collect();
        for row in doc["rows"].as_array().unwrap() {
            assert!(row.get("idle").is_none(), "unexpected idle key in {row}");
            let rkeys: BTreeSet<&str> = row
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert!(
                rkeys.is_subset(&allowed),
                "CasesRow emitted keys outside v6.7.0 contract: {rkeys:?}"
            );
        }
    }

    fn refusal_code(cmd: &mut Command) -> String {
        let output = cmd.assert().failure().get_output().clone();
        let refusal = parse_refusal(&output.stdout);
        refusal["code"].as_str().unwrap().to_owned()
    }

    #[test]
    fn show_and_read_need_a_seat_and_point_to_status() {
        let home = Home::checkable("status-no-seat");
        home.telar().args(["host", "--once"]).assert().success();
        assert_eq!(refusal_code(home.telar().arg("show")), "NO_SEAT");
        assert_eq!(
            refusal_code(home.telar().args(["read", "f-000001"])),
            "NO_SEAT"
        );
    }

    #[test]
    fn status_is_the_host_view_and_a_seat_cannot_read_it() {
        let home = Home::checkable("status-host-view");
        home.telar()
            .args(["host", "--once"])
            .assert()
            .success()
            .stdout("");
        let out = home.telar().arg("status").assert().success();
        let text = String::from_utf8(out.get_output().stdout.clone()).unwrap();
        let first = text.lines().next().unwrap();
        assert!(first.contains(" · host stopped · "), "{text}");
        assert!(
            !text.lines().any(|line| line.starts_with("your turn")),
            "empty your turn should be hidden:\n{text}"
        );
        for heading in ["stuck", "running", "waiting"] {
            assert!(
                text.lines().any(|line| line.starts_with(heading)),
                "missing {heading}:\n{text}"
            );
        }
        assert_eq!(status_json(&home)["format"], "telar.status/2");
        assert_eq!(
            refusal_code(home.seat("s-000001").arg("status")),
            "STATUS_NEEDS_HOST"
        );
    }

    const STATUS_KEYS: [&str; 8] = [
        "format",
        "instances",
        "multiInstance",
        "next",
        "running",
        "stuck",
        "waiting",
        "yourTurn",
    ];

    #[test]
    fn status_json_and_status_all_json_keep_their_keys() {
        let home = Home::checkable("status-json-keys");
        home.telar().args(["host", "--once"]).assert().success();
        let single = status_json(&home);
        assert_eq!(keys(&single), STATUS_KEYS);
        assert_eq!(single["format"], "telar.status/2");
        assert_eq!(single["multiInstance"], false);
        let out = home.telar().args(["status", "--all", "--json"]).assert();
        let all: Value = serde_json::from_slice(&out.success().get_output().stdout).unwrap();
        assert_eq!(keys(&all), STATUS_KEYS);
        assert_eq!(all["multiInstance"], true);
        assert_eq!(all["instances"][0]["name"], "fixture");
    }

    fn collect_files(dir: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect_files(&path, found);
            } else {
                found.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }

    fn files_under(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        collect_files(root, &mut found);
        found
    }

    #[test]
    fn text_status_loads_no_installation_and_writes_no_file() {
        let home = Home::checkable("status-no-load");
        home.telar().args(["host", "--once"]).assert().success();
        let module = home.config.join("installation.mjs");
        fs::rename(&module, home.root.join("installation.mjs.away")).unwrap();
        let lock_path = home.config.join("telar.lock");
        let mut lock: Value =
            serde_json::from_str(&fs::read_to_string(&lock_path).unwrap()).unwrap();
        let cold =
            serde_json::json!({"source": "github:acme/kit@v1.0.0", "sha256": "0".repeat(64)});
        lock["imports"].as_array_mut().unwrap().push(cold);
        fs::write(&lock_path, lock.to_string()).unwrap();
        let cache = home.root.join("xdg-cache");
        let before = files_under(&home.root);
        for args in [&["-i", "fixture", "status"][..], &["status", "--all"][..]] {
            let mut cmd = home.telar();
            cmd.current_dir(&home.root);
            let out = cmd.env("XDG_CACHE_HOME", &cache).args(args).assert();
            let text = String::from_utf8(out.success().get_output().stdout.clone()).unwrap();
            assert!(text.starts_with("fixture · host "), "{args:?}: {text}");
            assert!(!text.contains("\n  error "), "{args:?}: {text}");
            assert!(text.contains("\nstuck"), "{args:?}: {text}");
            assert!(!text.contains("\nyour turn"), "{args:?}: {text}");
            assert!(text.contains("acme/kit@v1.0.0"), "{args:?}: {text}");
        }
        assert!(!cache.exists());
        assert_eq!(files_under(&home.root), before);
    }

    #[test]
    fn show_no_longer_runs_a_query() {
        let home = Home::checkable("status-show-query");
        let out = home.telar().args(["show", "cases"]).assert().code(2);
        let stdout = String::from_utf8_lossy(&out.get_output().stdout).into_owned();
        assert!(stdout.contains("Usage: telar show"), "{stdout}");
    }

    #[test]
    fn a_second_host_is_refused_while_another_holds_the_lock() {
        let home = Home::checkable("status-host-lock");
        home.telar().args(["host", "--once"]).assert().success();
        let held = OpenOptions::new()
            .write(true)
            .open(home.state_dir().join("host.lock"))
            .unwrap();
        held.try_lock().unwrap();
        assert_eq!(
            refusal_code(home.telar().args(["host", "--once"])),
            "HOST_RUNNING"
        );
        home.telar().arg("status").assert().success();
        held.unlock().unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        assert!(fs::metadata(home.state_dir().join("host.lock")).is_ok());
    }

    fn keys(value: &Value) -> Vec<&str> {
        value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    fn status_json(home: &Home) -> Value {
        let out = home
            .telar()
            .args(["status", "--json"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).unwrap()
    }

    #[test]
    fn status_reports_host_running_last_pass_at_and_stopped_hint() {
        let home = Home::checkable("status-liveness");
        home.telar().args(["host", "--once"]).assert().success();
        let idle = &status_json(&home)["instances"][0];
        assert_eq!(idle["host"], serde_json::json!("stopped"), "{idle}");
        assert!(idle["lastPassAt"].is_number() && idle.get("hint").is_none());

        let cfg = fs::read_to_string(home.config.join("telar.config.ts")).unwrap();
        let with_case = cfg.replace(
            "name: \"fixture\",",
            "name: \"fixture\", initialCases: [{ kind: \"open\", protocol: \"job\", data: {} }],",
        );
        fs::write(home.config.join("telar.config.ts"), with_case).unwrap();
        home.telar().args(["host", "--once"]).assert().success();

        let stopped = &status_json(&home)["instances"][0];
        assert_eq!(stopped["host"], serde_json::json!("stopped"), "{stopped}");
        assert!(stopped["lastPassAt"].is_number(), "{stopped}");
        let hint = stopped["hint"].as_str().unwrap_or_default();
        assert!(
            hint.contains("telar host")
                && hint.contains("launchd")
                && hint.contains("systemd")
                && hint.contains("cron"),
            "{stopped}"
        );

        let held = OpenOptions::new()
            .write(true)
            .open(home.state_dir().join("host.lock"))
            .unwrap();
        held.try_lock().unwrap();
        let running = &status_json(&home)["instances"][0];
        assert_eq!(running["host"], serde_json::json!("ok"), "{running}");
        assert!(running["lastPassAt"].is_number() && running.get("hint").is_none());
        held.unlock().unwrap();
    }

    #[test]
    fn status_check_and_since_validate_arguments_and_exit_codes() {
        let home = Home::checkable("status-check-since");
        home.telar().args(["host", "--once"]).assert().success();

        let check_ok = home
            .telar()
            .args(["status", "--check", "--json"])
            .assert()
            .code(0);
        let check_doc: Value = serde_json::from_slice(&check_ok.get_output().stdout).unwrap();
        assert!(
            check_doc["instances"][0]["checks"].is_array(),
            "{check_doc}"
        );

        let since_out = home
            .telar()
            .args(["status", "--since", "1d", "--json"])
            .assert()
            .code(0);
        let since_doc: Value = serde_json::from_slice(&since_out.get_output().stdout).unwrap();
        assert_eq!(since_doc["since"]["raw"], serde_json::json!("1d"));
        assert!(since_doc["since"]["cutoff"].is_string(), "{since_doc}");

        let bad_since = home
            .telar()
            .args(["status", "--since", "bogus"])
            .assert()
            .code(1);
        let bad_text = String::from_utf8(bad_since.get_output().stdout.clone()).unwrap();
        assert!(bad_text.contains("INVALID_SINCE"), "{bad_text}");

        fs::write(
            home.state_dir().join("last-error.json"),
            r#"{"at":1,"code":"BROKEN","message":"boom"}"#,
        )
        .unwrap();
        let check_fail = home
            .telar()
            .args(["status", "--check", "--json"])
            .assert()
            .code(1);
        let fail_doc: Value = serde_json::from_slice(&check_fail.get_output().stdout).unwrap();
        assert_eq!(fail_doc["instances"][0]["host"], serde_json::json!("error"));
    }

    fn parity_installation_ts() -> &'static str {
        r#"import { ack, answer, bound, contract, defineClass, defineInstallation, defineRunner, guide, installation, message, protocol, role, step, t, type StandardSchema } from "telar/spec";
const w = role("worker", { view: "all" });
const l = role("lead", { view: "all" });
const b = role("bot", { view: "all" });
const ops = defineClass("ops", { authorized: [w, l, b] });
const note = contract("note", { text: t.string({ nonEmpty: true }) });
const ask = message("ask", { payload: contract("ask-p", { text: t.string({ nonEmpty: true }) }), template: (p) => guide`Ask: ${p.text}`, ack: ack.none() });
const opts: StandardSchema<{}> = { "~standard": { version: 1, vendor: "acme", validate: () => ({ value: {} }) } };
const stub = defineRunner({ id: "acme/runner/stub/1", options: opts,
  wake: ({ seat }) => ({ ref: "thread-" + seat.seat, state: "working", holder: { runner: "stub", thread: "thread-" + seat.seat } }),
  poll: ({ ref }) => ({ ref, state: "working" }),
  end: () => {} });
const talk = protocol("talk", { states: ["open", "done", "reviewed"], start: "open", final: ["done", "reviewed"], data: {},
  steps: [step("finish", { from: "open", to: "done", needs: [answer(w, note)] }), step("review", { from: "open", to: "reviewed", optional: true, needs: [answer(l, note)] })] });
const chat = protocol("chat", { states: ["open", "done"], start: "open", final: ["done"], data: {},
  steps: [step("end", { from: "open", to: "done", optional: true, needs: [answer(w, note)] }), step("ping", { from: "open", to: "open", optional: true, bound: bound({ max: 5, onLimit: l }), needs: [answer(l, note)] })] });
const job = protocol("job", { states: ["open", "build", "done"], start: "open", final: ["done"], data: {},
  steps: [step("start", { from: "open", to: "build", needs: [answer(w, note)] }), step("build", { from: "build", to: "done", needs: [answer(b, note)] })] });
const stand = protocol("stand", { states: ["open", "done"], start: "open", final: ["done"], standing: ["open"], data: {},
  steps: [step("close", { from: "open", to: "done", needs: [answer(b, note)] })] });
export const acme = defineInstallation({ name: "acme", runners: [stub],
  spec: ({ name }) => installation({ name, roles: [w, l, b], classes: [ops], root: talk, protocols: [talk, chat, job, stand], messages: [ask], roster: { seating: {}, caps: {}, grants: {} } }),
});
export const { declare, call } = acme;
"#
    }

    fn setup_parity_home(tag: &str, cases_ts: &str) -> Home {
        let home = Home::new(tag, "acme");
        fs::write(
            home.config.join("installation.ts"),
            parity_installation_ts(),
        )
        .unwrap();
        home.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        let cfg = format!(
            "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{ name: \"acme\", seating: {{ runner: \"acme/runner/stub/1\", roles: {{ worker: {{ manual: true }}, lead: {{ manual: true }} }} }}, initialCases: [{cases_ts}] }} as never);\n"
        );
        fs::write(home.config.join("telar.config.ts"), cfg).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        home
    }

    fn run_json(cmd: &mut Command) -> Value {
        let out = cmd.assert().success().get_output().stdout.clone();
        serde_json::from_slice(&out).unwrap()
    }

    fn group_has(status: &Value, group: &str, case_id: &str) -> bool {
        status
            .get(group)
            .and_then(Value::as_array)
            .is_some_and(|rows| rows.iter().any(|r| r["case"] == case_id))
    }

    fn cases_row<'a>(cases: &'a Value, case_id: &str) -> &'a Value {
        cases["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["case"] == case_id)
            .unwrap()
    }

    fn json_i64(v: &Value) -> i64 {
        serde_json::from_value(v.clone()).unwrap()
    }

    fn seat_for_case_role(home: &Home, case_id: &str, role: &str) -> String {
        for idx in 1..=12 {
            let sid = format!("s-{idx:06}");
            let out = home.seat(&sid).args(["show", "--json"]).output().unwrap();
            if !out.status.success() {
                continue;
            }
            let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
            if doc["seat"]["role"] == role && doc["seat"]["binding"]["case"] == case_id {
                return sid;
            }
        }
        panic!("no seat found for {case_id} {role}");
    }

    fn assert_waiting_and_idle_parity(home: &Home, status: &Value, cases: &Value) {
        assert!(group_has(status, "waiting", "c-000002"));
        let expected_wait = status["waiting"][0]["missing"].as_str().unwrap();
        assert!(expected_wait.contains("c-000001 (open)"), "{expected_wait}");
        assert_eq!(
            cases_row(cases, "c-000002")["waitingOn"],
            serde_json::json!([])
        );
        assert_eq!(cases_row(cases, "c-000002")["missing"], expected_wait);
        let cases_out = home.telar().args(["cases"]).output().unwrap();
        assert!(cases_out.status.success(), "{cases_out:?}");
        let cases_text = String::from_utf8(cases_out.stdout).unwrap();
        let expected_cell = expected_wait
            .strip_prefix("waiting on ")
            .unwrap_or(expected_wait);
        assert!(
            cases_text.lines().any(|line| line.contains("c-000002")
                && line.contains(expected_cell)
                && !line.contains("waiting on ")),
            "{cases_text}"
        );
        let c2_case = run_json(home.telar().args(["case", "c-000002", "--json"]));
        assert_eq!(c2_case["status"]["missing"], expected_wait);

        assert!(group_has(status, "idle", "c-000003"));
        assert!(!group_has(status, "waiting", "c-000003"));
        assert_eq!(
            run_json(home.telar().args(["case", "c-000003", "--json"]))["status"]["kind"],
            "idle"
        );
        assert_cases_json_matches_v670_contract(cases);
        assert_eq!(
            cases_row(cases, "c-000003")["waitingOn"],
            serde_json::json!([])
        );
        assert!(cases_row(cases, "c-000003").get("idle").is_none());
        let chat_worker = seat_for_case_role(home, "c-000003", "worker");
        let worker_show = run_json(home.seat(&chat_worker).args(["show", "--json"]));
        assert!(
            worker_show["optionalSteps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["case"] == "c-000003")
        );
        assert_standing_idle_parity(home, status, cases, &cases_text);
    }

    fn assert_standing_idle_parity(home: &Home, status: &Value, cases: &Value, cases_text: &str) {
        assert!(group_has(status, "idle", "c-000004"));
        assert!(!group_has(status, "running", "c-000004"));
        assert_eq!(
            run_json(home.telar().args(["case", "c-000004", "--json"]))["status"]["kind"],
            "idle"
        );
        assert!(cases_row(cases, "c-000004").get("idle").is_none());
        assert_eq!(
            cases_row(cases, "c-000004")["waitingOn"],
            serde_json::json!(["bot"])
        );
        let filtered_json = run_json(
            home.telar()
                .args(["cases", "--waiting-on", "bot", "--json"]),
        );
        assert_cases_json_matches_v670_contract(&filtered_json);
        let filtered_row = cases_row(&filtered_json, "c-000004");
        assert_eq!(filtered_row["waitingOn"], serde_json::json!(["bot"]));
        assert!(filtered_row.get("idle").is_none());
        let filtered_text = run_stdout(home.telar().args(["cases", "--waiting-on", "bot"]));
        for text in [cases_text, filtered_text.as_str()] {
            assert!(
                text.lines().any(|l| l.contains("c-000004")
                    && l.contains("open · idle · last step ")
                    && l.contains(" ago")
                    && l.contains("bot")),
                "{text}"
            );
        }
        let home_text = run_stdout(&mut home.telar());
        assert!(
            home_text.lines().any(|l| l.contains("c-000004")
                && l.contains("idle · last step ")
                && l.ends_with(" ago")),
            "{home_text}"
        );
        let one_text = run_stdout(home.telar().args(["case", "c-000004"]));
        assert!(
            one_text
                .lines()
                .any(|l| l.starts_with("waiting on   bot ") && l.contains("owes note"))
                && one_text
                    .lines()
                    .any(|l| l.starts_with("status       idle · last step ") && l.ends_with(" ago")),
            "{one_text}"
        );
    }

    fn assert_running_turn_start_age(home: &Home) {
        let job_worker = seat_for_case_role(home, "c-000005", "worker");
        home.seat(&job_worker)
            .args(["answer", "c-000005", "note.json"])
            .assert()
            .success();
        home.telar().args(["host", "--once"]).assert().success();
        let turns_dir = home.state_dir().join("turns");
        let turn_path = fs::read_dir(&turns_dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| fs::read_to_string(p).is_ok_and(|s| s.contains("c-000005")))
            .unwrap();
        let mut turn: Value =
            serde_json::from_str(&fs::read_to_string(&turn_path).unwrap()).unwrap();
        let shifted = json_i64(&turn["startedAtMs"]).saturating_add(120_000);
        turn["startedAtMs"] = serde_json::json!(shifted);
        fs::write(&turn_path, turn.to_string()).unwrap();

        let status_running = status_json(home);
        let running_row = status_running["running"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["case"] == "c-000005")
            .unwrap();
        assert_eq!(json_i64(&running_row["sinceMs"]), shifted);
        let expected_iso = iso(TimestampMs::new(shifted));
        let list_running = run_json(home.telar().args(["cases", "--json"]));
        assert_eq!(
            cases_row(&list_running, "c-000005")["stateSince"],
            expected_iso
        );
        let one_running = run_json(home.telar().args(["case", "c-000005", "--json"]));
        assert_eq!(one_running["stateSince"], expected_iso);
    }

    fn run_stdout(cmd: &mut Command) -> String {
        String::from_utf8(cmd.assert().success().get_output().stdout.clone()).unwrap()
    }

    fn assert_idle_self_loop_resets_age_across_three_views(home: &Home) {
        let chat_lead = seat_for_case_role(home, "c-000003", "lead");
        let before_case = run_json(home.telar().args(["case", "c-000003", "--json"]));
        home.seat(&chat_lead)
            .args(["answer", "c-000003", "note.json"])
            .assert()
            .success();
        let status_after = status_json(home);
        let idle_row = status_after["idle"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["case"] == "c-000003")
            .unwrap();
        let idle_since_iso = iso(TimestampMs::new(json_i64(&idle_row["sinceMs"])));
        assert_ne!(idle_since_iso, before_case["openedAt"].as_str().unwrap());
        let list_after = run_json(home.telar().args(["cases", "--json"]));
        assert_eq!(
            cases_row(&list_after, "c-000003")["stateSince"],
            idle_since_iso
        );
        let one_after = run_json(home.telar().args(["case", "c-000003", "--json"]));
        assert_eq!(one_after["stateSince"], idle_since_iso);
        let status_text = run_stdout(&mut home.telar());
        assert!(
            status_text.lines().any(|l| l.contains("c-000003")
                && l.contains("idle · last step ")
                && l.ends_with(" ago")),
            "{status_text}"
        );
        let list_text = run_stdout(home.telar().args(["cases"]));
        assert!(
            list_text.lines().any(|l| l.contains("c-000003")
                && l.contains("open · idle · last step ")
                && l.contains(" ago")),
            "{list_text}"
        );
        let one_text = run_stdout(home.telar().args(["case", "c-000003"]));
        assert!(
            one_text
                .lines()
                .any(|l| l.starts_with("waiting on   idle · last step ") && l.ends_with(" ago")),
            "{one_text}"
        );
    }

    fn assert_closed_ask_parity(home: &Home) {
        let lead = seat_for_case_role(home, "c-000001", "lead");
        let worker = seat_for_case_role(home, "c-000001", "worker");
        let status_open = status_json(home);
        let cases_open = run_json(home.telar().args(["cases", "--json"]));
        let lead_open = run_json(home.seat(&lead).args(["show", "--json"]));
        let ask_id = lead_open["unread"][0]["message"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(group_has(&status_open, "yourTurn", "c-000001"));
        let c1_case = run_json(home.telar().args(["case", "c-000001", "--json"]));
        assert!(
            c1_case["waitingOn"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["role"] == "lead")
        );
        assert!(
            cases_row(&cases_open, "c-000001")["waitingOn"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r == "lead")
        );
        assert_waiting_and_idle_parity(home, &status_open, &cases_open);

        fs::write(home.config.join("note.json"), r#"{"text":"done"}"#).unwrap();
        home.seat(&worker)
            .args(["answer", "c-000001", "note.json"])
            .assert()
            .success();
        let lead_closed = run_json(home.seat(&lead).args(["show", "--json"]));
        assert_eq!(lead_closed["unread"], serde_json::json!([]));
        assert!(!group_has(&status_json(home), "yourTurn", "c-000001"));
        home.seat(&lead).args(["read", &ask_id]).assert().success();
    }

    #[test]
    fn three_views_agree_on_closed_ask_waits_on_idle_standby_and_turn_start_age() {
        let initial = concat!(
            "{ kind: \"open\", protocol: \"talk\", data: {} }, ",
            "{ kind: \"open\", protocol: \"talk\", data: {} }, ",
            "{ kind: \"open\", protocol: \"chat\", data: {} }, ",
            "{ kind: \"open\", protocol: \"stand\", data: {} }, ",
            "{ kind: \"open\", protocol: \"job\", data: {} }",
        );
        let home = setup_parity_home("three-views-parity", initial);
        fs::write(
            home.config.join("ask.json"),
            r#"{"to":"lead","kind":"ask","payload":{"text":"ping"}}"#,
        )
        .unwrap();
        home.telar()
            .args(["send", "c-000001", "ask.json", "--as", "worker"])
            .assert()
            .success();
        home.telar()
            .args([
                "wait", "c-000002", "--on", "c-000001", "--reason", "dep", "--as", "worker",
            ])
            .assert()
            .success();
        assert_closed_ask_parity(&home);
        assert_running_turn_start_age(&home);
        assert_idle_self_loop_resets_age_across_three_views(&home);
        home.telar().arg("replay").assert().success();
    }

    fn json_u64(v: &Value) -> u64 {
        serde_json::from_value(v.clone()).unwrap()
    }

    fn set_disk_budget(home: &Home, budget_expr: &str) {
        let path = home.config.join("telar.config.ts");
        let cfg = fs::read_to_string(&path).unwrap();
        let updated = cfg.split_once("diskBudgetBytes:").map_or_else(
            || {
                cfg.replace(
                    "name: \"fixture\",",
                    &format!("name: \"fixture\", diskBudgetBytes: {budget_expr},"),
                )
            },
            |(head, tail)| {
                let (_, rest) = tail.split_once(',').unwrap();
                format!("{head}diskBudgetBytes: {budget_expr},{rest}")
            },
        );
        fs::write(&path, updated).unwrap();
    }

    fn assert_status_matches_v2_schema(doc: &Value) {
        let schema = parse_exact_json(STATUS_V2_SCHEMA).unwrap();
        let raw = serde_json::to_string(doc).unwrap();
        let errs = validate_json_schema(&schema, &[], &parse_exact_json(&raw).unwrap());
        assert!(errs.is_empty(), "{raw}: {errs:?}");
    }

    fn collect_real_files(dir: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                collect_real_files(&path, found);
            } else {
                found.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }

    fn real_files_under(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        collect_real_files(root, &mut found);
        found
    }

    fn assert_disk_budget_under_and_over(home: &Home) {
        set_disk_budget(home, "1");
        home.telar().arg("check").assert().success();
        let before_over = real_files_under(&home.root);
        let over_doc = status_json(home);
        assert_status_matches_v2_schema(&over_doc);
        assert_eq!(
            json_u64(&over_doc["instances"][0]["disk"]["budgetBytes"]),
            1
        );
        assert_eq!(
            over_doc["instances"][0]["disk"]["overBudget"],
            serde_json::json!(true)
        );
        let over_text = run_stdout(home.telar().arg("status"));
        assert!(over_text.contains("[over budget]"), "{over_text}");
        let chk_fail = home.telar().args(["status", "--check"]).assert().code(1);
        let chk_stdout = String::from_utf8(chk_fail.get_output().stdout.clone()).unwrap();
        assert!(chk_stdout.contains("disk budget exceeded"), "{chk_stdout}");
        assert_eq!(real_files_under(&home.root), before_over);

        set_disk_budget(home, "1099511627776");
        home.telar().arg("check").assert().success();
        let chk_ok = home
            .telar()
            .args(["status", "--check", "--json"])
            .assert()
            .code(0);
        let ok_doc: Value = serde_json::from_slice(&chk_ok.get_output().stdout).unwrap();
        assert_status_matches_v2_schema(&ok_doc);
        assert_eq!(
            ok_doc["instances"][0]["disk"]["overBudget"],
            serde_json::json!(false)
        );
        let disk_chk = ok_doc["instances"][0]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "disk")
            .unwrap();
        assert_eq!(disk_chk["ok"], serde_json::json!(true), "{disk_chk}");
    }

    #[test]
    fn status_reports_disk_usage_and_check_gates_over_budget_without_pruning() {
        let home = Home::checkable("status-disk-budget");
        home.telar().args(["host", "--once"]).assert().success();
        let text = run_stdout(home.telar().arg("status"));
        assert!(
            text.contains("  disk  ") && text.contains("/ 50.0 GiB"),
            "{text}"
        );
        assert!(
            !text.to_lowercase().contains("cargo") && !text.to_lowercase().contains("git"),
            "{text}"
        );

        symlink(Path::new("/"), home.state_dir().join("loop")).unwrap();
        let before = real_files_under(&home.root);
        let default_doc = status_json(&home);
        assert_status_matches_v2_schema(&default_doc);
        let disk = &default_doc["instances"][0]["disk"];
        let share = json_u64(&disk["shareBytes"]);
        let state = json_u64(&disk["stateBytes"]);
        let total = json_u64(&disk["totalBytes"]);
        assert_eq!(total, share.saturating_add(state));
        assert!(total > 0 && total < 10_000_000, "{disk}");
        assert_eq!(json_u64(&disk["budgetBytes"]), 53_687_091_200);
        assert_eq!(disk["overBudget"], serde_json::json!(false));
        assert_eq!(real_files_under(&home.root), before);

        assert_disk_budget_under_and_over(&home);
    }

    #[test]
    fn invalid_disk_budget_is_refused_by_check_and_host_while_status_reads_persisted_budget() {
        let home = setup_your_turn_home(
            "status-disk-invalid",
            r#"{ kind: "open", protocol: "approval", data: { project: "alpha" } }"#,
        );
        let cfg_path = home.config.join("telar.config.ts");
        let original = fs::read_to_string(&cfg_path).unwrap();
        for bad in ["0", "-1", "1.5"] {
            let broken = original.replace(
                "name: \"homekit\",",
                &format!("name: \"homekit\", diskBudgetBytes: {bad},"),
            );
            fs::write(&cfg_path, broken).unwrap();
            for args in [&["check"][..], &["host", "--once"][..]] {
                let out = home
                    .telar()
                    .args(args)
                    .assert()
                    .code(1)
                    .get_output()
                    .clone();
                let combined = format!(
                    "{}{}",
                    String::from_utf8(out.stdout).unwrap(),
                    String::from_utf8(out.stderr).unwrap()
                );
                assert!(
                    combined.contains("diskBudgetBytes") && combined.contains("INVALID_CONFIG"),
                    "{args:?} with {bad}: {combined}"
                );
            }
            for args in [&[][..], &["status"][..]] {
                let text = run_stdout(home.telar().args(args));
                assert_eq!(
                    your_turn_section_lines(&text),
                    vec!["  Approve alpha for release?  https://chat.example/t/alpha"],
                    "{args:?} with {bad}: {text}"
                );
            }
        }
    }

    #[test]
    fn registered_status_check_never_evaluates_js_even_on_top_level_throw() {
        let home = setup_your_turn_home(
            "status-disk-no-js-throw",
            r#"{ kind: "open", protocol: "approval", data: { project: "alpha" } }"#,
        );
        let cfg_path = home.config.join("telar.config.ts");
        let original = fs::read_to_string(&cfg_path).unwrap();
        let marker = "MARKER_DISK_STATUS_MUST_NOT_EVAL_JS";
        fs::write(
            &cfg_path,
            format!("{original}\nthrow new Error({marker:?});\n"),
        )
        .unwrap();
        let chk = home
            .telar()
            .args(["status", "--check", "--json"])
            .assert()
            .code(0);
        let stdout = String::from_utf8(chk.get_output().stdout.clone()).unwrap();
        let stderr = String::from_utf8(chk.get_output().stderr.clone()).unwrap();
        assert!(
            !stdout.contains(marker) && !stderr.contains(marker),
            "{stdout}{stderr}"
        );
        let doc: Value = serde_json::from_str(&stdout).unwrap();
        assert_status_matches_v2_schema(&doc);
        assert_eq!(
            json_u64(&doc["instances"][0]["disk"]["budgetBytes"]),
            53_687_091_200
        );
    }

    fn assert_disk_check_unverified(inst: &Value) {
        assert!(inst.get("disk").is_none(), "{inst}");
        let disk_chk = inst["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "disk")
            .unwrap();
        assert_eq!(disk_chk["ok"], false, "{disk_chk}");
        assert!(
            disk_chk["detail"]
                .as_str()
                .unwrap()
                .contains("disk budget unverified:"),
            "{disk_chk}"
        );
    }

    #[test]
    fn missing_host_meta_disk_budget_reports_unverified_without_default_fallback() {
        let home = Home::checkable("status-disk-unverified-meta");
        set_disk_budget(&home, "1");
        home.telar().args(["host", "--once"]).assert().success();
        let over = home
            .telar()
            .current_dir(&home.root)
            .args(["-i", "fixture", "status", "--check", "--json"])
            .assert()
            .code(1);
        let over_doc: Value = serde_json::from_slice(&over.get_output().stdout).unwrap();
        assert_eq!(over_doc["instances"][0]["disk"]["overBudget"], true);

        let mod_path = home.config.join("installation.mjs");
        let original = fs::read_to_string(&mod_path).unwrap();
        fs::write(
            &mod_path,
            format!("{original}\nthrow new Error(\"MUTATED_MOD\");\n"),
        )
        .unwrap();
        let persisted = home
            .telar()
            .current_dir(&home.root)
            .args(["-i", "fixture", "status", "--check", "--json"])
            .assert()
            .code(1);
        let persisted_stdout = String::from_utf8(persisted.get_output().stdout.clone()).unwrap();
        assert!(
            !persisted_stdout.contains("MUTATED_MOD"),
            "{persisted_stdout}"
        );
        let persisted_doc: Value = serde_json::from_str(&persisted_stdout).unwrap();
        assert_eq!(persisted_doc["instances"][0]["disk"]["overBudget"], true);

        let host_meta_path = home.root.join("xdg-config/telar/fixture/host.json");
        let mut meta: Value =
            serde_json::from_str(&fs::read_to_string(&host_meta_path).unwrap()).unwrap();
        meta.as_object_mut().unwrap().remove("diskBudgetBytes");
        fs::write(
            &host_meta_path,
            format!("{}\n", serde_json::to_string_pretty(&meta).unwrap()),
        )
        .unwrap();

        let unverified = home
            .telar()
            .current_dir(&home.root)
            .args(["-i", "fixture", "status", "--check", "--json"])
            .assert()
            .code(1);
        let unverified_doc: Value =
            serde_json::from_slice(&unverified.get_output().stdout).unwrap();
        assert_status_matches_v2_schema(&unverified_doc);
        assert_disk_check_unverified(&unverified_doc["instances"][0]);
    }

    #[test]
    fn status_all_invalid_disk_budget_in_host_meta_reports_invalid_registration() {
        let home = Home::checkable("status-disk-all-invalid");
        home.telar().args(["host", "--once"]).assert().success();
        let host_meta_path = home.root.join("xdg-config/telar/fixture/host.json");
        let mut meta: Value =
            serde_json::from_str(&fs::read_to_string(&host_meta_path).unwrap()).unwrap();
        meta["diskBudgetBytes"] = serde_json::json!(0);
        fs::write(
            &host_meta_path,
            format!("{}\n", serde_json::to_string_pretty(&meta).unwrap()),
        )
        .unwrap();
        let all = home
            .telar()
            .current_dir(&home.root)
            .args(["status", "--all", "--check", "--json"])
            .assert()
            .code(1);
        let all_doc: Value = serde_json::from_slice(&all.get_output().stdout).unwrap();
        assert_status_matches_v2_schema(&all_doc);
        let inst = &all_doc["instances"][0];
        assert_eq!(inst["error"]["code"], "INVALID_REGISTRATION", "{inst}");
        assert!(inst.get("disk").is_none(), "{inst}");
    }
    const YOUR_TURN_INSTALLATION_TS: &str = r#"import { ack, answer, contract, defineClass, defineInstallation, defineRunner, fields, guide, installation, message, protocol, role, step, t, type StandardSchema } from "telar/spec";
const owner = role("owner", { view: "all" });
const bot = role("bot", { view: "all" });
const ops = defineClass("ops", { authorized: [owner, bot] });
const reply = contract("reply", { ok: t.boolean() });
const promptMsg = message("prompt", {
  payload: contract("prompt-p", { text: t.string({ nonEmpty: true }) }),
  template: (p) => guide`${p.text}`,
  ack: ack.none(),
});
const opts: StandardSchema<{}> = { "~standard": { version: 1, vendor: "home", validate: () => ({ value: {} }) } };
const stub = defineRunner({
  id: "homekit/runner/stub/1",
  options: opts,
  wake: ({ seat }) => ({
    ref: "thread-" + seat.seat,
    state: "working",
    holder: { runner: "stub", thread: "thread-" + seat.seat, url: "https://chat.example/holder/" + seat.seat },
  }),
  poll: ({ ref }) => ({ ref, state: "working" }),
  end: () => {},
});
const approval = protocol("approval", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: fields({ project: t.string({ nonEmpty: true }) }),
  display: {
    title: (d) => guide`Ship ${d.project}`,
    prompt: (d) => guide`Approve ${d.project} for release?`,
    link: (d) => guide`https://chat.example/t/${d.project}`,
  },
  steps: [step("decide", { from: "open", to: "done", needs: [answer(owner, reply)] })],
});
const fallback = protocol("fallback", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: fields({
    title: t.string({ nonEmpty: true }),
    url: t.optional(t.string({ nonEmpty: true })),
  }),
  display: { title: (d) => guide`${d.title}` },
  steps: [step("decide", { from: "open", to: "done", needs: [answer(owner, reply)] })],
});
const invalidLink = protocol("invalid-link", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: fields({
    title: t.string({ nonEmpty: true }),
    badLink: t.string({ nonEmpty: true }),
    url: t.string({ nonEmpty: true }),
  }),
  display: {
    title: (d) => guide`${d.title}`,
    prompt: (d) => guide`Approve ${d.title}?`,
    link: (d) => guide`${d.badLink}`,
  },
  steps: [step("decide", { from: "open", to: "done", needs: [answer(owner, reply)] })],
});
const mixed = protocol("mixed", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: fields({
    title: t.string({ nonEmpty: true }),
    url: t.string({ nonEmpty: true }),
  }),
  display: { title: (d) => guide`${d.title}` },
  steps: [
    step("owner-decide", { from: "open", to: "done", needs: [answer(owner, reply)] }),
    step("bot-decide", { from: "open", to: "done", needs: [answer(bot, reply)] }),
  ],
});
export const homekit = defineInstallation({
  name: "homekit",
  runners: [stub],
  spec: ({ name }) => installation({
    name,
    roles: [owner, bot],
    classes: [ops],
    root: approval,
    protocols: [approval, fallback, invalidLink, mixed],
    messages: [promptMsg],
    roster: { seating: {}, caps: {}, grants: {} },
  }),
});
export const { declare, call } = homekit;
"#;

    fn setup_your_turn_home(tag: &str, cases_ts: &str) -> Home {
        let home = Home::new(tag, "homekit");
        fs::write(
            home.config.join("installation.ts"),
            YOUR_TURN_INSTALLATION_TS,
        )
        .unwrap();
        home.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        let cfg = format!(
            "import {{ homekit as installation }} from \"./installation.ts\";\nexport default installation.config({{ name: \"homekit\", seating: {{ runner: \"homekit/runner/stub/1\", roles: {{ owner: {{ manual: true }} }} }}, initialCases: [{cases_ts}] }} as never);\n"
        );
        fs::write(home.config.join("telar.config.ts"), cfg).unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        home
    }

    fn your_turn_section_lines(text: &str) -> Vec<&str> {
        text.lines()
            .skip_while(|line| *line != "your turn")
            .skip(1)
            .take_while(|line| !line.starts_with(|c: char| c.is_ascii_lowercase()))
            .filter(|line| !line.trim().is_empty())
            .collect()
    }

    #[test]
    fn home_renders_your_turn_as_one_plain_line_and_matches_status_json() {
        let home = setup_your_turn_home(
            "your-turn-one-line",
            r#"{ kind: "open", protocol: "approval", data: { project: "alpha" } }"#,
        );
        let text = run_stdout(&mut home.telar());
        let lines = your_turn_section_lines(&text);
        assert_eq!(
            lines,
            vec!["  Approve alpha for release?  https://chat.example/t/alpha"],
            "{text}"
        );
        for leak in ["c-000001", "s-0", "f-0", "owner", "open", "reply", "decide"] {
            assert!(
                !lines[0].contains(leak),
                "leaked {leak:?} in {:?}",
                lines[0]
            );
        }
        let doc = status_json(&home);
        assert_eq!(
            doc["yourTurn"][0]["question"],
            serde_json::json!("Approve alpha for release?")
        );
        assert_eq!(
            doc["yourTurn"][0]["link"],
            serde_json::json!("https://chat.example/t/alpha")
        );

        let away = home.root.join("installation.ts.away");
        fs::rename(home.config.join("installation.ts"), &away).unwrap();
        let before = files_under(&home.root);
        let no_js = run_stdout(home.telar().arg("status"));
        assert_eq!(your_turn_section_lines(&no_js), lines);
        assert_eq!(files_under(&home.root), before);
    }

    #[test]
    fn your_turn_falls_back_to_unread_message_and_data_url_ref() {
        let home = setup_your_turn_home(
            "your-turn-fallbacks",
            r#"{ kind: "open", protocol: "fallback", data: { title: "Fallback title", url: "https://chat.example/t/fallback" } }"#,
        );
        let initial = status_json(&home);
        assert_eq!(
            initial["yourTurn"][0]["question"],
            serde_json::json!("Fallback title")
        );
        assert_eq!(
            initial["yourTurn"][0]["link"],
            serde_json::json!("https://chat.example/t/fallback")
        );

        fs::write(
            home.config.join("msg.json"),
            r#"{"to":"owner","kind":"prompt","payload":{"text":"Ship hotfix tonight?\nSecond line detail"}}"#,
        )
        .unwrap();
        home.telar()
            .args(["send", "c-000001", "msg.json", "--as", "owner"])
            .assert()
            .success();
        let after_msg = status_json(&home);
        assert_eq!(
            after_msg["yourTurn"][0]["question"],
            serde_json::json!("Ship hotfix tonight?")
        );
        let text = run_stdout(home.telar().arg("status"));
        assert_eq!(
            your_turn_section_lines(&text),
            vec!["  Ship hotfix tonight?  https://chat.example/t/fallback"],
            "{text}"
        );
    }

    #[test]
    fn moved_config_dir_refuses_without_evaluating_js_while_explicit_instance_works() {
        let home = setup_your_turn_home(
            "your-turn-moved-dir",
            r#"{ kind: "open", protocol: "approval", data: { project: "alpha" } }"#,
        );
        let moved = home.root.join("moved-team");
        fs::rename(&home.config, &moved).unwrap();
        let marker = "MARKER_STATUS_MUST_NOT_EVAL_JS";
        let poisoned = format!("throw new Error({marker:?});\n");
        fs::write(moved.join("telar.config.ts"), poisoned).unwrap();

        for args in [&[][..], &["status"][..]] {
            let mut cmd = home.telar();
            cmd.current_dir(&moved);
            let out = cmd.args(args).assert().code(1).get_output().clone();
            let stdout = String::from_utf8(out.stdout).unwrap();
            let stderr = String::from_utf8(out.stderr).unwrap();
            assert!(
                !stdout.contains(marker) && !stderr.contains(marker),
                "{stdout}{stderr}"
            );
            assert_eq!(parse_refusal(stdout.as_bytes())["code"], "NO_INSTANCE");
        }

        let mut explicit = home.telar();
        explicit.current_dir(&moved);
        let ok = run_stdout(explicit.args(["-i", "homekit", "status"]));
        assert_eq!(
            your_turn_section_lines(&ok),
            vec!["  Approve alpha for release?  https://chat.example/t/alpha"],
            "{ok}"
        );
    }

    #[test]
    fn invalid_display_link_falls_back_and_bot_holder_never_overrides_user_link() {
        let home = setup_your_turn_home(
            "your-turn-link-guard",
            concat!(
                r#"{ kind: "open", protocol: "invalid-link", data: { title: "Bad link case", badLink: "https:///", url: "https://chat.example/t/valid-fallback" } }, "#,
                r#"{ kind: "open", protocol: "invalid-link", data: { title: "Bad IPv4 case", badLink: "https://256.256.256.256/alpha", url: "https://chat.example/t/valid-fallback" } }, "#,
                r#"{ kind: "open", protocol: "mixed", data: { title: "Mixed step case", url: "https://chat.example/t/user-room" } }"#,
            ),
        );
        let text = run_stdout(&mut home.telar());
        let lines = your_turn_section_lines(&text);
        assert_eq!(
            lines,
            vec![
                "  Approve Bad link case?  https://chat.example/t/valid-fallback",
                "  Approve Bad IPv4 case?  https://chat.example/t/valid-fallback",
                "  Mixed step case  https://chat.example/t/user-room",
            ],
            "{text}"
        );
        for line in &lines {
            assert!(!line.contains("https:///"), "{line}");
            assert!(!line.contains("256.256.256.256"), "{line}");
            assert!(!line.contains("/holder/"), "{line}");
            assert!(!line.contains("s-0"), "{line}");
        }
        let doc = status_json(&home);
        let urls: Vec<&str> = doc["yourTurn"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["link"].as_str().unwrap())
            .collect();
        assert_eq!(
            urls,
            vec![
                "https://chat.example/t/valid-fallback",
                "https://chat.example/t/valid-fallback",
                "https://chat.example/t/user-room",
            ]
        );
    }

    #[test]
    fn status_reads_empty_orphaned_wal_without_creating_shm() {
        let home = setup_your_turn_home(
            "your-turn-orphan-empty-wal",
            r#"{ kind: "open", protocol: "fallback", data: { title: "Before WAL", url: "https://chat.example/t/wal" } }"#,
        );
        let wal = home.root.join("xdg-data/telar/homekit/trail.sqlite-wal");
        let shm = home.root.join("xdg-data/telar/homekit/trail.sqlite-shm");
        assert!(!wal.exists() && !shm.exists());

        fs::write(&wal, b"").unwrap();
        let before = real_files_under(&home.root);
        let text = run_stdout(home.telar().arg("status"));
        assert_eq!(
            your_turn_section_lines(&text),
            vec!["  Before WAL  https://chat.example/t/wal"],
            "{text}"
        );
        assert!(!shm.exists());
        assert_eq!(real_files_under(&home.root), before);
    }

    #[test]
    fn status_reads_committed_orphaned_wal_without_creating_shm() {
        let home = setup_your_turn_home(
            "your-turn-orphan-committed-wal",
            r#"{ kind: "open", protocol: "fallback", data: { title: "Before WAL", url: "https://chat.example/t/wal" } }"#,
        );
        let trail = home.root.join("xdg-data/telar/homekit/trail.sqlite");
        let wal = home.root.join("xdg-data/telar/homekit/trail.sqlite-wal");
        let shm = home.root.join("xdg-data/telar/homekit/trail.sqlite-shm");

        let holder = rusqlite::Connection::open_with_flags(
            &trail,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        holder
            .execute_batch("BEGIN; SELECT 1 FROM sqlite_master LIMIT 1;")
            .unwrap();
        fs::write(
            home.config.join("wal-msg.json"),
            r#"{"to":"owner","kind":"prompt","payload":{"text":"Committed in WAL only?"}}"#,
        )
        .unwrap();
        home.telar()
            .args(["send", "c-000001", "wal-msg.json", "--as", "owner"])
            .assert()
            .success();
        let db_bytes = fs::read(&trail).unwrap();
        let wal_bytes = fs::read(&wal).unwrap();
        assert_ne!(wal_bytes.len(), 0, "expected uncheckpointed WAL frames");
        drop(holder);

        let checkpoint = home
            .root
            .join("xdg-state/telar/homekit/engine-checkpoint.json");
        drop(fs::remove_file(&checkpoint));
        drop(fs::remove_file(&shm));
        fs::write(&trail, &db_bytes).unwrap();
        fs::write(&wal, &wal_bytes).unwrap();
        assert!(!shm.exists());

        let before = real_files_under(&home.root);
        let text = run_stdout(home.telar().arg("status"));
        assert_eq!(
            your_turn_section_lines(&text),
            vec!["  Committed in WAL only?  https://chat.example/t/wal"],
            "{text}"
        );
        let json_doc = status_json(&home);
        assert_eq!(
            json_doc["yourTurn"][0]["question"],
            serde_json::json!("Committed in WAL only?")
        );
        assert!(!shm.exists());
        assert_eq!(real_files_under(&home.root), before);
    }
}
