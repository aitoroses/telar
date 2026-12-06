#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_scratch::{Scratch, scratch};

    struct World {
        root: Scratch,
        config_dir: PathBuf,
        xdg_config: PathBuf,
        xdg_data: PathBuf,
        xdg_state: PathBuf,
        log_file: PathBuf,
        state_file: PathBuf,
        check_file: PathBuf,
    }

    impl World {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let config_dir = root.join("team-config");
            fs::create_dir_all(&config_dir).unwrap();
            Self {
                config_dir,
                xdg_config: root.join("xdg-config"),
                xdg_data: root.join("xdg-data"),
                xdg_state: root.join("xdg-state"),
                log_file: root.join("calls.log"),
                state_file: root.join("runner-state.json"),
                check_file: root.join("check-verdict.json"),
                root,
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

        fn host_once(&self) {
            self.telar(&self.config_dir)
                .args(["host", "--once"])
                .assert()
                .code(0)
                .stdout("");
        }

        fn log(&self) -> String {
            fs::read_to_string(&self.log_file).unwrap_or_default()
        }

        fn wakes(&self) -> Vec<String> {
            self.log()
                .lines()
                .filter_map(|l| l.strip_prefix("WAKE continuing="))
                .map(ToOwned::to_owned)
                .collect()
        }

        fn tells(&self) -> Vec<String> {
            self.log()
                .lines()
                .filter(|l| l.starts_with("TELL "))
                .map(ToOwned::to_owned)
                .collect()
        }

        fn set_thread(&self, turns: u64) {
            let row = format!(
                "[{{\"id\":\"thread-1\",\"title\":\"telar acme s-000001 · worker\",\"status\":\"idle\",\"completedTurns\":{turns}}}]\n"
            );
            fs::write(&self.state_file, row).unwrap();
        }

        fn answer_work(&self) {
            let payload = self.root.join("empty.json");
            fs::write(&payload, "{}\n").unwrap();
            self.telar(&self.config_dir)
                .env("TELAR_SEAT", "acme/s-000001")
                .args(["answer", "c-000001"])
                .arg(&payload)
                .assert()
                .code(0);
        }
    }

    fn write_executable(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    const INSTALL_JS: &str = r#"
function wakeReply(req) {
  const { options = {}, seat, prompt, ref, continuing } = req.args || {};
  const run = (args, stdin, env) => {
    const res = JSON.parse(globalThis.__telar_process(JSON.stringify({ executable: options.bin, args, stdin, env })));
    if (res.ok !== true || res.exitCode !== 0) return { err: { type: "error", id: req.id, code: "RUNNER_ERROR", message: res.stderr || res.message || "failed" } };
    return { stdout: res.stdout };
  };
  if (req.point === "runner:wake") {
    const logged = run(["wake-log", `${typeof continuing}:${String(continuing)}`]);
    if (logged.err) return logged.err;
    const env = { TELAR_SEAT: `${seat.installation}/${seat.seat}` };
    if (ref) {
      const r = run(["tell", ref], prompt, env);
      return r.err || { type: "answer", id: req.id, value: { ref, state: "idle" } };
    }
    const spawned = run(["spawn", `telar ${seat.installation} ${seat.seat} · ${seat.role}`], prompt, env);
    return spawned.err || { type: "answer", id: req.id, value: { ref: spawned.stdout.trim(), state: "idle" } };
  }
  if (req.point === "runner:poll") {
    const listed = run(["list"]);
    if (listed.err) return listed.err;
    const row = JSON.parse(listed.stdout || "[]").find((t) => t.id === ref);
    if (!row) return { type: "answer", id: req.id, value: { ref, state: "ended" } };
    const work = row.completedTurns > 0
      ? [{ id: `completedTurns:${row.completedTurns}`, startedAt: "2026-01-01T00:00:00.000Z", endedAt: "2026-01-01T00:00:01.000Z" }]
      : [];
    return { type: "answer", id: req.id, value: { ref: row.id, state: row.status === "idle" ? "idle" : "working", work } };
  }
  if (req.point === "runner:end") {
    const ended = run(["archive", ref]);
    return ended.err || { type: "answer", id: req.id, value: {} };
  }
  return null;
}

export const declare = {
  type: "declare",
  v: 1,
  name: "acme",
  fills: ["evaluator:acme/evaluator/ok/1", "runner:wake", "runner:poll", "runner:end"],
  capabilities: ["process"],
};
export const installation = { config: (c) => c };
export { installation as "acme" };

export function call(req) {
  const runnerReply = wakeReply(req);
  if (runnerReply) return runnerReply;
  if (req.point === "install:admit") return { type: "answer", id: req.id, value: [] };
  if (req.point === "install:spec") return { type: "answer", id: req.id, value: req.args.config.spec };
  return { type: "answer", id: req.id, value: { ok: true } };
}

export const workSpec = {
  format: "telar.spec/1",
  name: "continuing-proof",
  schemas: {
    empty: { kind: "struct", fields: {} },
    open: { kind: "struct", fields: { title: { schema: { kind: "string", nonEmpty: true } } } },
  },
  classes: { ops: { authorizedRoles: ["worker"], requires: [], admitsImpossible: false } },
  roles: { worker: { view: "all" } },
  checks: {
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
  },
  roster: { seating: {}, caps: {}, grants: {} },
};
"#;

    fn write_runner(world: &World) -> PathBuf {
        let bin = world.root.join("fake-runner");
        let script = format!(
            concat!(
                "#!/bin/sh\n",
                "set -eu\n",
                "STATE='{state}'\n",
                "LOG='{log}'\n",
                "case \"$1\" in\n",
                "  wake-log) printf 'WAKE continuing=%s\\n' \"$2\" >> \"$LOG\" ;;\n",
                "  list) if [ -f \"$STATE\" ]; then cat \"$STATE\"; else printf '[]\\n'; fi ;;\n",
                "  spawn)\n",
                "    cat >/dev/null\n",
                "    printf 'SPAWN title=%s\\n' \"$2\" >> \"$LOG\"\n",
                "    printf '[{{\"id\":\"thread-1\",\"title\":\"%s\",\"status\":\"idle\",\"completedTurns\":0}}]\\n' \"$2\" > \"$STATE\"\n",
                "    printf 'thread-1\\n' ;;\n",
                "  tell) body=\"$(cat)\"; printf 'TELL thread=%s body=%s\\n' \"$2\" \"$(printf '%s' \"$body\" | tr '\\n' '|')\" >> \"$LOG\" ;;\n",
                "  archive) printf 'ARCHIVE thread=%s\\n' \"$2\" >> \"$LOG\" ;;\n",
                "esac\n"
            ),
            state = world.state_file.display(),
            log = world.log_file.display()
        );
        write_executable(&bin, &script);
        bin
    }

    fn write_checker(world: &World) -> PathBuf {
        let bin = world.root.join("fake-check");
        let script = format!(
            concat!(
                "#!/bin/sh\n",
                "set -eu\n",
                "input=\"$(cat)\"\n",
                "if [ ! -f '{f}' ]; then printf '{{\"ok\":null}}\\n'; exit 0; fi\n",
                "want=\"$(cat '{f}')\"\n",
                "case \"$input\" in\n",
                "  *\"$want\"*) printf '{{\"ok\":true}}\\n' ;;\n",
                "  *) printf '{{\"ok\":null}}\\n' ;;\n",
                "esac\n"
            ),
            f = world.check_file.display()
        );
        write_executable(&bin, &script);
        bin
    }

    fn install(world: &World) {
        let runner = write_runner(world);
        let checker = write_checker(world);
        fs::write(world.config_dir.join("installation.js"), INSTALL_JS).unwrap();
        world
            .telar(&world.config_dir)
            .args(["init", "./installation.js"])
            .assert()
            .code(0);
        let bin = runner.to_str().unwrap();
        let cfg = format!(
            concat!(
                "import {{ workSpec }} from \"./installation.js\";\n",
                "const spec = {{ ...workSpec, roster: {{ seating: {{}}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: {bin:?}, argsPrefix: [] }}] }} }} }} }};\n",
                "export default {{\n",
                "  name: \"acme\", spec,\n",
                "  initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Continuing\" }} }}],\n",
                "  seating: {{ runner: \"acme/runner/fake/1\", options: {{ bin: {bin:?} }} }},\n",
                "  checks: {{ command: [{chk:?}] }},\n",
                "}};\n",
            ),
            bin = bin,
            chk = checker.to_str().unwrap(),
        );
        fs::write(world.config_dir.join("telar.config.ts"), cfg).unwrap();
    }

    #[test]
    fn p1_initial_wake_without_ref_carries_continuing_false() {
        let world = World::new("c300-initial");
        install(&world);
        world.host_once();
        assert!(world.log().contains("SPAWN "), "{}", world.log());
        assert_eq!(world.wakes(), vec!["boolean:false"], "{}", world.log());
    }

    #[test]
    fn p2_rewake_after_a_turn_ends_owing_carries_continuing_true() {
        let world = World::new("c300-rewake");
        install(&world);
        world.host_once();
        world.set_thread(1);
        world.host_once();
        let tells = world.tells();
        assert_eq!(tells.len(), 1, "{}", world.log());
        assert!(tells[0].contains("your turn ended with this still owed"));
        assert_eq!(
            world.wakes(),
            vec!["boolean:false", "boolean:true"],
            "{}",
            world.log()
        );
    }

    #[test]
    fn p3_work_tell_after_clear_carries_continuing_false() {
        let world = World::new("c300-after-clear");
        install(&world);
        world.host_once();
        world.set_thread(1);
        world.host_once();
        world.answer_work();
        world.host_once();
        assert_eq!(world.tells().len(), 1, "{}", world.log());
        fs::write(&world.check_file, "world.reopen").unwrap();
        world.host_once();
        let tells = world.tells();
        assert_eq!(tells.len(), 2, "{}", world.log());
        assert!(tells[1].contains("you have work."), "{}", tells[1]);
        assert_eq!(
            world.wakes(),
            vec!["boolean:false", "boolean:true", "boolean:false"],
            "{}",
            world.log()
        );
    }

    #[test]
    fn p4_no_extra_wake_and_no_rewake_change_from_the_new_field() {
        let world = World::new("c300-policy");
        install(&world);
        world.host_once();
        world.host_once();
        assert_eq!(world.tells().len(), 0, "{}", world.log());
        world.set_thread(1);
        world.host_once();
        world.host_once();
        assert_eq!(world.tells().len(), 1, "{}", world.log());
        world.set_thread(2);
        world.host_once();
        assert_eq!(world.tells().len(), 1, "{}", world.log());
        assert_eq!(world.wakes().len(), 2, "{}", world.log());
    }
}
