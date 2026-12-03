#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs::{self, File, OpenOptions};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command as StdCommand, Stdio};
    use std::time::Duration;
    use telar_scratch::{Scratch, scratch, wait_until};

    struct Fleet {
        root: Scratch,
        xdg_config: PathBuf,
        xdg_data: PathBuf,
        xdg_state: PathBuf,
        outside: PathBuf,
    }

    impl Fleet {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let xdg_config = root.join("xdg-config");
            let xdg_data = root.join("xdg-data");
            let xdg_state = root.join("xdg-state");
            let outside = root.join("outside");
            fs::create_dir_all(&outside).unwrap();
            Self {
                root,
                xdg_config,
                xdg_data,
                xdg_state,
                outside,
            }
        }

        fn telar(&self, cwd: &Path) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(cwd)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_DATA_HOME", &self.xdg_data)
                .env("XDG_STATE_HOME", &self.xdg_state);
            cmd
        }

        fn run_ok(&self, args: &[&str]) -> String {
            let out = self.telar(&self.outside).args(args).assert().success();
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
        }

        fn run_json(&self, args: &[&str]) -> Value {
            serde_json::from_str(&self.run_ok(args)).unwrap()
        }

        fn telar_seat(&self, seat: &str) -> Command {
            let mut cmd = self.telar(&self.outside);
            cmd.env("TELAR_SEAT", seat);
            cmd
        }

        fn spawn_host_all(&self) -> ChildGuard {
            #[expect(
                clippy::disallowed_methods,
                reason = "spawns the compiled telar host --all binary in an integration test"
            )]
            let child = StdCommand::new(env!("CARGO_BIN_EXE_telar"))
                .args(["host", "--all"])
                .current_dir(&self.outside)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_DATA_HOME", &self.xdg_data)
                .env("XDG_STATE_HOME", &self.xdg_state)
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            ChildGuard(child)
        }

        fn add_instance(&self, name: &str, module: &str, config_body: Option<&str>) -> PathBuf {
            let dir = self.root.join(format!("team-{name}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("installation.ts"), module).unwrap();
            self.telar(&dir)
                .args(["init", "./installation.ts"])
                .assert()
                .success();
            if let Some(body) = config_body {
                fs::write(dir.join("telar.config.ts"), body).unwrap();
                self.telar(&dir).arg("check").assert().success();
            }
            dir
        }

        fn add_manual(&self, name: &str, queries: QuerySet) -> PathBuf {
            let open = r#"{ kind: "open", protocol: "task", data: {} }"#;
            let cfg = manual_config(name, open);
            self.add_instance(name, &multi_role_module(name, queries), Some(&cfg))
        }

        fn add_runner(&self, name: &str, queries: QuerySet) -> PathBuf {
            let cfg = runner_config(name);
            self.add_instance(name, &multi_role_module(name, queries), Some(&cfg))
        }

        fn host_json(&self, name: &str) -> Value {
            let path = self.xdg_config.join("telar").join(name).join("host.json");
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
        }

        fn state_dir(&self, name: &str) -> PathBuf {
            self.xdg_state.join("telar").join(name)
        }

        fn trail_path(&self, name: &str) -> PathBuf {
            self.xdg_data.join("telar").join(name).join("trail.sqlite")
        }

        fn status_all(&self) -> Value {
            self.run_json(&["status", "--all"])
        }
    }

    struct ChildGuard(Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            drop(self.0.kill());
            drop(self.0.wait());
        }
    }

    fn refusal_code(cmd: &mut Command) -> String {
        let out = cmd.assert().failure().get_output().clone();
        let val: Value = serde_json::from_slice(&out.stderr).unwrap_or_else(|e| {
            panic!(
                "stderr not JSON: {e}: {}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        val["code"].as_str().unwrap().to_owned()
    }

    fn json_stdout(cmd: &mut Command) -> Value {
        let out = cmd.assert().success().get_output().stdout.clone();
        serde_json::from_slice(&out).unwrap()
    }

    fn hold_lock(path: &Path) -> File {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .unwrap();
        file.try_lock().unwrap();
        file
    }

    #[derive(Clone, Copy)]
    enum QuerySet {
        StandardOnly,
        WithCustom,
    }

    const MULTI_ROLE_TEMPLATE: &str = r#"import { answer, contract, defineClass, defineInstallation, defineQuery, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
import { cases } from "telar/std";

const anyRow: StandardSchema<Record<string, unknown>> = { "~standard": { version: 1, vendor: "test", validate: (value) => ({ value: (value ?? {}) as Record<string, unknown> }) } };
const doneContract = contract("done", { note: t.string({ nonEmpty: true }) });
const operator = role("operator", { view: "all" });
const lead = role("lead", { view: "lineage" });
const reviewer = role("reviewer", { view: "blind" });
const ops = defineClass("ops", { authorized: [operator] });

const task = protocol("task", {
  data: fields({}),
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("finish-op", { from: "open", to: "done", needs: [answer(operator, doneContract)], then: [] }),
    step("finish-lead", { from: "open", to: "done", needs: [answer(lead, doneContract)], then: [] }),
    step("finish-rev", { from: "open", to: "done", needs: [answer(reviewer, doneContract)], then: [] }),
  ],
});

const holderRunner = defineRunner({
  id: "__NAME__/runner/holder/1",
  options: anyRow,
  wake: () => ({ ref: "thread-__NAME__", state: "working", holder: { runner: "holder", thread: "thread-__NAME__" } }),
  poll: ({ ref }) => ({ ref, state: "working" }),
  end: () => {},
});

interface InstCfg {
  readonly name: string;
  readonly pollIntervalMs?: number;
  readonly initialCases?: readonly unknown[];
}

const inst = defineInstallation({
  name: "__NAME__",
  spec: (cfg: InstCfg) => installation({
    name: cfg.name,
    roles: [operator, lead, reviewer],
    classes: [ops],
    root: task,
    protocols: [task],
    roster: { bindings: { operator: { by: "all" }, lead: { by: "case" }, reviewer: { by: "case" } }, seating: {}, caps: {}, grants: {} },
  }),
  queries: [cases__EXTRA_QUERY__],
  runners: [holderRunner],
});

export { inst as "__NAME__" };
export const declare = inst.declare;
export const call = inst.call;
"#;

    fn multi_role_module(name: &str, queries: QuerySet) -> String {
        let extra = match queries {
            QuerySet::StandardOnly => "",
            QuerySet::WithCustom => {
                r#", defineQuery({ name: "custom-q", sql: "SELECT COUNT(*) AS n FROM cases", row: anyRow })"#
            }
        };
        MULTI_ROLE_TEMPLATE
            .replace("__NAME__", name)
            .replace("__EXTRA_QUERY__", extra)
    }

    fn manual_config(name: &str, open_case: &str) -> String {
        format!(
            r#"import {{ "{name}" as installation }} from "./installation.ts";
export default installation.config({{
  name: "{name}", pollIntervalMs: 50, initialCases: [{open_case}],
  seating: {{ roles: {{ operator: {{ manual: true }}, lead: {{ manual: true }}, reviewer: {{ manual: true }} }} }},
}} as never);
"#
        )
    }

    fn runner_config(name: &str) -> String {
        format!(
            r#"import {{ "{name}" as installation }} from "./installation.ts";
export default installation.config({{
  name: "{name}", pollIntervalMs: 50, initialCases: [{{ kind: "open", protocol: "task", data: {{}} }}],
  seating: {{ runner: "{name}/runner/holder/1" }},
}} as never);
"#
        )
    }

    fn status_entry(st: &Value, name: &str) -> Value {
        st["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["instance"] == name)
            .unwrap()
            .clone()
    }

    fn instance_host_status(fleet: &Fleet, name: &str) -> Option<String> {
        let st = fleet.status_all();
        st["instances"]
            .as_array()?
            .iter()
            .find(|i| i["instance"] == name)
            .and_then(|i| i["hostStatus"].as_str())
            .map(ToOwned::to_owned)
    }

    fn lock_is_free(path: &Path) -> bool {
        let Ok(file) = OpenOptions::new().write(true).open(path) else {
            return false;
        };
        if file.try_lock().is_ok() {
            drop(file.unlock());
            true
        } else {
            false
        }
    }

    fn seat_id_for_role(status: &Value, role: &str) -> String {
        status["seats"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["role"] == role)
            .unwrap()["seat"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn assert_cross_instance_refused(fleet: &Fleet, seat: &str) {
        let cases: &[&[&str]] = &[
            &["status", "--all"],
            &["query", "--all", "cases"],
            &["-i", "spoke", "status"],
            &["-i", "spoke", "query", "cases"],
            &["pause", "spoke"],
            &["resume", "spoke"],
            &["host", "--all", "--once"],
        ];
        for args in cases {
            assert_eq!(
                refusal_code(fleet.telar_seat(seat).args(*args)),
                "SEAT_VIEW_REFUSED",
                "seat {seat} must be refused on {args:?}"
            );
        }
    }

    #[test]
    fn init_and_check_auto_register_and_pause_resume_preserves_config_dir() {
        let fleet = Fleet::new("mi-register-pause");
        let mod_src = multi_role_module("alpha", QuerySet::StandardOnly);
        let dir = fleet.add_instance("alpha", &mod_src, None);
        let canonical = dir.canonicalize().unwrap();

        let initial = fleet.host_json("alpha");
        assert_eq!(initial["configDir"], json!(canonical));
        assert!(initial.get("paused").is_none());

        assert_eq!(fleet.run_ok(&["pause", "alpha"]), "PAUSED alpha\n");
        let paused = fleet.host_json("alpha");
        assert_eq!(paused["paused"], json!(true));
        assert_eq!(paused["configDir"], json!(canonical));

        fleet.telar(&dir).arg("check").assert().success();
        assert_eq!(fleet.host_json("alpha")["paused"], json!(true));
        fleet
            .telar(&dir)
            .args(["host", "--once"])
            .assert()
            .success();
        assert_eq!(fleet.host_json("alpha")["paused"], json!(true));

        assert_eq!(fleet.run_ok(&["resume", "alpha"]), "RESUMED alpha\n");
        let resumed = fleet.host_json("alpha");
        assert!(resumed.get("paused").is_none());
        assert_eq!(resumed["configDir"], json!(canonical));
        assert_eq!(
            refusal_code(fleet.telar(&fleet.outside).args(["pause", "nobody"])),
            "UNKNOWN_INSTANCE"
        );
    }

    #[test]
    fn instance_flag_targets_registered_instance_without_mutating_context_json() {
        let fleet = Fleet::new("mi-instance-flag");
        fleet.add_manual("alpha", QuerySet::StandardOnly);
        fleet.add_manual("beta", QuerySet::StandardOnly);
        fleet.run_ok(&["use", "alpha"]);
        let ctx_file = fleet.xdg_config.join("telar/context.json");
        let ctx_before = fs::read_to_string(&ctx_file).unwrap();

        let ctx = fleet.run_json(&["-i", "beta", "context"]);
        assert_eq!(
            (&ctx["instance"], &ctx["rule"]),
            (&json!("beta"), &json!("explicit"))
        );
        fleet.run_ok(&["-i", "beta", "check"]);
        fleet.run_ok(&["-i", "beta", "update"]);
        fleet.run_ok(&["--instance", "beta", "host", "--once"]);
        assert_eq!(fleet.run_json(&["-i", "beta", "status"])["view"], "host");
        let qr = fleet.run_json(&["--instance=beta", "query", "cases"]);
        assert_eq!(qr["rows"].as_array().unwrap().len(), 1);
        fleet.run_ok(&["-i", "beta", "replay"]);
        assert_eq!(fleet.run_ok(&["-i", "beta", "pause"]), "PAUSED beta\n");
        assert_eq!(fleet.run_ok(&["-i", "beta", "resume"]), "RESUMED beta\n");

        assert_eq!(fs::read_to_string(&ctx_file).unwrap(), ctx_before);
        for bad in [
            &["-i", "beta", "status", "--all"][..],
            &["-i", "beta", "query", "--all", "cases"][..],
            &["-i", "beta", "host", "--all", "--once"][..],
        ] {
            fleet.telar(&fleet.outside).args(bad).assert().failure();
        }
    }

    fn assert_all_view_foreign_verbs_refused(fleet: &Fleet, seat: &str) {
        let denied_cases: &[&[&str]] = &[
            &["host", "--all", "--once"],
            &["-i", "spoke", "update"],
            &["-i", "spoke", "check"],
            &["-i", "spoke", "replay"],
            &["-i", "spoke", "test"],
            &["-i", "spoke", "explore", "--depth", "1"],
            &["-i", "spoke", "host", "--once"],
            &["-i", "spoke", "context"],
            &["use", "spoke"],
            &["-i", "spoke", "show"],
            &["-i", "spoke", "read", "f-000001"],
            &["-i", "spoke", "answer", "c-000001"],
            &["show", "--seat", "spoke/s-000001"],
            &["read", "f-000001", "--seat", "spoke/s-000001"],
            &["answer", "c-000001", "--seat", "spoke/s-000001"],
        ];
        for denied in denied_cases {
            assert_eq!(
                refusal_code(fleet.telar_seat(seat).args(*denied)),
                "SEAT_VIEW_REFUSED",
                "all-view seat must be refused on {denied:?}"
            );
        }
    }

    #[test]
    fn cross_instance_seat_guard_allows_all_view_and_refuses_blind_and_lineage() {
        let fleet = Fleet::new("mi-seat-guard");
        fleet.add_manual("hub", QuerySet::StandardOnly);
        fleet.add_runner("spoke", QuerySet::StandardOnly);
        fleet.run_ok(&["host", "--all", "--once"]);

        let hub_status = fleet.run_json(&["-i", "hub", "status"]);
        let op_seat = format!("hub/{}", seat_id_for_role(&hub_status, "operator"));
        let lead_seat = format!("hub/{}", seat_id_for_role(&hub_status, "lead"));
        let rev_seat = format!("hub/{}", seat_id_for_role(&hub_status, "reviewer"));

        let all_st = json_stdout(fleet.telar_seat(&op_seat).args(["status", "--all"]));
        assert_eq!(
            status_entry(&all_st, "spoke")["seats"][0]["holder"]["thread"],
            "thread-spoke"
        );
        let all_q = json_stdout(fleet.telar_seat(&op_seat).args(["query", "--all", "cases"]));
        assert_eq!(all_q["rows"].as_array().unwrap().len(), 2);
        for ok in [
            &["-i", "spoke", "status"][..],
            &["-i", "spoke", "query", "cases"][..],
            &["pause", "spoke"][..],
            &["resume", "spoke"][..],
        ] {
            fleet.telar_seat(&op_seat).args(ok).assert().success();
        }
        assert_all_view_foreign_verbs_refused(&fleet, &op_seat);
        let lead_only = seat_id_for_role(&hub_status, "lead");
        assert_eq!(
            refusal_code(
                fleet
                    .telar_seat(&op_seat)
                    .args(["show", "--seat", &lead_seat])
            ),
            "SEAT_VIEW_REFUSED"
        );
        assert_eq!(
            refusal_code(
                fleet
                    .telar_seat(&op_seat)
                    .args(["show", "--seat", &lead_only])
            ),
            "SEAT_VIEW_REFUSED"
        );
        assert_cross_instance_refused(&fleet, &lead_seat);
        assert_cross_instance_refused(&fleet, &rev_seat);
        assert_cross_instance_refused(&fleet, "hub/s-999999");
    }

    #[test]
    fn status_all_is_read_only_and_query_all_reports_rows_and_skipped() {
        let fleet = Fleet::new("mi-status-query-all");
        fleet.add_runner("alpha", QuerySet::WithCustom);
        fleet.add_manual("beta", QuerySet::StandardOnly);
        let gamma_mod = multi_role_module("gamma", QuerySet::StandardOnly);
        fleet.add_instance("gamma", &gamma_mod, None);

        fleet.run_ok(&["-i", "alpha", "host", "--once"]);
        fleet.run_ok(&["-i", "beta", "host", "--once"]);
        fleet.run_ok(&["pause", "gamma"]);
        let lock = hold_lock(&fleet.state_dir("alpha").join("host.lock"));

        let st = fleet.run_json(&["status", "--all", "--json"]);
        let instances = st["instances"].as_array().unwrap();
        assert_eq!(instances.len(), 3);
        assert_eq!(instances[0]["hostStatus"], "running");
        assert_eq!(instances[0]["seats"][0]["holder"]["thread"], "thread-alpha");
        assert_eq!(instances[1]["hostStatus"], "stopped");
        assert_eq!(instances[2]["hostStatus"], "paused");
        assert!(!fleet.state_dir("gamma").join("host.lock").exists());
        assert!(!fleet.trail_path("gamma").exists());
        lock.unlock().unwrap();

        let q_cases = fleet.run_json(&["query", "--all", "cases", "--json"]);
        assert_eq!(q_cases["rows"].as_array().unwrap().len(), 2);
        assert_eq!(q_cases["rows"][0]["instance"], "alpha");
        assert_eq!(q_cases["rows"][1]["instance"], "beta");
        assert_eq!(
            q_cases["skipped"],
            json!([{"instance": "gamma", "reason": "NO_TRAIL"}])
        );

        let q_custom = fleet.run_json(&["query", "--all", "custom-q"]);
        assert_eq!(q_custom["rows"].as_array().unwrap().len(), 1);
        assert_eq!(q_custom["rows"][0]["instance"], "alpha");
        assert_eq!(
            q_custom["skipped"],
            json!([
                {"instance": "beta", "reason": "UNKNOWN_QUERY"},
                {"instance": "gamma", "reason": "NO_TRAIL"},
            ])
        );
    }

    #[test]
    fn host_all_once_handles_pause_lock_cooperation_and_fault_isolation() {
        let fleet = Fleet::new("mi-host-all-once");
        for name in ["alpha", "beta", "gamma"] {
            fleet.add_manual(name, QuerySet::StandardOnly);
        }
        let broken_dir = fleet.add_manual("broken", QuerySet::StandardOnly);
        let good_cfg = fs::read_to_string(broken_dir.join("telar.config.ts")).unwrap();

        fleet.run_ok(&["pause", "beta"]);
        let gamma_lock = hold_lock(&fleet.state_dir("gamma").join("host.lock"));
        fs::write(broken_dir.join("telar.config.ts"), "export default bad(;\n").unwrap();
        fleet.run_ok(&["host", "--all", "--once"]);

        assert!(fleet.trail_path("alpha").is_file());
        assert!(
            !fleet.trail_path("beta").exists()
                && !fleet.state_dir("beta").join("host.lock").exists()
        );
        assert!(
            !fleet.trail_path("gamma").exists()
                && !fleet.state_dir("gamma").join("last-error.json").exists()
        );
        assert!(fleet.state_dir("broken").join("last-error.json").is_file());
        assert!(fleet.state_dir("broken").join("host.log").is_file());

        let st = fleet.status_all();
        assert_eq!(status_entry(&st, "alpha")["hostStatus"], "stopped");
        assert_eq!(status_entry(&st, "beta")["hostStatus"], "paused");
        assert_eq!(status_entry(&st, "gamma")["hostStatus"], "running");
        assert_eq!(status_entry(&st, "broken")["hostStatus"], "error");
        assert!(status_entry(&st, "broken").get("lastError").is_some());
        gamma_lock.unlock().unwrap();

        fs::write(broken_dir.join("telar.config.ts"), good_cfg).unwrap();
        fleet.run_ok(&["host", "--all", "--once"]);
        assert!(!fleet.state_dir("broken").join("last-error.json").exists());
        let after = status_entry(&fleet.status_all(), "broken");
        assert_eq!(after["hostStatus"], "stopped");
        assert!(after.get("lastError").is_none());
    }

    #[test]
    fn host_all_loop_discovers_new_instance_and_releases_lock_on_pause_then_resumes() {
        let fleet = Fleet::new("mi-host-all-loop");
        fleet.add_manual("alpha", QuerySet::StandardOnly);
        let _child = fleet.spawn_host_all();

        wait_until(Duration::from_secs(5), "alpha supervised", || {
            instance_host_status(&fleet, "alpha").as_deref() == Some("running")
                && fleet.state_dir("alpha").join("last-pass.json").is_file()
        })
        .unwrap();

        fleet.add_manual("beta", QuerySet::StandardOnly);
        wait_until(Duration::from_secs(5), "beta discovered", || {
            instance_host_status(&fleet, "beta").as_deref() == Some("running")
                && fleet.state_dir("beta").join("last-pass.json").is_file()
        })
        .unwrap();

        fleet.run_ok(&["pause", "beta"]);
        let beta_lock = fleet.state_dir("beta").join("host.lock");
        wait_until(
            Duration::from_secs(5),
            "beta lock released on pause",
            || {
                lock_is_free(&beta_lock)
                    && instance_host_status(&fleet, "beta").as_deref() == Some("paused")
            },
        )
        .unwrap();
        assert_eq!(
            instance_host_status(&fleet, "alpha").as_deref(),
            Some("running")
        );

        fleet.run_ok(&["resume", "beta"]);
        wait_until(Duration::from_secs(5), "beta resumed", || {
            instance_host_status(&fleet, "beta").as_deref() == Some("running")
        })
        .unwrap();
    }

    #[test]
    fn malformed_host_json_is_isolated_in_status_query_and_host_all() {
        let fleet = Fleet::new("mi-malformed-host-json");
        fleet.add_manual("alpha", QuerySet::StandardOnly);
        let corrupt_dir = fleet.xdg_config.join("telar/corrupt");
        fs::create_dir_all(&corrupt_dir).unwrap();
        fs::write(corrupt_dir.join("host.json"), "{not-valid-json").unwrap();

        fleet.run_ok(&["host", "--all", "--once"]);
        assert!(fleet.trail_path("alpha").is_file());
        assert!(fleet.state_dir("corrupt").join("last-error.json").is_file());

        let st = fleet.status_all();
        assert_eq!(status_entry(&st, "alpha")["hostStatus"], "stopped");
        let corrupt_st = status_entry(&st, "corrupt");
        assert_eq!(corrupt_st["hostStatus"], "error");
        assert_eq!(corrupt_st["lastError"]["code"], "INVALID_REGISTRATION");

        let qr = fleet.run_json(&["query", "--all", "cases"]);
        assert_eq!(qr["rows"].as_array().unwrap().len(), 1);
        assert_eq!(qr["rows"][0]["instance"], "alpha");
        let skipped = qr["skipped"].as_array().unwrap();
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0]["instance"], "corrupt");
        assert_eq!(skipped[0]["reason"], "INVALID_REGISTRATION");
    }

    #[cfg(unix)]
    struct ModeGuard {
        path: PathBuf,
        restore: u32,
    }

    #[cfg(unix)]
    impl ModeGuard {
        fn lock_down(path: PathBuf, restore: u32) -> Self {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
            Self { path, restore }
        }
    }

    #[cfg(unix)]
    impl Drop for ModeGuard {
        fn drop(&mut self) {
            drop(fs::set_permissions(
                &self.path,
                fs::Permissions::from_mode(self.restore),
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_state_dir_and_trail_surface_error_not_stopped_or_no_trail() {
        let fleet = Fleet::new("mi-probe-io-errors");
        fleet.add_manual("alpha", QuerySet::StandardOnly);
        fleet.run_ok(&["host", "--all", "--once"]);

        let stale = json!({"at": 1, "code": "STALE_ERR", "message": "old failure"});
        let last_err_path = fleet.state_dir("alpha").join("last-error.json");
        fs::write(&last_err_path, format!("{stale}\n")).unwrap();
        let lock_guard = ModeGuard::lock_down(fleet.state_dir("alpha").join("host.lock"), 0o644);
        let st_lock = status_entry(&fleet.status_all(), "alpha");
        assert_eq!(st_lock["hostStatus"], "error", "{st_lock}");
        assert_eq!(st_lock["lastError"]["code"], "STATE_ERROR", "{st_lock}");
        drop(lock_guard);
        fs::remove_file(&last_err_path).unwrap();

        let state_guard = ModeGuard::lock_down(fleet.state_dir("alpha"), 0o755);
        assert_eq!(
            status_entry(&fleet.status_all(), "alpha")["lastError"]["code"],
            "STATE_ERROR"
        );
        drop(state_guard);

        let share_dir = fleet.xdg_data.join("telar/alpha");
        let share_guard = ModeGuard::lock_down(share_dir.clone(), 0o755);
        assert_eq!(
            status_entry(&fleet.status_all(), "alpha")["lastError"]["code"],
            "TRAIL_ERROR"
        );
        let qr = fleet.run_json(&["query", "--all", "cases"]);
        assert_eq!(qr["skipped"][0]["reason"], "TRAIL_ERROR", "{qr}");
        drop(share_guard);

        fleet.run_ok(&["pause", "alpha"]);
        let paused_guard = ModeGuard::lock_down(share_dir, 0o755);
        let st_paused = status_entry(&fleet.status_all(), "alpha");
        assert_eq!(st_paused["hostStatus"], "error", "{st_paused}");
        assert_eq!(st_paused["lastError"]["code"], "TRAIL_ERROR", "{st_paused}");
        drop(paused_guard);

        fleet.run_ok(&["resume", "alpha"]);
        assert_eq!(
            status_entry(&fleet.status_all(), "alpha")["hostStatus"],
            "stopped"
        );
    }
}
