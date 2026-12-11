#[cfg(test)]
mod tests {
    use crate::support::parse_refusal;
    use crate::support::shared_cache_dir;
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_core::case::replay_from_store_with;
    use telar_core::protocol::{ValidatorRegistry, parse_exact_json, validate_json_schema};
    use telar_core::world::{GrantIssuer, NoEvaluators, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_scenario::fixture;
    use telar_scratch::{Scratch, scratch};
    use telar_store::sqlite::SqliteTrailStore;

    const STATUS_SCHEMA: &str = include_str!("../../../../docs/design/telar.status.v2.schema.json");
    const SHOW_V2_SCHEMA: &str = include_str!("../../../../docs/design/telar.show.v2.schema.json");

    struct FakeWorld {
        root: Scratch,
        config_dir: PathBuf,
        xdg_config: PathBuf,
        xdg_data: PathBuf,
        xdg_state: PathBuf,
        log_file: PathBuf,
        state_file: PathBuf,
        check_file: PathBuf,
    }

    impl FakeWorld {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let config_dir = root.join("team-config");
            let xdg_config = root.join("xdg-config");
            let xdg_data = root.join("xdg-data");
            let xdg_state = root.join("xdg-state");
            fs::create_dir_all(&config_dir).unwrap();
            let log_file = root.join("calls.log");
            let state_file = root.join("runner-state.json");
            let check_file = root.join("check-verdict.json");
            Self {
                root,
                config_dir,
                xdg_config,
                xdg_data,
                xdg_state,
                log_file,
                state_file,
                check_file,
            }
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.config_dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_DATA_HOME", &self.xdg_data)
                .env("XDG_STATE_HOME", &self.xdg_state)
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg_state.with_file_name("xdg-cache")),
                );
            cmd
        }

        fn host_once(&self) -> Value {
            self.telar()
                .args(["host", "--once"])
                .assert()
                .code(0)
                .stdout("");
            let out = self
                .telar()
                .args(["status", "--json"])
                .assert()
                .code(0)
                .get_output()
                .stdout
                .clone();
            parse_and_validate_show(&out)
        }

        fn host_show(&self) -> Value {
            let out = self
                .telar()
                .args(["status", "--json"])
                .assert()
                .code(0)
                .get_output()
                .stdout
                .clone();
            parse_and_validate_show(&out)
        }

        fn seat_cmd(&self, addr: &str, cwd: &Path) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(cwd)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("XDG_CONFIG_HOME", &self.xdg_config)
                .env("XDG_DATA_HOME", &self.xdg_data)
                .env("XDG_STATE_HOME", &self.xdg_state)
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg_state.with_file_name("xdg-cache")),
                )
                .env("TELAR_SEAT", addr);
            cmd
        }

        fn read_log(&self) -> String {
            fs::read_to_string(&self.log_file).unwrap_or_default()
        }

        fn case_json(&self, case_id: &str) -> Value {
            let out = self
                .telar()
                .args(["case", case_id, "--json"])
                .assert()
                .code(0)
                .get_output()
                .stdout
                .clone();
            serde_json::from_slice(&out).unwrap()
        }

        fn active_seats(&self, instance: &str) -> Value {
            let root = self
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
            let world =
                replay_from_store_with(&store, &ValidatorRegistry::new(), &mut NoEvaluators)
                    .unwrap();
            let rows: Vec<Value> = world
                .seats()
                .iter()
                .filter(|(_, rec)| rec.as_active().is_some())
                .map(|(sid, rec)| json!({"seat": sid.as_str(), "role": rec.role().as_str()}))
                .collect();
            Value::Array(rows)
        }
    }

    fn parse_and_validate_show(bytes: &[u8]) -> Value {
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let schema = parse_exact_json(STATUS_SCHEMA).unwrap();
        let exact = parse_exact_json(&text).unwrap();
        let errors = validate_json_schema(&schema, &[], &exact);
        assert!(
            errors.is_empty(),
            "{text} breaks telar.status/2: {errors:?}"
        );
        serde_json::from_str(&text).unwrap()
    }

    fn strip_stuck_volatile(value: &Value) -> Value {
        let mut cloned = value.clone();
        for obj in cloned
            .as_array_mut()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object_mut)
        {
            obj.remove("ageMs");
            obj.remove("instance");
        }
        cloned
    }

    fn parse_and_validate_show_v2(bytes: &[u8]) -> Value {
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let schema = parse_exact_json(SHOW_V2_SCHEMA).unwrap();
        let exact = parse_exact_json(&text).unwrap();
        let errors = validate_json_schema(&schema, &[], &exact);
        assert!(errors.is_empty(), "{text} breaks telar.show/2: {errors:?}");
        serde_json::from_str(&text).unwrap()
    }

    fn write_executable(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    const INSTALL_JS: &str = r#"export const declare = {
  type: "declare",
  v: 1,
  name: "acme",
  fills: ["evaluator:acme/evaluator/ok/1"],
  capabilities: [],
};
export const installation = { config: (c) => c };
export { installation as "acme" };

export function call(req) {
  if (req.point === "install:admit") return { type: "answer", id: req.id, value: [] };
  if (req.point === "install:spec") return { type: "answer", id: req.id, value: req.args.config.spec };
  return { type: "answer", id: req.id, value: { ok: true } };
}

export const workSpec = {
  format: "telar.spec/1",
  name: "host-acceptance",
  schemas: {
    empty: { kind: "struct", fields: {} },
    open: { kind: "struct", fields: { title: { schema: { kind: "string", nonEmpty: true } }, note: { optional: true, schema: { kind: "string" } } } },
  },
  classes: { ops: { authorizedRoles: ["worker"], requires: [], admitsImpossible: false } },
  roles: { worker: { view: "all" } },
  checks: {
    "world.moved": { input: "empty" },
    "world.reopen": { input: "empty" },
    "world.done": { input: "empty" },
  },
  actions: {},
  messages: {},
  root: "work",
  protocols: {
    work: {
      states: ["open", "waiting", "done"],
      start: "open",
      final: ["done"],
      data: "open",
      children: [],
      steps: [
        { name: "submit", from: "open", to: "waiting", needs: [{ kind: "answer", roles: ["worker"], shape: "empty" }], then: [] },
        { name: "reopen", from: "waiting", to: "open", needs: [{ kind: "check", check: "world.reopen", args: {} }], then: [], bound: { max: 3, onLimit: "worker" } },
        { name: "finish", from: "waiting", to: "done", needs: [{ kind: "check", check: "world.done", args: {} }], then: [] },
      ],
    },
    watcher: {
      states: ["open", "moved"],
      start: "open",
      final: ["moved"],
      data: "open",
      children: [],
      steps: [
        { name: "move", from: "open", to: "moved", needs: [{ kind: "check", check: "world.moved", args: {} }], then: [] },
      ],
    },
  },
  roster: { seating: {}, caps: {}, grants: {} },
};
"#;

    const FAKE_RUNNER_HELPER: &str = r#"
