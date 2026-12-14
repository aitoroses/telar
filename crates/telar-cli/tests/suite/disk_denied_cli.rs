#[cfg(test)]
mod tests {
    use crate::support::{telar_cmd, telar_process};
    use assert_cmd::Command;
    use serde_json::Value;
    #[cfg(target_os = "linux")]
    use std::collections::BTreeSet;
    use std::collections::VecDeque;
    use std::fs::{self, Permissions};
    use std::io::{BufRead, BufReader, ErrorKind};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdout, Stdio};
    #[cfg(target_os = "linux")]
    use std::thread;
    use telar_cli::cli::{WatchEnv, WatchSource, host_once_with_clock, watch_status_with_source};
    use telar_core::case::Refusal;
    use telar_core::protocol::{parse_exact_json, validate_json_schema};
    use telar_core::world::{AllowedCommand, GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::process::{ExitCode, GrantedStdioProcess, ProcessPower};
    use telar_scratch::{Scratch, scratch};

    const STATUS_V2_SCHEMA: &str =
        include_str!("../../../../docs/design/telar.status.v2.schema.json");
    const REASON: &str = "seat temporary data unreadable";
    const SENTINEL_DIR: &str = "sentinel-priv-dir";
    const SENTINEL_FILE: &str = "sentinel-hidden.bin";

    const INST_TS: &str = r#"import { answer, contract, defineClass, defineInstallation, defineRunner, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
const owner = role("owner", { view: "all" });
const worker = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [owner, worker] });
const note = contract("note", { text: t.string({ nonEmpty: true }) });
const opts: StandardSchema<{}> = { "~standard": { version: 1, vendor: "NAME", validate: () => ({ value: {} }) } };
const stub = defineRunner({
  id: "NAME/runner/stub/1",
  options: opts,
  wake: ({ seat }) => ({ ref: "thread-" + seat.seat, state: "working", holder: { runner: "stub", thread: "thread-" + seat.seat } }),
  poll: ({ ref }) => ({ ref, state: "working" }),
  end: () => {},
});
const manual = protocol("manual", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: {},
  steps: [step("finish", { from: "open", to: "done", needs: [answer(owner, note)] })],
});
const job = protocol("job", {
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  data: {},
  steps: [step("finish", { from: "open", to: "done", needs: [answer(worker, note)] })],
});
export const NAME = defineInstallation({
  name: "NAME",
  runners: [stub],
  spec: ({ name }) => installation({
    name,
    roles: [owner, worker],
    classes: [ops],
    root: manual,
    protocols: [manual, job],
    messages: [],
    roster: { seating: {}, caps: {}, grants: {} },
  }),
});
export const { declare, call } = NAME;
"#;

    struct ModeGuard(Vec<PathBuf>);

    impl ModeGuard {
        fn new() -> Self {
            Self(Vec::new())
        }

        fn track(&mut self, path: PathBuf) {
            self.0.push(path);
        }

        fn lock(&mut self, path: &Path, mode: u32) {
            fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
            self.0.push(path.to_path_buf());
        }

        fn restore_all(&mut self) {
            for path in self.0.drain(..).rev() {
                drop(fs::set_permissions(&path, Permissions::from_mode(0o700)));
            }
        }
    }

    impl Drop for ModeGuard {
        fn drop(&mut self) {
            self.restore_all();
        }
    }

    struct Env {
        root: Scratch,
        xdg_config: PathBuf,
        xdg_data: PathBuf,
        xdg_state: PathBuf,
        outside: PathBuf,
    }

    impl Env {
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
            let mut cmd = telar_cmd();
            cmd.current_dir(cwd)
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_DATA_HOME", &self.xdg_data)
                .env("XDG_STATE_HOME", &self.xdg_state)
                .env("XDG_CACHE_HOME", self.root.join("xdg-cache"));
            cmd
        }

        fn add_instance(&self, name: &str, budget: u64, cases_js: &str) -> PathBuf {
            let dir = self.root.join(format!("team-{name}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("installation.ts"), INST_TS.replace("NAME", name)).unwrap();
            self.telar(&dir)
                .args(["init", "./installation.ts"])
                .assert()
                .success();
            let cfg = format!(
                concat!(
                    "import {{ {name} as inst }} from \"./installation.ts\";\n",
                    "export default inst.config({{ name: \"{name}\", diskBudgetBytes: {budget}, ",
                    "seating: {{ runner: \"{name}/runner/stub/1\", roles: {{ owner: {{ manual: true }} }} }}, ",
                    "initialCases: [{cases_js}] }} as never);\n",
                ),
                name = name,
                budget = budget,
                cases_js = cases_js,
            );
            fs::write(dir.join("telar.config.ts"), cfg).unwrap();
            self.telar(&dir).arg("check").assert().success();
            self.telar(&self.outside)
                .args(["resume", name])
                .assert()
                .success();
            self.telar(&dir).args(["host", "--once"]).assert().success();
            dir
        }

        fn state_dir(&self, name: &str) -> PathBuf {
            self.xdg_state.join("telar").join(name)
        }

        fn share_dir(&self, name: &str) -> PathBuf {
            self.xdg_data.join("telar").join(name)
        }

        fn set_budget(&self, name: &str, budget: u64) {
            let path = self.xdg_config.join("telar").join(name).join("host.json");
            let mut doc: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            doc["diskBudgetBytes"] = serde_json::json!(budget);
            fs::write(&path, format!("{doc}\n")).unwrap();
        }

        fn status_json(&self, args: &[&str], expected_code: i32) -> (String, Value) {
            let out = self
                .telar(&self.outside)
                .args(args)
                .assert()
                .code(expected_code)
                .get_output()
                .clone();
            let raw = String::from_utf8(out.stdout).unwrap();
            let doc: Value = serde_json::from_str(&raw).unwrap();
            assert_v2_schema(&doc);
            (raw, doc)
        }

        fn status_text(&self, args: &[&str], expected_code: i32) -> String {
            let out = self
                .telar(&self.outside)
                .args(args)
                .assert()
                .code(expected_code)
                .get_output()
                .clone();
            String::from_utf8(out.stdout).unwrap()
        }

        fn watch_env(&self, cwd: &Path) -> WatchEnv {
            WatchEnv {
                cwd: cwd.to_path_buf(),
                xdg_config: self.xdg_config.clone(),
                xdg_data: self.xdg_data.clone(),
                xdg_state: self.xdg_state.clone(),
                seat: None,
            }
        }

        fn spawn_status_watch(&self, args: &[&str]) -> WatchChild {
            let mut child = telar_process()
                .args(args)
                .current_dir(&self.outside)
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_DATA_HOME", &self.xdg_data)
                .env("XDG_STATE_HOME", &self.xdg_state)
                .env("XDG_CACHE_HOME", self.root.join("xdg-cache"))
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let stdout = BufReader::new(child.stdout.take().unwrap());
            WatchChild { child, stdout }
        }
    }

    struct WatchChild {
        child: Child,
        stdout: BufReader<ChildStdout>,
    }

    impl WatchChild {
        fn read_frame(&mut self) -> Value {
            let mut line = String::new();
            let n = self.stdout.read_line(&mut line).unwrap();
            assert!(n > 0, "status --watch exited before emitting a frame");
            let trimmed = line.trim_end();
            assert_no_leaks(trimmed);
            let doc: Value = serde_json::from_str(trimmed).unwrap();
            assert_v2_schema(&doc);
            doc
        }

        fn read_frame_until(&mut self, matches: impl Fn(&Value) -> bool) -> Value {
            (0..16)
                .map(|_| self.read_frame())
                .find(|doc| matches(doc))
                .expect("expected matching status watch frame within 16 updates")
        }

        fn pid(&self) -> u32 {
            self.child.id()
        }

        fn stop(mut self) {
            drop(self.child.kill());
            drop(self.child.wait());
        }
    }

    impl Drop for WatchChild {
        fn drop(&mut self) {
            drop(self.child.kill());
            drop(self.child.wait());
        }
    }

    fn json_u64(v: &Value) -> u64 {
        serde_json::from_value(v.clone()).unwrap()
    }

    fn assert_v2_schema(doc: &Value) {
        let schema = parse_exact_json(STATUS_V2_SCHEMA).unwrap();
        let raw = serde_json::to_string(doc).unwrap();
        let errs = validate_json_schema(&schema, &[], &parse_exact_json(&raw).unwrap());
        assert!(errs.is_empty(), "{raw}: {errs:?}");
    }

    fn spawn_denial_child(locked: &Path) -> GrantedStdioProcess {
        let args = vec![
            String::from("-c"),
            String::from("chmod 0300 \"$1\" && printf 'READY\\n' && IFS= read -r _ || true"),
            String::from("--"),
            locked.to_str().unwrap().to_owned(),
        ];
        let cmd = AllowedCommand::new("/bin/sh", args.clone()).unwrap();
        let kind = PowerKind::Process {
            allowed_execs: vec![cmd],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        let mut child = power.spawn_stdio("/bin/sh", &args).unwrap();
        assert_eq!(child.read_line().unwrap().as_deref(), Some("READY"));
        assert!(fs::read_dir(locked).is_err());
        child
    }

    fn seed_seat_temp(env: &Env, name: &str, seat: &str) -> (PathBuf, u64, u64) {
        let tmp = env
            .state_dir(name)
            .join("seat-roots")
            .join(seat)
            .join("tmp");
        let locked = tmp.join(SENTINEL_DIR);
        fs::create_dir_all(&locked).unwrap();
        fs::write(tmp.join("a-before.bin"), vec![1_u8; 35]).unwrap();
        fs::write(locked.join(SENTINEL_FILE), vec![2_u8; 40]).unwrap();
        fs::write(tmp.join("z-after.bin"), vec![3_u8; 15]).unwrap();
        (locked, 50, 40)
    }

    fn assert_no_leaks(text: &str) {
        for secret in [SENTINEL_DIR, SENTINEL_FILE, "seat-roots", "os error"] {
            assert!(!text.contains(secret), "leaked {secret:?} in:\n{text}");
        }
    }

    fn disk_check(inst: &Value) -> &Value {
        inst["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "disk")
            .unwrap()
    }

    fn assert_denied_phase(env: &Env, expected_state_at_least: u64) {
        let text = env.status_text(&["-i", "alpha", "status"], 0);
        assert!(text.contains("at least"), "{text}");
        assert!(text.contains("[incomplete]"), "{text}");
        assert!(text.contains(REASON), "{text}");
        assert!(!text.contains("STATE_ERROR"), "{text}");
        assert!(!text.contains("[over budget]"), "{text}");
        assert_no_leaks(&text);

        let (raw, doc) = env.status_json(&["-i", "alpha", "status", "--check", "--json"], 1);
        assert_no_leaks(&raw);
        let inst = &doc["instances"][0];
        assert_ne!(inst["host"], "error", "{raw}");
        assert!(inst.get("error").is_none(), "{raw}");
        assert!(inst.get("disk").is_none(), "{raw}");
        let lb = &inst["diskLowerBound"];
        assert_eq!(json_u64(&lb["stateBytesAtLeast"]), expected_state_at_least);
        assert_eq!(lb["overBudget"], Value::Null);
        assert_eq!(lb["reason"], REASON);
        let chk = disk_check(inst);
        assert_eq!(chk["ok"], Value::Bool(false));
        assert!(chk["detail"].as_str().unwrap().contains(REASON), "{chk}");

        let (_, all) = env.status_json(&["status", "--all", "--check", "--json"], 1);
        let alpha = &all["instances"][0];
        let beta = &all["instances"][1];
        assert_eq!(alpha["name"], "alpha");
        assert!(alpha.get("diskLowerBound").is_some());
        assert_eq!(beta["name"], "beta");
        assert!(beta.get("disk").is_some());
        assert!(beta.get("error").is_none());
        assert_eq!(disk_check(beta)["ok"], Value::Bool(true));

        let surf = env.status_text(
            &[
                "-i",
                "alpha",
                "status",
                "--surface",
                "telar.std/surface/terminal/1",
            ],
            0,
        );
        assert!(surf.contains("alpha inbox"), "{surf}");
        assert!(surf.contains("yourTurn"), "{surf}");
    }

    #[test]
    fn status_denied_live_child_and_killed_residue_preserves_status_all_and_surface() {
        let env = Env::new("status-denied-live");
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        env.add_instance("alpha", 1_000_000_000, open_case);
        env.add_instance("beta", 1_000_000_000, open_case);
        let (_, base) = env.status_json(&["-i", "alpha", "status", "--json"], 0);
        let base_state = json_u64(&base["instances"][0]["disk"]["stateBytes"]);

        let (locked, open_bytes, hidden_bytes) = seed_seat_temp(&env, "alpha", "s-000001");
        let mut guard = ModeGuard::new();
        guard.track(locked.clone());
        let mut child = spawn_denial_child(&locked);

        let expected_partial = base_state.saturating_add(open_bytes);
        assert_denied_phase(&env, expected_partial);

        assert!(child.terminate_group());
        drop(child);
        assert!(fs::read_dir(&locked).is_err());

        assert_denied_phase(&env, expected_partial);

        guard.restore_all();
        let (_, restored) = env.status_json(&["-i", "alpha", "status", "--check", "--json"], 0);
        let inst = &restored["instances"][0];
        assert!(inst.get("diskLowerBound").is_none());
        assert_eq!(
            json_u64(&inst["disk"]["stateBytes"]),
            expected_partial.saturating_add(hidden_bytes)
        );
        assert_eq!(disk_check(inst)["ok"], Value::Bool(true));
    }

    #[test]
    fn status_denied_budget_equality_proven_overage_and_restoration() {
        let env = Env::new("status-denied-budget");
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        env.add_instance("alpha", 1_000_000_000, open_case);
        let (locked, _, hidden_bytes) = seed_seat_temp(&env, "alpha", "s-000001");
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o300);

        let (_, initial) = env.status_json(&["-i", "alpha", "status", "--json"], 0);
        let known_total = json_u64(&initial["instances"][0]["diskLowerBound"]["totalBytesAtLeast"]);

        env.set_budget("alpha", known_total);
        let (_, eq_doc) = env.status_json(&["-i", "alpha", "status", "--check", "--json"], 1);
        assert_eq!(
            eq_doc["instances"][0]["diskLowerBound"]["overBudget"],
            Value::Null
        );
        assert_eq!(
            disk_check(&eq_doc["instances"][0])["ok"],
            Value::Bool(false)
        );

        env.set_budget("alpha", known_total.saturating_sub(1));
        let (_, over_doc) = env.status_json(&["-i", "alpha", "status", "--check", "--json"], 1);
        let inst = &over_doc["instances"][0];
        assert_eq!(inst["diskLowerBound"]["overBudget"], Value::Bool(true));
        let detail = disk_check(inst)["detail"].as_str().unwrap();
        assert!(
            detail.contains("disk budget exceeded") && detail.contains(REASON),
            "{detail}"
        );
        let over_text = env.status_text(&["-i", "alpha", "status"], 0);
        assert!(
            over_text.contains("[incomplete]") && over_text.contains("[over budget]"),
            "{over_text}"
        );

        guard.restore_all();
        env.set_budget("alpha", known_total.saturating_add(hidden_bytes));
        let (_, exact_eq) = env.status_json(&["-i", "alpha", "status", "--check", "--json"], 0);
        assert_eq!(
            exact_eq["instances"][0]["disk"]["overBudget"],
            Value::Bool(false)
        );
        assert_eq!(
            disk_check(&exact_eq["instances"][0])["ok"],
            Value::Bool(true)
        );
    }

    type WatchStep = Box<dyn FnOnce()>;

    struct ScriptedWatch {
        events: VecDeque<WatchStep>,
    }

    impl WatchSource for ScriptedWatch {
        fn wait_change(&mut self) -> Result<bool, Refusal> {
            let Some(step) = self.events.pop_front() else {
                return Ok(false);
            };
            step();
            Ok(true)
        }
    }

    #[test]
    fn status_denied_watch_source_emits_only_on_completeness_transition() {
        let env = Env::new("status-denied-watch");
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        let alpha_dir = env.add_instance("alpha", 1_000_000_000, open_case);
        let (locked, _, _) = seed_seat_temp(&env, "alpha", "s-000001");
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o300);

        let sibling = env
            .state_dir("alpha")
            .join("seat-roots/s-000001/tmp/churn.bin");
        let locked_restore = locked.clone();
        let mut events: VecDeque<WatchStep> = VecDeque::new();
        events.push_back(Box::new(move || {
            fs::write(&sibling, vec![9_u8; 25]).unwrap();
        }));
        events.push_back(Box::new(move || {
            fs::set_permissions(&locked_restore, Permissions::from_mode(0o700)).unwrap();
        }));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = watch_status_with_source(
            env.watch_env(&alpha_dir),
            ScriptedWatch { events },
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(code, ExitCode::SUCCESS, "{}", String::from_utf8_lossy(&err));
        let frames: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(frames.len(), 2);
        assert!(frames[0]["instances"][0].get("diskLowerBound").is_some());
        assert!(frames[1]["instances"][0].get("disk").is_some());
        guard.restore_all();
    }

    #[test]
    fn status_denied_out_of_scope_and_real_trail_errors_stay_hard_errors() {
        let env = Env::new("status-denied-scope-errors");
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        env.add_instance("alpha", 1_000_000_000, open_case);
        seed_seat_temp(&env, "alpha", "s-000001");
        let mut guard = ModeGuard::new();
        let out_of_scope = [
            env.state_dir("alpha").join("seat-roots/s-000001/tmp"),
            env.state_dir("alpha").join("seat-roots/s-000001/work/sub"),
            env.state_dir("alpha").join("seat-roots/s-000001/cache/sub"),
            env.state_dir("alpha").join("seat-roots/s-1/tmp/sub"),
            env.share_dir("alpha").join("sub"),
        ];
        for path in out_of_scope {
            fs::create_dir_all(&path).unwrap();
            guard.lock(&path, 0o300);
            let (_, doc) = env.status_json(&["-i", "alpha", "status", "--check", "--json"], 1);
            let inst = &doc["instances"][0];
            assert_eq!(inst["host"], "error", "{}", path.display());
            assert_eq!(inst["error"]["code"], "STATE_ERROR", "{}", path.display());
            assert!(inst.get("disk").is_none() && inst.get("diskLowerBound").is_none());
            guard.restore_all();
        }
        let trail = env.share_dir("alpha").join("trail.sqlite");
        guard.lock(&trail, 0o000);
        let (_, trail_doc) = env.status_json(&["-i", "alpha", "status", "--check", "--json"], 1);
        assert_eq!(trail_doc["instances"][0]["host"], "error");
        guard.restore_all();
    }

    fn run_host_pass(env: &Env, dir: &Path, clock: &mut ManualClock, at_ms: i64) {
        clock.set(TimestampMs::new(at_ms));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = host_once_with_clock(env.watch_env(dir), clock, &mut out, &mut err).unwrap();
        assert_eq!(
            code,
            ExitCode::SUCCESS,
            "stdout={} stderr={}",
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(&err)
        );
    }

    fn case_state(env: &Env, case_id: &str) -> String {
        let out = env
            .telar(&env.outside)
            .args(["-i", "alpha", "case", case_id, "--json"])
            .assert()
            .success()
            .get_output()
            .clone();
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        doc["state"].as_str().unwrap().to_owned()
    }

    fn seat_of_case(env: &Env, case_id: &str) -> String {
        let out = env
            .telar(&env.outside)
            .args(["-i", "alpha", "case", case_id, "--json"])
            .assert()
            .success()
            .get_output()
            .clone();
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        doc["waitingOn"][0]["seat"].as_str().unwrap().to_owned()
    }

    fn pay_case(env: &Env, seat: &str, case_id: &str, text: &str) {
        let file = env.outside.join(format!("{case_id}.json"));
        fs::write(&file, format!("{{\"text\":{text:?}}}")).unwrap();
        env.telar(&env.outside)
            .env("TELAR_SEAT", format!("alpha/{seat}"))
            .args(["answer", case_id, file.to_str().unwrap()])
            .assert()
            .success();
    }

    #[test]
    fn host_denied_unrelated_seat_advances_across_live_kill_and_restore() {
        let env = Env::new("host-denied-progress");
        let cases_js = concat!(
            r#"{ kind: "open", protocol: "job", data: {} }, "#,
            r#"{ kind: "open", protocol: "job", data: {} }, "#,
            r#"{ kind: "open", protocol: "job", data: {} }"#,
        );
        let dir = env.add_instance("alpha", 1_000_000_000, cases_js);
        let mut clock = ManualClock::new(TimestampMs::new(1_796_800_000_000));
        run_host_pass(&env, &dir, &mut clock, 1_796_800_001_000);
        let seat_a = seat_of_case(&env, "c-000001");
        let seat_b = seat_of_case(&env, "c-000002");
        let seat_c = seat_of_case(&env, "c-000003");

        let (locked, _, _) = seed_seat_temp(&env, "alpha", &seat_a);
        let mut guard = ModeGuard::new();
        guard.track(locked.clone());
        let mut child = spawn_denial_child(&locked);

        pay_case(&env, &seat_b, "c-000002", "done during live denial");
        run_host_pass(&env, &dir, &mut clock, 1_796_800_002_000);
        let (_, live_doc) = env.status_json(&["-i", "alpha", "status", "--json"], 0);
        assert!(live_doc["instances"][0].get("diskLowerBound").is_some());
        assert_eq!(live_doc["running"].as_array().unwrap().len(), 2);
        assert_eq!(case_state(&env, "c-000002"), "done");
        assert_eq!(seat_of_case(&env, "c-000001"), seat_a);

        assert!(child.terminate_group());
        drop(child);
        assert!(fs::read_dir(&locked).is_err());

        pay_case(&env, &seat_c, "c-000003", "done after kill residue");
        run_host_pass(&env, &dir, &mut clock, 1_796_800_003_000);
        let (_, residue_doc) = env.status_json(&["-i", "alpha", "status", "--json"], 0);
        assert!(residue_doc["instances"][0].get("diskLowerBound").is_some());
        assert_eq!(residue_doc["running"].as_array().unwrap().len(), 1);
        assert_eq!(case_state(&env, "c-000003"), "done");
        assert_eq!(seat_of_case(&env, "c-000001"), seat_a);

        guard.restore_all();
        run_host_pass(&env, &dir, &mut clock, 1_796_800_004_000);
        let (_, restored) = env.status_json(&["-i", "alpha", "status", "--check", "--json"], 0);
        assert!(restored["instances"][0].get("disk").is_some());
        assert!(restored["instances"][0].get("diskLowerBound").is_none());
    }

    fn setup_host_order(tag: &str) -> (Env, PathBuf, ModeGuard, u64) {
        let env = Env::new(tag);
        let dir = env.add_instance(
            "alpha",
            1_000_000_000,
            r#"{ kind: "open", protocol: "manual", data: {} }"#,
        );
        let mut clock = ManualClock::new(TimestampMs::new(1_796_800_000_000));
        run_host_pass(&env, &dir, &mut clock, 1_796_800_001_000);
        let (_, base) = env.status_json(&["-i", "alpha", "status", "--json"], 0);
        let base_total = json_u64(&base["instances"][0]["disk"]["totalBytes"]);
        let (locked, open_bytes, hidden_bytes) = seed_seat_temp(&env, "alpha", "s-000001");
        let known_total = base_total.saturating_add(open_bytes);
        let exact_total = known_total.saturating_add(hidden_bytes);
        let budget = known_total.saturating_add(20);
        assert!(known_total <= budget);
        assert!(exact_total > budget);
        env.set_budget("alpha", budget);
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o300);
        (env, locked, guard, exact_total)
    }

    #[test]
    fn host_denied_order_a_measure_then_restore_and_order_b_restore_then_measure() {
        let (env_a, locked_a, mut guard_a, expected_exact_a) = setup_host_order("host-order-a");
        let mut trace_a = Vec::new();
        let (_, first_a) = env_a.status_json(&["-i", "alpha", "status", "--check", "--json"], 1);
        trace_a.push("scan_denied");
        let inst_a1 = &first_a["instances"][0];
        assert!(inst_a1.get("disk").is_none());
        assert_eq!(inst_a1["diskLowerBound"]["overBudget"], Value::Null);
        assert_eq!(disk_check(inst_a1)["ok"], Value::Bool(false));

        guard_a.restore_all();
        assert!(fs::read_dir(&locked_a).is_ok());
        trace_a.push("restored");
        let (_, second_a) = env_a.status_json(&["-i", "alpha", "status", "--check", "--json"], 1);
        trace_a.push("scan_exact");
        let inst_a2 = &second_a["instances"][0];
        assert!(inst_a2.get("diskLowerBound").is_none());
        assert_eq!(json_u64(&inst_a2["disk"]["totalBytes"]), expected_exact_a);
        assert_eq!(inst_a2["disk"]["overBudget"], Value::Bool(true));
        assert!(
            disk_check(inst_a2)["detail"]
                .as_str()
                .unwrap()
                .contains("disk budget exceeded")
        );
        assert_eq!(trace_a, vec!["scan_denied", "restored", "scan_exact"]);

        let (env_b, locked_b, mut guard_b, expected_exact_b) = setup_host_order("host-order-b");
        let mut trace_b = Vec::new();
        guard_b.restore_all();
        assert!(fs::read_dir(&locked_b).is_ok());
        trace_b.push("restored");
        let (_, first_b) = env_b.status_json(&["-i", "alpha", "status", "--check", "--json"], 1);
        trace_b.push("scan_exact");
        let inst_b = &first_b["instances"][0];
        assert!(inst_b.get("diskLowerBound").is_none());
        assert_eq!(json_u64(&inst_b["disk"]["totalBytes"]), expected_exact_b);
        assert_eq!(inst_b["disk"]["overBudget"], Value::Bool(true));
        assert!(
            disk_check(inst_b)["detail"]
                .as_str()
                .unwrap()
                .contains("disk budget exceeded")
        );
        assert_eq!(trace_b, vec!["restored", "scan_exact"]);
    }

    fn answer_manual_case(env: &Env, instance: &str, case_id: &str) {
        let seat_out = env
            .telar(&env.outside)
            .args(["-i", instance, "case", case_id, "--json"])
            .assert()
            .success()
            .get_output()
            .clone();
        let doc: Value = serde_json::from_slice(&seat_out.stdout).unwrap();
        let seat = doc["waitingOn"][0]["seat"].as_str().unwrap();
        let file = env.outside.join(format!("{instance}-{case_id}.json"));
        fs::write(&file, r#"{"text":"completed"}"#).unwrap();
        env.telar(&env.outside)
            .env("TELAR_SEAT", format!("{instance}/{seat}"))
            .args(["answer", case_id, file.to_str().unwrap()])
            .assert()
            .success();
    }

    fn setup_watch_pair(tag: &str, alpha_budget: u64) -> (Env, PathBuf, u64, u64) {
        let env = Env::new(tag);
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        env.add_instance("alpha", alpha_budget, open_case);
        env.add_instance("beta", 1_000_000_000, open_case);
        let (_, base) = env.status_json(&["-i", "alpha", "status", "--json"], 0);
        let base_state = json_u64(&base["instances"][0]["disk"]["stateBytes"]);
        let (locked, open_bytes, hidden_bytes) = seed_seat_temp(&env, "alpha", "s-000001");
        let expected_exact = base_state
            .saturating_add(open_bytes)
            .saturating_add(hidden_bytes);
        (
            env,
            locked,
            base_state.saturating_add(open_bytes),
            expected_exact,
        )
    }

    fn assert_partial_with_healthy_beta(
        frame: &Value,
        expected_partial: u64,
        expected_turns: usize,
    ) {
        let alpha = &frame["instances"][0];
        let beta = &frame["instances"][1];
        assert_eq!(alpha["name"], "alpha");
        assert!(alpha.get("error").is_none());
        assert!(alpha.get("disk").is_none());
        assert_eq!(
            json_u64(&alpha["diskLowerBound"]["stateBytesAtLeast"]),
            expected_partial
        );
        assert_eq!(alpha["diskLowerBound"]["overBudget"], Value::Null);
        assert_eq!(alpha["diskLowerBound"]["reason"], REASON);
        assert_eq!(beta["name"], "beta");
        assert!(beta.get("error").is_none());
        assert!(beta.get("disk").is_some());
        assert_eq!(frame["yourTurn"].as_array().unwrap().len(), expected_turns);
    }

    fn assert_tmp_root_denial_fails_watch(env: &Env, guard: &mut ModeGuard, mode: u32) {
        let tmp_root = env.state_dir("alpha").join("seat-roots/s-000001/tmp");
        guard.lock(&tmp_root, mode);
        let out = env
            .telar(&env.outside)
            .args(["-i", "alpha", "status", "--watch", "--json"])
            .assert()
            .code(1)
            .get_output()
            .clone();
        let refusal: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(refusal["error"]["code"], "TRAIL_ERROR");
        guard.restore_all();
    }

    fn assert_alpha_exact_state(frame: &Value, expected_state: u64, expected_over: &Value) {
        let alpha = &frame["instances"][0];
        assert!(alpha.get("diskLowerBound").is_none());
        assert_eq!(json_u64(&alpha["disk"]["stateBytes"]), expected_state);
        assert_eq!(&alpha["disk"]["overBudget"], expected_over);
    }

    fn assert_denial_mode(locked: &Path, inner: &Path, mode: u32) {
        if mode == 0o400 {
            assert!(fs::read_dir(locked).is_ok());
            assert_eq!(
                fs::symlink_metadata(inner).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
        } else {
            assert_eq!(
                fs::read_dir(locked).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
        }
    }

    #[cfg(target_os = "linux")]
    fn dir_ino(path: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).unwrap().ino()
    }

    #[cfg(target_os = "linux")]
    fn parse_inotify_inodes(raw: &str, inodes: &mut BTreeSet<u64>) {
        inodes.extend(
            raw.lines()
                .filter(|line| line.starts_with("inotify "))
                .flat_map(str::split_whitespace)
                .filter_map(|token| token.strip_prefix("ino:"))
                .filter_map(|hex| u64::from_str_radix(hex, 16).ok()),
        );
    }

    #[cfg(target_os = "linux")]
    fn watched_inodes(pid: u32) -> BTreeSet<u64> {
        let mut inodes = BTreeSet::new();
        let Ok(entries) = fs::read_dir(format!("/proc/{pid}/fdinfo")) else {
            return inodes;
        };
        for entry in entries.flatten() {
            if let Ok(raw) = fs::read_to_string(entry.path()) {
                parse_inotify_inodes(&raw, &mut inodes);
            }
        }
        inodes
    }

    #[cfg(target_os = "linux")]
    fn watcher_threads_idle(pid: u32) -> bool {
        let Ok(entries) = fs::read_dir(format!("/proc/{pid}/task")) else {
            return false;
        };
        let (mut saw_futex, mut saw_epoll) = (false, false);
        for entry in entries.flatten() {
            let Ok(wchan) = fs::read_to_string(entry.path().join("wchan")) else {
                return false;
            };
            let sym = wchan.trim();
            if sym.is_empty() || sym == "0" {
                return false;
            }
            if sym.contains("futex") {
                saw_futex = true;
            } else if sym.contains("epoll") || sym.contains("poll") {
                saw_epoll = true;
            }
        }
        saw_futex && saw_epoll
    }

    #[cfg(target_os = "linux")]
    fn wait_watcher_idle(pid: u32) {
        for _ in 0..2_000_000 {
            if watcher_threads_idle(pid) {
                return;
            }
            thread::yield_now();
        }
        panic!("watcher pid {pid} did not reach idle futex+epoll state");
    }

    #[cfg(not(target_os = "linux"))]
    fn wait_watcher_idle(_pid: u32) {}

    fn finish_restore_and_growth(
        watcher: &mut WatchChild,
        guard: &mut ModeGuard,
        locked: &Path,
        inner: &Path,
        expected_exact: u64,
    ) {
        guard.restore_all();
        assert!(fs::read_dir(inner).is_ok());
        let restored = watcher.read_frame_until(|d| d["instances"][0].get("disk").is_some());
        assert_alpha_exact_state(&restored, expected_exact, &Value::Bool(false));
        wait_watcher_idle(watcher.pid());
        #[cfg(target_os = "linux")]
        {
            let after = watched_inodes(watcher.pid());
            assert!(after.contains(&dir_ino(locked)));
            assert!(after.contains(&dir_ino(inner)));
        }
        #[cfg(not(target_os = "linux"))]
        let _ = locked;
        fs::File::create(inner.join("growth.bin"))
            .unwrap()
            .set_len(1_000_000)
            .unwrap();
        let crossed = watcher
            .read_frame_until(|d| d["instances"][0]["disk"]["overBudget"] == Value::Bool(true));
        assert_alpha_exact_state(
            &crossed,
            expected_exact.saturating_add(1_000_000),
            &Value::Bool(true),
        );
    }

    fn run_real_watch_order_a(tag: &str, mode: u32) {
        let (env, locked, expected_partial, expected_exact) = setup_watch_pair(tag, 500_000);
        let inner = locked.join("nested-dir");
        fs::create_dir_all(&inner).unwrap();
        #[cfg(target_os = "linux")]
        let inodes = (dir_ino(&locked), dir_ino(&inner));
        let mut guard = ModeGuard::new();
        guard.lock(&locked, mode);
        assert_denial_mode(&locked, &inner, mode);

        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let first = watcher.read_frame();
        assert_partial_with_healthy_beta(&first, expected_partial, 2);
        #[cfg(target_os = "linux")]
        {
            let before = watched_inodes(watcher.pid());
            assert_eq!(before.contains(&inodes.0), mode == 0o400);
            assert!(!before.contains(&inodes.1));
        }

        answer_manual_case(&env, "beta", "c-000001");
        let after_beta = watcher
            .read_frame_until(|d| d["yourTurn"].as_array().is_some_and(|rows| rows.len() == 1));
        assert_partial_with_healthy_beta(&after_beta, expected_partial, 1);
        wait_watcher_idle(watcher.pid());

        finish_restore_and_growth(&mut watcher, &mut guard, &locked, &inner, expected_exact);
        watcher.stop();
        assert_tmp_root_denial_fails_watch(&env, &mut guard, mode);
    }

    fn run_real_watch_order_b(tag: &str, mode: u32) {
        let (env, locked, expected_partial, expected_exact) = setup_watch_pair(tag, 500_000);
        let inner = locked.join("nested-dir");
        fs::create_dir_all(&inner).unwrap();
        let mut guard = ModeGuard::new();

        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let first = watcher.read_frame();
        assert_alpha_exact_state(&first, expected_exact, &Value::Bool(false));
        assert!(first["instances"][1].get("disk").is_some());
        assert_eq!(first["yourTurn"].as_array().unwrap().len(), 2);
        #[cfg(target_os = "linux")]
        {
            let initial = watched_inodes(watcher.pid());
            assert!(initial.contains(&dir_ino(&locked)));
            assert!(initial.contains(&dir_ino(&inner)));
        }

        guard.lock(&locked, mode);
        assert_denial_mode(&locked, &inner, mode);
        let partial =
            watcher.read_frame_until(|d| d["instances"][0].get("diskLowerBound").is_some());
        assert_partial_with_healthy_beta(&partial, expected_partial, 2);

        answer_manual_case(&env, "beta", "c-000001");
        let after_beta = watcher
            .read_frame_until(|d| d["yourTurn"].as_array().is_some_and(|rows| rows.len() == 1));
        assert_partial_with_healthy_beta(&after_beta, expected_partial, 1);
        wait_watcher_idle(watcher.pid());

        finish_restore_and_growth(&mut watcher, &mut guard, &locked, &inner, expected_exact);
        watcher.stop();
    }

    #[test]
    fn status_denied_real_watch_order_a_denial_before_start() {
        run_real_watch_order_a("real-watch-order-a", 0o300);
    }

    #[test]
    fn status_denied_real_watch_order_b_denial_after_start() {
        run_real_watch_order_b("real-watch-order-b", 0o300);
    }

    #[test]
    fn status_denied_real_watch_order_a_search_denial_0400_before_start() {
        run_real_watch_order_a("real-watch-order-a-0400", 0o400);
    }

    #[test]
    fn status_denied_real_watch_order_b_search_denial_0400_after_start() {
        run_real_watch_order_b("real-watch-order-b-0400", 0o400);
    }
}
