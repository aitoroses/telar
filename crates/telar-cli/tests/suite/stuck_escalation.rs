#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_scratch::{Scratch, scratch};

    struct StuckWorld {
        _root: Scratch,
        dir: PathBuf,
        bin: PathBuf,
        xdg: [PathBuf; 3],
        log: PathBuf,
        mode: PathBuf,
        reply: PathBuf,
        fail: PathBuf,
    }

    impl StuckWorld {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let (dir, bin) = (root.join("team"), root.join("bin"));
            fs::create_dir_all(&dir).unwrap();
            fs::create_dir_all(&bin).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            Self {
                log: root.join("runner.log"),
                mode: root.join("poll-mode.txt"),
                reply: root.join("reply.txt"),
                fail: root.join("fail.txt"),
                _root: root,
                dir,
                bin,
                xdg,
            }
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.dir)
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
                .env("XDG_CONFIG_HOME", &self.xdg[0])
                .env("XDG_DATA_HOME", &self.xdg[1])
                .env("XDG_STATE_HOME", &self.xdg[2]);
            cmd
        }

        fn host_once_stderr(&self) -> String {
            let out = self.telar().args(["host", "--once"]).assert().code(0);
            String::from_utf8(out.get_output().stderr.clone()).unwrap()
        }

        fn log_text(&self) -> String {
            fs::read_to_string(&self.log).unwrap_or_default()
        }

        fn answer_empty(&self, seat: &str, case: &str) {
            let payload = self.dir.join("empty.json");
            fs::write(&payload, "{}").unwrap();
            self.telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .args(["answer", case, payload.to_str().unwrap()])
                .assert()
                .code(0);
        }

        fn seat_state(&self, seat: &str) -> Value {
            let path = self.xdg[2].join(format!("telar/acme/seats/{seat}.json"));
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
        }

        fn stuck_notices(&self) -> Value {
            let path = self.xdg[2].join("telar/acme/stuck-notices.json");
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
        }

        fn trail_contains(&self, needle: &str) -> bool {
            let db =
                rusqlite::Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let mut stmt = db.prepare("SELECT payload FROM facts").unwrap();
            stmt.query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .map(Result::unwrap)
                .any(|payload| payload.contains(needle))
        }
    }

    fn write_exec(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    const INST: &str = concat!(
        "import { answer, check, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const c = role(\"chief\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w, c] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const gate = check(\"gate.done\", { input: empty });\n",
        "const work = protocol(\"work\", {\n",
        "  data: fields({ title: t.string({ nonEmpty: true }) }),\n",
        "  states: [\"open\", \"waiting\", \"done\"],\n",
        "  start: \"open\",\n",
        "  final: [\"done\"],\n",
        "  steps: [\n",
        "    step(\"submit\", { from: \"open\", to: \"waiting\", needs: [answer(w, empty)] }),\n",
        "    step(\"finish\", { from: \"waiting\", to: \"done\", needs: [gate({})] }),\n",
        "  ],\n",
        "});\n",
        "const desk = protocol(\"desk\", {\n",
        "  data: fields({ title: t.string({ nonEmpty: true }) }),\n",
        "  states: [\"open\", \"done\"],\n",
        "  start: \"open\",\n",
        "  final: [\"done\"],\n",
        "  steps: [step(\"close\", { from: \"open\", to: \"done\", needs: [answer(c, empty)], optional: true })],\n",
        "});\n",
        "const schema: StandardSchema<Record<string, never>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: () => ({ value: {} }) } };\n",
        "const fake = defineRunner({\n",
        "  id: \"acme/runner/fake/1\",\n",
        "  options: schema,\n",
        "  wake({ seat, prompt, ref }, p) {\n",
        "    const args = ref ? [\"wake-resume\", ref, seat.role] : [\"wake-new\", seat.seat, seat.role];\n",
        "    const out = p.process({ executable: \"fake-agent\", args, stdin: prompt });\n",
        "    if (out.exitCode !== 0) throw new Error(out.stderr.trim() || \"wake failed\");\n",
        "    const j = JSON.parse(out.stdout);\n",
        "    return { ref: j.ref, state: j.state, ...(j.lastReply ? { lastReply: j.lastReply } : {}), holder: { runner: \"fake\", thread: j.ref } };\n",
        "  },\n",
        "  poll({ ref }, p) {\n",
        "    const out = p.process({ executable: \"fake-agent\", args: [\"poll\", ref] });\n",
        "    return JSON.parse(out.stdout);\n",
        "  },\n",
        "  end({ ref }, p) { p.process({ executable: \"fake-agent\", args: [\"end\", ref] }); },\n",
        "});\n",
        "export const acme = defineInstallation({\n",
        "  name: \"acme\",\n",
        "  capabilities: [\"process\"],\n",
        "  runners: [fake],\n",
        "  spec: ({ name }) => installation({\n",
        "    name,\n",
        "    roles: [w, c],\n",
        "    classes: [ops],\n",
        "    root: work,\n",
        "    protocols: [work, desk],\n",
        "    checks: [gate],\n",
        "    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: \"fake-agent\", argsPrefix: [] }] } } },\n",
        "  }),\n",
        "});\n",
        "export const { declare, call } = acme;\n",
    );

    fn write_fake_agent(world: &StuckWorld) {
        let script = format!(
            concat!(
                "#!/bin/sh\nset -eu\nLOG='{}'\nMODE='{}'\nREPLY='{}'\nFAIL='{}'\n",
                "case \"$1\" in\n",
                "  wake-new|wake-resume)\n",
                "    PROMPT=$(cat)\n",
                "    if grep -qx \"$1:$3\" \"$FAIL\" 2>/dev/null; then printf 'notify refused\\n' >&2; exit 1; fi\n",
                "    printf '=== %s %s %s ===\\n%s\\n' \"$1\" \"$2\" \"$3\" \"$PROMPT\" >> \"$LOG\"\n",
                "    if [ \"$1\" = \"wake-new\" ]; then REF=\"thread-${{2#s-00000}}\"; else REF=\"$2\"; fi\n",
                "    printf '{{\"ref\":\"%s\",\"state\":\"working\"}}\\n' \"$REF\" ;;\n",
                "  poll)\n",
                "    STATE=$(cat \"$MODE\" 2>/dev/null || printf 'working')\n",
                "    if [ \"$STATE\" = \"idle\" ] && [ -f \"$REPLY\" ]; then\n",
                "      R=$(cat \"$REPLY\")\n",
                "      printf '{{\"ref\":\"%s\",\"state\":\"idle\",\"lastReply\":\"%s\"}}\\n' \"$2\" \"$R\"\n",
                "    else\n",
                "      printf '{{\"ref\":\"%s\",\"state\":\"%s\"}}\\n' \"$2\" \"$STATE\"\n",
                "    fi ;;\n",
                "  end) printf '=== end %s ===\\n' \"$2\" >> \"$LOG\" ;;\n",
                "esac\n",
            ),
            world.log.display(),
            world.mode.display(),
            world.reply.display(),
            world.fail.display(),
        );
        write_exec(&world.bin.join("fake-agent"), &script);
    }

    fn setup_world(tag: &str, seating_extra: &str) -> StuckWorld {
        let world = StuckWorld::new(tag);
        write_fake_agent(&world);
        fs::write(world.dir.join("installation.ts"), INST).unwrap();
        world
            .telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = format!(
            "import {{ acme as installation }} from \"./installation.ts\";\nexport default {{ ...installation.config({{ name: \"acme\", seating: {{ runner: \"acme/runner/fake/1\", {seating_extra} roles: {{ worker: {{ manual: false }}, chief: {{ manual: false }} }} }} }}), initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Ship P3\" }} }}, {{ kind: \"open\", protocol: \"desk\", data: {{ title: \"Chief desk\" }} }}] }};\n"
        );
        fs::write(world.dir.join("telar.config.ts"), cfg).unwrap();
        fs::write(&world.mode, "working").unwrap();
        world
    }

    #[test]
    fn on_stuck_role_unknown_role_refused_by_check() {
        let world = setup_world("on-stuck-role-check", r#"onStuckRole: "ghost","#);
        let out = world.telar().args(["check"]).assert().code(1);
        let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();
        assert!(stdout.contains("INVALID_SEATING"), "{stdout}");
        assert!(stdout.contains("onStuckRole"), "{stdout}");

        let ok = setup_world("on-stuck-role-check-ok", r#"onStuckRole: "chief","#);
        ok.telar().args(["check"]).assert().code(0);
    }

    #[test]
    fn on_stuck_role_receives_one_notice_with_last_reply_and_clears_on_recovery() {
        let world = setup_world("on-stuck-role-deliver", r#"onStuckRole: "chief","#);
        assert_eq!(world.host_once_stderr(), "");

        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, "blocked on missing token").unwrap();
        let stderr = world.host_once_stderr();
        assert!(
            stderr.contains(
                "STUCK_NOTICE target=role:chief seat=s-000001 role=worker cases=c-000001"
            ),
            "{stderr}"
        );
        let log = world.log_text();
        assert!(log.contains("wake-new s-000002 chief"), "{log}");
        assert!(log.contains("c-000001"), "{log}");
        assert!(log.contains("blocked on missing token"), "{log}");

        let notices = world.stuck_notices();
        assert_eq!(notices.as_object().unwrap().len(), 1);
        assert_eq!(
            notices["s-000001"]["target"],
            json!({ "kind": "role", "role": "chief" })
        );
        assert_eq!(
            notices["s-000001"]["lastReply"],
            json!("blocked on missing token")
        );
        assert!(!world.trail_contains("blocked on missing token"));

        assert_eq!(world.host_once_stderr(), "");
        let chief_wakes = world
            .log_text()
            .lines()
            .filter(|line| line.contains("chief ==="))
            .count();
        assert_eq!(chief_wakes, 1);

        world.answer_empty("s-000001", "c-000001");
        assert_eq!(world.host_once_stderr(), "");
        assert_eq!(world.stuck_notices(), json!({}));
    }

    #[test]
    fn on_stuck_role_delivery_failure_promotes_to_user_without_retry() {
        let world = setup_world("on-stuck-role-fail-promote", r#"onStuckRole: "chief","#);
        assert_eq!(world.host_once_stderr(), "");

        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, "stuck on build error").unwrap();
        fs::write(&world.fail, "wake-new:chief\n").unwrap();
        let stderr = world.host_once_stderr();
        let notice_lines: Vec<&str> = stderr
            .lines()
            .filter(|line| line.starts_with("STUCK_NOTICE "))
            .collect();
        assert_eq!(notice_lines.len(), 1, "{stderr}");
        assert!(
            notice_lines[0]
                .contains("STUCK_NOTICE target=user seat=s-000001 role=worker cases=c-000001"),
            "{stderr}"
        );
        assert_eq!(
            world.stuck_notices()["s-000001"]["target"],
            json!({ "kind": "user" })
        );

        assert_eq!(world.host_once_stderr(), "");
        let chief_wakes = world
            .log_text()
            .lines()
            .filter(|line| line.contains("chief ==="))
            .count();
        assert_eq!(chief_wakes, 0);
    }

    #[test]
    fn last_reply_is_capped_locally_and_never_written_to_trail() {
        let world = setup_world("last-reply-cap", "");
        assert_eq!(world.host_once_stderr(), "");

        let long_reply = format!("MARKER_{}", "x".repeat(2_400));
        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, &long_reply).unwrap();
        let stderr = world.host_once_stderr();
        assert!(stderr.contains("STUCK_NOTICE target=user"), "{stderr}");

        let saved = world.seat_state("s-000001")["lastReply"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(saved.chars().count(), 2_000);
        assert!(saved.starts_with("MARKER_"));
        assert!(!world.trail_contains("MARKER_"));
    }

    #[test]
    fn turn_keeps_waiting_seat_asleep_without_spurious_wakes_or_stuck() {
        let world = setup_world("turn-waiting-asleep", "");
        assert_eq!(world.host_once_stderr(), "");
        world.answer_empty("s-000001", "c-000001");
        fs::write(&world.mode, "idle").unwrap();

        assert_eq!(world.host_once_stderr(), "");
        assert_eq!(world.host_once_stderr(), "");
        let worker_wakes = world
            .log_text()
            .lines()
            .filter(|line| line.contains("worker ==="))
            .count();
        assert_eq!(worker_wakes, 1);
    }
}
