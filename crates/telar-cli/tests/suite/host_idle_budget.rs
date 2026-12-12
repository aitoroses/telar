#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_cli::cli::{HostSession, PassStats, WatchEnv};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch};

    struct IdleWorld {
        _root: Scratch,
        dir: PathBuf,
        bin: PathBuf,
        xdg: [PathBuf; 3],
        log: PathBuf,
        mode: PathBuf,
        wake_state: PathBuf,
        fail: PathBuf,
        agent: PathBuf,
    }

    impl IdleWorld {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let (dir, bin) = (root.join("team"), root.join("bin"));
            fs::create_dir_all(&dir).unwrap();
            fs::create_dir_all(&bin).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            let log = root.join("runner.log");
            let mode = root.join("poll-mode.txt");
            let wake_state = root.join("wake-state.txt");
            let fail = root.join("fail.txt");
            let agent = bin.join("idle-agent");
            let world = Self {
                _root: root,
                dir,
                bin,
                xdg,
                log,
                mode,
                wake_state,
                fail,
                agent,
            };
            world.write_agent();
            world.init_installation();
            world
        }

        fn write_agent(&self) {
            let script = format!(
                concat!(
                    "#!/bin/sh\nset -eu\nLOG='{}'\nMODE='{}'\nWAKE='{}'\nFAIL='{}'\n",
                    "printf '%s %s\\n' \"$1\" \"$2\" >> \"$LOG\"\n",
                    "if grep -qx \"$1:$2\" \"$FAIL\" 2>/dev/null; then\n",
                    "  printf 'runner error on %s %s\\n' \"$1\" \"$2\" >&2\n",
                    "  exit 1\n",
                    "fi\n",
                    "ws=\"$(cat \"$WAKE\" 2>/dev/null || printf 'working')\"\n",
                    "case \"$1\" in\n",
                    "  wake-new) cat >/dev/null; printf '{{\"ref\":\"thread-%s\",\"state\":\"%s\"}}\\n' \"${{2#s-00000}}\" \"$ws\" ;;\n",
                    "  wake-resume) cat >/dev/null; printf '{{\"ref\":\"%s\",\"state\":\"%s\"}}\\n' \"$2\" \"$ws\" ;;\n",
                    "  poll) m=\"$(cat \"$MODE\" 2>/dev/null || printf 'working')\"; printf '{{\"ref\":\"%s\",\"state\":\"%s\"}}\\n' \"$2\" \"$m\" ;;\n",
                    "  end) printf 'end-ok %s\\n' \"$2\" >> \"$LOG\" ;;\n",
                    "esac\n"
                ),
                self.log.display(),
                self.mode.display(),
                self.wake_state.display(),
                self.fail.display()
            );
            fs::write(&self.agent, script).unwrap();
            let mut perms = fs::metadata(&self.agent).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&self.agent, perms).unwrap();
        }

        fn init_installation(&self) {
            fs::write(self.dir.join("installation.ts"), IDLE_INST).unwrap();
            self.telar()
                .args(["init", "./installation.ts"])
                .assert()
                .code(0);
            self.write_config(1);
            fs::write(&self.mode, "working").unwrap();
            fs::write(&self.wake_state, "working").unwrap();
        }

        fn write_config(&self, initial_count: usize) {
            let bin_str =
                serde_json::to_string(&self.agent.to_string_lossy().into_owned()).unwrap();
            let cases = (1..=initial_count)
                .map(|i| {
                    format!(
                        "{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Task {i}\" }} }}"
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let cfg = format!(
                concat!(
                    "import {{ acme as installation }} from \"./installation.ts\";\n",
                    "export default installation.config({{\n",
                    "  name: \"acme\",\n",
                    "  pollIntervalMs: 1000,\n",
                    "  grants: {{ acme: {{ process: [{{ executable: {bin_str}, argsPrefix: [] }}] }} }},\n",
                    "  initialCases: [{cases}],\n",
                    "  seating: {{ runner: \"acme/runner/fake/1\", options: {{ bin: {bin_str} }}, roles: {{ worker: {{ manual: false }}, lead: {{ manual: true }} }} }},\n",
                    "}} as never);\n"
                ),
                bin_str = bin_str,
                cases = cases,
            );
            fs::write(self.dir.join("telar.config.ts"), cfg).unwrap();
        }

        fn telar(&self) -> Command {
            let mut c = assert_cmd::cargo::cargo_bin_cmd!("telar");
            c.current_dir(&self.dir)
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
                .env("XDG_CONFIG_HOME", &self.xdg[0])
                .env("XDG_DATA_HOME", &self.xdg[1])
                .env("XDG_STATE_HOME", &self.xdg[2]);
            c
        }

        fn watch_env(&self) -> WatchEnv {
            WatchEnv {
                cwd: self.dir.clone(),
                xdg_config: self.xdg[0].clone(),
                xdg_data: self.xdg[1].clone(),
                xdg_state: self.xdg[2].clone(),
                seat: None,
            }
        }

        fn state_path(&self, rel: &str) -> PathBuf {
            self.xdg[2].join("telar/acme").join(rel)
        }

        fn log_lines(&self) -> Vec<String> {
            fs::read_to_string(&self.log)
                .unwrap_or_default()
                .lines()
                .map(ToOwned::to_owned)
                .collect()
        }

        fn last_pass_at(&self) -> Value {
            let raw = fs::read_to_string(self.state_path("last-pass.json")).unwrap();
            let parsed: Value = serde_json::from_str(&raw).unwrap();
            parsed["lastPassAt"].clone()
        }

        fn total_facts(&self) -> u64 {
            let db =
                rusqlite::Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let count: i64 = db
                .query_row("SELECT COUNT(*) FROM facts", [], |row| row.get(0))
                .unwrap();
            u64::try_from(count).unwrap()
        }

        fn turn_phase(&self, seat: &str) -> Value {
            let raw = fs::read_to_string(self.state_path(&format!("turns/{seat}.json"))).unwrap();
            serde_json::from_str::<Value>(&raw).unwrap()["phase"].clone()
        }

        fn runner_errors(&self) -> Value {
            let path = self.state_path("runner-errors.json");
            let raw = fs::read_to_string(path).unwrap_or_else(|_| String::from("{}"));
            serde_json::from_str(&raw).unwrap()
        }

        fn answer_as_worker(&self, case_id: &str) {
            let file = self.dir.join("answer.json");
            fs::write(&file, "{}").unwrap();
            self.telar()
                .env("TELAR_SEAT", "acme/s-000001")
                .args(["answer", case_id, file.to_str().unwrap()])
                .assert()
                .code(0);
        }

        fn approve_as_lead(&self, case_id: &str) {
            let file = self.dir.join("approve.json");
            fs::write(&file, "{}").unwrap();
            self.telar()
                .env("TELAR_SEAT", "acme/s-000002")
                .args(["answer", case_id, file.to_str().unwrap()])
                .assert()
                .code(0);
        }

        fn send_brief(&self, case_id: &str, text: &str) -> String {
            let file = self.dir.join("brief.json");
            fs::write(
                &file,
                json!({ "to": "worker", "kind": "brief", "payload": { "text": text } }).to_string(),
            )
            .unwrap();
            let out = self
                .telar()
                .args(["send", case_id, file.to_str().unwrap(), "--as", "lead"])
                .assert()
                .code(0);
            let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();
            stdout
                .split_whitespace()
                .nth(1)
                .expect("message id in SENT line")
                .to_owned()
        }

        fn read_as_worker(&self, msg_id: &str) {
            self.telar()
                .env("TELAR_SEAT", "acme/s-000001")
                .args(["read", msg_id])
                .assert()
                .code(0);
        }

        fn set_fail(&self, rules: &str) {
            fs::write(&self.fail, rules).unwrap();
        }
    }

    const IDLE_INST: &str = concat!(
        "import { defineInstallation, defineRunner, type StandardSchema } from \"telar/spec\";\n",
        "interface Opts { readonly bin: string; }\n",
        "const schema: StandardSchema<Opts> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => ({ value: raw as Opts }) } };\n",
        "const str = { kind: \"string\", nonEmpty: true };\n",
        "const fake = defineRunner({\n",
        "  id: \"acme/runner/fake/1\",\n",
        "  options: schema,\n",
        "  wake({ seat, prompt, ref, options }, p) {\n",
        "    const args = ref ? [\"wake-resume\", ref] : [\"wake-new\", seat.seat];\n",
        "    const out = p.process({ executable: options.bin, args, stdin: prompt });\n",
        "    if (out.exitCode !== 0) throw new Error(out.stderr.trim() || \"wake failed\");\n",
        "    const j = JSON.parse(out.stdout);\n",
        "    return { ref: j.ref, state: j.state, holder: { runner: \"fake\", thread: j.ref } };\n",
        "  },\n",
        "  poll({ ref, options }, p) {\n",
        "    const out = p.process({ executable: options.bin, args: [\"poll\", ref] });\n",
        "    if (out.exitCode !== 0) throw new Error(out.stderr.trim() || \"poll failed\");\n",
        "    return JSON.parse(out.stdout);\n",
        "  },\n",
        "  end({ seat, ref, options }, p) {\n",
        "    const out = p.process({ executable: options.bin, args: [\"end\", ref, seat.seat] });\n",
        "    if (out.exitCode !== 0) throw new Error(out.stderr.trim() || \"end failed\");\n",
        "  },\n",
        "});\n",
        "export const acme = defineInstallation({\n",
        "  name: \"acme\",\n",
        "  capabilities: [\"process\"],\n",
        "  runners: [fake],\n",
        "  spec: ({ name, grants }: { readonly name: string; readonly grants?: Record<string, unknown> }) => ({\n",
        "    format: \"telar.spec/1\",\n",
        "    name,\n",
        "    schemas: {\n",
        "      empty: { kind: \"struct\", fields: {} },\n",
        "      \"work-data\": { kind: \"struct\", fields: { title: { schema: str } } },\n",
        "      note: { kind: \"struct\", fields: { text: { schema: str } } },\n",
        "    },\n",
        "    classes: { ops: { authorizedRoles: [\"worker\", \"lead\"], requires: [], admitsImpossible: false } },\n",
        "    roles: { worker: { view: \"all\" }, lead: { view: \"all\" } },\n",
        "    checks: {},\n",
        "    actions: {},\n",
        "    messages: { brief: { payload: \"note\", template: \"{{text}}\", ack: { kind: \"read\", within: 3600000, onMiss: [{ kind: \"redeliver\" }] } } },\n",
        "    root: \"work\",\n",
        "    protocols: {\n",
        "      work: {\n",
        "        states: [\"open\", \"review\", \"done\"],\n",
        "        start: \"open\",\n",
        "        final: [\"done\"],\n",
        "        data: \"work-data\",\n",
        "        children: [],\n",
        "        steps: [\n",
        "          { name: \"deliver\", from: \"open\", to: \"review\", needs: [{ kind: \"answer\", roles: [\"worker\"], shape: \"empty\" }], then: [] },\n",
        "          { name: \"approve\", from: \"review\", to: \"done\", needs: [{ kind: \"answer\", roles: [\"lead\"], shape: \"empty\" }], then: [] },\n",
        "        ],\n",
        "      },\n",
        "    },\n",
        "    roster: {\n",
        "      seating: {},\n",
        "      bindings: { worker: { by: \"all\" }, lead: { by: \"case\" } },\n",
        "      caps: {},\n",
        "      grants: grants ?? {},\n",
        "    },\n",
        "  }) as never,\n",
        "});\n",
        "export const { declare, call } = acme;\n",
    );

    fn pass_at(
        session: &mut HostSession,
        clock: &mut ManualClock,
        at_ms: i64,
    ) -> (PassStats, String) {
        clock.set(TimestampMs::new(at_ms));
        let mut err = Vec::new();
        let stats = session.run_pass_with_clock(clock, &mut err).unwrap();
        (stats, String::from_utf8(err).unwrap())
    }

    fn settle_idle_worker(w: &IdleWorld, session: &mut HostSession, clock: &mut ManualClock) {
        let (p1, _) = pass_at(session, clock, 1_000);
        assert_eq!(p1.runner_spawns, 1);

        let (p2, _) = pass_at(session, clock, 2_000);
        assert_eq!(p2.facts_replayed, 0);
        assert_eq!(p2.runner_spawns, 1);

        w.answer_as_worker("c-000001");
        fs::write(&w.mode, "idle").unwrap();
        let (p3, _) = pass_at(session, clock, 3_000);
        assert!(p3.facts_replayed > 0);
        assert!(p3.facts_replayed < w.total_facts());
        assert_eq!(p3.runner_spawns, 1);
        assert_eq!(w.turn_phase("s-000001"), json!("clear"));
    }

    fn assert_status_cases_count(w: &IdleWorld, expected: usize) {
        let out = w.telar().args(["status", "--json"]).assert().code(0);
        let parsed: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        let total: usize = ["yourTurn", "running", "waiting", "stuck"]
            .iter()
            .map(|key| parsed[key].as_array().unwrap().len())
            .sum();
        assert_eq!(total, expected, "{parsed}");
    }

    fn assert_file_unchanged(path: &Path, expected_lines: usize) {
        let lines = fs::read_to_string(path).unwrap_or_default().lines().count();
        assert_eq!(lines, expected_lines);
    }

    #[test]
    fn idle_host_pass_replays_zero_facts_and_spawns_zero_runners() {
        let w = IdleWorld::new("host-idle-budget");
        let mut session = HostSession::open(w.watch_env()).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        settle_idle_worker(&w, &mut session, &mut clock);

        let log_before = w.log_lines().len();
        let (idle1, _) = pass_at(&mut session, &mut clock, 4_000);
        assert_eq!(idle1.facts_replayed, 0);
        assert_eq!(idle1.runner_spawns, 0);
        assert_eq!(w.last_pass_at(), json!(4_000));
        assert_file_unchanged(&w.log, log_before);

        let (idle2, _) = pass_at(&mut session, &mut clock, 5_000);
        assert_eq!(idle2.facts_replayed, 0);
        assert_eq!(idle2.runner_spawns, 0);
        assert_eq!(w.last_pass_at(), json!(5_000));
        assert_file_unchanged(&w.log, log_before);

        fs::write(&w.wake_state, "idle").unwrap();
        let msg_id = w.send_brief("c-000001", "please check");
        let total_after_send = w.total_facts();
        let (woke, _) = pass_at(&mut session, &mut clock, 6_000);
        assert!(woke.facts_replayed > 0 && woke.facts_replayed < total_after_send);
        assert_eq!(woke.runner_spawns, 2);
        assert_eq!(w.turn_phase("s-000001"), json!("woken"));

        let (polled_woken, _) = pass_at(&mut session, &mut clock, 7_000);
        assert_eq!(polled_woken.facts_replayed, 0);
        assert_eq!(polled_woken.runner_spawns, 1);

        w.read_as_worker(&msg_id);
        let (cleared, _) = pass_at(&mut session, &mut clock, 8_000);
        assert!(cleared.facts_replayed > 0);
        assert_eq!(cleared.runner_spawns, 1);
        assert_eq!(w.turn_phase("s-000001"), json!("clear"));

        w.write_config(2);
        let (reloaded, _) = pass_at(&mut session, &mut clock, 9_000);
        assert_eq!(reloaded.runner_spawns, 2);
        assert_status_cases_count(&w, 2);

        w.answer_as_worker("c-000002");
        w.approve_as_lead("c-000001");
        let (closed, _) = pass_at(&mut session, &mut clock, 10_000);
        assert!(closed.facts_replayed > 0);
        assert!(!w.state_path("seats/s-000002.json").exists());
        assert!(!w.state_path("turns/s-000002.json").exists());

        let log_after_close = w.log_lines().len();
        let (idle_closed, _) = pass_at(&mut session, &mut clock, 11_000);
        assert_eq!(idle_closed.facts_replayed, 0);
        assert_eq!(idle_closed.runner_spawns, 0);
        assert_file_unchanged(&w.log, log_after_close);

        let mut close_err = Vec::new();
        session.close(&mut close_err).unwrap();
    }

    fn assert_wake_failure_recovers_when_working(
        w: &IdleWorld,
        session: &mut HostSession,
        clock: &mut ManualClock,
    ) {
        w.set_fail("wake-resume:thread-1\n");
        let msg_id = w.send_brief("c-000001", "wake failure test");
        let (failed, _) = pass_at(session, clock, 10_000);
        assert!(failed.facts_replayed > 0);
        assert_eq!(failed.runner_spawns, 2);
        assert_eq!(w.turn_phase("s-000001"), json!("wake-failed"));
        assert_eq!(w.runner_errors()["s-000001"]["operation"], json!("wake"));

        let log_before = w.log_lines().len();
        let (backed_off, _) = pass_at(session, clock, 10_500);
        assert_eq!(backed_off.facts_replayed, 0);
        assert_eq!(backed_off.runner_spawns, 0);
        assert_file_unchanged(&w.log, log_before);

        w.set_fail("");
        fs::write(&w.mode, "working").unwrap();
        let (recovered, _) = pass_at(session, clock, 12_000);
        assert_eq!(recovered.facts_replayed, 0);
        assert_eq!(recovered.runner_spawns, 1);
        assert_eq!(w.turn_phase("s-000001"), json!("clear"));
        assert!(w.runner_errors().get("s-000001").is_none());

        w.read_as_worker(&msg_id);
        fs::write(&w.mode, "idle").unwrap();
        let (settled, _) = pass_at(session, clock, 13_000);
        assert!(settled.facts_replayed > 0);
        assert_eq!(settled.runner_spawns, 1);

        let (idle, _) = pass_at(session, clock, 14_000);
        assert_eq!(idle.facts_replayed, 0);
        assert_eq!(idle.runner_spawns, 0);
    }

    fn assert_wake_failure_clears_when_work_ends(
        w: &IdleWorld,
        session: &mut HostSession,
        clock: &mut ManualClock,
    ) {
        w.set_fail("wake-resume:thread-1\n");
        let msg = w.send_brief("c-000001", "clear work while wake-failed");
        let (failed, _) = pass_at(session, clock, 20_000);
        assert_eq!(failed.runner_spawns, 2);
        assert_eq!(w.turn_phase("s-000001"), json!("wake-failed"));

        w.read_as_worker(&msg);
        let (cleared, _) = pass_at(session, clock, 22_000);
        assert!(cleared.facts_replayed > 0);
        assert_eq!(cleared.runner_spawns, 1);
        assert_eq!(w.turn_phase("s-000001"), json!("clear"));
        assert!(w.runner_errors().get("s-000001").is_none());

        let (idle_again, _) = pass_at(session, clock, 23_000);
        assert_eq!(idle_again.facts_replayed, 0);
        assert_eq!(idle_again.runner_spawns, 0);
    }

    fn assert_poll_failure_recovers_after_backoff(
        w: &IdleWorld,
        session: &mut HostSession,
        clock: &mut ManualClock,
    ) {
        w.set_fail("poll:thread-1\n");
        let msg = w.send_brief("c-000001", "poll failure test");
        let (failed, _) = pass_at(session, clock, 30_000);
        assert_eq!(failed.runner_spawns, 1);
        assert_eq!(w.runner_errors()["s-000001"]["operation"], json!("poll"));

        let (backed_off, _) = pass_at(session, clock, 30_500);
        assert_eq!(backed_off.runner_spawns, 0);

        w.set_fail("");
        w.read_as_worker(&msg);
        let (recovered, _) = pass_at(session, clock, 32_000);
        assert_eq!(recovered.runner_spawns, 1);
        assert!(w.runner_errors().get("s-000001").is_none());

        let (idle, _) = pass_at(session, clock, 33_000);
        assert_eq!(idle.facts_replayed, 0);
        assert_eq!(idle.runner_spawns, 0);
    }

    #[test]
    fn idle_poll_skip_preserves_wake_failed_backoff_and_clears_on_poll_success() {
        let w = IdleWorld::new("host-idle-budget-f3");
        let mut session = HostSession::open(w.watch_env()).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        settle_idle_worker(&w, &mut session, &mut clock);
        assert_wake_failure_recovers_when_working(&w, &mut session, &mut clock);
        assert_wake_failure_clears_when_work_ends(&w, &mut session, &mut clock);
        assert_poll_failure_recovers_after_backoff(&w, &mut session, &mut clock);
    }

    const CHECK_RACE_INST: &str = concat!(
        "import { defineInstallation } from \"telar/spec\";\n",
        "export const race = defineInstallation({\n",
        "  name: \"race\",\n",
        "  spec: ({ name }: { readonly name: string }) => ({\n",
        "    format: \"telar.spec/1\",\n",
        "    name,\n",
        "    schemas: { empty: { kind: \"struct\", fields: {} } },\n",
        "    classes: { ops: { authorizedRoles: [\"lead\"], requires: [], admitsImpossible: false } },\n",
        "    roles: { lead: { view: \"all\" } },\n",
        "    checks: { \"ci.green\": { input: \"empty\" } },\n",
        "    actions: {},\n",
        "    messages: {},\n",
        "    root: \"work\",\n",
        "    protocols: {\n",
        "      work: {\n",
        "        states: [\"open\", \"built\", \"done\"],\n",
        "        start: \"open\",\n",
        "        final: [\"done\"],\n",
        "        data: \"empty\",\n",
        "        children: [],\n",
        "        steps: [\n",
        "          { name: \"build\", from: \"open\", to: \"built\", needs: [{ kind: \"answer\", roles: [\"lead\"], shape: \"empty\" }], then: [] },\n",
        "          { name: \"ship\", from: \"built\", to: \"done\", needs: [{ kind: \"check\", check: \"ci.green\", args: {} }], then: [] },\n",
        "        ],\n",
        "      },\n",
        "    },\n",
        "    roster: { seating: {}, bindings: { lead: { by: \"all\" } }, caps: {}, grants: {} },\n",
        "  }) as never,\n",
        "});\n",
        "export const { declare, call } = race;\n",
    );

    fn write_race_config(dir: &Path, check_cmd: &Path) {
        let cmd_json = serde_json::to_string(&check_cmd.to_string_lossy().into_owned()).unwrap();
        let cfg = format!(
            concat!(
                "import {{ race as installation }} from \"./installation.ts\";\n",
                "export default installation.config({{\n",
                "  name: \"race\",\n",
                "  initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{}} }}],\n",
                "  checks: {{ command: [{cmd_json}] }},\n",
                "  seating: {{ roles: {{ lead: {{ manual: true }} }} }},\n",
                "}} as never);\n"
            ),
            cmd_json = cmd_json,
        );
        fs::write(dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn write_exec_script(path: &Path, content: &str) {
        fs::write(path, content).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    fn race_telar(dir: &Path, xdg: &[PathBuf; 3]) -> Command {
        let mut c = assert_cmd::cargo::cargo_bin_cmd!("telar");
        c.current_dir(dir)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("XDG_CONFIG_HOME", &xdg[0])
            .env("XDG_DATA_HOME", &xdg[1])
            .env("XDG_STATE_HOME", &xdg[2]);
        c
    }

    fn race_case_state(dir: &Path, xdg: &[PathBuf; 3]) -> Value {
        let out = race_telar(dir, xdg)
            .args(["case", "c-000001", "--json"])
            .assert()
            .code(0);
        let parsed: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        parsed["state"].clone()
    }

    fn setup_observer_race_scripts(
        root: &Path,
        dir: &Path,
        xdg: &[PathBuf; 3],
    ) -> (PathBuf, PathBuf, PathBuf) {
        let obs_v1 = root.join("obs-v1.sh");
        let obs_v2 = root.join("obs-v2.sh");
        let update_log = root.join("update.log");
        let v2_log = root.join("v2.log");
        let telar_bin = assert_cmd::cargo::cargo_bin!("telar");

        write_exec_script(
            &obs_v2,
            &format!(
                "#!/bin/sh\nset -eu\ncat >/dev/null\nprintf 'v2\\n' >> '{}'\nprintf '{{\"ok\":false}}\\n'\n",
                v2_log.display()
            ),
        );
        let v2_cfg = root.join("telar.config.v2.ts");
        write_race_config(dir, &obs_v2);
        fs::rename(dir.join("telar.config.ts"), &v2_cfg).unwrap();

        write_exec_script(
            &obs_v1,
            &format!(
                concat!(
                    "#!/bin/sh\nset -eu\ncat >/dev/null\n",
                    "cp '{}' '{}'\n",
                    "XDG_CONFIG_HOME='{}' XDG_DATA_HOME='{}' XDG_STATE_HOME='{}' '{}' update > '{}' 2>&1\n",
                    "printf '{{\"ok\":true}}\\n'\n"
                ),
                v2_cfg.display(),
                dir.join("telar.config.ts").display(),
                xdg[0].display(),
                xdg[1].display(),
                xdg[2].display(),
                telar_bin.display(),
                update_log.display()
            ),
        );
        (obs_v1, update_log, v2_log)
    }

    #[test]
    fn check_observer_raced_by_telar_update_drops_stale_observation() {
        let root = scratch("host-observer-update-race").unwrap();
        let dir = root.join("team");
        let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("installation.ts"), CHECK_RACE_INST).unwrap();
        let (obs_v1, update_log, v2_log) = setup_observer_race_scripts(&root, &dir, &xdg);

        race_telar(&dir, &xdg)
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        write_race_config(&dir, &obs_v1);
        race_telar(&dir, &xdg)
            .args(["host", "--once"])
            .assert()
            .code(0);

        let answer = root.join("answer.json");
        fs::write(&answer, "{}").unwrap();
        race_telar(&dir, &xdg)
            .env("TELAR_SEAT", "race/s-000001")
            .args(["answer", "c-000001", answer.to_str().unwrap()])
            .assert()
            .code(0);
        assert_eq!(race_case_state(&dir, &xdg), json!("built"));

        race_telar(&dir, &xdg)
            .args(["host", "--once"])
            .assert()
            .code(0);
        let update_out = fs::read_to_string(&update_log).unwrap();
        assert!(update_out.contains("UPDATED telar.lock"), "{update_out}");
        assert_eq!(race_case_state(&dir, &xdg), json!("built"));

        race_telar(&dir, &xdg)
            .args(["host", "--once"])
            .assert()
            .code(0);
        assert_eq!(fs::read_to_string(&v2_log).unwrap().trim(), "v2");
        assert_eq!(race_case_state(&dir, &xdg), json!("built"));
        race_telar(&dir, &xdg).arg("replay").assert().code(0);
    }
}
