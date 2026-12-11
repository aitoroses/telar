#[cfg(test)]
mod tests {
    use crate::support::parse_refusal;
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs::{self, File, OpenOptions};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command as StdCommand, Stdio};
    use std::time::Duration;
    use telar_core::case::Engine;
    use telar_core::protocol::ValidatorRegistry;
    use telar_core::world::{GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scratch::{Scratch, scratch, wait_until};
    use telar_store::sqlite::SqliteTrailStore;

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
                .env("XDG_STATE_HOME", &self.xdg_state)
                .env("XDG_CACHE_HOME", self.xdg_state.with_file_name("xdg-cache"));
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
                .env("XDG_CACHE_HOME", self.xdg_state.with_file_name("xdg-cache"))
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
            self.run_ok(&["resume", name]);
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
            self.run_json(&["status", "--all", "--json"])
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
        parse_refusal(&out.stdout)["code"]
            .as_str()
            .unwrap()
            .to_owned()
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

    const MULTI_ROLE_TEMPLATE: &str = r#"import { answer, contract, defineClass, defineInstallation, defineRunner, defineView, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";

const anyRow: StandardSchema<Record<string, unknown>> = { "~standard": { version: 1, vendor: "test", validate: (value) => ({ value: (value ?? {}) as Record<string, unknown> }) } };
const cases = defineView({
  name: "cases",
  summary: "List cases",
  sql: "SELECT id AS \"case\", protocol, state, phase, parent FROM cases ORDER BY id",
  row: anyRow,
  columns: { case: "id", protocol: "enum", state: "state", phase: "enum", parent: "case" },
  show: ["case", "protocol", "state", "phase"],
});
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
  views: [cases__EXTRA_QUERY__],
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
                r#", defineView({ name: "custom-q", summary: "Custom count", sql: "SELECT 'total' AS id, COUNT(*) AS n FROM cases", row: anyRow, columns: { id: "id", n: "count" }, show: ["id", "n"] })"#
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
            .find(|i| i.get("name").or_else(|| i.get("instance")) == Some(&json!(name)))
            .unwrap()
            .clone()
    }

    fn instance_host_status(fleet: &Fleet, name: &str) -> Option<String> {
        let st = fleet.status_all();
        st["instances"]
            .as_array()?
            .iter()
            .find(|i| i["name"] == name)
            .and_then(|i| i["host"].as_str())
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

    fn open_fleet_engine(fleet: &Fleet, instance: &str) -> Engine<SqliteTrailStore, ManualClock> {
        let root = fleet
            .xdg_data
            .join("telar")
            .join(instance)
            .to_str()
            .unwrap()
            .to_owned();
        let kind = PowerKind::Files { root };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let db = FilesPower::from_grant(grant)
            .unwrap()
            .open_sqlite("trail.sqlite")
            .unwrap();
        let store = SqliteTrailStore::open_granted(db).unwrap();
        Engine::open_existing(
            store,
            ManualClock::new(TimestampMs::new(0)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap()
    }

    fn seat_id_for_role(fleet: &Fleet, instance: &str, role: &str) -> String {
        let eng = open_fleet_engine(fleet, instance);
        eng.seats()
            .iter()
            .find(|(_, rec)| rec.as_active().is_some() && rec.role().as_str() == role)
            .unwrap()
            .0
            .as_str()
            .to_owned()
    }

    fn first_holder_thread(fleet: &Fleet, instance: &str) -> String {
        let eng = open_fleet_engine(fleet, instance);
        eng.seats()
            .values()
            .find_map(|rec| {
                let active = rec.as_active()?;
                active
                    .holder()
                    .iter()
                    .find(|(k, _)| k.as_str() == "thread")
                    .map(|(_, v)| v.as_str().to_owned())
            })
            .unwrap()
    }

    fn assert_cross_instance_refused(fleet: &Fleet, seat: &str) {
        let cases: &[&[&str]] = &[
            &["status", "--all"],
            &["check", "--all"],
            &["query", "--all", "cases"],
            &["-i", "spoke", "status"],
            &["-i", "spoke", "check"],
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

    fn stderr_of(cmd: &mut Command) -> String {
        let out = cmd.assert().success().get_output().stderr.clone();
        String::from_utf8(out).unwrap()
    }

    fn copy_checkout(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                fs::copy(&path, to.join(path.file_name().unwrap())).unwrap();
            }
        }
    }

    #[test]
    fn a_scratch_init_and_check_is_not_run_by_host_all_until_resumed() {
        let fleet = Fleet::new("mi-scratch-paused");
        fleet.add_runner("alpha", QuerySet::StandardOnly);
        let dir = fleet.root.join("scratch-checkout");
        fs::create_dir_all(&dir).unwrap();
        let module = multi_role_module("scratch", QuerySet::StandardOnly);
        fs::write(dir.join("installation.ts"), module).unwrap();
        let init = stderr_of(fleet.telar(&dir).args(["init", "./installation.ts"]));
        assert_eq!(
            init,
            "REGISTERED scratch paused: run telar resume scratch to let telar host --all run it\n"
        );
        fs::write(dir.join("telar.config.ts"), runner_config("scratch")).unwrap();
        fleet.telar(&dir).arg("check").assert().success();
        assert_eq!(fleet.host_json("scratch")["paused"], json!(true));

        let fresh = fleet.root.join("fresh-checkout");
        fs::create_dir_all(&fresh).unwrap();
        let module = multi_role_module("fresh", QuerySet::StandardOnly);
        fs::write(fresh.join("installation.ts"), module).unwrap();
        fs::write(fresh.join("telar.config.ts"), runner_config("fresh")).unwrap();
        fleet.telar(&fresh).arg("update").assert().success();
        assert!(!fleet.xdg_config.join("telar/fresh/host.json").exists());
        let check = stderr_of(fleet.telar(&fresh).arg("check"));
        assert_eq!(
            check,
            "REGISTERED fresh paused: run telar resume fresh to let telar host --all run it\n"
        );
        assert_eq!(fleet.host_json("fresh")["paused"], json!(true));

        fleet.run_ok(&["host", "--all", "--once"]);
        let st = fleet.status_all();
        assert_eq!(first_holder_thread(&fleet, "alpha"), "thread-alpha");
        for name in ["scratch", "fresh"] {
            assert_eq!(status_entry(&st, name)["host"], "paused");
            assert!(!fleet.trail_path(name).exists());
        }

        for name in ["scratch", "fresh"] {
            assert_eq!(fleet.run_ok(&["resume", name]), format!("RESUMED {name}\n"));
        }
        fleet.run_ok(&["host", "--all", "--once"]);
        for name in ["scratch", "fresh"] {
            assert_eq!(first_holder_thread(&fleet, name), format!("thread-{name}"));
        }
    }

    #[test]
    fn check_elsewhere_refuses_to_move_a_running_instance_and_moves_a_paused_one() {
        let fleet = Fleet::new("mi-elsewhere");
        let first = fleet
            .add_runner("alpha", QuerySet::StandardOnly)
            .canonicalize()
            .unwrap();
        let second = fleet.root.join("second-alpha");
        copy_checkout(&first, &second);
        let second = second.canonicalize().unwrap();

        assert_eq!(
            refusal_code(fleet.telar(&second).arg("check")),
            "INSTANCE_ELSEWHERE"
        );
        assert_eq!(fleet.host_json("alpha")["configDir"], json!(first));
        assert_eq!(
            refusal_code(fleet.telar(&second).args(["host", "--once"])),
            "INSTANCE_ELSEWHERE"
        );
        assert_eq!(fleet.host_json("alpha")["configDir"], json!(first));
        assert!(!fleet.trail_path("alpha").exists());

        fleet.run_ok(&["pause", "alpha"]);
        let moved = stderr_of(fleet.telar(&second).arg("check"));
        assert!(moved.starts_with("REGISTERED alpha paused"), "{moved}");
        let meta = fleet.host_json("alpha");
        assert_eq!(meta["configDir"], json!(second));
        assert_eq!(meta["paused"], json!(true));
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
        assert_eq!(
            fleet.run_json(&["-i", "beta", "status", "--json"])["format"],
            "telar.status/2"
        );
        let qr = fleet.run_json(&["--instance=beta", "query", "cases", "--json"]);
        assert_eq!(qr["rows"].as_array().unwrap().len(), 1);
        fleet.run_ok(&["-i", "beta", "replay"]);
        assert_eq!(fleet.run_ok(&["-i", "beta", "pause"]), "PAUSED beta\n");
        assert_eq!(fleet.run_ok(&["-i", "beta", "resume"]), "RESUMED beta\n");

        assert_eq!(fs::read_to_string(&ctx_file).unwrap(), ctx_before);
        for bad in [
            &["-i", "beta", "status", "--all"][..],
            &["-i", "beta", "check", "--all"][..],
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

    const STATUS_ALL_JSON: [&str; 3] = ["status", "--all", "--json"];

    const QUERY_ALL_JSON: [&str; 4] = ["query", "--all", "--json", "cases"];

    const CHECK_ALL_JSON: [&str; 3] = ["check", "--all", "--json"];

    #[test]
    fn cross_instance_seat_guard_allows_all_view_and_refuses_blind_and_lineage() {
        let fleet = Fleet::new("mi-seat-guard");
        fleet.add_manual("hub", QuerySet::StandardOnly);
        fleet.add_runner("spoke", QuerySet::StandardOnly);
        fleet.run_ok(&["host", "--all", "--once"]);

        let op_seat = format!("hub/{}", seat_id_for_role(&fleet, "hub", "operator"));
        let lead_seat = format!("hub/{}", seat_id_for_role(&fleet, "hub", "lead"));
        let rev_seat = format!("hub/{}", seat_id_for_role(&fleet, "hub", "reviewer"));

        let all_st = json_stdout(fleet.telar_seat(&op_seat).args(STATUS_ALL_JSON));
        assert_eq!(status_entry(&all_st, "spoke")["name"], "spoke");
        let spoke_running = all_st["running"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["instance"] == "spoke");
        assert!(spoke_running, "{all_st}");
        let all_q = json_stdout(fleet.telar_seat(&op_seat).args(QUERY_ALL_JSON));
        assert_eq!(all_q["rows"].as_array().unwrap().len(), 2);
        let all_chk = json_stdout(fleet.telar_seat(&op_seat).args(CHECK_ALL_JSON));
        assert_eq!(all_chk["instances"].as_array().unwrap().len(), 2);
        for ok in [
            &["-i", "spoke", "status"][..],
            &["-i", "spoke", "check"][..],
            &["-i", "spoke", "query", "cases"][..],
            &["pause", "spoke"][..],
            &["resume", "spoke"][..],
        ] {
            fleet.telar_seat(&op_seat).args(ok).assert().success();
        }
        assert_all_view_foreign_verbs_refused(&fleet, &op_seat);
        let lead_only = seat_id_for_role(&fleet, "hub", "lead");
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
    fn explicit_own_instance_config_verb_succeeds_from_other_installation_dir() {
        let fleet = Fleet::new("mi-own-explicit-cwd");
        fleet.add_manual("hub", QuerySet::StandardOnly);
        let spoke_dir = fleet.add_runner("spoke", QuerySet::StandardOnly);
        fleet.run_ok(&["host", "--all", "--once"]);

        let op_seat = format!("hub/{}", seat_id_for_role(&fleet, "hub", "operator"));
        let rev_seat = format!("hub/{}", seat_id_for_role(&fleet, "hub", "reviewer"));

        for seat in [&op_seat, &rev_seat] {
            fleet
                .telar(&spoke_dir)
                .env("TELAR_SEAT", seat)
                .args(["-i", "hub", "check"])
                .assert()
                .success();
            fleet
                .telar(&spoke_dir)
                .env("TELAR_SEAT", seat)
                .args(["-i", "hub", "query", "cases"])
                .assert()
                .success();
        }
        assert_eq!(
            refusal_code(
                fleet
                    .telar(&spoke_dir)
                    .env("TELAR_SEAT", &rev_seat)
                    .args(["-i", "hub", "status"])
            ),
            "STATUS_NEEDS_HOST"
        );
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
        assert_eq!(instances[0]["host"], "ok");
        assert_eq!(first_holder_thread(&fleet, "alpha"), "thread-alpha");
        assert_eq!(instances[1]["host"], "stopped");
        assert_eq!(instances[2]["host"], "paused");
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

        let q_custom = fleet.run_json(&["query", "--all", "--json", "custom-q"]);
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

    fn utc_stamped(line: &str) -> bool {
        let shape = "0000-00-00T00:00:00.000Z ";
        line.len() > shape.len()
            && line
                .chars()
                .zip(shape.chars())
                .all(|(c, s)| if s == '0' { c.is_ascii_digit() } else { c == s })
    }

    #[test]
    fn host_all_once_handles_pause_lock_cooperation_and_fault_isolation() {
        let fleet = Fleet::new("mi-host-all-once");
        for name in ["alpha", "beta", "gamma"] {
            fleet.add_manual(name, QuerySet::StandardOnly);
        }
        let broken_dir = fleet.add_manual("broken", QuerySet::StandardOnly);
        let good_cfg = fs::read_to_string(broken_dir.join("telar.config.ts")).unwrap();
        let multiline_dir = fleet.add_manual("multiline", QuerySet::StandardOnly);
        fs::write(
            multiline_dir.join("telar.config.ts"),
            "throw new Error(\"first line\\nsecond line\");\n",
        )
        .unwrap();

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
        let host_log = fs::read_to_string(fleet.state_dir("broken").join("host.log")).unwrap();
        assert!(
            !host_log.is_empty() && host_log.lines().all(utc_stamped),
            "{host_log}"
        );
        let multiline_log =
            fs::read_to_string(fleet.state_dir("multiline").join("host.log")).unwrap();
        assert!(
            multiline_log.contains("second line") && multiline_log.lines().all(utc_stamped),
            "{multiline_log}"
        );

        let st = fleet.status_all();
        assert_eq!(status_entry(&st, "alpha")["host"], "stopped");
        assert_eq!(status_entry(&st, "beta")["host"], "paused");
        assert_eq!(status_entry(&st, "gamma")["host"], "ok");
        assert_eq!(status_entry(&st, "broken")["host"], "error");
        assert!(status_entry(&st, "broken").get("error").is_some());
        gamma_lock.unlock().unwrap();

        fs::write(broken_dir.join("telar.config.ts"), good_cfg).unwrap();
        fleet.run_ok(&["host", "--all", "--once"]);
        assert!(!fleet.state_dir("broken").join("last-error.json").exists());
        let after = status_entry(&fleet.status_all(), "broken");
        assert_eq!(after["host"], "stopped");
        assert!(after.get("error").is_none());
    }

    #[test]
    fn host_all_loop_discovers_new_instance_and_releases_lock_on_pause_then_resumes() {
        let fleet = Fleet::new("mi-host-all-loop");
        fleet.add_manual("alpha", QuerySet::StandardOnly);
        let _child = fleet.spawn_host_all();

        wait_until(Duration::from_secs(5), "alpha supervised", || {
            instance_host_status(&fleet, "alpha").as_deref() == Some("ok")
                && fleet.state_dir("alpha").join("last-pass.json").is_file()
        })
        .unwrap();

        fleet.add_manual("beta", QuerySet::StandardOnly);
        wait_until(Duration::from_secs(5), "beta discovered", || {
            instance_host_status(&fleet, "beta").as_deref() == Some("ok")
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
        assert_eq!(instance_host_status(&fleet, "alpha").as_deref(), Some("ok"));

        fleet.run_ok(&["resume", "beta"]);
        wait_until(Duration::from_secs(5), "beta resumed", || {
            instance_host_status(&fleet, "beta").as_deref() == Some("ok")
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
        assert_eq!(status_entry(&st, "alpha")["host"], "stopped");
        let corrupt_st = status_entry(&st, "corrupt");
        assert_eq!(corrupt_st["host"], "error");
        assert_eq!(corrupt_st["error"]["code"], "INVALID_REGISTRATION");

        let qr = fleet.run_json(&["query", "--all", "--json", "cases"]);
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
        assert_eq!(st_lock["host"], "error", "{st_lock}");
        assert_eq!(st_lock["error"]["code"], "STATE_ERROR", "{st_lock}");
        drop(lock_guard);
        fs::remove_file(&last_err_path).unwrap();

        let state_guard = ModeGuard::lock_down(fleet.state_dir("alpha"), 0o755);
        assert_eq!(
            status_entry(&fleet.status_all(), "alpha")["error"]["code"],
            "STATE_ERROR"
        );
        drop(state_guard);

        let share_dir = fleet.xdg_data.join("telar/alpha");
        let share_guard = ModeGuard::lock_down(share_dir.clone(), 0o755);
        assert_eq!(
            status_entry(&fleet.status_all(), "alpha")["error"]["code"],
            "TRAIL_ERROR"
        );
        let qr = fleet.run_json(&["query", "--all", "--json", "cases"]);
        assert_eq!(qr["skipped"][0]["reason"], "TRAIL_ERROR", "{qr}");
        drop(share_guard);

        fleet.run_ok(&["pause", "alpha"]);
        let paused_guard = ModeGuard::lock_down(share_dir, 0o755);
        let st_paused = status_entry(&fleet.status_all(), "alpha");
        assert_eq!(st_paused["host"], "error", "{st_paused}");
        assert_eq!(st_paused["error"]["code"], "TRAIL_ERROR", "{st_paused}");
        drop(paused_guard);

        fleet.run_ok(&["resume", "alpha"]);
        assert_eq!(
            status_entry(&fleet.status_all(), "alpha")["host"],
            "stopped"
        );
    }

    const STANDING_MODULE: &str = r#"import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from "telar/spec";
const op = role("operator", { view: "all" });
const ops = defineClass("ops", { authorized: [op] });
const done = contract("done", { note: t.string({ nonEmpty: true }) });
const desk = protocol("desk", {
  data: fields({}),
  states: ["idle", "done"],
  start: "idle",
  final: ["done"],
  standing: ["idle"],
  steps: [step("close", { from: "idle", to: "done", needs: [answer(op, done)], then: [] })],
});
const work = protocol("work", {
  data: fields({}),
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [step("finish", { from: "open", to: "done", needs: [answer(op, done)], then: [] })],
});
const inst = defineInstallation({
  name: "__NAME__",
  spec: ({ name }: { readonly name: string }) => installation({
    name, roles: [op], classes: [ops], root: desk, protocols: [desk, work],
    roster: { bindings: { operator: { by: "all" } }, seating: {}, caps: {}, grants: {} },
  }),
});
export { inst as "__NAME__" };
export const declare = inst.declare;
export const call = inst.call;
"#;

    #[test]
    fn status_all_splits_actionable_and_standing_debts() {
        let fleet = Fleet::new("mi-standing-debts");
        let calm_cfg = r#"import { "calm" as installation } from "./installation.ts";
export default installation.config({
  name: "calm",
  initialCases: [{ kind: "open", protocol: "desk", data: {} }],
  seating: { roles: { operator: { manual: true } } },
} as never);
"#;
        let busy_cfg = r#"import { "busy" as installation } from "./installation.ts";
export default installation.config({
  name: "busy",
  initialCases: [
    { kind: "open", protocol: "desk", data: {} },
    { kind: "open", protocol: "work", data: {} },
  ],
  seating: { roles: { operator: { manual: true } } },
} as never);
"#;
        fleet.add_instance(
            "calm",
            &STANDING_MODULE.replace("__NAME__", "calm"),
            Some(calm_cfg),
        );
        fleet.add_instance(
            "busy",
            &STANDING_MODULE.replace("__NAME__", "busy"),
            Some(busy_cfg),
        );
        fleet.run_ok(&["host", "--all", "--once"]);

        let st = fleet.run_json(&["status", "--all", "--json"]);
        let your_turn = st["yourTurn"].as_array().unwrap();
        assert_eq!(your_turn.len(), 1, "{st}");
        assert_eq!(your_turn[0]["instance"], "busy", "{st}");
        assert_eq!(your_turn[0]["protocol"], "work", "{st}");
        assert_eq!(st["running"], json!([]), "{st}");
    }

    #[test]
    fn check_all_checks_active_skips_paused_isolates_faults_and_exits_one_on_failure() {
        let fleet = Fleet::new("mi-check-all");
        fleet.add_manual("alpha", QuerySet::StandardOnly);
        let paused_dir = fleet.add_manual("beta", QuerySet::StandardOnly);
        let broken_dir = fleet.add_manual("broken", QuerySet::StandardOnly);
        let missing_dir = fleet.add_manual("missing", QuerySet::StandardOnly);
        let good_broken = fs::read_to_string(broken_dir.join("telar.config.ts")).unwrap();

        fleet.run_ok(&["pause", "beta"]);
        fs::write(paused_dir.join("telar.config.ts"), "export default bad(;\n").unwrap();
        fs::write(broken_dir.join("telar.config.ts"), "export default bad(;\n").unwrap();
        fs::remove_dir_all(&missing_dir).unwrap();

        let failed = fleet
            .telar(&fleet.outside)
            .args(["check", "--all", "--json"])
            .assert()
            .code(1)
            .get_output()
            .stdout
            .clone();
        let report: Value = serde_json::from_slice(&failed).unwrap();
        assert_eq!(status_entry(&report, "alpha")["ok"], true, "{report}");
        let beta = status_entry(&report, "beta");
        assert_eq!((&beta["ok"], &beta["paused"]), (&json!(true), &json!(true)));
        assert_eq!(status_entry(&report, "broken")["ok"], false, "{report}");
        assert!(status_entry(&report, "broken")["error"].is_string());
        assert_eq!(status_entry(&report, "missing")["ok"], false, "{report}");
        assert!(status_entry(&report, "missing")["error"].is_string());

        fs::write(broken_dir.join("telar.config.ts"), good_broken).unwrap();
        fleet.run_ok(&["pause", "missing"]);
        let ok = fleet.run_json(&["check", "--all", "--json"]);
        assert_eq!(status_entry(&ok, "alpha")["ok"], true);
        assert_eq!(status_entry(&ok, "broken")["ok"], true);
        assert_eq!(status_entry(&ok, "missing")["paused"], true);
    }

    #[test]
    fn query_all_isolates_missing_config_dir_and_broken_config() {
        let fleet = Fleet::new("mi-query-all-faults");
        fleet.add_manual("alpha", QuerySet::StandardOnly);
        let missing_dir = fleet.add_manual("missing", QuerySet::StandardOnly);
        let broken_dir = fleet.add_manual("broken", QuerySet::StandardOnly);
        fleet.run_ok(&["host", "--all", "--once"]);

        fs::remove_dir_all(&missing_dir).unwrap();
        fs::write(broken_dir.join("telar.config.ts"), "export default {};\n").unwrap();

        let qr = fleet.run_json(&["query", "--all", "cases", "--json"]);
        assert_eq!(qr["rows"].as_array().unwrap().len(), 1, "{qr}");
        assert_eq!(qr["rows"][0]["instance"], "alpha", "{qr}");
        let skipped = qr["skipped"].as_array().unwrap();
        assert_eq!(skipped.len(), 2, "{qr}");
        let find_skip = |name: &str| skipped.iter().find(|s| s["instance"] == name).unwrap();
        assert_eq!(find_skip("missing")["reason"], "CONFIG_NOT_FOUND", "{qr}");
        assert_eq!(find_skip("broken")["reason"], "QUERY_FAILED", "{qr}");
    }

    const SPOKE_CASE_MODULE: &str = r#"import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from "telar/spec";
const op = role("operator", { view: "all" });
const ops = defineClass("ops", { authorized: [op] });
const act = contract("act", t.union({ Escalate: {}, Finish: {} }, { tag: "kind" }));
const work = protocol("work", {
  data: fields({ secret: t.string({ nonEmpty: true }) }),
  states: ["working", "escalated", "done"],
  start: "working",
  final: ["done"],
  steps: [
    step("escalate", { from: "working", to: "escalated", needs: [answer(op, act, { variants: ["Escalate"] })], then: [] }),
    step("finish", { from: "working", to: "done", needs: [answer(op, act, { variants: ["Finish"] })], then: [] }),
    step("finish-esc", { from: "escalated", to: "done", needs: [answer(op, act, { variants: ["Finish"] })], then: [] }),
  ],
});
const inst = defineInstallation({
  name: "spoke",
  spec: ({ name }: { readonly name: string }) => installation({
    name, roles: [op], classes: [ops], root: work, protocols: [work],
    roster: { bindings: { operator: { by: "all" } }, seating: {}, caps: {}, grants: {} },
  }),
});
export { inst as "spoke" };
export const declare = inst.declare;
export const call = inst.call;
"#;

    const HUB_OBSERVER_MODULE: &str = r#"import { answer, check, checkFailed, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from "telar/spec";
import { INSTANCE_CASE_OBSERVER_ID, instanceCaseObserver } from "telar/std";
const op = role("operator", { view: "all" });
const ops = defineClass("ops", { authorized: [op] });
const doneAns = contract("done-ans", {});
const targetIn = contract("target-in", {
  instance: t.string({ nonEmpty: true }),
  case: t.string({ nonEmpty: true }),
});
const remoteCase = check("instance.case", {
  input: targetIn,
  observe: {
    observer: INSTANCE_CASE_OBSERVER_ID,
    params: { instance: { $check: "instance" }, case: { $check: "case" }, failStates: ["escalated"] },
  },
});
const data = fields({ targetInstance: t.string({ nonEmpty: true }), targetCase: t.string({ nonEmpty: true }) });
const track = protocol("track", {
  data,
  states: ["tracking", "attention", "done"],
  start: "tracking",
  final: ["done"],
  steps: [
    step("complete", { from: "tracking", to: "done", needs: [remoteCase({ instance: data.targetInstance, case: data.targetCase })], then: [] }),
    step("alert", { from: "tracking", to: "attention", needs: [checkFailed(remoteCase({ instance: data.targetInstance, case: data.targetCase }))], then: [] }),
    step("resolve", { from: "attention", to: "done", needs: [answer(op, doneAns)], then: [] }),
  ],
});
const inst = defineInstallation({
  name: "hub",
  capabilities: ["read"],
  observers: [instanceCaseObserver],
  spec: ({ name }: { readonly name: string }) => installation({
    name, roles: [op], classes: [ops], root: track, protocols: [track], checks: [remoteCase],
    roster: { bindings: { operator: { by: "all" } }, seating: {}, caps: {}, grants: { "telar.std": { __GRANT__ } } },
  }),
});
export { inst as "hub" };
export const declare = inst.declare;
export const call = inst.call;
"#;

    fn hub_observer_config(cases_json: &str) -> String {
        format!(
            r#"import {{ "hub" as installation }} from "./installation.ts";
export default installation.config({{
  name: "hub",
  initialCases: [{cases_json}],
  seating: {{ roles: {{ operator: {{ manual: true }} }} }},
}} as never);
"#
        )
    }

    fn answer_spoke(fleet: &Fleet, case_id: &str, kind: &str) {
        let payload = fleet.root.join(format!("ans-{case_id}-{kind}.json"));
        fs::write(&payload, format!(r#"{{"kind":"{kind}"}}"#)).unwrap();
        fleet
            .telar(&fleet.outside)
            .args(["-i", "spoke", "answer", case_id, payload.to_str().unwrap()])
            .assert()
            .success();
    }

    fn setup_observer_fleet(tag: &str) -> (Fleet, PathBuf) {
        let fleet = Fleet::new(tag);
        let spoke_cfg = r#"import { "spoke" as installation } from "./installation.ts";
export default installation.config({
  name: "spoke",
  initialCases: [
    { kind: "open", protocol: "work", data: { secret: "top-secret-1" } },
    { kind: "open", protocol: "work", data: { secret: "top-secret-2" } },
  ],
  seating: { roles: { operator: { manual: true } } },
} as never);
"#;
        fleet.add_instance("spoke", SPOKE_CASE_MODULE, Some(spoke_cfg));
        fleet.run_ok(&["-i", "spoke", "host", "--once"]);
        let cases_cfg = r#"{ kind: "open", protocol: "track", data: { targetInstance: "spoke", targetCase: "c-000001" } }, { kind: "open", protocol: "track", data: { targetInstance: "spoke", targetCase: "c-000002" } }, { kind: "open", protocol: "track", data: { targetInstance: "spoke", targetCase: "c-000099" } }"#;
        let hub_dir = fleet.add_instance(
            "hub",
            &HUB_OBSERVER_MODULE.replace("__GRANT__", ""),
            Some(&hub_observer_config(cases_cfg)),
        );
        (fleet, hub_dir)
    }

    fn read_all_unread(fleet: &Fleet, instance: &str) {
        let show = fleet.run_json(&["-i", instance, "show", "--json"]);
        for msg in show["unread"].as_array().unwrap() {
            let id = msg["message"].as_str().unwrap();
            fleet.run_ok(&["-i", instance, "read", id]);
        }
    }

    fn assert_denied_grant_two_pass(fleet: &Fleet) {
        fleet.run_ok(&["-i", "hub", "host", "--once"]);
        let pass1 = fleet.run_json(&["-i", "hub", "status", "--json"]);
        assert_eq!(
            pass1["instances"][0]["checkErrors"][0]["code"],
            "GRANT_REFUSED"
        );
        assert_eq!(pass1["stuck"].as_array().unwrap().len(), 0, "{pass1}");
        assert_eq!(pass1["waiting"].as_array().unwrap().len(), 3, "{pass1}");
        assert!(
            pass1["waiting"][0]["missing"]
                .as_str()
                .unwrap()
                .contains("(retrying after GRANT_REFUSED)"),
            "{pass1}"
        );

        fleet.run_ok(&["-i", "hub", "host", "--once"]);
        let denied = fleet.run_json(&["-i", "hub", "status", "--json"]);
        assert_eq!(
            denied["instances"][0]["checkErrors"][0]["code"],
            "GRANT_REFUSED"
        );
        assert_eq!(denied["stuck"].as_array().unwrap().len(), 3, "{denied}");
        read_all_unread(fleet, "hub");
    }

    #[test]
    fn instance_case_observer_enforces_grant_and_tracks_missing_open_fail_and_closed() {
        let (fleet, hub_dir) = setup_observer_fleet("mi-instance-case-observer");
        assert_denied_grant_two_pass(&fleet);

        fs::write(
            hub_dir.join("installation.ts"),
            HUB_OBSERVER_MODULE.replace("__GRANT__", r#"instances: ["spoke"]"#),
        )
        .unwrap();
        fleet.telar(&hub_dir).arg("update").assert().success();
        fleet.telar(&hub_dir).arg("check").assert().success();
        fleet.run_ok(&["-i", "hub", "host", "--once"]);
        let pending = fleet.run_json(&["-i", "hub", "status", "--json"]);
        assert_eq!(pending["waiting"].as_array().unwrap().len(), 3);
        assert!(pending["instances"][0].get("checkErrors").is_none());

        answer_spoke(&fleet, "c-000001", "Escalate");
        answer_spoke(&fleet, "c-000002", "Finish");
        fleet.run_ok(&["-i", "hub", "host", "--once"]);
        let after = fleet.run_json(&["-i", "hub", "status", "--json"]);
        assert_eq!(after["waiting"].as_array().unwrap().len(), 1);
        assert_eq!(after["waiting"][0]["case"], "c-000003", "{after}");
        assert!(
            after["waiting"][0]["missing"]
                .as_str()
                .unwrap()
                .contains("instance.case"),
            "{after}"
        );

        let rows = fleet.run_json(&["-i", "hub", "cases", "--all", "--flat", "--json"])["rows"]
            .as_array()
            .unwrap()
            .clone();
        let row = |cid: &str| rows.iter().find(|r| r["case"] == cid).unwrap();
        assert_eq!(row("c-000001")["state"], "attention");
        assert_eq!(row("c-000002")["phase"], "closed");
        assert_eq!(row("c-000003")["state"], "tracking");
        let trail =
            String::from_utf8_lossy(&fs::read(fleet.trail_path("hub")).unwrap()).into_owned();
        assert!(!trail.contains("top-secret-"));
        fleet.run_ok(&["-i", "hub", "replay"]);
    }

    fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            record_entries(root, entries, &mut out, &mut stack);
        }
        out
    }

    fn record_entries(
        root: &Path,
        entries: fs::ReadDir,
        out: &mut BTreeMap<PathBuf, Vec<u8>>,
        stack: &mut Vec<PathBuf>,
    ) {
        for entry in entries.flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            if path.is_dir() {
                out.insert(rel, Vec::new());
                stack.push(path);
            } else {
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }

    fn snapshot_tree_without_wal(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        snapshot_tree(root)
            .into_iter()
            .filter(|(rel, _)| {
                let name = rel.to_string_lossy();
                !name.ends_with("-wal") && !name.ends_with("-shm")
            })
            .collect()
    }

    #[test]
    fn check_all_and_foreign_seat_check_do_not_write_xdg_config_data_or_cold_cache() {
        let fleet = Fleet::new("mi-check-readonly-xdg");
        fleet.add_manual("hub", QuerySet::StandardOnly);
        fleet.add_manual("spoke", QuerySet::StandardOnly);
        fleet.run_ok(&["host", "--all", "--once"]);
        fleet.add_manual("fresh", QuerySet::StandardOnly);
        let op_seat = format!("hub/{}", seat_id_for_role(&fleet, "hub", "operator"));
        let cold_cache = fleet.root.join("cold-xdg-cache");
        assert!(!cold_cache.exists());

        let before_cfg = snapshot_tree(&fleet.xdg_config);
        let before_data = snapshot_tree_without_wal(&fleet.xdg_data);
        let before_state = snapshot_tree(&fleet.xdg_state);

        fleet
            .telar(&fleet.outside)
            .env("XDG_CACHE_HOME", &cold_cache)
            .args(["check", "--all", "--json"])
            .assert()
            .success();
        fleet
            .telar_seat(&op_seat)
            .env("XDG_CACHE_HOME", &cold_cache)
            .args(["-i", "spoke", "check"])
            .assert()
            .success();

        assert!(
            !cold_cache.exists(),
            "cold cache directory must not be created"
        );
        assert!(!fleet.trail_path("fresh").exists());
        assert_eq!(snapshot_tree(&fleet.xdg_config), before_cfg);
        assert_eq!(snapshot_tree_without_wal(&fleet.xdg_data), before_data);
        assert_eq!(snapshot_tree(&fleet.xdg_state), before_state);
    }

    #[test]
    fn check_all_rejects_renamed_installation_and_unreadable_trail() {
        let fleet = Fleet::new("mi-check-all-mismatch-and-trail");
        let alpha_dir = fleet.add_manual("alpha", QuerySet::StandardOnly);
        fleet.add_manual("beta", QuerySet::StandardOnly);
        fleet.run_ok(&["host", "--all", "--once"]);

        let lock_before = fs::read_to_string(alpha_dir.join("telar.lock")).unwrap();
        let renamed_mod = multi_role_module("renamed", QuerySet::StandardOnly);
        fs::write(alpha_dir.join("installation.ts"), renamed_mod).unwrap();
        let renamed_cfg =
            manual_config("renamed", r#"{ kind: "open", protocol: "task", data: {} }"#);
        fs::write(alpha_dir.join("telar.config.ts"), renamed_cfg).unwrap();
        let upd_err = fleet.telar(&alpha_dir).arg("update").assert().failure();
        assert_eq!(
            parse_refusal(&upd_err.get_output().stdout)["code"],
            json!("CONFIG_NAME_CHANGED")
        );
        assert_eq!(
            fs::read_to_string(alpha_dir.join("telar.lock")).unwrap(),
            lock_before
        );

        let check_err = |f: &Fleet| -> Value {
            let out = f
                .telar(&f.outside)
                .args(["check", "--all", "--json"])
                .assert()
                .code(1)
                .get_output()
                .stdout
                .clone();
            serde_json::from_slice(&out).unwrap()
        };
        let report = check_err(&fleet);
        let alpha = status_entry(&report, "alpha");
        assert_eq!(alpha["ok"], false, "{report}");
        assert!(
            alpha["error"]
                .as_str()
                .unwrap()
                .contains("CONFIG_NAME_CHANGED")
        );
        assert_eq!(status_entry(&report, "beta")["ok"], true, "{report}");

        #[cfg(unix)]
        {
            let guard = ModeGuard::lock_down(fleet.xdg_data.join("telar/beta"), 0o755);
            let report = check_err(&fleet);
            drop(guard);
            let beta = status_entry(&report, "beta");
            assert_eq!(beta["ok"], false, "{report}");
            assert!(beta["error"].as_str().unwrap().contains("TRAIL_ERROR"));
        }
    }

    #[test]
    fn instance_case_observer_surfaces_registration_mismatch_malformed_and_trail_errors() {
        let (fleet, hub_dir) = setup_observer_fleet("mi-instance-case-faults");
        fs::write(
            hub_dir.join("installation.ts"),
            HUB_OBSERVER_MODULE.replace("__GRANT__", r#"instances: ["spoke"]"#),
        )
        .unwrap();
        fleet.telar(&hub_dir).arg("update").assert().success();
        fleet.telar(&hub_dir).arg("check").assert().success();

        let spoke_host = fleet.xdg_config.join("telar/spoke/host.json");
        let original_host = fs::read_to_string(&spoke_host).unwrap();

        fs::write(&spoke_host, "{not-valid-json").unwrap();
        fleet.run_ok(&["-i", "hub", "host", "--once"]);
        let bad_json = fleet.run_json(&["-i", "hub", "status", "--json"]);
        assert_eq!(
            bad_json["instances"][0]["checkErrors"][0]["code"], "INVALID_REGISTRATION",
            "{bad_json}"
        );

        let mismatched = original_host.replace(r#""name": "spoke""#, r#""name": "other""#);
        fs::write(&spoke_host, mismatched).unwrap();
        fleet.run_ok(&["-i", "hub", "host", "--once"]);
        let bad_name = fleet.run_json(&["-i", "hub", "status", "--json"]);
        assert_eq!(
            bad_name["instances"][0]["checkErrors"][0]["code"], "INVALID_REGISTRATION",
            "{bad_name}"
        );

        fs::write(&spoke_host, original_host).unwrap();
        #[cfg(unix)]
        {
            let spoke_share = fleet.xdg_data.join("telar/spoke");
            let guard = ModeGuard::lock_down(spoke_share, 0o755);
            fleet.run_ok(&["-i", "hub", "host", "--once"]);
            drop(guard);
            let bad_trail = fleet.run_json(&["-i", "hub", "status", "--json"]);
            assert_eq!(
                bad_trail["instances"][0]["checkErrors"][0]["code"], "TRAIL_ERROR",
                "{bad_trail}"
            );
        }
    }
}
