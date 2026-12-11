#[cfg(test)]
mod tests {
    use crate::support::shared_cache_dir;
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
        wake_state: PathBuf,
        mode: PathBuf,
        reply: PathBuf,
        fail: PathBuf,
        poll_hook: PathBuf,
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
                wake_state: root.join("wake-state.txt"),
                mode: root.join("poll-mode.txt"),
                reply: root.join("reply.txt"),
                fail: root.join("fail.txt"),
                poll_hook: root.join("poll-hook.sh"),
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
                .env("XDG_STATE_HOME", &self.xdg[2])
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg[2].with_file_name("xdg-cache")),
                );
            cmd
        }

        fn host_once_stderr(&self) -> String {
            let out = self.telar().args(["host", "--once"]).assert().code(0);
            String::from_utf8(out.get_output().stderr.clone()).unwrap()
        }

        fn host_status_json(&self) -> Value {
            let out = self.telar().args(["status", "--json"]).assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn seat_show_json(&self, seat: &str) -> Value {
            let out = self
                .telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .args(["show", "--json"])
                .assert()
                .code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn bare_show_json(&self) -> Value {
            let out = self.telar().args(["show", "--json"]).assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn bare_show_text(&self) -> String {
            let out = self.telar().args(["show"]).assert().code(0);
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
        }

        fn bare_show_full_text(&self) -> String {
            let out = self.telar().args(["show", "--full"]).assert().code(0);
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
        }

        fn bare_read(&self, msg_id: &str) {
            self.telar().args(["read", msg_id]).assert().code(0);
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

        fn turn_state(&self, seat: &str) -> Value {
            let path = self.xdg[2].join(format!("telar/acme/turns/{seat}.json"));
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
        }

        fn stuck_notices(&self) -> Value {
            let path = self.xdg[2].join("telar/acme/stuck-notices.json");
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
        }

        fn stuck_notice_replies_db_path(&self) -> PathBuf {
            self.xdg[2].join("telar/acme/stuck-notice-replies.sqlite")
        }

        fn stuck_notice_replies(&self) -> Value {
            assert!(
                !self.xdg[2]
                    .join("telar/acme/stuck-notice-replies.json")
                    .exists()
            );
            let path = self.stuck_notice_replies_db_path();
            let db = rusqlite::Connection::open(path).unwrap();
            let mut stmt = db
                .prepare("SELECT message_id, reply FROM stuck_notice_replies ORDER BY message_id")
                .unwrap();
            let mut map = serde_json::Map::new();
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .unwrap();
            for row in rows {
                let (id, reply) = row.unwrap();
                map.insert(id, json!(reply));
            }
            Value::Object(map)
        }

        fn read_message(&self, seat: &str, msg_id: &str) {
            self.telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .args(["read", msg_id])
                .assert()
                .code(0);
        }

        fn stuck_notice_ids(&self, seat: &str) -> Vec<String> {
            self.seat_show_json(seat)["unread"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["kind"] == json!("stuck-notice"))
                .map(|m| m["message"].as_str().unwrap().to_owned())
                .collect()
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
        "import { ack, answer, check, contract, defineClass, defineInstallation, defineRunner, emit, fields, guide, installation, message, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const c = role(\"chief\", { view: \"all\" });\n",
        "const u = role(\"user\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w, c, u] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const gate = check(\"gate.done\", { input: empty });\n",
        "const ping = message(\"ping\", { payload: empty, template: () => guide`ping`, ack: ack.none() });\n",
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
        "const closemsg = protocol(\"closemsg\", {\n",
        "  data: fields({ title: t.string({ nonEmpty: true }) }),\n",
        "  states: [\"open\", \"done\"],\n",
        "  start: \"open\",\n",
        "  final: [\"done\"],\n",
        "  steps: [step(\"notify\", { from: \"open\", to: \"done\", needs: [answer(c, empty)], then: [emit(ping, { to: w, payload: {} })] })],\n",
        "});\n",
        "const openmsg = protocol(\"openmsg\", {\n",
        "  data: fields({ title: t.string({ nonEmpty: true }) }),\n",
        "  states: [\"open\", \"notified\", \"done\"],\n",
        "  start: \"open\",\n",
        "  final: [\"done\"],\n",
        "  steps: [\n",
        "    step(\"notify\", { from: \"open\", to: \"notified\", needs: [answer(c, empty)], then: [emit(ping, { to: w, payload: {} })] }),\n",
        "    step(\"finish\", { from: \"notified\", to: \"done\", optional: true, needs: [answer(c, empty)] }),\n",
        "  ],\n",
        "});\n",
        "const twostep = protocol(\"twostep\", {\n",
        "  data: fields({ title: t.string({ nonEmpty: true }) }),\n",
        "  states: [\"one\", \"two\", \"done\"],\n",
        "  start: \"one\",\n",
        "  final: [\"done\"],\n",
        "  steps: [\n",
        "    step(\"first\", { from: \"one\", to: \"two\", needs: [answer(w, empty)] }),\n",
        "    step(\"second\", { from: \"two\", to: \"done\", needs: [answer(w, empty)] }),\n",
        "  ],\n",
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
        "    roles: [w, c, u],\n",
        "    classes: [ops],\n",
        "    root: work,\n",
        "    protocols: [work, desk, closemsg, openmsg, twostep],\n",
        "    checks: [gate],\n",
        "    messages: [ping],\n",
        "    roster: { seating: {}, caps: {}, bindings: { worker: { by: \"all\" }, chief: { by: \"all\" }, user: { by: \"all\" } }, grants: { acme: { process: [{ executable: \"fake-agent\", argsPrefix: [] }] } } },\n",
        "  }),\n",
        "});\n",
        "export const { declare, call } = acme;\n",
    );

    fn write_fake_agent(world: &StuckWorld) {
        let script = format!(
            concat!(
                "#!/bin/sh\nset -eu\nLOG='{}'\nWSTATE='{}'\nMODE='{}'\nREPLY='{}'\nFAIL='{}'\nHOOK='{}'\n",
                "case \"$1\" in\n",
                "  wake-new|wake-resume)\n",
                "    PROMPT=$(cat)\n",
                "    if grep -qx \"$1:$3\" \"$FAIL\" 2>/dev/null; then printf 'notify refused\\n' >&2; exit 1; fi\n",
                "    printf '=== %s %s %s ===\\n%s\\n' \"$1\" \"$2\" \"$3\" \"$PROMPT\" >> \"$LOG\"\n",
                "    if [ \"$1\" = \"wake-new\" ]; then REF=\"thread-${{2#s-00000}}\"; else REF=\"$2\"; fi\n",
                "    ST=$(cat \"$WSTATE\" 2>/dev/null || printf 'working')\n",
                "    printf '{{\"ref\":\"%s\",\"state\":\"%s\"}}\\n' \"$REF\" \"$ST\" ;;\n",
                "  poll)\n",
                "    if [ -x \"$HOOK\" ]; then \"$HOOK\"; fi\n",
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
            world.wake_state.display(),
            world.mode.display(),
            world.reply.display(),
            world.fail.display(),
            world.poll_hook.display(),
        );
        write_exec(&world.bin.join("fake-agent"), &script);
    }

    fn setup_world_full(
        tag: &str,
        config_extra: &str,
        seating_extra: &str,
        initial_cases: &str,
    ) -> StuckWorld {
        let world = StuckWorld::new(tag);
        write_fake_agent(&world);
        fs::write(world.dir.join("installation.ts"), INST).unwrap();
        world
            .telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = format!(
            "import {{ acme as installation }} from \"./installation.ts\";\nexport default {{ ...installation.config({{ name: \"acme\", {config_extra} seating: {{ runner: \"acme/runner/fake/1\", {seating_extra} roles: {{ worker: {{ manual: false }}, chief: {{ manual: false }}, user: {{ manual: true }} }} }} }}), initialCases: [{initial_cases}] }};\n"
        );
        fs::write(world.dir.join("telar.config.ts"), cfg).unwrap();
        fs::write(&world.mode, "working").unwrap();
        world
    }

    fn setup_world_cases(tag: &str, seating_extra: &str, initial_cases: &str) -> StuckWorld {
        setup_world_full(tag, "", seating_extra, initial_cases)
    }

    fn setup_world(tag: &str, seating_extra: &str) -> StuckWorld {
        setup_world_cases(
            tag,
            seating_extra,
            r#"{ kind: "open", protocol: "work", data: { title: "Ship P3" } }, { kind: "open", protocol: "desk", data: { title: "Chief desk" } }"#,
        )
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
        assert!(!world.log_text().contains("chief ==="));
        assert!(!world.trail_contains("blocked on missing token"));
        let show = world.seat_show_json("s-000002");
        let msgs = show["unread"].as_array().unwrap();
        assert_eq!(msgs.len(), 1, "{show}");
        assert_eq!(msgs[0]["kind"], json!("stuck-notice"));
        assert_eq!(msgs[0]["read"], json!(false));
        let msg_id = msgs[0]["message"].as_str().unwrap().to_owned();
        let rendered = msgs[0]["text"].as_str().unwrap();
        assert!(rendered.contains("c-000001"), "{rendered}");
        assert!(
            rendered.contains("Last reply: blocked on missing token"),
            "{rendered}"
        );

        assert_eq!(world.host_once_stderr(), "");
        let log = world.log_text();
        assert!(log.contains("wake-new s-000002 chief"), "{log}");
        assert!(
            log.contains("Last reply: blocked on missing token"),
            "{log}"
        );
        assert_eq!(
            log.lines()
                .filter(|line| line.contains("chief ==="))
                .count(),
            1
        );

        world
            .telar()
            .env("TELAR_SEAT", "acme/s-000002")
            .args(["read", &msg_id])
            .assert()
            .code(0);
        world.telar().args(["replay"]).assert().code(0);
        world.answer_empty("s-000001", "c-000001");
        assert_eq!(world.host_once_stderr(), "");
        assert_eq!(world.stuck_notices(), json!({}));
    }

    #[test]
    fn on_stuck_role_skips_closed_first_case_and_delivers_on_open_second_case() {
        let world = setup_world_cases(
            "on-stuck-role-closed-first",
            r#"onStuckRole: "chief","#,
            r#"{ kind: "open", protocol: "closemsg", data: { title: "Close first" } }, { kind: "open", protocol: "work", data: { title: "Open second" } }"#,
        );
        assert_eq!(world.host_once_stderr(), "");
        world.answer_empty("s-000001", "c-000001");
        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, "stuck across two cases").unwrap();

        let p2 = world.host_once_stderr();
        assert!(
            p2.contains("STUCK_NOTICE target=role:chief seat=s-000002 role=worker cases=c-000002"),
            "{p2}"
        );
        assert!(!world.trail_contains("stuck across two cases"));
        let show = world.seat_show_json("s-000001");
        let notice_msg = show["unread"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["kind"] == json!("stuck-notice"))
            .unwrap();
        assert_eq!(notice_msg["case"], json!("c-000002"));
        assert_eq!(world.seat_show_json("s-000002")["unread"], json!([]));

        assert_eq!(world.host_once_stderr(), "");
        assert!(
            world
                .log_text()
                .contains("Last reply: stuck across two cases")
        );
        world.telar().args(["replay"]).assert().code(0);
    }

    #[test]
    fn on_stuck_role_auto_binds_unbound_role() {
        let unseated = setup_world_cases(
            "on-stuck-role-autobind-chief",
            r#"onStuckRole: "chief","#,
            r#"{ kind: "open", protocol: "work", data: { title: "Ship P3" } }"#,
        );
        assert_eq!(unseated.host_once_stderr(), "");
        fs::write(&unseated.mode, "idle").unwrap();
        let stderr = unseated.host_once_stderr();
        assert!(
            stderr.contains(
                "STUCK_NOTICE target=role:chief seat=s-000001 role=worker cases=c-000001"
            ),
            "{stderr}"
        );
        assert_eq!(unseated.stuck_notice_ids("s-000002").len(), 1);
        assert_eq!(unseated.host_once_stderr(), "");
        assert!(unseated.log_text().contains("wake-new s-000002 chief"));
    }

    #[test]
    fn on_stuck_role_falls_back_to_manual_user_when_self_stuck() {
        let world = setup_world_cases(
            "on-stuck-role-self-stuck-to-user",
            r#"onStuckRole: "chief","#,
            r#"{ kind: "open", protocol: "desk", data: { title: "Chief desk" } }, { kind: "open", protocol: "work", data: { title: "Ship P3" } }"#,
        );
        assert_eq!(world.host_once_stderr(), "");
        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, "stuck on build error").unwrap();
        fs::write(&world.fail, "wake-new:chief\n").unwrap();
        let p2 = world.host_once_stderr();
        assert!(p2.contains("STUCK_NOTICE target=role:chief"), "{p2}");

        let p3 = world.host_once_stderr();
        assert!(p3.contains("seat s-000001:"), "{p3}");
        assert!(!p3.contains("STUCK_NOTICE"), "{p3}");
        assert_eq!(world.turn_state("s-000001")["phase"], json!("wake-failed"));

        let err_path = world.xdg[2].join("telar/acme/runner-errors.json");
        let mut errs: Value =
            serde_json::from_str(&fs::read_to_string(&err_path).unwrap()).unwrap();
        errs["s-000001"]["nextRetryAtMs"] = json!(0);
        fs::write(&err_path, serde_json::to_string_pretty(&errs).unwrap()).unwrap();

        let p4 = world.host_once_stderr();
        assert!(
            p4.contains("STUCK_NOTICE target=role:user seat=s-000001 role=chief cases=c-000002"),
            "{p4}"
        );
        assert_eq!(
            world.stuck_notices()["s-000001"]["target"],
            json!({ "kind": "role", "role": "user" })
        );
        let user_show = world.bare_show_json();
        assert_eq!(user_show["seat"]["role"], json!("user"));
        let unread = user_show["unread"].as_array().unwrap();
        assert_eq!(unread.len(), 1, "{user_show}");
        assert_eq!(unread[0]["kind"], json!("stuck-notice"));
        assert!(
            unread[0]["text"]
                .as_str()
                .unwrap()
                .contains("chief on s-000001")
        );
        assert_eq!(world.host_once_stderr(), "");
        assert_eq!(
            world
                .log_text()
                .lines()
                .filter(|line| line.contains("chief ==="))
                .count(),
            0
        );
    }

    #[test]
    fn last_reply_is_capped_locally_and_never_written_to_trail() {
        let world = setup_world("last-reply-cap", "");
        assert_eq!(world.host_once_stderr(), "");

        let long_reply = format!("MARKER_{}", "x".repeat(2_400));
        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, &long_reply).unwrap();
        let stderr = world.host_once_stderr();
        assert!(stderr.contains("STUCK_NOTICE target=role:user"), "{stderr}");

        let saved = world.seat_state("s-000001")["lastReply"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(saved.chars().count(), 2_000);
        assert!(saved.starts_with("MARKER_"));
        assert!(!world.trail_contains("MARKER_"));

        let show = world.bare_show_json();
        assert_eq!(show["seat"]["role"], json!("user"));
        let msg = &show["unread"][0];
        let msg_id = msg["message"].as_str().unwrap().to_owned();
        let text = msg["text"].as_str().unwrap();
        assert!(text.contains(&format!("\nLast reply: {saved}")), "{text}");
        assert!(world.bare_show_text().contains("Last reply: MARKER_"));
        assert!(world.bare_show_full_text().contains(&saved));
        world.bare_read(&msg_id);
        assert_eq!(world.stuck_notice_replies(), json!({}));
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

    #[test]
    fn cli_answer_before_poll_idle_clears_without_stuck_or_notice() {
        let world = setup_world_cases(
            "cli-answer-before-poll-idle",
            "",
            r#"{ kind: "open", protocol: "work", data: { title: "Race" } }"#,
        );
        assert_eq!(world.host_once_stderr(), "");

        let payload = world.dir.join("empty.json");
        fs::write(&payload, "{}").unwrap();
        let telar_bin = assert_cmd::cargo::cargo_bin!("telar");
        let hook = format!(
            "#!/bin/sh\nset -eu\nrm -f '{}'\nTELAR_SEAT=acme/s-000001 '{}' answer c-000001 '{}' >/dev/null\n",
            world.poll_hook.display(),
            telar_bin.display(),
            payload.display(),
        );
        write_exec(&world.poll_hook, &hook);
        fs::write(&world.mode, "idle").unwrap();

        assert_eq!(world.host_once_stderr(), "");
        assert_eq!(world.host_status_json()["stuck"], json!([]));
        assert_eq!(world.turn_state("s-000001")["phase"], json!("clear"));
    }

    #[test]
    fn idle_wake_without_work_telemetry_marks_stuck_with_one_notice() {
        let world = setup_world_cases(
            "idle-wake-no-work-stuck",
            "",
            r#"{ kind: "open", protocol: "work", data: { title: "No work" } }"#,
        );
        fs::write(&world.wake_state, "idle").unwrap();
        fs::write(&world.mode, "idle").unwrap();

        assert_eq!(world.host_once_stderr(), "");
        let p2 = world.host_once_stderr();
        assert!(
            p2.contains(
                "STUCK_NOTICE target=role:user seat=s-000001 role=worker cases=c-000001 reason=ended idle without acting"
            ),
            "{p2}"
        );
        let user_show = world.bare_show_json();
        assert_eq!(user_show["seat"]["role"], json!("user"));
        assert_eq!(user_show["unread"].as_array().unwrap().len(), 1);
        let status = world.host_status_json();
        assert_eq!(status["stuck"].as_array().unwrap().len(), 1);
        assert_eq!(status["stuck"][0]["case"], json!("c-000001"));
        assert_eq!(status["stuck"][0]["role"], json!("worker"));
        assert_eq!(world.host_once_stderr(), "");
        assert_eq!(
            world
                .log_text()
                .lines()
                .filter(|line| line.contains("worker ==="))
                .count(),
            1
        );
    }

    fn reply_following_notice<'a>(prompt: &'a str, msg_id: &str) -> Option<&'a str> {
        let mut lines = prompt.lines();
        let marker = format!("- unread stuck-notice {msg_id} ");
        lines.find(|line| line.starts_with(&marker))?;
        lines
            .next()
            .and_then(|line| line.strip_prefix("  Last reply: "))
    }

    #[test]
    fn on_stuck_role_keeps_local_reply_when_stuck_seat_recovers_before_recipient_wakes() {
        let world = setup_world(
            "on-stuck-role-recover-before-wake",
            r#"onStuckRole: "chief","#,
        );
        assert_eq!(world.host_once_stderr(), "");

        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, "reply before recovery").unwrap();
        let p2 = world.host_once_stderr();
        assert!(p2.contains("STUCK_NOTICE target=role:chief"), "{p2}");
        assert!(!world.log_text().contains("chief ==="));
        assert!(!world.trail_contains("reply before recovery"));

        let ids = world.stuck_notice_ids("s-000002");
        assert_eq!(ids.len(), 1);
        let msg_id = &ids[0];
        assert_eq!(
            world.stuck_notice_replies()[msg_id],
            json!("reply before recovery")
        );

        world.answer_empty("s-000001", "c-000001");
        assert_eq!(world.host_once_stderr(), "");
        assert_eq!(world.stuck_notices(), json!({}));

        let log = world.log_text();
        assert!(log.contains("wake-new s-000002 chief"), "{log}");
        assert_eq!(
            reply_following_notice(&log, msg_id),
            Some("reply before recovery"),
            "{log}"
        );
        assert_eq!(
            world.stuck_notice_replies()[msg_id],
            json!("reply before recovery")
        );

        world.read_message("s-000002", msg_id);
        assert_eq!(world.stuck_notice_replies(), json!({}));
        assert!(!world.trail_contains("reply before recovery"));
        world.telar().args(["replay"]).assert().code(0);
    }

    #[test]
    fn on_stuck_role_attaches_each_episode_reply_to_its_own_unread_notice() {
        let world = setup_world_cases(
            "on-stuck-role-two-episodes",
            r#"onStuckRole: "chief","#,
            r#"{ kind: "open", protocol: "twostep", data: { title: "Two episodes" } }, { kind: "open", protocol: "desk", data: { title: "Chief desk" } }"#,
        );
        assert_eq!(world.host_once_stderr(), "");

        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, "episode one reply").unwrap();
        assert!(world.host_once_stderr().contains("target=role:chief"));
        let msg1 = world.stuck_notice_ids("s-000002").pop().unwrap();

        world.answer_empty("s-000001", "c-000001");
        assert_eq!(world.host_once_stderr(), "");

        fs::write(&world.reply, "episode two reply").unwrap();
        assert!(world.host_once_stderr().contains("target=role:chief"));
        let ids = world.stuck_notice_ids("s-000002");
        assert_eq!(ids.len(), 2, "{ids:?}");
        let msg2 = ids.iter().find(|id| *id != &msg1).unwrap().clone();

        assert_eq!(world.host_once_stderr(), "");
        let log = world.log_text();
        let second_wake = log
            .split("=== wake-resume thread-2 chief ===")
            .nth(1)
            .unwrap();
        assert_eq!(
            (
                reply_following_notice(second_wake, &msg1),
                reply_following_notice(second_wake, &msg2)
            ),
            (Some("episode one reply"), Some("episode two reply"))
        );
        assert!(
            !world.trail_contains("episode one reply")
                && !world.trail_contains("episode two reply")
        );

        world.read_message("s-000002", &msg1);
        assert!(world.stuck_notice_replies().get(&msg1).is_none());
        assert_eq!(
            world.stuck_notice_replies()[&msg2],
            json!("episode two reply")
        );
        world.read_message("s-000002", &msg2);
        for user_msg in world.stuck_notice_ids("s-000003") {
            world.bare_read(&user_msg);
        }
        assert_eq!(world.stuck_notice_replies(), json!({}));
        world.telar().args(["replay"]).assert().code(0);
    }

    #[test]
    fn manual_on_stuck_role_receives_notice_with_last_reply_in_telar_show() {
        let world = setup_world("manual-on-stuck-role-show", r#"onStuckRole: "user","#);
        assert_eq!(world.host_once_stderr(), "");

        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, "waiting on manual review").unwrap();
        let stderr = world.host_once_stderr();
        assert!(
            stderr
                .contains("STUCK_NOTICE target=role:user seat=s-000001 role=worker cases=c-000001"),
            "{stderr}"
        );
        assert!(!world.trail_contains("waiting on manual review"));

        let show = world.bare_show_json();
        assert_eq!(show["seat"]["role"], json!("user"));
        let msg = &show["unread"][0];
        let msg_id = msg["message"].as_str().unwrap().to_owned();
        let text = msg["text"].as_str().unwrap();
        assert!(
            text.contains("Last reply: waiting on manual review"),
            "{text}"
        );
        let compact = world.bare_show_text();
        assert!(
            compact.contains("Last reply: waiting on manual review"),
            "{compact}"
        );
        let full = world.bare_show_full_text();
        assert!(
            full.contains("Last reply: waiting on manual review"),
            "{full}"
        );

        world.bare_read(&msg_id);
        assert_eq!(world.stuck_notice_replies(), json!({}));
        world.telar().args(["replay"]).assert().code(0);
    }

    #[test]
    fn read_without_stuck_replies_does_not_create_db_and_concurrent_read_preserves_new_notice() {
        let world = setup_world_cases(
            "read-vs-notice-race",
            r#"onStuckRole: "chief","#,
            r#"{ kind: "open", protocol: "openmsg", data: { title: "Ping" } }, { kind: "open", protocol: "twostep", data: { title: "Two episodes" } }"#,
        );
        assert_eq!(world.host_once_stderr(), "");
        world.answer_empty("s-000001", "c-000001");
        let ping_id = world.seat_show_json("s-000002")["unread"][0]["message"]
            .as_str()
            .unwrap()
            .to_owned();
        world.read_message("s-000002", &ping_id);
        assert!(!world.stuck_notice_replies_db_path().exists());

        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, "first race reply").unwrap();
        assert!(
            world
                .host_once_stderr()
                .contains("STUCK_NOTICE target=role:chief")
        );
        let msg1 = world.stuck_notice_ids("s-000001").pop().unwrap();
        assert_eq!(
            world.stuck_notice_replies(),
            json!({ &msg1: "first race reply" })
        );

        world.answer_empty("s-000002", "c-000002");
        assert_eq!(world.host_once_stderr(), "");

        fs::write(&world.reply, "second race reply").unwrap();
        let telar_bin = assert_cmd::cargo::cargo_bin!("telar");
        let hook = format!(
            "#!/bin/sh\nset -eu\nrm -f '{}'\nTELAR_SEAT=acme/s-000001 '{}' read '{}' >/dev/null\n",
            world.poll_hook.display(),
            telar_bin.display(),
            msg1,
        );
        write_exec(&world.poll_hook, &hook);
        assert!(
            world
                .host_once_stderr()
                .contains("STUCK_NOTICE target=role:chief")
        );
        let ids = world.stuck_notice_ids("s-000001");
        assert_eq!(ids.len(), 1, "{ids:?}");
        assert_ne!(ids[0], msg1);
        assert_eq!(
            world.stuck_notice_replies(),
            json!({ &ids[0]: "second race reply" })
        );
        world.telar().args(["replay"]).assert().code(0);
    }

    fn copy_sqlite_files(src: &Path, dst: &Path) {
        fs::copy(src, dst).unwrap();
        for suffix in ["-wal", "-shm"] {
            let mut from = src.as_os_str().to_os_string();
            from.push(suffix);
            let mut to = dst.as_os_str().to_os_string();
            to.push(suffix);
            drop(fs::remove_file(&to));
            if Path::new(&from).exists() {
                fs::copy(&from, &to).unwrap();
            }
        }
    }

    fn copy_dir_files(src: &Path, dst: &Path) {
        drop(fs::remove_dir_all(dst));
        fs::create_dir_all(dst).unwrap();
        for entry in fs::read_dir(src).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                fs::copy(&path, dst.join(path.file_name().unwrap())).unwrap();
            }
        }
    }

    fn snapshot_pre_stuck(world: &StuckWorld, snap: &Path) {
        copy_sqlite_files(
            &world.xdg[1].join("telar/acme/trail.sqlite"),
            &snap.join("trail.sqlite"),
        );
        copy_dir_files(&world.xdg[2].join("telar/acme/turns"), &snap.join("turns"));
        copy_dir_files(&world.xdg[2].join("telar/acme/seats"), &snap.join("seats"));
    }

    fn restore_pre_stuck_files(world: &StuckWorld, snap: &Path) {
        copy_sqlite_files(
            &snap.join("trail.sqlite"),
            &world.xdg[1].join("telar/acme/trail.sqlite"),
        );
        copy_dir_files(&snap.join("turns"), &world.xdg[2].join("telar/acme/turns"));
        copy_dir_files(&snap.join("seats"), &world.xdg[2].join("telar/acme/seats"));
        drop(fs::remove_file(
            world.xdg[2].join("telar/acme/stuck-notices.json"),
        ));
        drop(fs::remove_file(&world.log));
    }

    fn restore_interrupted_commit(world: &StuckWorld, snap: &Path, msg_id: &str) {
        restore_pre_stuck_files(world, snap);
        let db = rusqlite::Connection::open(world.stuck_notice_replies_db_path()).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO stuck_notice_replies (message_id, binding, reply) VALUES (?1, ?2, ?3)",
            rusqlite::params![msg_id, "orphaned-binding", "orphaned reply"],
        )
        .unwrap();
    }

    fn assert_reused_notice_reply(
        world: &StuckWorld,
        snap: &Path,
        msg_id: &str,
        next_reply: Option<&str>,
    ) {
        restore_interrupted_commit(world, snap, msg_id);
        match next_reply {
            Some(reply) => fs::write(&world.reply, reply).unwrap(),
            None => drop(fs::remove_file(&world.reply)),
        }
        assert!(
            world
                .host_once_stderr()
                .contains("STUCK_NOTICE target=role:chief")
        );
        assert_eq!(world.stuck_notice_ids("s-000002"), vec![msg_id.to_owned()]);
        let expected = next_reply.map_or_else(|| json!({}), |reply| json!({ msg_id: reply }));
        assert_eq!(world.stuck_notice_replies(), expected);
        assert_eq!(world.host_once_stderr(), "");
        let log = world.log_text();
        assert!(log.contains("wake-new s-000002 chief"), "{log}");
        assert_eq!(reply_following_notice(&log, msg_id), next_reply);
        assert!(!log.contains("orphaned reply"), "{log}");
    }

    #[test]
    fn interrupted_commit_reused_fact_id_clears_or_overwrites_orphaned_reply() {
        let world = setup_world("interrupted-commit-reuse", r#"onStuckRole: "chief","#);
        let snap = scratch("interrupted-commit-snap").unwrap();
        assert_eq!(world.host_once_stderr(), "");
        snapshot_pre_stuck(&world, &snap);

        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, "orphaned reply").unwrap();
        assert!(
            world
                .host_once_stderr()
                .contains("STUCK_NOTICE target=role:chief")
        );
        let msg_id = world.stuck_notice_ids("s-000002").pop().unwrap();
        assert_eq!(
            world.stuck_notice_replies(),
            json!({ &msg_id: "orphaned reply" })
        );

        assert_reused_notice_reply(&world, &snap, &msg_id, None);
        assert_reused_notice_reply(&world, &snap, &msg_id, Some("fresh reply"));
        world.telar().args(["replay"]).assert().code(0);
    }

    #[test]
    fn corrupt_reply_store_logs_note_and_still_delivers_and_reads_stuck_notice() {
        let world = setup_world("corrupt-reply-store", r#"onStuckRole: "chief","#);
        assert_eq!(world.host_once_stderr(), "");

        fs::write(
            world.stuck_notice_replies_db_path(),
            "not a sqlite database\n",
        )
        .unwrap();
        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, "reply on corrupt store").unwrap();
        let p2 = world.host_once_stderr();
        assert!(p2.contains("NOTE: stuck-notice-replies.sqlite"), "{p2}");
        assert!(p2.contains("STUCK_NOTICE target=role:chief"), "{p2}");
        assert!(!world.trail_contains("reply on corrupt store"));

        let ids = world.stuck_notice_ids("s-000002");
        assert_eq!(ids.len(), 1, "{ids:?}");
        let msg_id = &ids[0];

        let p3 = world.host_once_stderr();
        assert!(p3.contains("NOTE: stuck-notice-replies.sqlite"), "{p3}");
        let log = world.log_text();
        assert!(log.contains("wake-new s-000002 chief"), "{log}");
        assert_eq!(reply_following_notice(&log, msg_id), None);
        assert!(!log.contains("reply on corrupt store"), "{log}");

        world.read_message("s-000002", msg_id);
        world.telar().args(["replay"]).assert().code(0);
    }

    #[test]
    fn interrupted_commit_reused_id_with_delete_blocked_never_attaches_orphaned_reply() {
        let world = setup_world("delete-blocked-reuse", r#"onStuckRole: "chief","#);
        let snap = scratch("delete-blocked-snap").unwrap();
        assert_eq!(world.host_once_stderr(), "");
        snapshot_pre_stuck(&world, &snap);

        fs::write(&world.mode, "idle").unwrap();
        fs::write(&world.reply, "orphaned reply").unwrap();
        assert!(
            world
                .host_once_stderr()
                .contains("STUCK_NOTICE target=role:chief")
        );
        let msg_id = world.stuck_notice_ids("s-000002").pop().unwrap();
        assert_eq!(
            world.stuck_notice_replies(),
            json!({ &msg_id: "orphaned reply" })
        );

        restore_pre_stuck_files(&world, &snap);
        drop(fs::remove_file(&world.reply));

        let db = rusqlite::Connection::open(world.stuck_notice_replies_db_path()).unwrap();
        db.execute_batch(
            "CREATE TRIGGER deny_delete BEFORE DELETE ON stuck_notice_replies \
             BEGIN SELECT RAISE(ABORT, 'delete blocked'); END;",
        )
        .unwrap();
        drop(db);

        let p2 = world.host_once_stderr();
        assert!(p2.contains("NOTE: stuck-notice-replies.sqlite"), "{p2}");
        assert!(p2.contains("STUCK_NOTICE target=role:chief"), "{p2}");
        assert_eq!(world.stuck_notice_ids("s-000002"), vec![msg_id.clone()]);
        assert_eq!(
            world.stuck_notice_replies(),
            json!({ &msg_id: "orphaned reply" })
        );

        assert_eq!(world.host_once_stderr(), "");
        let log = world.log_text();
        assert!(log.contains("wake-new s-000002 chief"), "{log}");
        assert_eq!(reply_following_notice(&log, &msg_id), None);
        assert!(!log.contains("orphaned reply"), "{log}");

        world.read_message("s-000002", &msg_id);
        world.telar().args(["replay"]).assert().code(0);
    }

    fn seed_legacy_user_notice(world: &StuckWorld, seat: &str, episode: &str, extra_bad: &Value) {
        let mut map = serde_json::Map::new();
        map.insert(
            seat.to_owned(),
            json!({
                "episode": episode,
                "seat": seat,
                "role": "worker",
                "cases": ["c-000001"],
                "reason": { "kind": "ended-idle-without-acting" },
                "lastReply": "legacy local reply",
                "target": { "kind": "user" }
            }),
        );
        if let Some(obj) = extra_bad.as_object() {
            for (k, v) in obj {
                map.insert(k.clone(), v.clone());
            }
        }
        let path = world.xdg[2].join("telar/acme/stuck-notices.json");
        fs::write(path, serde_json::to_string_pretty(&map).unwrap()).unwrap();
    }

    #[test]
    fn legacy_user_target_notice_migrates_on_host_pass_and_clears_without_error() {
        let world = setup_world_cases(
            "legacy-user-notice-migrate",
            "",
            r#"{ kind: "open", protocol: "work", data: { title: "Upgrade" } }"#,
        );
        assert_eq!(world.host_once_stderr(), "");
        fs::write(&world.mode, "idle").unwrap();
        assert!(world.host_once_stderr().contains("target=role:user"));
        let episode = world.turn_state("s-000001")["notifiedEpisode"]
            .as_str()
            .unwrap()
            .to_owned();
        seed_legacy_user_notice(
            &world,
            "s-000001",
            &episode,
            &json!({ "s-000099": { "broken": true } }),
        );

        let migrated = world.host_once_stderr();
        assert!(
            migrated.contains("STUCK_NOTICE target=role:user"),
            "{migrated}"
        );
        assert_eq!(
            world.stuck_notices()["s-000001"]["target"],
            json!({ "kind": "role", "role": "user" })
        );
        assert!(world.stuck_notices().get("s-000099").is_none());
        assert_eq!(world.host_once_stderr(), "");
        assert!(
            world
                .bare_show_text()
                .contains("Last reply: legacy local reply")
        );

        seed_legacy_user_notice(&world, "s-000001", &episode, &json!({}));
        world.answer_empty("s-000001", "c-000001");
        assert_eq!(world.host_once_stderr(), "");
        assert_eq!(world.stuck_notices(), json!({}));
        world.telar().args(["replay"]).assert().code(0);
    }

    #[test]
    fn legacy_user_target_notice_allows_retire_without_error() {
        let world = setup_world_cases(
            "legacy-user-notice-retire",
            "",
            r#"{ kind: "open", protocol: "work", data: { title: "Retire" } }"#,
        );
        assert_eq!(world.host_once_stderr(), "");
        fs::write(&world.mode, "idle").unwrap();
        assert!(world.host_once_stderr().contains("target=role:user"));
        let episode = world.turn_state("s-000001")["notifiedEpisode"]
            .as_str()
            .unwrap()
            .to_owned();
        seed_legacy_user_notice(&world, "s-000001", &episode, &json!({}));

        world.telar().args(["retire", "acme"]).assert().code(0);
        assert_eq!(world.stuck_notices(), json!({}));
    }
}