function handleFakeRunner(req) {
  if (!req.point.startsWith("runner:")) return null;
  const { options = {}, seat, prompt, ref, continuing } = req.args || {};
  const bin = options.bin;
  const run = (args, stdin, env) => {
    const res = JSON.parse(globalThis.__telar_process(JSON.stringify({ executable: bin, args, stdin, env })));
    if (res.ok !== true) return { err: { type: "error", id: req.id, code: res.code || "RUNNER_ERROR", message: res.message || "process failed" } };
    if (res.exitCode !== 0) return { err: { type: "error", id: req.id, code: "RUNNER_ERROR", message: res.stderr || "runner failed" } };
    return { stdout: res.stdout };
  };
  if (req.point === "runner:wake") {
    const env = { TELAR_SEAT: `${seat.installation}/${seat.seat}`, CONTINUING: `${typeof continuing}:${continuing}`, DEBTS: JSON.stringify(req.args.debts) };
    if (ref) {
      const r = run(["tell", ref], prompt, env);
      return r.err || { type: "answer", id: req.id, value: { ref, state: "working" } };
    }
    const prefix = `telar ${seat.installation} ${seat.seat} ·`;
    const listed = run(["list"]);
    if (listed.err) return listed.err;
    const threads = JSON.parse(listed.stdout || "[]");
    const existing = threads.find((t) => typeof t.title === "string" && t.title.startsWith(prefix));
    if (existing) {
      const r = run(["tell", existing.id], prompt, env);
      return r.err || { type: "answer", id: req.id, value: { ref: existing.id, state: "working" } };
    }
    const title = `${prefix} ${seat.role}`;
    const spawned = run(["spawn", title], prompt, env);
    return spawned.err || { type: "answer", id: req.id, value: { ref: spawned.stdout.trim(), state: "working" } };
  }
  if (req.point === "runner:poll") {
    const listed = run(["list"]);
    if (listed.err) return listed.err;
    const threads = JSON.parse(listed.stdout || "[]");
    const row = threads.find((t) => t.id === ref);
    if (!row) return { type: "answer", id: req.id, value: { ref, state: "ended" } };
    const work = row.completedTurns > 0
      ? [{ id: `completedTurns:${row.completedTurns}`, startedAt: "2026-01-01T00:00:00.000Z", endedAt: "2026-01-01T00:00:01.000Z" }]
      : [];
    const holder = typeof row.rotations === "string" ? { holder: { rotations: row.rotations } } : {};
    return { type: "answer", id: req.id, value: { ref: row.id, state: row.status === "idle" ? "idle" : "working", work, ...holder } };
  }
  if (req.point === "runner:end") {
    const ended = run(["archive", ref]);
    return ended.err || { type: "answer", id: req.id, value: {} };
  }
  return null;
}
"#;

    fn with_fake_runner_fills(base_js: &str) -> String {
        let with_caps = base_js.replace("capabilities: [],", r#"capabilities: ["process"],"#);
        let with_fills = if with_caps.contains(r#"fills: ["evaluator:acme/evaluator/ok/1"],"#) {
            with_caps.replace(
                r#"fills: ["evaluator:acme/evaluator/ok/1"],"#,
                r#"fills: ["evaluator:acme/evaluator/ok/1", "runner:wake", "runner:poll", "runner:end"],"#,
            )
        } else if with_caps.contains(r#"fills: ["hook:gated.send"],"#) {
            with_caps.replace(
                r#"fills: ["hook:gated.send"],"#,
                r#"fills: ["hook:gated.send", "runner:wake", "runner:poll", "runner:end"],"#,
            )
        } else {
            with_caps.replace(
                "fills: [],",
                r#"fills: ["runner:wake", "runner:poll", "runner:end"],"#,
            )
        };
        let with_call = with_fills.replace(
            "export function call(req) {",
            "export function call(req) {\n  const runnerReply = handleFakeRunner(req);\n  if (runnerReply) return runnerReply;",
        );
        format!("{FAKE_RUNNER_HELPER}\n{with_call}")
    }

    fn write_locked_installation(world: &FakeWorld, body: &str) {
        fs::write(world.config_dir.join("installation.js"), body).unwrap();
        world
            .telar()
            .args(["init", "./installation.js"])
            .assert()
            .code(0);
    }

    fn write_installation_module(world: &FakeWorld) {
        write_locked_installation(world, &with_fake_runner_fills(INSTALL_JS));
    }

    fn write_fake_runner(world: &FakeWorld) -> PathBuf {
        let bin = world.root.join("fake-runner");
        let script = format!(
            concat!(
                "#!/bin/sh\n",
                "set -eu\n",
                "STATE='{}'\n",
                "LOG='{}'\n",
                "sub=\"$1\"\n",
                "case \"$sub\" in\n",
                "  list)\n",
                "    if [ -f \"$STATE\" ]; then cat \"$STATE\"; else printf '[]\\n'; fi\n",
                "    ;;\n",
                "  spawn)\n",
                "    title=\"$2\"; prompt=\"$(cat)\"\n",
                "    printf 'SPAWN seat=%s continuing=%s debts=%s title=%s prompt=%s\\n' \"${{TELAR_SEAT:-}}\" \"${{CONTINUING:-}}\" \"${{DEBTS:-}}\" \"$title\" \"$(printf '%s' \"$prompt\" | tr '\\n' '|')\" >> \"$LOG\"\n",
                "    printf '[{{\"id\":\"thread-1\",\"title\":\"%s\",\"status\":\"active\",\"completedTurns\":0}}]\\n' \"$title\" > \"$STATE\"\n",
                "    printf 'thread-1\\n'\n",
                "    ;;\n",
                "  tell)\n",
                "    tid=\"$2\"; body=\"$(cat)\"\n",
                "    printf 'TELL thread=%s seat=%s continuing=%s debts=%s body=%s\\n' \"$tid\" \"${{TELAR_SEAT:-}}\" \"${{CONTINUING:-}}\" \"${{DEBTS:-}}\" \"$(printf '%s' \"$body\" | tr '\\n' '|')\" >> \"$LOG\"\n",
                "    ;;\n",
                "  archive)\n",
                "    printf 'ARCHIVE thread=%s\\n' \"$2\" >> \"$LOG\"\n",
                "    ;;\n",
                "esac\n"
            ),
            world.state_file.display(),
            world.log_file.display()
        );
        write_executable(&bin, &script);
        bin
    }

    fn write_fake_checker(world: &FakeWorld) -> PathBuf {
        let bin = world.root.join("fake-check");
        let script = format!(
            concat!(
                "#!/bin/sh\n",
                "set -eu\n",
                "input=\"$(cat)\"\n",
                "if [ ! -f '{}' ]; then printf '{{\"ok\":null}}\\n'; exit 0; fi\n",
                "want=\"$(cat '{}')\"\n",
                "case \"$input\" in\n",
                "  *\"$want\"*) printf '{{\"ok\":true}}\\n' ;;\n",
                "  *) printf '{{\"ok\":null}}\\n' ;;\n",
                "esac\n"
            ),
            world.check_file.display(),
            world.check_file.display()
        );
        write_executable(&bin, &script);
        bin
    }

    fn write_runner_config(world: &FakeWorld, runner_bin: &Path, check_bin: &Path) {
        write_installation_module(world);
        let bin = runner_bin.to_str().unwrap();
        let cfg = format!(
            r#"import {{ workSpec }} from "./installation.js";

const spec = {{
  ...workSpec,
  roster: {{ seating: {{}}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }} }},
}};

export default {{
  name: "acme",
  spec,
  initialCases: [
    {{ kind: "open", protocol: "work", data: {{ title: "Ship host" }} }},
    {{ kind: "open", protocol: "watcher", data: {{ title: "Other case" }} }},
  ],
  seating: {{
    runner: "acme/runner/fake/1",
    options: {{ bin: {bin:?} }},
  }},
  checks: {{ command: [{:?}] }},
}};
"#,
            check_bin.to_str().unwrap()
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn set_fake_thread(world: &FakeWorld, status: &str, turns: u64) {
        let json = json!([{
            "id": "thread-1",
            "title": "telar acme s-000001 · worker",
            "status": status,
            "completedTurns": turns,
        }]);
        fs::write(&world.state_file, format!("{json}\n")).unwrap();
    }

    fn assert_wake_debts_match_prompt(line: &str, want: &Value) {
        let raw = line
            .split(" debts=")
            .nth(1)
            .and_then(|rest| rest.split(" title=").next())
            .and_then(|rest| rest.split(" body=").next())
            .unwrap_or_else(|| panic!("no debts in: {line}"));
        let debts: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(&debts, want, "{line}");
        let named = line.matches(" owes `").count();
        assert_eq!(debts.as_array().unwrap().len(), named, "{line}");
        for debt in debts.as_array().unwrap() {
            let owed = format!(
                "- {} owes `{}` on case {}",
                debt["role"].as_str().unwrap(),
                debt["shape"].as_str().unwrap(),
                debt["case"].as_str().unwrap()
            );
            assert!(line.contains(&owed), "{owed} not in: {line}");
        }
    }

    fn tell_lines(world: &FakeWorld) -> Vec<String> {
        world
            .read_log()
            .lines()
            .filter(|l| l.starts_with("TELL "))
            .map(ToOwned::to_owned)
            .collect()
    }

    fn assert_incident_4_and_no_repeat(world: &FakeWorld) {
        set_fake_thread(world, "active", 0);
        fs::write(&world.check_file, "world.moved").unwrap();
        let moved_view = world.host_once();
        assert_eq!(moved_view["stuck"], json!([]));
        assert_eq!(tell_lines(world).len(), 0);

        set_fake_thread(world, "active", 0);
        drop(world.host_once());
        assert_eq!(tell_lines(world).len(), 0);

        set_fake_thread(world, "idle", 1);
        let stuck_view = world.host_once();
        assert_eq!(tell_lines(world).len(), 0);
        assert_eq!(stuck_view["stuck"].as_array().unwrap().len(), 1);
        assert_eq!(stuck_view["stuck"][0]["case"], json!("c-000001"));
        assert_eq!(stuck_view["stuck"][0]["role"], json!("worker"));
        let case_status = world.case_json("c-000001")["status"].clone();
        assert_eq!(case_status["seat"], json!("s-000001"));
        assert_eq!(case_status["thread"], json!("thread-1"));
        assert_eq!(
            strip_stuck_volatile(&world.host_show()["stuck"]),
            strip_stuck_volatile(&stuck_view["stuck"])
        );

        set_fake_thread(world, "idle", 2);
        drop(world.host_once());
        assert_eq!(tell_lines(world).len(), 0);
    }

    fn assert_recurrence_and_close(world: &FakeWorld, seat_cwd: &Path) {
        let payload = world.root.join("empty.json");
        fs::write(&payload, "{}\n").unwrap();
        world
            .seat_cmd("acme/s-000001", seat_cwd)
            .args(["answer", "c-000001"])
            .arg(&payload)
            .assert()
            .code(0);

        fs::remove_file(&world.check_file).unwrap();
        let clear_view = world.host_once();
        assert_eq!(clear_view["stuck"], json!([]));
        assert_eq!(tell_lines(world).len(), 0);

        fs::write(&world.check_file, "world.reopen").unwrap();
        drop(world.host_once());
        let tells = tell_lines(world);
        assert_eq!(tells.len(), 1);
        assert!(tells[0].contains("you have work."));
        assert!(
            tells[0].contains(" continuing=boolean:false "),
            "{}",
            tells[0]
        );

        world
            .seat_cmd("acme/s-000001", seat_cwd)
            .args(["answer", "c-000001"])
            .arg(&payload)
            .assert()
            .code(0);
        fs::write(&world.check_file, "world.done").unwrap();
        let done_view = world.host_once();
        assert_eq!(done_view["running"], json!([]));
        assert_eq!(world.active_seats("acme"), json!([]));
        assert!(world.read_log().contains("ARCHIVE thread=thread-1"));
    }

    fn assert_spawn_prompt_once(log: &str) {
        let telar_exe = fs::canonicalize(env!("CARGO_BIN_EXE_telar"))
            .unwrap_or_else(|_| PathBuf::from(env!("CARGO_BIN_EXE_telar")));
        let expected_show = format!("TELAR_SEAT=acme/s-000001 {} show", telar_exe.display());
        let raw_show = format!(
            "TELAR_SEAT=acme/s-000001 {} show",
            env!("CARGO_BIN_EXE_telar")
        );
        let spawn_line = log
            .lines()
            .find(|l| l.starts_with("SPAWN seat=acme/s-000001"))
            .unwrap_or_else(|| panic!("missing SPAWN line in: {log}"));
        let show_count = spawn_line
            .matches(&expected_show)
            .count()
            .max(spawn_line.matches(&raw_show).count());
        assert!(
            spawn_line.contains("You are seat acme/s-000001 of a telar installation.")
                && show_count == 1,
            "unexpected spawn log: {spawn_line}"
        );
    }

    fn worker_debt() -> Value {
        json!([{"case": "c-000001", "role": "worker", "shape": "empty"}])
    }

    fn status_text(world: &FakeWorld) -> String {
        let out = world.telar().arg("status").assert().code(0);
        String::from_utf8(out.get_output().stdout.clone()).unwrap()
    }

    #[test]
    fn status_shows_a_seat_rotations_in_text_and_json_only_when_its_runner_records_them() {
        let world = FakeWorld::new("host-runner-rotations");
        let runner_bin = write_fake_runner(&world);
        let check_bin = write_fake_checker(&world);
        write_runner_config(&world, &runner_bin, &check_bin);

        let unrecorded = world.host_once();
        assert!(
            unrecorded["instances"][0].get("rotatedSeats").is_none(),
            "{unrecorded}"
        );
        assert!(!status_text(&world).contains("rotated"));

        let rows = json!([{
            "id": "thread-1",
            "title": "telar acme s-000001 · worker",
            "status": "active",
            "completedTurns": 0,
            "rotations": "3",
        }]);
        fs::write(&world.state_file, format!("{rows}\n")).unwrap();
        let recorded = world.host_once();
        let rotated = recorded["instances"][0]["rotatedSeats"].as_array().unwrap();
        assert_eq!(rotated.len(), 1, "{recorded}");
        assert_eq!(rotated[0]["role"], json!("worker"));
        assert_eq!(rotated[0]["rotations"], json!(3));
        let text = status_text(&world);
        assert!(
            text.lines().any(|l| l.contains("rotated")
                && l.contains("worker")
                && l.contains("3 rotations")),
            "{text}"
        );
        assert!(!text.contains("s-000001"), "{text}");
    }

    #[test]
    fn outside_host_once_proves_h1_h2_h3_and_replays_incident_4_on_runner_world() {
        let world = FakeWorld::new("host-runner-outside");
        let runner_bin = write_fake_runner(&world);
        let check_bin = write_fake_checker(&world);
        write_runner_config(&world, &runner_bin, &check_bin);

        let initial = world.host_once();
        assert_eq!(initial["stuck"], json!([]));
        assert_eq!(
            world.active_seats("acme"),
            json!([{"seat": "s-000001", "role": "worker"}])
        );
        assert!(world.config_dir.join("telar.lock").exists());
        assert!(world.xdg_config.join("telar/acme/host.json").exists());
        assert!(world.xdg_data.join("telar/acme/trail.sqlite").exists());
        assert!(
            world
                .xdg_state
                .join("telar/acme/turns/s-000001.json")
                .exists()
        );
        assert_spawn_prompt_once(&world.read_log());
        let log = world.read_log();
        let spawn = log.lines().find(|l| l.starts_with("SPAWN ")).unwrap();
        assert_wake_debts_match_prompt(spawn, &worker_debt());
        assert!(
            world
                .read_log()
                .contains("SPAWN seat=acme/s-000001 continuing=boolean:false ")
        );

        let seat_cwd = world.root.join("unrelated-repo");
        fs::create_dir_all(&seat_cwd).unwrap();
        let seat_out = world
            .seat_cmd("acme/s-000001", &seat_cwd)
            .args(["show", "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let seat_view = parse_and_validate_show_v2(&seat_out);
        assert_eq!(seat_view["seat"]["id"], json!("s-000001"));
        assert_eq!(seat_view["debts"].as_array().unwrap().len(), 1);

        assert_incident_4_and_no_repeat(&world);
        assert_recurrence_and_close(&world, &seat_cwd);
    }

    fn write_std_claude_install(world: &FakeWorld, name: &str) {
        let work_spec = INSTALL_JS.split_once("export const workSpec").unwrap().1;
        let fake_def = concat!(
            "const fakeRunner = defineRunner({ id: \"acme/runner/fake/1\", ",
            "options: { \"~standard\": { version: 1, vendor: \"t\", validate: (v) => ({ value: v ?? {} }) } }, ",
            "wake: ({ options }, p) => { p.process({ executable: options.bin ?? \"fake-agent\", args: [\"spawn\"] }); return { ref: \"t-1\", state: \"idle\" }; }, ",
            "poll: ({ ref }) => ({ ref, state: \"idle\" }), end: () => {} });\n",
        );
        let runners = if name == "acme" {
            "[claudeCodeRunner, fakeRunner]"
        } else {
            "[claudeCodeRunner]"
        };
        let install = format!(
            r#"import {{ defineInstallation, defineRunner }} from "telar/spec";
import {{ claudeCodeRunner }} from "telar/std";
export const workSpec{work_spec}
{fake_def}export const {name} = defineInstallation({{ name: {name:?}, capabilities: ["process"], runners: {runners}, spec: (c) => c.spec ?? workSpec }});
export const {{ declare, call }} = {name};
"#
        );
        fs::write(world.config_dir.join("installation.js"), install).unwrap();
        world
            .telar()
            .args(["init", "./installation.js"])
            .assert()
            .code(0);
    }

    fn write_claude_setup(world: &FakeWorld) -> PathBuf {
        write_std_claude_install(world, "beta");
        let telar_bin = PathBuf::from(env!("CARGO_BIN_EXE_telar"));
        let bin_dir = world.root.join("claude-bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let fake_claude = bin_dir.join("claude");
        let script = format!(
            concat!(
                "#!/bin/sh\n",
                "set -eu\n",
                "shown=\"$('{}' show)\"\n",
                "printf 'CLAUDE seat=%s args=%s shown=%s\\n' \"${{TELAR_SEAT:-}}\" \"$(printf '%s' \"$*\" | tr '\\n' '|')\" \"$(printf '%s' \"$shown\" | tr '\\n' ' ')\" >> '{}'\n",
                "printf '{{\"session_id\":\"sess_1\",\"total_cost_usd\":0.15,\"usage\":{{\"input_tokens\":40,\"output_tokens\":10}}}}\\n'\n"
            ),
            telar_bin.display(),
            world.log_file.display()
        );
        write_executable(&fake_claude, &script);
        let cfg = r#"import { workSpec } from "./installation.js";

const claudeSpec = {
  ...workSpec,
  roster: {
    seating: {},
    caps: {},
    grants: { "telar.std": { process: [{ executable: "claude", argsPrefix: [] }] } },
  },
};

export default {
  name: "beta",
  spec: claudeSpec,
  initialCases: [
    { kind: "open", protocol: "work", data: { title: "Claude turn" } },
  ],
  seating: {
    runner: "telar.std/runner/claude-code/1",
    options: { model: "sonnet" },
  },
};
"#;
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
        bin_dir
    }

    #[test]
    fn outside_host_once_with_claude_runner_sets_telar_seat_and_replays_incident_4() {
        let world = FakeWorld::new("host-claude-outside");
        let bin_dir = write_claude_setup(&world);
        let path_env = format!("{}:/usr/bin:/bin", bin_dir.display());
        let host_with_path = || {
            world
                .telar()
                .env("PATH", &path_env)
                .args(["host", "--once"])
                .assert()
                .code(0)
                .stdout("");
            let out = world
                .telar()
                .env("PATH", &path_env)
                .args(["status", "--json"])
                .assert()
                .code(0)
                .get_output()
                .stdout
                .clone();
            parse_and_validate_show(&out)
        };

        let p1 = host_with_path();
        assert_eq!(p1["stuck"], json!([]));
        assert_eq!(world.read_log().lines().count(), 1);
        assert!(world.read_log().contains("CLAUDE seat=beta/s-000001"));
        assert!(world.read_log().contains("c-000001"));

        let p2 = host_with_path();
        assert_eq!(p2["stuck"].as_array().unwrap().len(), 1);
        assert_eq!(p2["stuck"][0]["case"], json!("c-000001"));
        assert_eq!(
            world.case_json("c-000001")["status"]["seat"],
            json!("s-000001")
        );
        assert_eq!(world.read_log().lines().count(), 1);

        let p3 = host_with_path();
        assert_eq!(
            strip_stuck_volatile(&p3["stuck"]),
            strip_stuck_volatile(&p2["stuck"])
        );
        assert_eq!(world.read_log().lines().count(), 1);
    }

    #[test]
    fn host_refuses_legacy_context_flags() {
        let world = FakeWorld::new("host-flags");
        for flag in ["--trail", "--spec", "--installation", "--plugin"] {
            world.telar().args(["host", flag, "value"]).assert().code(2);
        }
    }

    const ACK_INSTALL_JS: &str = r#"export const declare = {
  type: "declare",
  v: 1,
  name: "ack-app",
  fills: [],
  capabilities: [],
};
export const installation = { config: (c) => c };
export { installation as "ack-app" };

export function call(req) {
  if (req.point === "install:admit") return { type: "answer", id: req.id, value: [] };
  if (req.point === "install:spec") return { type: "answer", id: req.id, value: req.args.config.spec };
  return { type: "answer", id: req.id, value: { ok: true } };
}

export const ackSpec = {
  format: "telar.spec/1",
  name: "ack-acceptance",
  schemas: {
    empty: { kind: "struct", fields: {} },
    note: { kind: "struct", fields: { text: { schema: { kind: "string", nonEmpty: true } } } },
    reply: { kind: "struct", fields: { confirmed: { schema: { kind: "boolean" } } } },
  },
  classes: { ops: { authorizedRoles: ["worker"], requires: [], admitsImpossible: false } },
  roles: { worker: { view: "all" } },
  checks: {},
  actions: {},
  messages: {
    confirm: {
      payload: "note",
      template: "{{text}}",
      ack: { kind: "answer", shape: "reply", within: 60000, onMiss: [{ kind: "redeliver" }] },
    },
  },
  root: "work",
  protocols: {
    work: {
      states: ["open", "asked", "done"],
      start: "open",
      final: ["done"],
      data: "empty",
      children: [],
      steps: [
        {
          name: "ask",
          from: "open",
          to: "asked",
          needs: [],
          then: [{ kind: "emit-message", messageKind: "confirm", toRole: "worker", payloadMap: { text: { $literal: "confirm this" } } }],
        },
        {
          name: "finish",
          from: "asked",
          to: "done",
          needs: [{ kind: "answer", roles: ["worker"], shape: "empty" }],
          then: [],
        },
      ],
    },
  },
  roster: { seating: {}, caps: {}, grants: {} },
};
"#;

    fn write_ack_setup(world: &FakeWorld, runner_bin: &Path) {
        write_locked_installation(world, &with_fake_runner_fills(ACK_INSTALL_JS));
        let bin = runner_bin.to_str().unwrap();
        let cfg = format!(
            r#"import {{ ackSpec }} from "./installation.js";

const spec = {{
  ...ackSpec,
  roster: {{ seating: {{}}, caps: {{}}, grants: {{ "ack-app": {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }} }},
}};

export default {{
  name: "ack-app",
  spec,
  initialCases: [
    {{ kind: "open", protocol: "work", data: {{}} }},
  ],
  seating: {{
    runner: "ack-app/runner/fake/1",
    options: {{ bin: {bin:?} }},
  }},
}};
"#
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn seat_json(world: &FakeWorld, args: &[&str]) -> Value {
        let out = world
            .seat_cmd("ack-app/s-000001", &world.root)
            .args(args)
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).unwrap()
    }

    fn assert_message_ack_answer(world: &FakeWorld, msg_id: &str) {
        let msg_draft = seat_json(world, &["answer", msg_id]);
        assert_eq!(msg_draft["debt"]["message"], json!(msg_id));
        assert_eq!(msg_draft["debt"]["shape"], json!("reply"));

        let ack_file = world.root.join("ack.json");
        fs::write(&ack_file, r#"{"confirmed":true}"#).unwrap();
        let dry = seat_json(
            world,
            &["answer", msg_id, ack_file.to_str().unwrap(), "--dry-run"],
        );
        assert_eq!(dry["ok"], json!(true));
        assert_eq!(
            seat_json(world, &["show", "--json"])["debts"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        world
            .seat_cmd("ack-app/s-000001", &world.root)
            .args(["answer", msg_id, ack_file.to_str().unwrap()])
            .assert()
            .code(0);
        assert_eq!(
            seat_json(world, &["show", "--json"])["debts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn seat_answer_distinguishes_case_and_message_ids_and_refuses_message_flag() {
        let world = FakeWorld::new("seat-answer-ids");
        let runner_bin = write_fake_runner(&world);
        write_ack_setup(&world, &runner_bin);
        drop(world.host_once());

        for bad in [
            vec!["answer", "--message", "f-000001"],
            vec!["answer", "c-000001", "--message", "f-000001"],
        ] {
            world
                .seat_cmd("ack-app/s-000001", &world.root)
                .args(&bad)
                .assert()
                .code(2);
        }

        let before = seat_json(&world, &["show", "--json"]);
        let debts = before["debts"].as_array().unwrap();
        assert_eq!(debts.len(), 2);
        let msg_id = debts
            .iter()
            .find_map(|d| d.get("message").and_then(Value::as_str))
            .unwrap()
            .to_owned();
        assert_message_ack_answer(&world, &msg_id);

        let case_draft = seat_json(&world, &["answer", "c-000001"]);
        assert!(case_draft["debt"].get("message").is_none());
        assert_eq!(case_draft["debt"]["shape"], json!("empty"));

        let empty_file = world.root.join("empty.json");
        fs::write(&empty_file, "{}\n").unwrap();
        world
            .seat_cmd("ack-app/s-000001", &world.root)
            .args(["answer", "c-000001", empty_file.to_str().unwrap()])
            .assert()
            .code(0);
        assert_eq!(seat_json(&world, &["show", "--json"])["debts"], json!([]));
    }

    const GATED_INSTALL_JS: &str = r#"export const declare = {
  type: "declare",
  v: 1,
  name: "gated",
  capabilities: [],
  opens: [],
  fills: ["hook:gated.send"],
  wraps: [],
};
export const installation = { config: (c) => c };
export { installation as "gated" };

export function call(req) {
  if (req.point === "install:admit") return { type: "answer", id: req.id, value: [] };
  if (req.point === "install:spec") return { type: "answer", id: req.id, value: req.args.config.spec };
  if (req.point === "hook:gated.send") {
    if (req.args && req.args.rendered === "blocked") {
      return { type: "answer", id: req.id, value: { allow: false, reason: "blocked by hook" } };
    }
    return { type: "answer", id: req.id, value: { allow: true } };
  }
  return { type: "error", id: req.id, code: "UNKNOWN_POINT", message: String(req.point) };
}

export const gatedSpec = {
  format: "telar.spec/1",
  name: "gated-acceptance",
  schemas: {
    empty: { kind: "struct", fields: {} },
    note: { kind: "struct", fields: { text: { schema: { kind: "string", nonEmpty: true } } } },
  },
  classes: { ops: { authorizedRoles: ["worker"], requires: [], admitsImpossible: false } },
  roles: { worker: { view: "all" } },
  checks: {},
  actions: {},
  messages: {
    notice: {
      payload: "note",
      template: "{{text}}",
      ack: { kind: "read", within: 60000, onMiss: [{ kind: "redeliver" }] },
    },
  },
  hooks: { send: "gated.send" },
  root: "work",
  protocols: {
    work: {
      states: ["open", "asked", "done"],
      start: "open",
      final: ["done"],
      data: "note",
      children: [],
      steps: [
        {
          name: "notify",
          from: "open",
          to: "asked",
          needs: [],
          then: [{ kind: "emit-message", messageKind: "notice", toRole: "worker", payloadMap: { text: { $field: "text" } } }],
        },
        {
          name: "finish",
          from: "asked",
          to: "done",
          needs: [{ kind: "answer", roles: ["worker"], shape: "empty" }],
          then: [],
        },
      ],
    },
  },
  roster: { seating: {}, caps: {}, grants: {} },
};
"#;

    #[derive(Clone, Copy)]
    enum HookFill {
        Present,
        Missing,
    }

    fn write_gated_setup(world: &FakeWorld, runner_bin: &Path, text: &str, hook: HookFill) {
        let base = match hook {
            HookFill::Present => GATED_INSTALL_JS.to_owned(),
            HookFill::Missing => {
                GATED_INSTALL_JS.replace(r#"fills: ["hook:gated.send"]"#, "fills: []")
            }
        };
        write_locked_installation(world, &with_fake_runner_fills(&base));
        let bin = runner_bin.to_str().unwrap();
        let cfg = format!(
            r#"import {{ gatedSpec }} from "./installation.js";

const spec = {{
  ...gatedSpec,
  roster: {{ seating: {{}}, caps: {{}}, grants: {{ gated: {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }} }},
}};

export default {{
  name: "gated",
  spec,
  initialCases: [
    {{ kind: "open", protocol: "work", data: {{ text: {text:?} }} }},
  ],
  seating: {{
    runner: "gated/runner/fake/1",
    options: {{ bin: {bin:?} }},
  }},
}};
"#
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    #[test]
    fn host_once_wires_send_gate_from_empty_home_for_installation_with_send_hook() {
        let missing = FakeWorld::new("host-send-gate-missing");
        let missing_bin = write_fake_runner(&missing);
        write_gated_setup(&missing, &missing_bin, "approved", HookFill::Missing);
        let err = missing
            .telar()
            .args(["host", "--once"])
            .assert()
            .code(1)
            .get_output()
            .stdout
            .clone();
        assert!(String::from_utf8(err).unwrap().contains("PLUGIN_REQUIRED"));
        assert!(!missing.xdg_data.join("telar/gated/trail.sqlite").exists());

        let world = FakeWorld::new("host-send-gate-empty-home");
        let runner_bin = write_fake_runner(&world);
        write_gated_setup(&world, &runner_bin, "blocked", HookFill::Present);
        let view = world.host_once();
        assert_eq!(view["format"], json!("telar.status/2"));
        assert!(world.config_dir.join("telar.lock").exists());
        assert!(world.xdg_data.join("telar/gated/trail.sqlite").exists());
        assert_eq!(
            world.active_seats("gated"),
            json!([{"seat": "s-000001", "role": "worker"}])
        );
    }

    #[test]
    fn seat_commands_load_installation_from_host_json_config_dir_not_cwd() {
        let world = FakeWorld::new("host-seat-config-dir");
        let runner_bin = write_fake_runner(&world);
        write_gated_setup(&world, &runner_bin, "approved", HookFill::Present);
        let view = world.host_once();
        assert_eq!(view["format"], json!("telar.status/2"));

        let unrelated = world.root.join("unrelated-repo");
        fs::create_dir_all(&unrelated).unwrap();
        fs::write(
            unrelated.join("telar.config.ts"),
            "import { broken } from \"./does-not-exist.js\";\nexport default broken;\n",
        )
        .unwrap();

        let show_out = world
            .seat_cmd("gated/s-000001", &unrelated)
            .args(["show", "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let shown = parse_and_validate_show_v2(&show_out);
        assert_eq!(shown["format"], json!("telar.show/2"));
        assert_eq!(shown["unread"][0]["delivery"], json!("delivered"));
        assert_eq!(shown["unread"][0]["read"], json!(false));
        let msg_id = shown["unread"][0]["message"].as_str().unwrap().to_owned();

        world
            .seat_cmd("gated/s-000001", &unrelated)
            .args(["read", &msg_id])
            .assert()
            .code(0);

        let empty_file = world.root.join("empty.json");
        fs::write(&empty_file, "{}\n").unwrap();
        world
            .seat_cmd("gated/s-000001", &unrelated)
            .args(["answer", "c-000001", empty_file.to_str().unwrap()])
            .assert()
            .code(0);

        let after_out = world
            .seat_cmd("gated/s-000001", &unrelated)
            .args(["show", "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let after = parse_and_validate_show_v2(&after_out);
        assert_eq!(after["debts"], json!([]));
        assert_eq!(after["unread"], json!([]));
    }

    fn unknown_seat_refusal(world: &FakeWorld, addr: &str, verb: &[&str]) -> Value {
        let out = world
            .seat_cmd(addr, &world.config_dir)
            .args(verb)
            .assert()
            .code(1)
            .get_output()
            .stdout
            .clone();
        let refusal = parse_refusal(&out);
        assert_eq!(refusal["code"], json!("UNKNOWN_SEAT"), "{refusal}");
        assert!(refusal["fix"].as_str().unwrap().contains("TELAR_SEAT"));
        refusal
    }

    #[test]
    fn seat_verbs_refuse_an_unknown_seat_with_a_code_and_a_fix() {
        let world = FakeWorld::new("host-unknown-seat");
        for verb in [
            &["show"][..],
            &["read", "f-000001"],
            &["answer", "c-000001"],
        ] {
            let refusal = unknown_seat_refusal(&world, "gated/s-000001", verb);
            assert!(refusal["message"].as_str().unwrap().contains("no trail"));
            assert!(refusal["fix"].as_str().unwrap().contains("telar host"));
        }

        let runner_bin = write_fake_runner(&world);
        write_gated_setup(&world, &runner_bin, "approved", HookFill::Present);
        drop(world.host_once());
        let refusal = unknown_seat_refusal(&world, "gated/s-000099", &["show"]);
        assert_eq!(refusal["message"], json!("the trail has no seat s-000099"));
    }

    fn extract_backtick_commands(prompt: &str) -> Vec<String> {
        prompt
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|s| s.starts_with("TELAR_SEAT="))
            .map(ToOwned::to_owned)
            .collect()
    }

    fn run_seat_shell(cmd: &str, cwd: &Path, home: &Path) -> Vec<u8> {
        Command::new("/bin/sh")
            .current_dir(cwd)
            .env_clear()
            .env("HOME", home)
            .args(["-c", cmd])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone()
    }

    #[test]
    fn spawned_seat_runs_kickoff_commands_with_empty_env_and_path() {
        let world = FakeWorld::new("host-seat-kickoff-empty-env");
        let runner_bin = write_fake_runner(&world);
        write_gated_setup(&world, &runner_bin, "approved", HookFill::Present);

        let fake_home = world.root.join("home");
        fs::create_dir_all(&fake_home).unwrap();
        let with_home = |args: &[&str]| {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&world.config_dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &fake_home)
                .args(args);
            cmd.assert().code(0).get_output().stdout.clone()
        };
        assert_eq!(with_home(&["host", "--once"]), b"");
        let view = parse_and_validate_show(&with_home(&["status", "--json"]));
        assert_eq!(view["format"], json!("telar.status/2"));

        let kickoff = world.read_log();
        let cmds = extract_backtick_commands(&kickoff);
        assert_eq!(cmds.len(), 3, "expected show, read, answer in: {kickoff}");
        let (show_cmd, read_tpl, answer_tpl) = (&cmds[0], &cmds[1], &cmds[2]);
        assert!(show_cmd.starts_with("TELAR_SEAT=gated/s-000001 "));
        assert!(show_cmd.ends_with(" show"));

        let unrelated = world.root.join("unrelated-seat-cwd");
        fs::create_dir_all(&unrelated).unwrap();
        let shown_text =
            String::from_utf8(run_seat_shell(show_cmd, &unrelated, &fake_home)).unwrap();
        assert!(shown_text.contains("s-000001") && shown_text.contains("c-000001"));
        let show_json = format!("{show_cmd} --json");
        let shown = parse_and_validate_show_v2(&run_seat_shell(&show_json, &unrelated, &fake_home));
        assert_eq!(shown["seat"]["id"], json!("s-000001"));
        assert_eq!(shown["debts"].as_array().unwrap().len(), 1);
        let msg_id = shown["unread"][0]["message"].as_str().unwrap();
        let read_cmd = read_tpl.replace("<message>", msg_id);
        drop(run_seat_shell(&read_cmd, &unrelated, &fake_home));
        let empty_file = world.root.join("empty.json");
        fs::write(&empty_file, "{}\n").unwrap();
        let answer_cmd = answer_tpl
            .replace("<case-or-message>", "c-000001")
            .replace("<file>", empty_file.to_str().unwrap());
        drop(run_seat_shell(&answer_cmd, &unrelated, &fake_home));
        let after = parse_and_validate_show_v2(&run_seat_shell(&show_json, &unrelated, &fake_home));
        assert_eq!(
            (&after["debts"], &after["unread"]),
            (&json!([]), &json!([]))
        );
    }

    const WAITING_INSTALL_JS: &str = r#"export const declare = {
  type: "declare",
  v: 1,
  name: "wait",
  fills: [],
  capabilities: [],
};
export const installation = { config: (c) => c };
export { installation as "wait" };

export function call(req) {
  if (req.point === "install:admit") return { type: "answer", id: req.id, value: [] };
  if (req.point === "install:spec") return { type: "answer", id: req.id, value: req.args.config.spec };
  return { type: "error", id: req.id, code: "UNKNOWN_POINT", message: "none" };
}

export const waitingSpec = {
  format: "telar.spec/1",
  name: "waiting-test",
  schemas: {
    empty: { kind: "struct", fields: {} },
    "lead-ans": {
      kind: "union",
      tag: "_tag",
      variants: {
        Escalate: { kind: "struct", fields: {} },
        Approve: { kind: "struct", fields: {} },
      },
    },
  },
  classes: { ops: { authorizedRoles: ["lead"], requires: [], admitsImpossible: false } },
  roles: { lead: { view: "all" }, reader: { view: "all" } },
  checks: {},
  actions: {},
  messages: {},
  root: "reviewable",
  protocols: {
    reading: {
      states: ["open", "closed"],
      start: "open",
      final: ["closed"],
      data: "empty",
      children: [],
      steps: [
        { name: "finish", from: "open", to: "closed", needs: [{ kind: "answer", roles: ["reader"], shape: "empty" }], then: [] },
      ],
    },
    reviewable: {
      states: ["start", "reviewing", "done"],
      start: "start",
      final: ["done"],
      data: "empty",
      children: ["reading"],
      steps: [
        {
          name: "begin",
          from: "start",
          to: "reviewing",
          needs: [],
          then: [{ kind: "open-child", protocol: "reading", forRole: "reader", dataMap: {} }],
        },
        {
          name: "escalate",
          from: "reviewing",
          to: "reviewing",
          needs: [{ kind: "answer", roles: ["lead"], shape: "lead-ans", variants: ["Escalate"] }],
          then: [],
          bound: { max: 3, onLimit: "lead" },
        },
        {
          name: "approve",
          from: "reviewing",
          to: "done",
          needs: [
            { kind: "answer", roles: ["lead"], shape: "lead-ans", variants: ["Approve"] },
            { kind: "children", condition: "ended", protocol: "reading", allowEmpty: false },
          ],
          then: [],
        },
      ],
    },
  },
  roster: { seating: {}, caps: {}, grants: {} },
};
"#;

    fn write_waiting_setup(world: &FakeWorld, runner_bin: &Path) {
        write_locked_installation(world, &with_fake_runner_fills(WAITING_INSTALL_JS));
        let bin = runner_bin.to_str().unwrap();
        let cfg = format!(
            r#"import {{ waitingSpec }} from "./installation.js";

const spec = {{
  ...waitingSpec,
  roster: {{ seating: {{}}, caps: {{}}, grants: {{ wait: {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }} }},
}};

export default {{
  name: "wait",
  spec,
  initialCases: [
    {{ kind: "open", protocol: "reviewable", data: {{}} }},
  ],
  seating: {{
    runner: "wait/runner/fake/1",
    options: {{ bin: {bin:?} }},
  }},
}};
"#
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn bind_case(role: &str, case: &Value) -> String {
        json!([{"kind": "bind-seat", "role": role, "binding": "case", "case": case}]).to_string()
    }

    fn apply_inputs(trail: &Path, inputs: &str) {
        let inputs: Vec<Value> = serde_json::from_str(inputs).unwrap();
        let applied = fixture::apply(trail, None, &inputs, &[]).unwrap();
        assert_eq!(applied.refusal, None, "{applied:?}");
    }

    fn set_wait_threads(world: &FakeWorld, lead_turns: u64) {
        let threads = json!([
            {"id": "thread-1", "title": "telar wait s-000001 · reader", "status": "active", "completedTurns": 0},
            {"id": "thread-2", "title": "telar wait s-000002 · lead", "status": "idle", "completedTurns": lead_turns},
        ]);
        fs::write(&world.state_file, format!("{threads}\n")).unwrap();
    }

    #[test]
    fn host_skips_non_waiting_debts_and_never_marks_non_waiting_seat_stuck() {
        let world = FakeWorld::new("host-waiting-only");
        let runner_bin = write_fake_runner(&world);
        write_waiting_setup(&world, &runner_bin);

        let v1 = world.host_once();
        assert_eq!(v1["stuck"], json!([]));
        assert_eq!(
            world.active_seats("wait"),
            json!([{"seat": "s-000001", "role": "reader"}])
        );
        assert!(world.read_log().contains("telar wait s-000001 · reader"));
        assert!(!world.read_log().contains("· lead"));
        assert_eq!(v1["waiting"][0]["case"], json!("c-000001"));

        apply_inputs(
            &world.xdg_data.join("telar/wait/trail.sqlite"),
            &bind_case("lead", &json!("c-000001")),
        );

        assert_eq!(world.host_once()["stuck"], json!([]));
        assert!(!world.read_log().contains("· lead"));

        for turns in [1, 2] {
            set_wait_threads(&world, turns);
            assert_eq!(world.host_once()["stuck"], json!([]));
            assert_eq!(tell_lines(&world).len(), 0);
        }

        let empty = world.root.join("empty.json");
        fs::write(&empty, "{}\n").unwrap();
        world
            .seat_cmd("wait/s-000001", &world.root)
            .args(["answer", "c-000002", empty.to_str().unwrap()])
            .assert()
            .code(0);

        let v3 = world.host_once();
        assert_eq!(v3["stuck"], json!([]));
        let tells = tell_lines(&world);
        assert_eq!(tells.len(), 1);
        assert!(tells[0].contains("thread=thread-2"));
        assert!(tells[0].contains("seat=wait/s-000002"));
    }

    #[test]
    fn host_binds_manual_role_without_waking_or_ending_it() {
        let world = FakeWorld::new("host-manual-unseated");
        write_installation_module(&world);
        let cfg = r#"import { workSpec } from "./installation.js";

export default {
  name: "manual",
  spec: workSpec,
  initialCases: [
    { kind: "open", protocol: "work", data: { title: "Manual work" } },
  ],
  seating: {
    roles: { worker: { manual: true } },
  },
};
"#;
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();

        let view = world.host_once();
        assert_eq!(view["stuck"], json!([]));
        assert_eq!(world.read_log(), "");
        assert_eq!(
            world.active_seats("manual"),
            json!([{"seat": "s-000001", "role": "worker"}])
        );

        let second = world.host_once();
        assert_eq!(second["stuck"], json!([]));
        assert_eq!(
            world.active_seats("manual"),
            json!([{"seat": "s-000001", "role": "worker"}])
        );
        assert_eq!(world.read_log(), "");
    }

    #[test]
    fn host_names_a_debt_whose_seat_key_cannot_resolve() {
        let world = FakeWorld::new("host-key-unresolved");
        write_installation_module(&world);
        let runner = write_fake_runner(&world);
        let bin = runner.to_str().unwrap();
        let cfg = format!(
            r#"import {{ workSpec }} from "./installation.js";

const spec = {{
  ...workSpec,
  schemas: {{ ...workSpec.schemas, open: {{ kind: "struct", fields: {{ title: {{ schema: {{ kind: "string" }} }} }} }} }},
  roster: {{ seating: {{}}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }},
    bindings: {{ worker: {{ by: "field", field: "title" }} }} }},
}};

export default {{
  name: "acme",
  spec,
  initialCases: [{{ kind: "open", protocol: "work", data: {{ title: "" }} }}],
  seating: {{ runner: "acme/runner/fake/1", options: {{ bin: {bin:?} }} }},
}};
"#
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();

        let out = world.telar().args(["host", "--once"]).assert().code(0);
        let stderr = String::from_utf8(out.get_output().stderr.clone()).unwrap();
        assert!(stderr.contains("SEAT_KEY_UNRESOLVED"), "{stderr}");
        let view = world.host_once();
        assert_eq!(world.active_seats("acme"), json!([]));
        let errors = view["instances"][0]["seatKeyErrors"].as_array().unwrap();
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0],
            json!({
                "role": "worker",
                "case": "c-000001",
                "code": "SEAT_KEY_UNRESOLVED",
                "message": "role worker binds by field title, and case c-000001 has no such key",
                "fix": "the case needs field title",
            })
        );
        assert_eq!(
            world.host_show()["instances"][0]["seatKeyErrors"],
            view["instances"][0]["seatKeyErrors"]
        );
    }

    fn write_manual_config(world: &FakeWorld, initial_cases: &str) {
        let cfg = format!(
            r#"import {{ workSpec }} from "./installation.js";

export default {{
  name: "manual",
  spec: workSpec,
  initialCases: [{initial_cases}],
  seating: {{
    roles: {{ worker: {{ manual: true }} }},
  }},
}};
"#
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn opened_case_ids(world: &FakeWorld) -> Vec<Value> {
        let trail = world.xdg_data.join("telar/manual/trail.sqlite");
        let conn = rusqlite::Connection::open(trail).unwrap();
        let mut stmt = conn
            .prepare("SELECT case_id FROM facts WHERE kind = 'case-opened' ORDER BY seq")
            .unwrap();
        stmt.query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|id| json!(id.unwrap()))
            .collect()
    }

    #[test]
    fn host_opens_each_initial_case_once_and_a_later_one_on_the_next_run() {
        let world = FakeWorld::new("host-initial-once");
        write_installation_module(&world);
        let first = r#"{ kind: "open", protocol: "work", data: { title: "First" } }"#;
        write_manual_config(&world, first);

        drop(world.host_once());
        assert_eq!(opened_case_ids(&world), vec![json!("c-000001")]);
        drop(world.host_once());
        assert_eq!(opened_case_ids(&world), vec![json!("c-000001")]);

        let second = r#"{ kind: "open", protocol: "work", data: { title: "Second" } }"#;
        write_manual_config(&world, &format!("{first}, {second}"));
        drop(world.host_once());
        assert_eq!(
            opened_case_ids(&world),
            vec![json!("c-000001"), json!("c-000002")]
        );
        drop(world.host_once());
        assert_eq!(
            opened_case_ids(&world),
            vec![json!("c-000001"), json!("c-000002")]
        );
    }

    #[test]
    fn host_opens_an_initial_case_whose_data_another_case_contains() {
        let world = FakeWorld::new("host-initial-exact");
        write_installation_module(&world);
        let longer =
            r#"{ kind: "open", protocol: "work", data: { title: "Kickoff", note: "first" } }"#;
        write_manual_config(&world, longer);
        drop(world.host_once());
        assert_eq!(opened_case_ids(&world), vec![json!("c-000001")]);

        let shorter = r#"{ kind: "open", protocol: "work", data: { title: "Kickoff" } }"#;
        write_manual_config(&world, &format!("{longer}, {shorter}"));
        drop(world.host_once());
        assert_eq!(
            opened_case_ids(&world),
            vec![json!("c-000001"), json!("c-000002")]
        );
    }

    #[test]
    fn host_refuses_an_initial_case_that_is_not_a_root_open() {
        let world = FakeWorld::new("host-initial-not-open");
        write_installation_module(&world);
        let bind = r#"{ kind: "bind-seat", role: "worker", binding: "all" }"#;
        write_manual_config(&world, bind);

        let out = world.telar().args(["host", "--once"]).assert().failure();
        let stderr = String::from_utf8(out.get_output().stdout.clone()).unwrap();
        assert!(stderr.contains("initialCases[0]"), "{stderr}");
        assert!(
            stderr.contains("an initial case opens a root case"),
            "{stderr}"
        );
    }

    const TWO_MOVER_CLOSING_INSTALL_JS: &str = r#"export const declare = {
  type: "declare",
  v: 1,
  name: "closewait",
  fills: [],
  capabilities: [],
};
export const installation = { config: (c) => c };
export { installation as "closewait" };

export function call(req) {
  if (req.point === "install:admit") return { type: "answer", id: req.id, value: [] };
  if (req.point === "install:spec") return { type: "answer", id: req.id, value: req.args.config.spec };
  return { type: "error", id: req.id, code: "UNKNOWN_POINT", message: "none" };
}

export const closingSpec = {
  format: "telar.spec/1",
  name: "closing-test",
  schemas: {
    empty: { kind: "struct", fields: {} },
    "lead-ans": {
      kind: "union",
      tag: "_tag",
      variants: {
        Escalate: { kind: "struct", fields: {} },
        Close: { kind: "struct", fields: {} },
        CloseDespiteRegression: { kind: "struct", fields: {} },
      },
    },
  },
  classes: {
    ops: { authorizedRoles: ["lead"], requires: [], admitsImpossible: false },
    "decide-as-user": { authorizedRoles: ["user"], requires: [], admitsImpossible: false },
  },
  roles: { lead: { view: "all" }, user: { view: "all" }, reader: { view: "all" } },
  checks: {},
  actions: {},
  messages: {},
  root: "outcome",
  protocols: {
    reading: {
      states: ["open", "closed"],
      start: "open",
      final: ["closed"],
      data: "empty",
      children: [],
      steps: [
        { name: "finish", from: "open", to: "closed", needs: [{ kind: "answer", roles: ["reader"], shape: "empty" }], then: [] },
      ],
    },
    outcome: {
      states: ["start", "closing", "closed"],
      start: "start",
      final: ["closed"],
      data: "empty",
      children: ["reading"],
      steps: [
        {
          name: "begin",
          from: "start",
          to: "closing",
          needs: [],
          then: [{ kind: "open-child", protocol: "reading", forRole: "reader", dataMap: {} }],
        },
        {
          name: "escalate",
          from: "closing",
          to: "closing",
          needs: [{ kind: "answer", roles: ["lead"], shape: "lead-ans", variants: ["Escalate"] }],
          then: [],
          bound: { max: 3, onLimit: "lead" },
        },
        {
          name: "close",
          from: "closing",
          to: "closed",
          needs: [
            { kind: "answer", roles: ["lead"], shape: "lead-ans", variants: ["Close"] },
            { kind: "children", condition: "ended", allowEmpty: true },
          ],
          then: [],
        },
        {
          name: "close-despite-regression",
          from: "closing",
          to: "closed",
          needs: [
            { kind: "answer", roles: ["lead", "user"], shape: "lead-ans", variants: ["CloseDespiteRegression"] },
            { kind: "authorization", class: "decide-as-user" },
            { kind: "children", condition: "ended", allowEmpty: true },
          ],
          then: [],
        },
      ],
    },
  },
  roster: { seating: {}, caps: {}, grants: {} },
};
"#;

    fn write_closing_setup(world: &FakeWorld, runner_bin: &Path) {
        write_locked_installation(world, &with_fake_runner_fills(TWO_MOVER_CLOSING_INSTALL_JS));
        let bin = runner_bin.to_str().unwrap();
        let cfg = format!(
            r#"import {{ closingSpec }} from "./installation.js";

const spec = {{
  ...closingSpec,
  roster: {{ seating: {{}}, caps: {{}}, grants: {{ closewait: {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }} }},
}};

export default {{
  name: "closewait",
  spec,
  initialCases: [
    {{ kind: "open", protocol: "outcome", data: {{}} }},
  ],
  seating: {{
    runner: "closewait/runner/fake/1",
    options: {{ bin: {bin:?} }},
    roles: {{
      user: {{ manual: true }},
    }},
  }},
}};
"#
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn bind_closewait_lead(world: &FakeWorld, case: &Value) {
        apply_inputs(
            &world.xdg_data.join("telar/closewait/trail.sqlite"),
            &bind_case("lead", case),
        );
        let threads = json!([
            {"id": "thread-1", "title": "telar closewait s-000001 · reader", "status": "active", "completedTurns": 0},
            {"id": "thread-2", "title": "telar closewait s-000002 · lead", "status": "idle", "completedTurns": 0},
        ]);
        fs::write(&world.state_file, format!("{threads}\n")).unwrap();
    }

    fn answer_seat(world: &FakeWorld, seat: &str, case: &str, file: &str, body: &str) {
        let path = world.root.join(file);
        fs::write(&path, body).unwrap();
        world
            .seat_cmd(seat, &world.root)
            .args(["answer", case, path.to_str().unwrap()])
            .assert()
            .code(0);
    }

    fn has_role_seat(seats: &Value, role: &str) -> bool {
        seats.as_array().unwrap().iter().any(|s| s["role"] == role)
    }

    #[test]
    fn host_wakes_seated_mover_on_two_mover_closing_state() {
        let world = FakeWorld::new("host-two-mover-closing");
        let runner_bin = write_fake_runner(&world);
        write_closing_setup(&world, &runner_bin);

        let v1 = world.host_once();
        assert_eq!(v1["stuck"], json!([]));
        assert!(
            world
                .read_log()
                .contains("telar closewait s-000001 · reader")
        );
        assert!(!world.read_log().contains("· lead") && !world.read_log().contains("· user"));
        assert_eq!(v1["waiting"][0]["case"], json!("c-000001"));

        bind_closewait_lead(&world, &json!("c-000001"));
        assert_eq!(world.host_once()["stuck"], json!([]));
        assert_eq!(tell_lines(&world).len(), 0);

        answer_seat(&world, "closewait/s-000001", "c-000002", "empty.json", "{}");

        let v2 = world.host_once();
        assert_eq!(v2["stuck"], json!([]));
        assert!(
            !world.read_log().contains("· user")
                && has_role_seat(&world.active_seats("closewait"), "user")
        );
        let tells = tell_lines(&world);
        assert_eq!(tells.len(), 1);
        assert!(
            tells[0].contains("thread=thread-2") && tells[0].contains("seat=closewait/s-000002")
        );

        answer_seat(
            &world,
            "closewait/s-000002",
            "c-000001",
            "close.json",
            r#"{"_tag":"Close"}"#,
        );

        let v3 = world.host_once();
        assert_eq!(v3["stuck"], json!([]));
        assert_eq!(v3["running"], json!([]));
        let seat_show = world
            .seat_cmd("closewait/s-000002", &world.root)
            .args(["show", "--json", "--full"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let lead_view: Value = serde_json::from_slice(&seat_show).unwrap();
        assert_eq!(lead_view["debts"], json!([]));
        assert_eq!(lead_view["cases"][0]["state"], json!("closed"));
    }

    fn write_ruled_out_setup(world: &FakeWorld, runner_bin: &Path) {
        write_locked_installation(world, &with_fake_runner_fills(TWO_MOVER_CLOSING_INSTALL_JS));
        let bin = runner_bin.to_str().unwrap();
        let cfg = format!(
            r#"import {{ closingSpec }} from "./installation.js";

const num = {{ schema: {{ kind: "number" }} }};
const empty = {{ kind: "struct", fields: {{}} }};
const above = {{ kind: "check", check: "score.above", args: {{ left: {{ $field: "score" }}, right: {{ $field: "limit" }}, op: {{ $literal: "gt" }} }} }};

const spec = {{
  ...closingSpec,
  name: "ruled-out",
  schemas: {{
    data: {{ kind: "struct", fields: {{ score: num, limit: num }} }},
    cmp: {{ kind: "struct", fields: {{ left: num, right: num, op: {{ schema: {{ kind: "enum", values: ["gt"] }} }} }} }},
    ans: {{ kind: "union", tag: "_tag", variants: {{ Go: empty, Raise: empty }} }},
  }},
  classes: {{}},
  roles: {{ lead: {{ view: "all" }}, setter: {{ view: "all" }} }},
  checks: {{ "score.above": {{ input: "cmp", evaluator: "telar.std/compare/1" }} }},
  actions: {{}},
  messages: {{}},
  root: "gate",
  protocols: {{
    gate: {{
      states: ["waiting", "done"],
      start: "waiting",
      final: ["done"],
      data: "data",
      children: [],
      steps: [
        {{ name: "go", from: "waiting", to: "done", needs: [{{ kind: "answer", roles: ["lead"], shape: "ans", variants: ["Go"] }}, above], then: [] }},
        {{ name: "raise", from: "waiting", to: "waiting", bound: {{ max: 2, onLimit: "setter" }}, needs: [{{ kind: "answer", roles: ["setter"], shape: "ans", variants: ["Raise"] }}], then: [{{ kind: "record-data", mode: "set", targetField: "score", value: {{ $literal: 5 }} }}] }},
      ],
    }},
  }},
  roster: {{ seating: {{}}, caps: {{}}, grants: {{ closewait: {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }} }},
}};

export default {{
  name: "closewait",
  spec,
  initialCases: [{{ kind: "open", protocol: "gate", data: {{ score: 1, limit: 3 }} }}],
  seating: {{ runner: "closewait/runner/fake/1", options: {{ bin: {bin:?} }} }},
}};
"#
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    #[test]
    fn host_wakes_a_seat_only_once_the_case_data_stops_ruling_its_step_out() {
        let world = FakeWorld::new("host-ruled-out-std-need");
        let runner_bin = write_fake_runner(&world);
        write_ruled_out_setup(&world, &runner_bin);

        let v1 = world.host_once();
        assert!(
            world
                .read_log()
                .contains("telar closewait s-000001 · setter")
        );
        assert_eq!(v1["stuck"], json!([]));
        assert_eq!(
            world.active_seats("closewait"),
            json!([{"seat": "s-000001", "role": "setter"}])
        );
        apply_inputs(
            &world.xdg_data.join("telar/closewait/trail.sqlite"),
            &bind_case("lead", &json!("c-000001")),
        );
        let threads = json!([
            {"id": "thread-1", "title": "telar closewait s-000001 · setter", "status": "idle", "completedTurns": 0},
            {"id": "thread-2", "title": "telar closewait s-000002 · lead", "status": "idle", "completedTurns": 0},
        ]);
        fs::write(&world.state_file, format!("{threads}\n")).unwrap();
        let lead_tells = || {
            let tells = tell_lines(&world).into_iter();
            tells.filter(|t| t.contains("thread=thread-2")).count()
        };

        world.host_once();
        assert_eq!(lead_tells(), 0, "{}", world.read_log());

        let raise = r#"{"_tag":"Raise"}"#;
        answer_seat(
            &world,
            "closewait/s-000001",
            "c-000001",
            "raise.json",
            raise,
        );
        world.host_once();
        assert_eq!(lead_tells(), 1, "{}", world.read_log());
    }

    fn write_missing_runner_config(world: &FakeWorld, seating_body: &str, grants: &str) {
        if !world.config_dir.join("installation.js").exists() {
            write_std_claude_install(world, "acme");
        }
        let cfg = format!(
            r#"import {{ workSpec }} from "./installation.js";

const grantedSpec = {{
  ...workSpec,
  roster: {{ seating: {{}}, caps: {{}}, grants: {grants} }},
}};

export default {{
  name: "acme",
  spec: grantedSpec,
  initialCases: [
    {{ kind: "open", protocol: "work", data: {{ title: "Ship host" }} }},
  ],
  seating: {{
    {seating_body}
  }},
}};
"#
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn missing_runner_refusal(world: &FakeWorld) -> Value {
        let out = world
            .telar()
            .args(["host", "--once"])
            .assert()
            .code(0)
            .get_output()
            .stderr
            .clone();
        let stderr = String::from_utf8(out).unwrap();
        let line = stderr
            .lines()
            .find_map(|l| l.strip_prefix("seat s-000001: "))
            .unwrap_or_else(|| panic!("no seat failure in {stderr}"));
        let refusal: Value = serde_json::from_str(line).unwrap();
        assert_eq!(refusal["code"], json!("RUNNER_NOT_FOUND"), "{refusal}");
        refusal
    }

    #[test]
    fn host_reports_a_missing_runner_for_its_seat_with_a_code_and_a_fix() {
        let world = FakeWorld::new("host-missing-claude-runner");
        write_missing_runner_config(
            &world,
            r#"runner: "telar.std/runner/claude-code/1","#,
            r#"{ "telar.std": { process: [{ executable: "claude", argsPrefix: [] }] } }"#,
        );
        let refusal = missing_runner_refusal(&world);
        assert!(refusal["message"].as_str().unwrap().contains("\"claude\""));
        let fix = refusal["fix"].as_str().unwrap();
        assert!(fix.contains("claude") && fix.contains("PATH"));

        let explicit_world = FakeWorld::new("host-missing-explicit-runner");
        let missing_bin = explicit_world.root.join("no-such-runner");
        let missing_str = missing_bin.to_str().unwrap();
        write_missing_runner_config(
            &explicit_world,
            &format!(r#"runner: "acme/runner/fake/1", options: {{ bin: {missing_str:?} }},"#),
            &format!(
                "{{ acme: {{ process: [{{ executable: {missing_str:?}, argsPrefix: [] }}] }} }}"
            ),
        );
        let explicit = missing_runner_refusal(&explicit_world);
        assert!(explicit["message"].as_str().unwrap().contains(missing_str));
    }

    fn trail_fact_kinds(trail: &Path) -> Vec<String> {
        let conn = rusqlite::Connection::open(trail).unwrap();
        let mut stmt = conn.prepare("SELECT kind FROM facts ORDER BY seq").unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn idle_host_pass_writes_no_clock_advanced_and_replays_exact() {
        let world = FakeWorld::new("host-quiet-clock-idle");
        write_installation_module(&world);
        write_manual_config(
            &world,
            r#"{ kind: "open", protocol: "work", data: { title: "Quiet" } }"#,
        );
        drop(world.host_once());
        let trail = world.xdg_data.join("telar/manual/trail.sqlite");
        let after_first = trail_fact_kinds(&trail);
        assert!(
            !after_first.iter().any(|k| k == "clock-advanced"),
            "{after_first:?}"
        );
        drop(world.host_once());
        drop(world.host_once());
        assert_eq!(trail_fact_kinds(&trail), after_first);
        let replay = world.telar().arg("replay").assert().code(0);
        assert!(String::from_utf8_lossy(&replay.get_output().stdout).contains("REPLAY_OK"));
    }

    #[test]
    fn host_pass_advances_clock_only_when_a_deadline_is_due_and_replays_exact() {
        let world = FakeWorld::new("host-quiet-clock-due");
        let fixture_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/show");
        let spec_json = fs::read_to_string(fixture_dir.join("show.spec.json")).unwrap();
        let install_js = format!(
            "export const declare = {{ type: \"declare\", v: 1, name: \"show-views\", fills: [], capabilities: [] }};\nexport const showSpec = {spec_json};\nexport const installation = {{ config: (c) => c }};\nexport {{ installation as \"show-views\" }};\nexport function call(req) {{\n  if (req.point === \"install:admit\") return {{ type: \"answer\", id: req.id, value: [] }};\n  if (req.point === \"install:spec\") return {{ type: \"answer\", id: req.id, value: showSpec }};\n  return {{ type: \"error\", id: req.id, code: \"UNKNOWN_POINT\", message: \"none\" }};\n}}\n"
        );
        write_locked_installation(&world, &install_js);
        fs::write(
            world.config_dir.join("telar.config.ts"),
            "import { showSpec } from \"./installation.js\";\nexport default { name: \"show-views\", spec: showSpec, seating: { roles: { lead: { manual: true }, owner: { manual: true }, reader: { manual: true } } } };\n",
        )
        .unwrap();
        let trail = world.xdg_data.join("telar/show-views/trail.sqlite");
        fs::create_dir_all(trail.parent().unwrap()).unwrap();
        fixture::write_trail(&fixture_dir.join("base.scenario.json"), &trail, &[]).unwrap();
        assert_eq!(
            trail_fact_kinds(&trail)
                .iter()
                .filter(|k| *k == "clock-advanced")
                .count(),
            0
        );
        assert_eq!(world.host_once()["nextDeadline"], Value::Null);
        let after_due = trail_fact_kinds(&trail);
        assert_eq!(
            after_due.iter().filter(|k| *k == "clock-advanced").count(),
            1,
            "{after_due:?}"
        );
        assert_eq!(
            after_due.iter().filter(|k| *k == "ack-missed").count(),
            2,
            "{after_due:?}"
        );
        drop(world.host_once());
        assert_eq!(trail_fact_kinds(&trail), after_due);
        let replay = world.telar().arg("replay").assert().code(0);
        assert!(String::from_utf8_lossy(&replay.get_output().stdout).contains("REPLAY_OK"));
    }

    fn write_standing_runner_config(world: &FakeWorld, runner_bin: &Path, check_bin: &Path) {
        write_installation_module(world);
        let bin = runner_bin.to_str().unwrap();
        let cfg = format!(
            concat!(
                "import {{ workSpec }} from \"./installation.js\";\n",
                "const spec = {{\n",
                "  ...workSpec,\n",
                "  protocols: {{ ...workSpec.protocols, work: {{ ...workSpec.protocols.work, standing: [\"open\"] }} }},\n",
                "  roster: {{ seating: {{}}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }} }},\n",
                "}};\n",
                "export default {{\n",
                "  name: \"acme\", spec,\n",
                "  initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Standing work\" }} }}],\n",
                "  seating: {{ runner: \"acme/runner/fake/1\", options: {{ bin: {bin:?} }} }},\n",
                "  checks: {{ command: [{chk:?}] }},\n",
                "}};\n",
            ),
            bin = bin,
            chk = check_bin.to_str().unwrap(),
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    #[test]
    fn standing_state_seat_wakes_once_without_rewake_or_stuck_seats() {
        let world = FakeWorld::new("host-standing-state");
        let runner_bin = write_fake_runner(&world);
        let check_bin = write_fake_checker(&world);
        write_standing_runner_config(&world, &runner_bin, &check_bin);

        let initial = world.host_once();
        assert_eq!(initial["stuck"], json!([]));
        assert_eq!(
            world
                .read_log()
                .lines()
                .filter(|l| l.starts_with("SPAWN "))
                .count(),
            1
        );

        for turns in [1, 2, 3] {
            set_fake_thread(&world, "idle", turns);
            let view = world.host_once();
            assert_eq!(view["stuck"], json!([]));
            assert_eq!(tell_lines(&world).len(), 0);
        }
        assert!(
            !world
                .read_log()
                .contains("your turn ended with this still owed")
        );
    }

    fn write_field_seat_config(
        world: &FakeWorld,
        runner_bin: &Path,
        binding: &str,
        initial_cases: &str,
    ) {
        let bin = runner_bin.to_str().unwrap();
        let cfg = format!(
            concat!(
                "import {{ workSpec }} from \"./installation.js\";\n",
                "const str = {{ schema: {{ kind: \"string\", nonEmpty: true }} }};\n",
                "const spec = {{\n",
                "  ...workSpec,\n",
                "  schemas: {{ ...workSpec.schemas, open: {{ kind: \"struct\", fields: {{ project: str, title: str }} }} }},\n",
                "  protocols: {{ work: {{ states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], data: \"open\", children: [],\n",
                "    steps: [{{ name: \"finish\", from: \"open\", to: \"done\", needs: [{{ kind: \"answer\", roles: [\"worker\"], shape: \"empty\" }}], then: [] }}] }} }},\n",
                "  roster: {{ seating: {{}}, bindings: {{ worker: {binding} }}, caps: {{}},\n",
                "    grants: {{ acme: {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }} }},\n",
                "}};\n",
                "export default {{ name: \"acme\", spec, initialCases: [{initial_cases}],\n",
                "  seating: {{ runner: \"acme/runner/fake/1\", options: {{ bin: {bin:?} }} }} }};\n",
            ),
            binding = binding,
            bin = bin,
            initial_cases = initial_cases,
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn answer_empty(world: &FakeWorld, seat: &str, case_id: &str) {
        let payload = world.root.join("empty.json");
        fs::write(&payload, "{}\n").unwrap();
        world
            .seat_cmd(seat, &world.config_dir)
            .args(["answer", case_id])
            .arg(&payload)
            .assert()
            .code(0);
    }

    #[test]
    fn field_seat_stays_alive_across_empty_gap_and_closes_when_binding_changes() {
        let world = FakeWorld::new("host-field-seat-gap");
        write_installation_module(&world);
        let runner_bin = write_fake_runner(&world);
        let case1 =
            r#"{ kind: "open", protocol: "work", data: { project: "alpha", title: "Case 1" } }"#;
        let case2 =
            r#"{ kind: "open", protocol: "work", data: { project: "alpha", title: "Case 2" } }"#;
        let by_field = r#"{ by: "field", field: "project" }"#;
        let active = json!([{"seat": "s-000001", "role": "worker"}]);

        write_field_seat_config(&world, &runner_bin, by_field, case1);
        drop(world.host_once());
        assert_eq!(world.active_seats("acme"), active);
        let spawns = || {
            world
                .read_log()
                .lines()
                .filter(|l| l.starts_with("SPAWN "))
                .count()
        };
        assert_eq!(spawns(), 1);

        answer_empty(&world, "acme/s-000001", "c-000001");
        set_fake_thread(&world, "idle", 1);
        let gap = world.host_once();
        assert_eq!(gap["running"], json!([]));
        assert_eq!(world.active_seats("acme"), active);
        assert!(!world.read_log().contains("ARCHIVE"));

        write_field_seat_config(&world, &runner_bin, by_field, &format!("{case1}, {case2}"));
        drop(world.host_once());
        assert_eq!(world.active_seats("acme"), active);
        assert_eq!(spawns(), 1);
        let tells = tell_lines(&world);
        assert_eq!(tells.len(), 1);
        assert!(tells[0].contains("TELL thread=thread-1 seat=acme/s-000001"));

        answer_empty(&world, "acme/s-000001", "c-000002");
        drop(world.host_once());
        assert_eq!(world.active_seats("acme"), active);
        assert!(!world.read_log().contains("ARCHIVE"));

        write_field_seat_config(
            &world,
            &runner_bin,
            r#"{ by: "case" }"#,
            &format!("{case1}, {case2}"),
        );
        drop(world.host_once());
        assert_eq!(world.active_seats("acme"), json!([]));
        assert!(world.read_log().contains("ARCHIVE thread=thread-1"));
    }

    fn write_standing_all_config(world: &FakeWorld, runner_bin: &Path, initial_cases: &str) {
        let bin = runner_bin.to_str().unwrap();
        let cfg = format!(
            concat!(
                "import {{ workSpec }} from \"./installation.js\";\n",
                "const spec = {{\n",
                "  ...workSpec,\n",
                "  protocols: {{ work: {{ states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], standing: [\"open\"], data: \"open\", children: [],\n",
                "    steps: [{{ name: \"finish\", from: \"open\", to: \"done\", needs: [{{ kind: \"answer\", roles: [\"worker\"], shape: \"empty\" }}], then: [] }}] }},\n",
                "    task: {{ states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], data: \"open\", children: [],\n",
                "    steps: [{{ name: \"finish\", from: \"open\", to: \"done\", needs: [{{ kind: \"answer\", roles: [\"worker\"], shape: \"empty\" }}], then: [] }}] }} }},\n",
                "  roster: {{ seating: {{}}, bindings: {{ worker: {{ by: \"all\" }} }}, caps: {{}},\n",
                "    grants: {{ acme: {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }} }},\n",
                "}};\n",
                "export default {{ name: \"acme\", spec, initialCases: [{initial_cases}],\n",
                "  seating: {{ runner: \"acme/runner/fake/1\", options: {{ bin: {bin:?} }} }} }};\n",
            ),
            bin = bin,
            initial_cases = initial_cases,
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    #[test]
    fn standing_seat_boots_standby_suppresses_shrink_echo_and_wakes_on_new_standing_case() {
        let world = FakeWorld::new("host-standing-standby-no-echo");
        write_installation_module(&world);
        let runner_bin = write_fake_runner(&world);
        let c1 = r#"{ kind: "open", protocol: "work", data: { title: "Area" } }"#;
        let c2 = r#"{ kind: "open", protocol: "work", data: { title: "Conv 1" } }"#;
        let c3 = r#"{ kind: "open", protocol: "work", data: { title: "Conv 2" } }"#;

        write_standing_all_config(&world, &runner_bin, &format!("{c1}, {c2}"));
        let booted = world.host_once();
        assert_eq!(booted["stuck"], json!([]));
        let spawn = world
            .read_log()
            .lines()
            .find(|l| l.starts_with("SPAWN "))
            .unwrap_or_else(|| panic!("missing SPAWN in {}", world.read_log()))
            .to_owned();
        assert!(
            spawn.contains("you are seated and standing by (no immediate action needed until a person messages you or new work arrives)."),
            "expected standby prompt on boot: {spawn}"
        );
        assert!(
            !spawn.contains("you have work."),
            "unexpected work prompt: {spawn}"
        );
        assert_eq!(tell_lines(&world).len(), 0);

        answer_empty(&world, "acme/s-000001", "c-000002");
        set_fake_thread(&world, "idle", 1);
        assert_eq!(world.host_once()["stuck"], json!([]));
        assert_eq!(tell_lines(&world).len(), 0);

        write_standing_all_config(&world, &runner_bin, &format!("{c1}, {c2}, {c3}"));
        assert_eq!(world.host_once()["stuck"], json!([]));
        let tells = tell_lines(&world);
        assert_eq!(tells.len(), 1);
        assert!(tells[0].contains("you have work."), "{}", tells[0]);
        assert!(tells[0].contains("c-000003"), "{}", tells[0]);

        answer_empty(&world, "acme/s-000001", "c-000003");
        set_fake_thread(&world, "idle", 2);
        assert_eq!(world.host_once()["stuck"], json!([]));
        assert_eq!(tell_lines(&world).len(), 1);
    }

    #[test]
    fn paying_a_real_debt_beside_told_standing_debts_starts_no_turn() {
        let world = FakeWorld::new("host-standing-real-debt-paid");
        write_installation_module(&world);
        let runner_bin = write_fake_runner(&world);
        let standing = r#"{ kind: "open", protocol: "work", data: { title: "Area" } }"#;
        let real = r#"{ kind: "open", protocol: "task", data: { title: "Task" } }"#;

        write_standing_all_config(
            &world,
            &runner_bin,
            &format!("{standing}, {standing}, {real}"),
        );
        assert_eq!(world.host_once()["stuck"], json!([]));
        let log = world.read_log();
        let spawn = log
            .lines()
            .find(|l| l.starts_with("SPAWN "))
            .unwrap_or_else(|| panic!("missing SPAWN in {log}"));
        assert!(spawn.contains("you have work."), "{spawn}");

        answer_empty(&world, "acme/s-000001", "c-000003");
        set_fake_thread(&world, "idle", 1);
        assert_eq!(world.host_once()["stuck"], json!([]));
        assert_eq!(tell_lines(&world), Vec::<String>::new());
        let turn: Value = serde_json::from_str(
            &fs::read_to_string(world.xdg_state.join("telar/acme/turns/s-000001.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            turn["standingDigests"].as_array().map(Vec::len),
            Some(2),
            "{turn}"
        );
    }

    fn run_host_once_stderr(world: &FakeWorld) -> String {
        let out = world
            .telar()
            .args(["host", "--once"])
            .assert()
            .code(0)
            .stdout("")
            .get_output()
            .stderr
            .clone();
        String::from_utf8(out).unwrap()
    }

    fn write_failing_runner(world: &FakeWorld, spawn_fail: &Path, tell_fail: &Path) -> PathBuf {
        let bin = world.root.join("failing-runner");
        let script = format!(
            concat!(
                "#!/bin/sh\n",
                "set -eu\n",
                "STATE='{}'\n",
                "LOG='{}'\n",
                "SPAWN_FAIL='{}'\n",
                "TELL_FAIL='{}'\n",
                "sub=\"$1\"\n",
                "case \"$sub\" in\n",
                "  list)\n",
                "    if [ -f \"$STATE\" ]; then cat \"$STATE\"; else printf '[]\\n'; fi\n",
                "    ;;\n",
                "  spawn)\n",
                "    title=\"$2\"; cat >/dev/null\n",
                "    printf 'SPAWN seat=%s\\n' \"${{TELAR_SEAT:-}}\" >> \"$LOG\"\n",
                "    if [ -f \"$SPAWN_FAIL\" ]; then cat \"$SPAWN_FAIL\" >&2; exit 1; fi\n",
                "    printf '[{{\"id\":\"thread-1\",\"title\":\"%s\",\"status\":\"active\",\"completedTurns\":0}}]\\n' \"$title\" > \"$STATE\"\n",
                "    printf 'thread-1\\n'\n",
                "    ;;\n",
                "  tell)\n",
                "    tid=\"$2\"; cat >/dev/null\n",
                "    printf 'TELL thread=%s seat=%s\\n' \"$tid\" \"${{TELAR_SEAT:-}}\" >> \"$LOG\"\n",
                "    if [ -f \"$TELL_FAIL\" ]; then cat \"$TELL_FAIL\" >&2; exit 1; fi\n",
                "    ;;\n",
                "  archive)\n",
                "    printf 'ARCHIVE thread=%s\\n' \"$2\" >> \"$LOG\"\n",
                "    ;;\n",
                "esac\n"
            ),
            world.state_file.display(),
            world.log_file.display(),
            spawn_fail.display(),
            tell_fail.display()
        );
        write_executable(&bin, &script);
        bin
    }

    fn write_runner_config_with_user(world: &FakeWorld, runner_bin: &Path, check_bin: &Path) {
        write_installation_module(world);
        let bin = runner_bin.to_str().unwrap();
        let cfg = format!(
            r#"import {{ workSpec }} from "./installation.js";

const spec = {{
  ...workSpec,
  roles: {{ ...workSpec.roles, user: {{ view: "all" }} }},
  roster: {{ seating: {{}}, caps: {{}}, bindings: {{ user: {{ by: "all" }} }}, grants: {{ acme: {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }} }},
}};

export default {{
  name: "acme",
  spec,
  initialCases: [
    {{ kind: "open", protocol: "work", data: {{ title: "Ship host" }} }},
    {{ kind: "open", protocol: "watcher", data: {{ title: "Other case" }} }},
  ],
  seating: {{
    runner: "acme/runner/fake/1",
    options: {{ bin: {bin:?} }},
    roles: {{ user: {{ manual: true }} }},
  }},
  checks: {{ command: [{:?}] }},
}};
"#,
            check_bin.to_str().unwrap()
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn bare_show_json(world: &FakeWorld) -> Value {
        let out = world
            .telar()
            .args(["show", "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).unwrap()
    }

    fn assert_status_all_matches_stuck(world: &FakeWorld, expected: &Value) {
        let out = world
            .telar()
            .args(["status", "--all", "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        let all: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(
            strip_stuck_volatile(&all["stuck"]),
            strip_stuck_volatile(expected)
        );
    }

    fn expire_runner_backoff(world: &FakeWorld, seat: &str) {
        let path = world.xdg_state.join("telar/acme/runner-errors.json");
        let mut map: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        map[seat]["nextRetryAtMs"] = json!(0);
        fs::write(&path, serde_json::to_string_pretty(&map).unwrap()).unwrap();
    }

    fn assert_consecutive_failure_marks_stuck(
        world: &FakeWorld,
        expected_error: &str,
        expected_thread: &Value,
    ) -> Value {
        let first_stderr = run_host_once_stderr(world);
        assert!(first_stderr.contains("seat s-000001:"), "{first_stderr}");
        assert!(first_stderr.contains(expected_error), "{first_stderr}");
        assert!(!first_stderr.contains("STUCK_NOTICE"), "{first_stderr}");
        assert_eq!(world.host_show()["stuck"], json!([]));
        let turn: Value = serde_json::from_str(
            &fs::read_to_string(world.xdg_state.join("telar/acme/turns/s-000001.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(turn["phase"], json!("wake-failed"));

        expire_runner_backoff(world, "s-000001");
        let stderr = run_host_once_stderr(world);
        assert!(
            stderr.contains("STUCK_NOTICE target=role:user "),
            "{stderr}"
        );
        assert!(stderr.contains("seat=s-000001"), "{stderr}");
        assert!(stderr.contains(expected_error), "{stderr}");
        let stuck = world.host_show()["stuck"].clone();
        assert_eq!(stuck.as_array().unwrap().len(), 1);
        assert_eq!(stuck[0]["case"], json!("c-000001"));
        assert_eq!(stuck[0]["role"], json!("worker"));
        assert!(
            stuck[0]["reason"]
                .as_str()
                .unwrap()
                .starts_with("runner failed (wake): RUNNER_ERROR"),
            "{stuck}"
        );
        assert!(
            !stuck[0]["reason"]
                .as_str()
                .unwrap()
                .contains(expected_error),
            "{stuck}"
        );
        let case_status = world.case_json("c-000001")["status"].clone();
        assert_eq!(case_status["seat"], json!("s-000001"));
        assert_eq!(
            case_status.get("thread").unwrap_or(&Value::Null),
            expected_thread
        );
        let user_show = bare_show_json(world);
        assert_eq!(user_show["seat"]["role"], json!("user"));
        let unread = user_show["unread"].as_array().unwrap();
        assert_eq!(unread.len(), 1, "{user_show}");
        assert_eq!(unread[0]["kind"], json!("stuck-notice"));
        assert!(unread[0]["text"].as_str().unwrap().contains(expected_error));
        stuck
    }

    #[test]
    fn transient_wake_failure_retries_and_recovers_on_next_pass() {
        let world = FakeWorld::new("host-transient-wake-retry");
        let spawn_fail = world.root.join("spawn-fail");
        let tell_fail = world.root.join("tell-fail");
        fs::write(&spawn_fail, "timed out after 10000ms").unwrap();
        let runner_bin = write_failing_runner(&world, &spawn_fail, &tell_fail);
        let check_bin = write_fake_checker(&world);
        write_runner_config_with_user(&world, &runner_bin, &check_bin);

        let p1 = run_host_once_stderr(&world);
        assert!(p1.contains("timed out after 10000ms"), "{p1}");
        assert!(!p1.contains("STUCK_NOTICE"), "{p1}");
        assert_eq!(world.host_show()["stuck"], json!([]));

        fs::remove_file(&spawn_fail).unwrap();
        expire_runner_backoff(&world, "s-000001");
        assert_eq!(run_host_once_stderr(&world), "");
        assert_eq!(world.host_show()["stuck"], json!([]));
        let spawns = world
            .read_log()
            .lines()
            .filter(|l| l.starts_with("SPAWN "))
            .count();
        assert_eq!(spawns, 2);

        answer_empty(&world, "acme/s-000001", "c-000001");
        set_fake_thread(&world, "idle", 1);
        assert_eq!(run_host_once_stderr(&world), "");

        fs::write(&world.check_file, "world.reopen").unwrap();
        fs::write(&tell_fail, "transient tell timeout").unwrap();
        let p3 = run_host_once_stderr(&world);
        assert!(p3.contains("transient tell timeout"), "{p3}");
        assert!(!p3.contains("STUCK_NOTICE"), "{p3}");
        assert_eq!(world.host_show()["stuck"], json!([]));

        fs::remove_file(&tell_fail).unwrap();
        expire_runner_backoff(&world, "s-000001");
        assert_eq!(run_host_once_stderr(&world), "");
        assert_eq!(world.host_show()["stuck"], json!([]));
        assert_eq!(tell_lines(&world).len(), 2);
    }

    #[test]
    fn busy_pass_between_identical_wake_failures_resets_consecutive_streak() {
        let world = FakeWorld::new("host-busy-breaks-wake-fail-streak");
        let spawn_fail = world.root.join("spawn-fail");
        let tell_fail = world.root.join("tell-fail");
        let runner_bin = write_failing_runner(&world, &spawn_fail, &tell_fail);
        let check_bin = write_fake_checker(&world);
        write_runner_config_with_user(&world, &runner_bin, &check_bin);

        assert_eq!(run_host_once_stderr(&world), "");
        answer_empty(&world, "acme/s-000001", "c-000001");
        set_fake_thread(&world, "idle", 1);
        assert_eq!(run_host_once_stderr(&world), "");

        fs::write(&world.check_file, "world.reopen").unwrap();
        fs::write(&tell_fail, "intermittent tell timeout").unwrap();
        let f1 = run_host_once_stderr(&world);
        assert!(f1.contains("intermittent tell timeout") && !f1.contains("STUCK_NOTICE"));
        assert_eq!(world.host_show()["stuck"], json!([]));

        set_fake_thread(&world, "active", 1);
        expire_runner_backoff(&world, "s-000001");
        assert_eq!(run_host_once_stderr(&world), "");
        let turn: Value = serde_json::from_str(
            &fs::read_to_string(world.xdg_state.join("telar/acme/turns/s-000001.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(turn["phase"], json!("clear"));

        set_fake_thread(&world, "idle", 1);
        let f2 = run_host_once_stderr(&world);
        assert!(f2.contains("intermittent tell timeout") && !f2.contains("STUCK_NOTICE"));
        assert_eq!(world.host_show()["stuck"], json!([]));

        expire_runner_backoff(&world, "s-000001");
        let f3 = run_host_once_stderr(&world);
        assert!(f3.contains("STUCK_NOTICE target=role:user "), "{f3}");
        assert_eq!(world.host_show()["stuck"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn deterministic_initial_wake_failure_marks_seat_stuck_and_clears_when_work_clears() {
        let world = FakeWorld::new("host-initial-wake-fail-stuck");
        let spawn_fail = world.root.join("spawn-fail");
        let tell_fail = world.root.join("tell-fail");
        fs::write(&spawn_fail, "auth token expired").unwrap();
        let runner_bin = write_failing_runner(&world, &spawn_fail, &tell_fail);
        let check_bin = write_fake_checker(&world);
        write_runner_config_with_user(&world, &runner_bin, &check_bin);

        let stuck =
            assert_consecutive_failure_marks_stuck(&world, "auth token expired", &Value::Null);
        assert_status_all_matches_stuck(&world, &stuck);
        for pass in 3..=5 {
            assert_eq!(
                run_host_once_stderr(&world),
                "",
                "pass {pass} must be silent"
            );
        }
        assert_eq!(
            strip_stuck_volatile(&world.host_show()["stuck"]),
            strip_stuck_volatile(&stuck)
        );
        let spawns = world
            .read_log()
            .lines()
            .filter(|l| l.starts_with("SPAWN "))
            .count();
        assert_eq!(spawns, 2);

        let text = status_text(&world);
        assert!(text.contains("\nstuck\n"), "{text}");
        assert!(
            text.lines().any(|l| l.contains("c-000001")
                && l.contains("worker")
                && l.contains("runner failed (wake): RUNNER_ERROR")),
            "{text}"
        );
        assert!(!text.contains("auth token expired"), "{text}");
        assert!(!text.contains("s-000001"), "{text}");
        assert_eq!(world.host_show()["running"], json!([]));

        answer_empty(&world, "acme/s-000001", "c-000001");
        assert_eq!(run_host_once_stderr(&world), "");
        assert_eq!(world.host_show()["stuck"], json!([]));
        assert!(!status_text(&world).contains("\nstuck\n"));
        let notices_file = world.xdg_state.join("telar/acme/stuck-notices.json");
        if notices_file.exists() {
            let map: Value =
                serde_json::from_str(&fs::read_to_string(&notices_file).unwrap()).unwrap();
            assert_eq!(map, json!({}));
        }
    }

    #[test]
    fn unchanged_idle_turn_marks_stuck_immediately_with_one_notice_and_no_rewake() {
        let world = FakeWorld::new("host-unchanged-turn-immediate-stuck");
        let spawn_fail = world.root.join("spawn-fail");
        let tell_fail = world.root.join("tell-fail");
        let runner_bin = write_failing_runner(&world, &spawn_fail, &tell_fail);
        let check_bin = write_fake_checker(&world);
        write_runner_config_with_user(&world, &runner_bin, &check_bin);

        assert_eq!(run_host_once_stderr(&world), "");
        set_fake_thread(&world, "idle", 1);
        let stderr = run_host_once_stderr(&world);
        assert!(
            stderr.contains("STUCK_NOTICE target=role:user "),
            "{stderr}"
        );
        assert!(stderr.contains("c-000001"), "{stderr}");
        assert_eq!(tell_lines(&world).len(), 0);
        let stuck = world.host_show()["stuck"].clone();
        assert_eq!(stuck.as_array().unwrap().len(), 1);
        assert_eq!(stuck[0]["case"], json!("c-000001"));
        assert_eq!(stuck[0]["role"], json!("worker"));
        let case_status = world.case_json("c-000001")["status"].clone();
        assert_eq!(case_status["seat"], json!("s-000001"));
        assert_eq!(case_status["thread"], json!("thread-1"));
        let user_show = bare_show_json(&world);
        assert_eq!(user_show["seat"]["role"], json!("user"));
        assert_eq!(user_show["unread"].as_array().unwrap().len(), 1);

        set_fake_thread(&world, "idle", 2);
        assert_eq!(run_host_once_stderr(&world), "");
        assert_eq!(tell_lines(&world).len(), 0);
    }

    #[test]
    fn followup_wake_failure_marks_stuck_and_empty_work_clears_stuck_while_busy() {
        let world = FakeWorld::new("host-followup-wake-fail-and-clear");
        let spawn_fail = world.root.join("spawn-fail");
        let tell_fail = world.root.join("tell-fail");
        let runner_bin = write_failing_runner(&world, &spawn_fail, &tell_fail);
        let check_bin = write_fake_checker(&world);
        write_runner_config_with_user(&world, &runner_bin, &check_bin);

        assert_eq!(run_host_once_stderr(&world), "");
        answer_empty(&world, "acme/s-000001", "c-000001");
        set_fake_thread(&world, "idle", 1);
        assert_eq!(run_host_once_stderr(&world), "");

        fs::write(&world.check_file, "world.reopen").unwrap();
        fs::write(&tell_fail, "permanent tell failure").unwrap();
        let stuck = assert_consecutive_failure_marks_stuck(
            &world,
            "permanent tell failure",
            &json!("thread-1"),
        );
        assert_status_all_matches_stuck(&world, &stuck);
        assert_eq!(run_host_once_stderr(&world), "");
        assert_eq!(tell_lines(&world).len(), 2);
        let text = status_text(&world);
        assert!(text.contains("\nstuck\n"), "{text}");
        assert!(
            text.lines().any(|l| l.contains("c-000001")
                && l.contains("worker")
                && l.contains("runner failed (wake): RUNNER_ERROR")),
            "{text}"
        );
        assert!(!text.contains("permanent tell failure"), "{text}");
        assert!(!text.contains("s-000001"), "{text}");
        assert_eq!(world.host_show()["running"], json!([]));

        fs::remove_file(&world.check_file).unwrap();
        answer_empty(&world, "acme/s-000001", "c-000001");
        set_fake_thread(&world, "active", 1);
        expire_runner_backoff(&world, "s-000001");
        assert_eq!(run_host_once_stderr(&world), "");
        assert_eq!(world.host_show()["stuck"], json!([]));
        assert_eq!(tell_lines(&world).len(), 2);
    }

    #[test]
    fn standing_only_seat_wake_failure_shows_in_stuck_and_fails_status_check() {
        let world = FakeWorld::new("host-standing-wake-fail-stuck");
        write_installation_module(&world);
        let spawn_fail = world.root.join("spawn-fail");
        let tell_fail = world.root.join("tell-fail");
        fs::write(&spawn_fail, "standing wake broken").unwrap();
        let runner_bin = write_failing_runner(&world, &spawn_fail, &tell_fail);
        let standing = r#"{ kind: "open", protocol: "work", data: { title: "Area" } }"#;
        write_standing_all_config(&world, &runner_bin, standing);

        let p1 = run_host_once_stderr(&world);
        assert!(p1.contains("standing wake broken"), "{p1}");
        expire_runner_backoff(&world, "s-000001");
        let stderr = run_host_once_stderr(&world);
        assert!(stderr.contains("STUCK_NOTICE "), "{stderr}");
        let doc = world.host_show();
        assert_eq!(doc["stuck"].as_array().unwrap().len(), 1, "{doc}");
        assert_eq!(doc["stuck"][0]["case"], json!("c-000001"), "{doc}");
        assert_eq!(doc["stuck"][0]["role"], json!("worker"), "{doc}");
        assert!(
            doc["stuck"][0]["reason"]
                .as_str()
                .unwrap()
                .starts_with("runner failed (wake): RUNNER_ERROR"),
            "{doc}"
        );
        assert!(
            !doc["stuck"][0]["reason"]
                .as_str()
                .unwrap()
                .contains("standing wake broken"),
            "{doc}"
        );
        world
            .telar()
            .args(["status", "--check", "--json"])
            .assert()
            .code(1);
    }
}
