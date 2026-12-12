#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod tests {
    use crate::support::{parse_refusal, shared_cache_dir, telar_cmd};
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};
    use telar_cli::cli::{WatchEnv, host_once_with_clock};
    use telar_core::protocol::sha256_bytes_hex;
    use telar_core::seat::SeatHolder;
    use telar_core::world::{Clock, GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::clock::ClockPower;
    use telar_powers::process::ExitCode;
    use telar_scratch::{Scratch, scratch};
    use telar_std::host::SeatRunnerState;
    use telar_store::sqlite::SqliteTrailStore;

    pub(crate) struct World {
        _root: Scratch,
        pub(crate) dir: PathBuf,
        pub(crate) bin: PathBuf,
        pub(crate) xdg: [PathBuf; 3],
        log: PathBuf,
        pub(crate) mode: PathBuf,
        pub(crate) fail: PathBuf,
        events: PathBuf,
    }

    impl World {
        pub(crate) fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let (dir, bin) = (root.join("team"), root.join("bin"));
            fs::create_dir_all(&dir).unwrap();
            fs::create_dir_all(&bin).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            let (log, mode) = (root.join("runner.log"), root.join("poll-mode.txt"));
            let fail = root.join("fail.txt");
            let events = root.join("events.json");
            Self {
                _root: root,
                dir,
                bin,
                xdg,
                log,
                mode,
                fail,
                events,
            }
        }

        pub(crate) fn telar(&self) -> Command {
            let mut c = telar_cmd();
            c.current_dir(&self.dir)
                .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
                .env("XDG_CONFIG_HOME", &self.xdg[0])
                .env("XDG_DATA_HOME", &self.xdg[1])
                .env("XDG_STATE_HOME", &self.xdg[2])
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.xdg[2].with_file_name("xdg-cache")),
                );
            c
        }

        pub(crate) fn log_text(&self) -> String {
            fs::read_to_string(&self.log).unwrap_or_default()
        }

        pub(crate) fn host_once(&self) {
            self.telar().args(["host", "--once"]).assert().code(0);
        }

        pub(crate) fn host_once_stderr(&self) -> String {
            let out = self.telar().args(["host", "--once"]).assert().code(0);
            String::from_utf8(out.get_output().stderr.clone()).unwrap()
        }

        fn seat_failure(&self, seat: &str) -> String {
            let stderr = self.host_once_stderr();
            let prefix = format!("seat {seat}: ");
            let stuck_seat = format!("seat={seat} ");
            stderr
                .lines()
                .find_map(|l| parse_seat_failure_line(l, &prefix, &stuck_seat))
                .unwrap_or_else(|| panic!("no failure for {seat} in {stderr}"))
                .to_owned()
        }

        fn seat_refusal(&self, seat: &str) -> Value {
            serde_json::from_str(&self.seat_failure(seat)).unwrap()
        }

        pub(crate) fn finish(&self, seat: &str, case: &str) {
            let payload = self.dir.join("empty.json");
            fs::write(&payload, "{}").unwrap();
            self.telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .args(["answer", case, payload.to_str().unwrap()])
                .assert()
                .code(0);
        }

        pub(crate) fn payloads(&self, kind: &str) -> Vec<Value> {
            let db =
                rusqlite::Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let mut stmt = db
                .prepare("SELECT payload FROM facts WHERE kind = ?1 ORDER BY seq")
                .unwrap();
            stmt.query_map([kind], |row| row.get::<_, String>(0))
                .unwrap()
                .map(|p| serde_json::from_str(&p.unwrap()).unwrap())
                .collect()
        }

        fn seat_state(&self, seat: &str) -> Value {
            let p = self.xdg[2].join(format!("telar/acme/seats/{seat}.json"));
            serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
        }

        fn turn_phase(&self, seat: &str) -> Value {
            let p = self.xdg[2].join(format!("telar/acme/turns/{seat}.json"));
            serde_json::from_str::<Value>(&fs::read_to_string(p).unwrap()).unwrap()["phase"].clone()
        }

        pub(crate) fn seat_trail_ref(&self, seat: &str) -> Value {
            self.payloads("seat-bound")
                .iter()
                .rfind(|p| p["seat_id"] == json!(seat))
                .map_or(Value::Null, |p| p["holder"]["ref"].clone())
        }

        fn trail_ref(&self) -> Value {
            self.payloads("seat-bound")
                .last()
                .map_or(Value::Null, |p| p["holder"]["ref"].clone())
        }
    }

    fn parse_seat_failure_line<'a>(
        line: &'a str,
        prefix: &str,
        stuck_seat: &str,
    ) -> Option<&'a str> {
        if let Some(rest) = line.strip_prefix(prefix) {
            return Some(rest);
        }
        if line.starts_with("STUCK_NOTICE ") && line.contains(stuck_seat) {
            return line
                .split_once("reason=wake failed: ")
                .map(|(_, rest)| rest);
        }
        None
    }

    fn write_exec(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        let mut p = fs::metadata(path).unwrap().permissions();
        p.set_mode(0o755);
        fs::set_permissions(path, p).unwrap();
    }

    const INST: &str = concat!(
        "import { RUNNER_ALREADY_ENDED, RunnerError, answer, contract, defineClass, defineInstallation, defineRunner, defineSource, defineView, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "import { claudeCodeRunner } from \"telar/std\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, empty)] })] });\n",
        "const gate = protocol(\"gate\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"mid\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"start\", { from: \"open\", to: \"mid\", needs: [answer(w, empty)] }), step(\"stop\", { from: \"mid\", to: \"done\", needs: [answer(w, empty)], optional: true })] });\n",
        "const idle = protocol(\"idle\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"stop\", { from: \"open\", to: \"done\", needs: [answer(w, empty)], optional: true })] });\n",
        "interface Opts { readonly model?: string; readonly bin?: string; }\n",
        "const schema: StandardSchema<Opts> = { \"~standard\": { version: 1, vendor: \"acme\", validate(raw) {\n",
        "  if (raw === undefined) return { value: {} };\n",
        "  if (typeof raw !== \"object\" || raw === null || Array.isArray(raw)) return { issues: [{ message: \"must be object\" }] };\n",
        "  const out: { model?: string; bin?: string } = {};\n",
        "  for (const [k, v] of Object.entries(raw)) {\n",
        "    if (k !== \"model\" && k !== \"bin\") return { issues: [{ path: [k], message: `unknown ${k}` }] };\n",
        "    if (typeof v !== \"string\" || !v) return { issues: [{ path: [k], message: `empty ${k}` }] };\n",
        "    out[k] = v;\n",
        "  }\n  return { value: out };\n} } };\n",
        "const fake = defineRunner({ id: \"acme/runner/fake/1\", options: schema,\n",
        "  wake({ seat, prompt, ref, options }, p) {\n",
        "    const args = ref ? [\"wake-resume\", ref, JSON.stringify(seat.binding)] : [\"wake-new\", seat.seat, JSON.stringify(seat.binding)];\n",
        "    const out = p.process({ executable: options.bin ?? \"fake-agent\", args, stdin: prompt, env: { TELAR_SEAT: `${seat.installation}/${seat.seat}` } });\n",
        "    if (out.exitCode === 44) throw new RunnerError(RUNNER_ALREADY_ENDED, `wake ${seat.seat} already ended`);\n",
        "    const j = JSON.parse(out.stdout);\n",
        "    return { ref: j.ref, state: j.state, holder: { runner: \"fake\", ...(options.model ? { model: options.model } : {}), thread: j.ref } };\n  },\n",
        "  poll({ ref, options }, p) { return JSON.parse(p.process({ executable: options.bin ?? \"fake-agent\", args: [\"poll\", ref] }).stdout); },\n",
        "  end({ seat, ref, options }, p) {\n",
        "    const out = p.process({ executable: options.bin ?? \"fake-agent\", args: [\"end\", ref, seat.seat] });\n",
        "    if (out.exitCode === 44) throw new RunnerError(RUNNER_ALREADY_ENDED, `${ref} already ended`);\n",
        "    if (out.exitCode === 42) throw new RunnerError(\"RUNNER_ERROR\", `end ${ref} failed`);\n",
        "    if (out.exitCode !== 0) throw new Error(`end ${ref} failed`);\n  },\n});\n",
        "const rows: StandardSchema<Record<string, unknown>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => ({ value: raw as Record<string, unknown> }) } };\n",
        "const seatDims = defineView({ name: \"seat-dims\", summary: \"Seat dimensions\", row: rows, columns: { seat: \"id\", model: \"enum\", account: \"enum\", runtime: \"enum\" }, show: [\"seat\", \"model\", \"account\", \"runtime\"], sql: \"SELECT seat_id AS seat, model, account, runtime FROM (SELECT json_extract(payload, '$.seat_id') AS seat_id, json_extract(payload, '$.holder.model') AS model, json_extract(payload, '$.holder.account') AS account, json_extract(payload, '$.holder.runtime') AS runtime, ROW_NUMBER() OVER (PARTITION BY json_extract(payload, '$.seat_id') ORDER BY seq DESC) AS rn FROM facts WHERE kind = 'seat-bound') WHERE rn = 1\" });\n",
        "const text: StandardSchema<string> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => typeof raw === \"string\" ? { value: raw } : { issues: [{ message: \"must be a string\" }] } } };\n",
        "const more = defineSource({ id: \"acme/source/more/1\", options: rows, event: { title: text },\n",
        "  poll: (_input, p) => JSON.parse(p.process({ executable: \"fake-agent\", args: [\"events\", \"-\"] }).stdout) });\n",
        "const seatBounds = defineView({ name: \"seat-bounds\", summary: \"Seat bindings\", row: rows, columns: { seat: \"id\", holder: \"text\" }, show: [\"seat\"], sql: \"SELECT json_extract(payload, '$.seat_id') AS seat, COALESCE(json_extract(payload, '$.holder'), '{}') AS holder FROM facts WHERE kind = 'seat-bound' AND case_id = 'c-000001' ORDER BY seq\" });\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\"], runners: [fake, claudeCodeRunner], sources: [more], views: [seatDims, seatBounds],\n",
        "  spec: ({ name, grants, bindings }: { readonly name: string; readonly grants?: Record<string, unknown>; readonly bindings?: Record<string, unknown> }) => installation({\n",
        "    name, roles: [w], classes: [ops], root: work, protocols: [work, gate, idle],\n",
        "    roster: { seating: {}, caps: {}, grants: (grants ?? { acme: { process: [{ executable: \"fake-agent\", argsPrefix: [] }] }, \"telar.std\": { process: [{ executable: \"claude\", argsPrefix: [] }] } }) as never, ...(bindings ? { bindings: bindings as never } : {}) },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    pub(crate) fn init(world: &World, body: &str, cast: &str) {
        fs::write(world.dir.join("installation.ts"), INST).unwrap();
        world
            .telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = format!(
            "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{{body}}}{cast});\n"
        );
        fs::write(world.dir.join("telar.config.ts"), cfg).unwrap();
    }

    pub(crate) fn write_agent(w: &World) {
        let agent = format!(
            concat!(
                "#!/bin/sh\nset -eu\nLOG='{}'\nMODE='{}'\nFAIL='{}'\nEVENTS='{}'\n",
                "if grep -qx \"$1-gone:$2\" \"$FAIL\" 2>/dev/null; then if [ \"$1\" = \"end\" ]; then printf 'END_GONE ref=%s seat=%s\\n' \"$2\" \"$3\" >> \"$LOG\"; rm -rf \"$LOG.ws/$3\"; fi; exit 44; fi\n",
                "if grep -qx \"$1-err:$2\" \"$FAIL\" 2>/dev/null; then exit 42; fi\n",
                "if grep -qx \"$1:$2\" \"$FAIL\" 2>/dev/null; then exit 1; fi\ncase \"$1\" in\n",
                "  wake-new) cat > \"$LOG.prompt.$2\"; mkdir -p \"$LOG.ws/$2\"; printf 'WAKE_NEW seat=%s env=%s binding=%s\\n' \"$2\" \"${{TELAR_SEAT:-}}\" \"$3\" >> \"$LOG\"; printf '{{\"ref\":\"thread-%s\",\"state\":\"working\"}}\\n' \"${{2#s-00000}}\" ;;\n",
                "  wake-resume) cat >/dev/null; printf 'WAKE_RESUME ref=%s env=%s binding=%s\\n' \"$2\" \"${{TELAR_SEAT:-}}\" \"$3\" >> \"$LOG\"; printf '{{\"ref\":\"%s\",\"state\":\"working\"}}\\n' \"$2\" ;;\n",
                "  poll) if [ -f \"$MODE.$2\" ]; then cat \"$MODE.$2\"; exit 0; fi; m=\"$(cat \"$MODE\")\"; printf 'POLL ref=%s mode=%s\\n' \"$2\" \"$m\" >> \"$LOG\"\n",
                "    case \"$m\" in\n",
                "      working) printf '{{\"ref\":\"%s\",\"state\":\"working\"}}\\n' \"$2\" ;;\n",
                "      acct-*) printf '{{\"ref\":\"%s\",\"state\":\"working\",\"holder\":{{\"account\":\"%s\",\"runtime\":\"fake-rt\"}}}}\\n' \"$2\" \"$m\" ;;\n",
                "      work) printf '{{\"ref\":\"%s\",\"state\":\"idle\",\"work\":[{{\"id\":\"w-1\",\"startedAt\":\"2026-11-30T10:00:00.000Z\",\"endedAt\":\"2026-11-30T10:00:05.000Z\",\"evidence\":{{\"readings\":{{\"usd\":0.42}}}}}}]}}\\n' \"$2\" ;;\n",
                "      ended) printf '{{\"ref\":\"%s\",\"state\":\"ended\"}}\\n' \"$2\" ;;\n",
                "      ident) printf '{{\"ref\":\"%s\",\"state\":\"working\",\"identity\":{{\"env\":\"FAKE_THREAD\",\"value\":\"%s\"}}}}\\n' \"$2\" \"$2\" ;;\n",
                "      ident-shared) printf '{{\"ref\":\"%s\",\"state\":\"working\",\"identity\":{{\"env\":\"FAKE_THREAD\",\"value\":\"thread-1\"}}}}\\n' \"$2\" ;;\n",
                "      steal) printf '{{\"ref\":\"%s\",\"state\":\"working\",\"holder\":{{\"ref\":\"other\"}}}}\\n' \"$2\" ;;\n",
                "    esac ;;\n",
                "  end) printf 'END ref=%s seat=%s\\n' \"$2\" \"$3\" >> \"$LOG\"; rm -rf \"$LOG.ws/$3\" ;;\n",
                "  events) if [ -f \"$EVENTS\" ]; then cat \"$EVENTS\"; else printf '[]\\n'; fi ;;\nesac\n"
            ),
            w.log.display(),
            w.mode.display(),
            w.fail.display(),
            w.events.display()
        );
        write_exec(&w.bin.join("fake-agent"), &agent);
    }

    #[test]
    fn async_js_runner_wakes_polls_work_once_resumes_and_drops_the_ref_on_ended() {
        let w = World::new("host-async-js-runner");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Async"}}],seating:{runner:"acme/runner/fake/1",options:{model:"opus"},roles:{worker:{manual:false}}}"#,
            " as never",
        );
        w.telar().arg("check").assert().code(0);
        w.host_once();
        assert!(
            w.log_text()
                .contains("WAKE_NEW seat=s-000001 env=acme/s-000001 binding={\"kind\":\"case\",\"case_id\":\"c-000001\"}"),
            "{}",
            w.log_text()
        );
        let s1 = w.seat_state("s-000001");
        assert_eq!(
            (&w.trail_ref(), &s1["lastState"]),
            (&json!("thread-1"), &json!("working"))
        );
        assert!(s1.get("runnerRef").is_none() && s1.get("holder").is_none());

        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        assert!(!w.log_text().contains("WAKE_RESUME"));

        fs::write(&w.mode, "work").unwrap();
        let resumes = || w.log_text().matches("WAKE_RESUME").count();
        let stuck_stderr = w.host_once_stderr();
        assert!(stuck_stderr.contains("NOTE: no other eligible role"));
        assert!(stuck_stderr.contains("target=role:worker"));
        assert_eq!((w.turn_phase("s-000001"), resumes()), (json!("stuck"), 0));
        assert_eq!((w.host_once_stderr().as_str(), resumes()), ("", 0));
        assert_eq!((w.host_once_stderr().as_str(), resumes()), ("", 0));
        assert_eq!(w.payloads("work-recorded").len(), 1);
        assert_eq!(
            w.payloads("work-recorded")[0]["evidence"]["readings"]["usd"],
            json!(0.42)
        );

        fs::write(&w.mode, "ended").unwrap();
        w.host_once();
        assert!(!w.log_text().contains("END "));
        let s4 = w.seat_state("s-000001");
        assert_eq!(
            (&w.trail_ref(), &s4["lastState"]),
            (&Value::Null, &json!("ended"))
        );
    }

    #[test]
    fn one_role_installation_delivers_stuck_notice_to_own_role_without_looping() {
        let w = World::new("host-one-role-self-stuck");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Solo"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        w.host_once();
        fs::write(&w.mode, "work").unwrap();
        let stderr = w.host_once_stderr();
        assert!(
            stderr.contains("NOTE: no other eligible role for stuck seat s-000001"),
            "{stderr}"
        );
        assert!(
            stderr.contains("STUCK_NOTICE target=role:worker seat=s-000001"),
            "{stderr}"
        );
        let show = w
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["show", "--json"])
            .assert()
            .code(0);
        let doc: Value = serde_json::from_slice(&show.get_output().stdout).unwrap();
        assert_eq!(doc["unread"].as_array().unwrap().len(), 1, "{doc}");
        assert_eq!(doc["unread"][0]["kind"], json!("stuck-notice"));
        assert_eq!(w.host_once_stderr(), "");
        assert_eq!(w.host_once_stderr(), "");
        assert_eq!(w.log_text().matches("WAKE_RESUME").count(), 0);
        assert_eq!(w.log_text().matches("WAKE_NEW").count(), 1);
        assert_eq!(w.turn_phase("s-000001"), json!("stuck"));

        fs::write(&w.mode, "ended").unwrap();
        assert!(w.host_once_stderr().contains("thread ended under it"));
        assert_eq!(w.host_once_stderr(), "");
        assert_eq!(w.log_text().matches("WAKE_NEW").count(), 2);
        let prompt = fs::read_to_string(format!("{}.prompt.s-000001", w.log.display())).unwrap();
        assert!(prompt.contains("- unread stuck-notice"), "{prompt}");
        assert!(
            prompt.contains("telar stuck notice: case c-000001"),
            "{prompt}"
        );
        w.telar().args(["replay"]).assert().code(0);
    }

    #[test]
    fn a_thread_that_ends_under_a_stuck_seat_is_woken_again_in_a_fresh_thread() {
        let w = World::new("host-ended-under-stuck");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Again"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        w.telar().arg("check").assert().code(0);
        w.host_once();
        let workspace = PathBuf::from(format!("{}.ws/s-000001", w.log.display()));
        assert!(workspace.is_dir());
        fs::write(&w.mode, "work").unwrap();
        w.host_once();
        let turn_file = w.xdg[2].join("telar/acme/turns/s-000001.json");
        let record: Value = serde_json::from_str(&fs::read_to_string(&turn_file).unwrap()).unwrap();
        assert_eq!(record["phase"], json!("stuck"));

        let report = |r: Value| fs::write(w.mode.with_extension("txt.thread-1"), r.to_string());
        report(json!({"ref": "thread-1", "state": "ended"})).unwrap();
        let turns_dir = turn_file.parent().unwrap();
        fs::set_permissions(turns_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let failed = w.telar().args(["host", "--once"]).assert().failure();
        fs::set_permissions(turns_dir, fs::Permissions::from_mode(0o755)).unwrap();
        let failed = String::from_utf8_lossy(&failed.get_output().stdout).into_owned();
        assert!(failed.contains("STATE_ERROR"), "{failed}");
        assert!(turn_file.exists());
        assert_eq!(w.trail_ref(), json!("thread-1"));

        let stderr = w.host_once_stderr();
        assert!(
            stderr.contains("seat s-000001: its thread ended under it; waking a new one"),
            "{stderr}"
        );
        assert!(!w.log_text().contains("END "), "{}", w.log_text());
        assert!(workspace.is_dir());
        assert!(!turn_file.exists());
        assert_eq!(w.trail_ref(), Value::Null);

        w.host_once();
        let wakes = w.log_text().matches("WAKE_NEW seat=s-000001").count();
        assert_eq!(wakes, 2, "{}", w.log_text());
        let prompt = fs::read_to_string(format!("{}.prompt.s-000001", w.log.display())).unwrap();
        assert!(prompt.contains("- unread stuck-notice"), "{prompt}");
        assert!(workspace.is_dir());
        assert_eq!(w.seat_state("s-000001").get("lostRef"), None);
        assert_eq!(w.trail_ref(), json!("thread-1"));
        assert!(turn_file.exists());
    }

    fn lost_then_closed(tag: &str) -> (World, PathBuf) {
        let w = World::new(tag);
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Lost"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        w.telar().arg("check").assert().code(0);
        w.host_once();
        let workspace = PathBuf::from(format!("{}.ws/s-000001", w.log.display()));
        fs::write(&w.mode, "ended").unwrap();
        w.host_once();
        assert!(!w.log_text().contains("END "), "{}", w.log_text());
        assert!(workspace.is_dir());
        assert_eq!(w.trail_ref(), Value::Null);
        w.finish("s-000001", "c-000001");
        (w, workspace)
    }

    fn lost_ends(w: &World) -> usize {
        w.log_text()
            .lines()
            .filter(|l| *l == "END ref=thread-1 seat=s-000001")
            .count()
    }

    #[test]
    fn a_seat_whose_case_closes_after_its_thread_was_lost_is_ended_once() {
        let (w, workspace) = lost_then_closed("host-lost-then-closed");
        w.host_once();
        assert_eq!(lost_ends(&w), 1, "{}", w.log_text());
        assert!(!workspace.exists());
        w.host_once();
        assert_eq!(lost_ends(&w), 1, "{}", w.log_text());
        assert!(!w.xdg[2].join("telar/acme/seats/s-000001.json").exists());
    }

    #[test]
    fn a_lost_ref_survives_an_interrupted_settlement_commit_and_is_ended_again() {
        let (w, _workspace) = lost_then_closed("host-lost-commit-fails");
        let db = rusqlite::Connection::open(w.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
        db.execute_batch("CREATE TRIGGER block_settle BEFORE INSERT ON facts BEGIN SELECT RAISE(ABORT, 'blocked'); END;")
            .unwrap();
        w.telar().args(["host", "--once"]).assert().failure();
        assert_eq!(lost_ends(&w), 1, "{}", w.log_text());
        assert_eq!(w.seat_state("s-000001")["lostRef"], json!("thread-1"));

        db.execute_batch("DROP TRIGGER block_settle;").unwrap();
        w.host_once();
        assert_eq!(lost_ends(&w), 2, "{}", w.log_text());
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|p| p["seat_id"] == json!("s-000001"))
        );
        assert!(!w.xdg[2].join("telar/acme/seats/s-000001.json").exists());
        w.telar().arg("replay").assert().code(0);
    }

    fn identity_world(tag: &str, cases: usize, mode: &str) -> World {
        let w = World::new(tag);
        write_agent(&w);
        let open = r#"{kind:"open",protocol:"work",data:{title:"Who"}}"#;
        let initial = vec![open; cases].join(",");
        init(
            &w,
            &format!(
                r#"name:"acme",initialCases:[{initial}],seating:{{runner:"acme/runner/fake/1",roles:{{worker:{{binding:"case"}}}}}}"#
            ),
            " as never",
        );
        w.telar().arg("check").assert().code(0);
        w.host_once();
        fs::write(&w.mode, mode).unwrap();
        w.host_once();
        w
    }

    fn relay_on_thread_1(w: &World, state: &str, answers: &Value) -> String {
        let report = json!({"ref": "thread-1", "state": state, "answers": answers});
        fs::write(w.mode.with_extension("txt.thread-1"), report.to_string()).unwrap();
        w.host_once_stderr()
    }

    #[test]
    fn one_report_relays_a_valid_and_a_refused_answer_in_either_order() {
        let valid = json!({"case": "c-000001", "payload": {}});
        let foreign = json!({"case": "c-000002", "payload": {}});
        for (tag, answers) in [
            ("host-relay-refused-first", json!([foreign, valid])),
            ("host-relay-valid-first", json!([valid, foreign])),
        ] {
            let w = identity_world(tag, 2, "working");
            let stderr = relay_on_thread_1(&w, "working", &answers);
            assert!(
                stderr
                    .contains("seat s-000001 relayed answer on c-000002 refused: DEBT_NOT_OPEN: "),
                "{tag}: {stderr}"
            );
            let answered: Vec<_> = w
                .payloads("answer-recorded")
                .iter()
                .map(|p| (p["case_id"].clone(), p["seat_id"].clone()))
                .collect();
            assert_eq!(answered, [(json!("c-000001"), json!("s-000001"))], "{tag}");
            let holder = w
                .payloads("seat-bound")
                .into_iter()
                .rfind(|p| p["seat_id"] == json!("s-000001"))
                .map_or(Value::Null, |p| p["holder"].clone());
            assert_eq!(
                holder["relayRefused"],
                json!("c-000002:DEBT_NOT_OPEN"),
                "{tag}"
            );
            let out = w.telar().arg("replay").assert().code(0);
            let text = String::from_utf8(out.get_output().stdout.clone()).unwrap();
            assert!(text.starts_with("REPLAY_OK acme"), "{tag}: {text}");
        }
    }

    #[test]
    fn an_idle_poll_that_pays_the_final_debt_does_not_wake_the_runner() {
        let w = identity_world("host-relay-idle-final", 1, "working");
        relay_on_thread_1(&w, "idle", &json!([{"case": "c-000001", "payload": {}}]));
        assert_eq!(w.payloads("answer-recorded").len(), 1);
        assert!(!w.log_text().contains("WAKE_RESUME"), "{}", w.log_text());
    }

    #[test]
    fn a_seat_whose_only_step_is_optional_is_not_woken_and_can_still_answer_it() {
        let w = World::new("host-optional-step");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"gate",data:{title:"Opt"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{binding:"case"}}}"#,
            " as never",
        );
        w.telar().arg("check").assert().code(0);
        w.host_once();
        w.finish("s-000001", "c-000001");
        let idle = json!({"ref": "thread-1", "state": "idle"});
        fs::write(w.mode.with_extension("txt.thread-1"), idle.to_string()).unwrap();
        w.host_once();
        w.host_once();
        let wakes = w
            .log_text()
            .lines()
            .filter(|l| l.starts_with("WAKE_"))
            .count();
        assert_eq!(wakes, 1, "{}", w.log_text());
        w.finish("s-000001", "c-000001");
        assert_eq!(w.payloads("answer-recorded").len(), 2);
    }

    #[test]
    fn a_fresh_host_seats_an_optional_only_role_without_waking_it_and_the_seat_pays_it() {
        for (tag, worker) in [
            ("host-optional-seat-runner", r#"binding:"case""#),
            ("host-optional-seat-manual", "manual:true"),
        ] {
            let w = World::new(tag);
            write_agent(&w);
            init(
                &w,
                &format!(
                    r#"name:"acme",initialCases:[{{kind:"open",protocol:"idle",data:{{title:"Opt"}}}}],seating:{{runner:"acme/runner/fake/1",roles:{{worker:{{{worker}}}}}}}"#
                ),
                " as never",
            );
            w.telar().arg("check").assert().code(0);
            w.host_once();
            let bound = w.payloads("seat-bound");
            let one_seat =
                !bound.is_empty() && bound.iter().all(|p| p["seat_id"] == json!("s-000001"));
            assert!(one_seat, "{tag}: {bound:?}");
            assert!(!w.log_text().contains("WAKE_"), "{tag}: {}", w.log_text());
            let seat = || {
                let mut c = w.telar();
                c.env("TELAR_SEAT", "acme/s-000001");
                c
            };
            let shown = seat().args(["show", "--json"]).output().unwrap();
            let shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
            assert_eq!(shown["debts"], json!([]), "{tag}: {shown}");
            seat().args(["answer", "c-000001"]).assert().code(0);
            w.finish("s-000001", "c-000001");
            assert_eq!(w.payloads("answer-recorded").len(), 1, "{tag}");
        }
    }

    #[test]
    fn a_declared_identity_resolves_a_command_to_its_seat_without_telar_seat() {
        let w = identity_world("host-runner-identity", 1, "ident");
        assert_eq!(
            w.payloads("seat-bound").last().unwrap()["identity"],
            json!({"env": "FAKE_THREAD", "value": "thread-1"})
        );
        let show = |env: Option<(&str, &str)>| {
            let mut cmd = w.telar();
            if let Some((k, v)) = env {
                cmd.env(k, v);
            }
            cmd.args(["show", "--json"]).assert()
        };
        let out = show(Some(("FAKE_THREAD", "thread-1"))).code(0);
        let seat: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert_eq!(
            (&seat["format"], &seat["seat"]["id"]),
            (&json!("telar.show/2"), &json!("s-000001"))
        );
        for env in [Some(("FAKE_THREAD", "thread-2")), None] {
            let out = show(env).code(1);
            let err = String::from_utf8_lossy(&out.get_output().stdout).into_owned();
            assert!(err.contains("NO_SEAT"), "{env:?}: {err}");
        }
        let status = w
            .telar()
            .env("FAKE_THREAD", "thread-1")
            .args(["status", "--json"])
            .assert()
            .code(0);
        let host: Value = serde_json::from_slice(&status.get_output().stdout).unwrap();
        assert_eq!(host["format"], "telar.status/2", "{host}");
        let wins = w
            .telar()
            .env("FAKE_THREAD", "thread-1")
            .env("TELAR_SEAT", "acme/s-000002")
            .arg("show")
            .assert()
            .code(1);
        assert!(String::from_utf8_lossy(&wins.get_output().stdout).contains("UNKNOWN_SEAT"));
    }

    #[test]
    fn two_active_seats_with_one_identity_are_ambiguous() {
        let w = identity_world("host-runner-identity-twice", 2, "ident-shared");
        let out = w
            .telar()
            .env("FAKE_THREAD", "thread-1")
            .args(["answer", "c-000001"])
            .assert()
            .code(1);
        let err = String::from_utf8_lossy(&out.get_output().stdout).into_owned();
        assert!(
            err.contains("AMBIGUOUS_SEAT") && err.contains("s-000001, s-000002"),
            "{err}"
        );
    }

    pub(crate) const TWO_CASES: &str = r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"A"}},{kind:"open",protocol:"work",data:{title:"B"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#;

    #[test]
    fn one_seats_failed_wake_does_not_stop_the_pass_and_marks_stuck_after_second_failure() {
        let w = World::new("host-runner-wake-isolation");
        write_agent(&w);
        init(&w, TWO_CASES, " as never");
        fs::write(&w.fail, "wake-new:s-000001\n").unwrap();
        w.seat_failure("s-000001");
        assert!(w.log_text().contains("WAKE_NEW seat=s-000002"));
        assert!(!w.log_text().contains("WAKE_NEW seat=s-000001"));
        assert_eq!(w.seat_trail_ref("s-000002"), json!("thread-2"));

        fs::write(&w.mode, "working").unwrap();
        expire_runner_backoff(&w, "s-000001");
        let stuck_stderr = w.host_once_stderr();
        assert!(
            stuck_stderr.contains("STUCK_NOTICE target=role:worker seat=s-000001"),
            "{stuck_stderr}"
        );
        assert_eq!(w.turn_phase("s-000001"), json!("stuck"));
        let show = w
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["show", "--json"])
            .assert()
            .code(0);
        let doc: Value = serde_json::from_slice(&show.get_output().stdout).unwrap();
        assert_eq!(doc["unread"][0]["kind"], json!("stuck-notice"));

        assert_eq!(w.host_once_stderr(), "");
        assert_eq!(w.turn_phase("s-000001"), json!("stuck"));

        fs::remove_file(&w.fail).unwrap();
        assert_eq!(w.host_once_stderr(), "");
        assert!(!w.log_text().contains("WAKE_NEW seat=s-000001"));
    }

    #[test]
    fn end_gets_the_seat_and_one_failed_end_is_retried_without_skipping_others() {
        let w = World::new("host-runner-end-isolation");
        write_agent(&w);
        init(&w, TWO_CASES, " as never");
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        w.finish("s-000001", "c-000001");
        w.finish("s-000002", "c-000002");
        fs::write(&w.fail, "end:thread-1\n").unwrap();
        w.seat_failure("s-000001");
        let ends = |line: &str| w.log_text().lines().filter(|l| *l == line).count();
        let log = w.log_text();
        assert_eq!(ends("END ref=thread-2 seat=s-000002"), 1, "{log}");
        assert_eq!(ends("END ref=thread-1 seat=s-000001"), 0, "{log}");
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));
        assert_eq!(w.seat_trail_ref("s-000002"), Value::Null);

        fs::remove_dir_all(w.xdg[2].join("telar/acme")).unwrap();
        fs::remove_file(&w.fail).unwrap();
        w.host_once();
        w.host_once();
        assert_eq!(
            ends("END ref=thread-1 seat=s-000001"),
            1,
            "{}",
            w.log_text()
        );
        assert_eq!(
            ends("END ref=thread-2 seat=s-000002"),
            1,
            "{}",
            w.log_text()
        );
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
    }

    #[test]
    fn a_seat_whose_end_failed_takes_new_work_on_its_own_thread() {
        let w = World::new("host-runner-end-failed-new-work");
        write_agent(&w);
        let write_cfg = |binding: &str| {
            let body = format!(
                r#"name:"acme",initialCases:[{{kind:"open",protocol:"work",data:{{title:"A"}}}}],sources:{{more:{{source:"acme/source/more/1",options:{{}},opens:{{protocol:"work",data:{{}}}}}}}},bindings:{{worker:{binding}}},seating:{{runner:"acme/runner/fake/1",roles:{{worker:{{manual:false}}}}}}"#
            );
            let cfg = format!(
                "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{{body}}} as never);\n"
            );
            fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        };
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"A"}}],sources:{more:{source:"acme/source/more/1",options:{},opens:{protocol:"work",data:{}}}},bindings:{worker:{by:"all"}},seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        w.finish("s-000001", "c-000001");
        write_cfg(r#"{by:"case"}"#);
        fs::write(&w.fail, "end:thread-1\n").unwrap();
        w.seat_failure("s-000001");
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        write_cfg(r#"{by:"all"}"#);
        fs::write(
            &w.events,
            r#"[{"key":"again","at":"2026-01-01T00:00:00Z","data":{"title":"Again"}}]"#,
        )
        .unwrap();
        fs::write(&w.mode, "work").unwrap();
        let stderr = w.host_once_stderr();
        assert!(!stderr.contains("seat s-000001"), "{stderr}");
        let log = w.log_text();
        assert!(log.contains("WAKE_RESUME ref=thread-1"), "{log}");
        assert_eq!(log.matches("WAKE_NEW").count(), 1, "{log}");
        assert!(!log.contains("END "), "{log}");
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));
    }

    #[test]
    fn deleting_the_state_folder_keeps_each_seat_on_its_thread() {
        let w = World::new("host-state-regenerates");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Keep"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        fs::remove_dir_all(w.xdg[2].join("telar/acme")).unwrap();
        w.host_once();
        let log = w.log_text();
        assert_eq!(log.matches("WAKE_NEW").count(), 1, "{log}");
        assert!(log.contains("POLL ref=thread-1"), "{log}");
        assert!(!log.contains("END "), "{log}");
    }

    #[test]
    fn a_runner_cannot_report_the_ref_holder_key() {
        let w = World::new("host-runner-ref-reserved");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Steal"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        w.host_once();
        fs::write(&w.mode, "steal").unwrap();
        let failure = w.seat_failure("s-000001");
        assert!(
            failure.contains("report.holder.ref is reserved"),
            "{failure}"
        );
        assert_eq!(w.trail_ref(), json!("thread-1"));
    }

    #[test]
    fn a_reported_holder_is_merged_into_the_seat_and_only_a_change_is_recorded() {
        let w = World::new("host-runner-holder");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Who"}}],seating:{runner:"acme/runner/fake/1",options:{model:"opus"},roles:{worker:{manual:false}}}"#,
            " as never",
        );
        let dims = || {
            let out = w
                .telar()
                .args(["query", "seat-dims", "--json"])
                .assert()
                .code(0);
            serde_json::from_slice::<Value>(&out.get_output().stdout).unwrap()["rows"].clone()
        };
        let bound = || {
            let out = w
                .telar()
                .args(["query", "seat-bounds", "--json"])
                .assert()
                .code(0);
            let res: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
            res["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| serde_json::from_str::<Value>(r["holder"].as_str().unwrap()).unwrap())
                .collect::<Vec<_>>()
        };
        w.host_once();
        fs::write(&w.mode, "acct-a").unwrap();
        w.host_once();
        w.host_once();
        assert_eq!(
            dims(),
            json!([{"seat": "s-000001", "model": "opus", "account": "acct-a", "runtime": "fake-rt"}])
        );
        fs::write(&w.mode, "acct-b").unwrap();
        w.host_once();
        assert_eq!(dims()[0]["account"], json!("acct-b"));
        assert_eq!(
            bound(),
            [
                json!({}),
                json!({"model": "opus", "ref": "thread-1", "runner": "fake", "thread": "thread-1"}),
                json!({"account": "acct-a", "model": "opus", "ref": "thread-1", "runner": "fake", "runtime": "fake-rt", "thread": "thread-1"}),
                json!({"account": "acct-b", "model": "opus", "ref": "thread-1", "runner": "fake", "runtime": "fake-rt", "thread": "thread-1"}),
            ]
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn claude_std_runner_wakes_and_resumes_session() {
        let w = World::new("host-claude-std-runner");
        write_agent(&w);
        let script = format!(
            "#!/bin/sh\nset -eu\nprintf 'CLAUDE env=%s args=%s\\n' \"${{TELAR_SEAT:-}}\" \"$(printf '%s' \"$*\" | tr '\\n' '|')\" >> '{}'\nprintf '{{\"session_id\":\"sess_42\",\"uuid\":\"u-1\",\"model\":\"sonnet\",\"result\":\"waiting on info\",\"total_cost_usd\":0.33,\"usage\":{{\"input_tokens\":200}}}}\\n'\n",
            w.log.display()
        );
        write_exec(&w.bin.join("claude"), &script);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Claude"}}],sources:{more:{source:"acme/source/more/1",options:{},opens:{protocol:"work",data:{}}}},bindings:{worker:{by:"all"}},seating:{runner:"telar.std/runner/claude-code/1",options:{model:"sonnet",effort:"high"},roles:{worker:{manual:false}}}"#,
            " as never",
        );
        w.telar().arg("check").assert().code(0);
        w.host_once();
        assert_eq!(
            w.seat_state("s-000001")["lastReply"],
            json!("waiting on info")
        );
        fs::write(
            &w.events,
            r#"[{"key":"more-1","at":"2026-01-01T00:00:00Z","data":{"title":"More"}}]"#,
        )
        .unwrap();
        w.host_once();
        let lines: Vec<String> = w.log_text().lines().map(ToOwned::to_owned).collect();
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].contains("env=acme/s-000001")
                && lines[0].contains("--model sonnet")
                && lines[0].contains("--effort high")
        );
        assert!(lines[1].contains("--resume sess_42"));
        assert_eq!(w.seat_state("s-000001")["completedTurns"], json!(2));
    }

    #[test]
    fn grant_refused_and_runner_not_found_return_code_and_fix() {
        let w1 = World::new("host-runner-grant-claude");
        init(
            &w1,
            r#"name:"acme",grants:{},initialCases:[{kind:"open",protocol:"work",data:{title:"B"}}],seating:{runner:"telar.std/runner/claude-code/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        let r1 = w1.seat_refusal("s-000001");
        assert_eq!(r1["code"], json!("GRANT_REFUSED"));
        assert!(
            r1["message"].as_str().unwrap().contains("claude")
                && r1["message"].as_str().unwrap().contains("\"telar.std\"")
                && r1["fix"]
                    .as_str()
                    .unwrap()
                    .contains("roster.grants[\"telar.std\"]")
        );

        let w2 = World::new("host-runner-grant-js");
        init(
            &w2,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"B"}}],seating:{runner:"acme/runner/fake/1",options:{bin:"ungranted-bin"},roles:{worker:{manual:false}}}"#,
            " as never",
        );
        let r2 = w2.seat_refusal("s-000001");
        assert_eq!(r2["code"], json!("GRANT_REFUSED"));
        assert!(r2["message"].as_str().unwrap().contains("ungranted-bin"));

        let w3 = World::new("host-runner-not-found-js");
        init(
            &w3,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"M"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        let r3 = w3.seat_refusal("s-000001");
        assert_eq!(r3["code"], json!("RUNNER_NOT_FOUND"));
        assert!(r3["message"].as_str().unwrap().contains("fake-agent"));
    }

    #[test]
    fn check_refuses_unknown_runner_and_invalid_options_at_typecheck_and_admission() {
        fn msg(v: &Value) -> &str {
            v["message"].as_str().unwrap()
        }
        let w = World::new("host-runner-check-refusals");
        init(&w, r#"name:"acme""#, "");
        let check_err = |seating: &str, cast: &str| -> Value {
            let cfg = format!(
                "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{ name: \"acme\", seating: {seating} }}{cast});\n"
            );
            fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
            parse_refusal(&w.telar().arg("check").assert().code(1).get_output().stdout)
        };

        let unk = check_err(
            r#"{ roles: { worker: { runner: "acme/runner/nope/1" } } }"#,
            " as never",
        );
        assert_eq!(unk["code"], json!("UNKNOWN_RUNNER"));
        let fix = unk["fix"].as_str().unwrap();
        assert!(
            fix.contains("telar.std/runner/claude-code/1") && fix.contains("acme/runner/fake/1")
        );

        let bad_js = check_err(
            r#"{ roles: { worker: { runner: "acme/runner/fake/1", options: { bogus: "x" } } } }"#,
            " as never",
        );
        assert_eq!(bad_js["code"], json!("INVALID_SEATING"));
        assert!(msg(&bad_js).contains("seating.roles.worker.options.bogus"));

        let bad_std = check_err(
            r#"{ runner: "telar.std/runner/claude-code/1", options: { unknownFlag: true } }"#,
            " as never",
        );
        assert_eq!(bad_std["code"], json!("INVALID_SEATING"));
        assert!(msg(&bad_std).contains("seating.options.unknownFlag"));

        let omitted = check_err(r#"{ roles: { worker: { binding: "case" } } }"#, " as never");
        assert_eq!(omitted["code"], json!("UNKNOWN_RUNNER"));
        let ofix = omitted["fix"].as_str().unwrap();
        assert!(ofix.contains("acme/runner/fake/1") && ofix.contains("claudeCodeRunner"));
        assert!(ofix.contains("telar/std") && ofix.contains("process"));

        let ts_bad = check_err(
            r#"{ roles: { worker: { runner: "acme/runner/fake/1", options: { bogus: "x" } } } }"#,
            "",
        );
        assert!(msg(&ts_bad).contains("CONFIG_TYPES"));
    }

    fn write_config(w: &World, body: &str) {
        let cfg = format!(
            "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{{body}}} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
    }

    fn assert_binding_change_ends_before_replacement_wake() {
        let w = World::new("host-runner-binding-change-end");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],bindings:{worker:{by:"field",field:"title"}},seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        let log = w.log_text();
        let end_pos = log
            .find("END ref=thread-1 seat=s-000001")
            .unwrap_or_else(|| panic!("expected runner end for displaced seat:\n{log}"));
        let wake2_pos = log
            .find(r#"WAKE_NEW seat=s-000002 env=acme/s-000002 binding={"kind":"field","field":"title","value":"Alpha"}"#)
            .unwrap_or_else(|| panic!("expected replacement field seat wake:\n{log}"));
        assert!(
            end_pos < wake2_pos,
            "end must precede replacement wake:\n{log}"
        );
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|p| p["seat_id"] == json!("s-000001"))
        );

        fs::remove_dir_all(w.xdg[2].join("telar/acme")).unwrap();
        w.host_once();
        let end_count = w
            .log_text()
            .lines()
            .filter(|l| *l == "END ref=thread-1 seat=s-000001")
            .count();
        assert_eq!(end_count, 1, "{}", w.log_text());
        w.telar().arg("replay").assert().code(0);
    }

    fn assert_binding_change_retries_failed_end_without_assigning_debts() {
        let w = World::new("host-runner-binding-change-retry");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],sources:{more:{source:"acme/source/more/1",options:{},opens:{protocol:"work",data:{}}}},bindings:{worker:{by:"all"}},seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        fs::write(&w.fail, "end:thread-1\n").unwrap();
        fs::write(
            &w.events,
            r#"[{"key":"beta","at":"2026-01-01T00:00:00Z","data":{"title":"Beta"}}]"#,
        )
        .unwrap();
        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],sources:{more:{source:"acme/source/more/1",options:{},opens:{protocol:"work",data:{}}}},bindings:{worker:{by:"field",field:"title"}},seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
        );
        w.seat_failure("s-000001");
        let log = w.log_text();
        assert_eq!(log.matches("POLL ref=thread-1").count(), 1, "{log}");
        assert!(!log.contains("WAKE_RESUME ref=thread-1"), "{log}");
        assert!(log.contains(r#"binding={"kind":"field","field":"title","value":"Alpha"}"#));
        assert!(log.contains(r#"binding={"kind":"field","field":"title","value":"Beta"}"#));
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        fs::remove_dir_all(w.xdg[2].join("telar/acme")).unwrap();
        fs::remove_file(&w.fail).unwrap();
        w.host_once();
        w.host_once();
        let ends = w
            .log_text()
            .lines()
            .filter(|l| *l == "END ref=thread-1 seat=s-000001")
            .count();
        assert_eq!(ends, 1, "{}", w.log_text());
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|p| p["seat_id"] == json!("s-000001"))
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn compatible_binding_change_ends_displaced_runner_seat_and_retries_after_failure() {
        assert_binding_change_ends_before_replacement_wake();
        assert_binding_change_retries_failed_end_without_assigning_debts();
    }

    fn write_tagged_agent(w: &World, name: &str) {
        let agent = format!(
            concat!(
                "#!/bin/sh\nset -eu\nLOG='{}'\nBIN='{}'\n",
                "case \"$2\" in\n",
                "  wake-new) cat >/dev/null; printf 'WAKE_NEW runner=%s bin=%s model=%s seat=%s binding=%s\\n' \"$1\" \"$BIN\" \"$4\" \"$3\" \"$5\" >> \"$LOG\"; printf '{{\"ref\":\"thread-%s\",\"state\":\"working\"}}\\n' \"${{3#s-00000}}\" ;;\n",
                "  wake-resume) cat >/dev/null; printf 'WAKE_RESUME runner=%s bin=%s model=%s ref=%s\\n' \"$1\" \"$BIN\" \"$4\" \"$3\" >> \"$LOG\"; printf '{{\"ref\":\"%s\",\"state\":\"working\"}}\\n' \"$3\" ;;\n",
                "  poll) printf '{{\"ref\":\"%s\",\"state\":\"working\"}}\\n' \"$3\" ;;\n",
                "  end) printf 'END runner=%s bin=%s model=%s ref=%s seat=%s\\n' \"$1\" \"$BIN\" \"$5\" \"$3\" \"$4\" >> \"$LOG\" ;;\n",
                "esac\n"
            ),
            w.log.display(),
            name
        );
        write_exec(&w.bin.join(name), &agent);
    }

    fn multi_runner_installation(runners: &str) -> String {
        format!(
            concat!(
                "import {{ answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema }} from \"telar/spec\";\n",
                "const w = role(\"worker\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [w] }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "const work = protocol(\"work\", {{ data: fields({{ title: t.string({{ nonEmpty: true }}) }}), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", {{ from: \"open\", to: \"done\", needs: [answer(w, empty)] }})] }});\n",
                "interface Opts {{ readonly model?: string; readonly bin?: string; }}\n",
                "const schema: StandardSchema<Opts> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (raw) => ({{ value: (raw ?? {{}}) as Opts }}) }} }};\n",
                "const makeRunner = (id: `${{string}}/runner/${{string}}/${{number}}`, tag: string, defBin: string) => defineRunner({{ id, options: schema,\n",
                "  wake({{ seat, prompt, ref, options }}, p) {{\n",
                "    const args = ref ? [tag, \"wake-resume\", ref, options.model ?? \"\"] : [tag, \"wake-new\", seat.seat, options.model ?? \"\", JSON.stringify(seat.binding)];\n",
                "    const j = JSON.parse(p.process({{ executable: options.bin ?? defBin, args, stdin: prompt }}).stdout);\n",
                "    return {{ ref: j.ref, state: j.state, holder: {{ runner: tag, thread: j.ref }} }};\n",
                "  }},\n",
                "  poll({{ ref, options }}, p) {{ return JSON.parse(p.process({{ executable: options.bin ?? defBin, args: [tag, \"poll\", ref] }}).stdout); }},\n",
                "  end({{ seat, ref, options }}, p) {{ if (p.process({{ executable: options.bin ?? defBin, args: [tag, \"end\", ref, seat.seat, options.model ?? \"\"] }}).exitCode !== 0) throw new Error(\"end failed\"); }},\n",
                "}});\n",
                "const fake = makeRunner(\"acme/runner/fake/1\", \"fake\", \"agent-one\");\n",
                "const alt = makeRunner(\"acme/runner/alt/1\", \"alt\", \"agent-two\");\n",
                "export const acme = defineInstallation({{ name: \"acme\", capabilities: [\"process\"], runners: {runners},\n",
                "  spec: ({{ name, bindings }}: {{ readonly name: string; readonly bindings?: Record<string, unknown> }}) => installation({{\n",
                "    name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
                "    roster: {{ seating: {{}}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: \"agent-one\", argsPrefix: [] }}, {{ executable: \"agent-two\", argsPrefix: [] }}] }} }}, ...(bindings ? {{ bindings: bindings as never }} : {{}}) }},\n",
                "  }}) }});\nexport const {{ declare, call }} = acme;\n"
            ),
            runners = runners
        )
    }

    fn init_multi(w: &World, body: &str) {
        fs::write(
            w.dir.join("installation.ts"),
            multi_runner_installation("[fake, alt]"),
        )
        .unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        write_config(w, body);
    }

    fn assert_binding_change_to_manual_ends_original_runner() {
        let w = World::new("host-runner-binding-to-manual");
        write_tagged_agent(&w, "agent-one");
        init_multi(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],seating:{runner:"acme/runner/fake/1",options:{bin:"agent-one",model:"opus"},roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        fs::remove_dir_all(w.xdg[2].join("telar/acme")).unwrap();
        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],bindings:{worker:{by:"field",field:"title"}},seating:{roles:{worker:{ manual: true }}}"#,
        );
        w.host_once();
        let log = w.log_text();
        assert!(
            log.contains("END runner=fake bin=agent-one model=opus ref=thread-1 seat=s-000001"),
            "expected original runner end with original options:\n{log}"
        );
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|p| p["seat_id"] == json!("s-000001"))
        );
        assert!(
            w.payloads("seat-bound")
                .iter()
                .any(|p| p["seat_id"] == json!("s-000002")
                    && p["holder"]["runner"] == json!("manual"))
        );
        w.telar().arg("replay").assert().code(0);
    }

    fn assert_binding_change_with_switched_runner_uses_original_route() {
        let w = World::new("host-runner-binding-switch-runner");
        write_tagged_agent(&w, "agent-one");
        write_tagged_agent(&w, "agent-two");
        init_multi(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],seating:{runner:"acme/runner/fake/1",options:{bin:"agent-one",model:"opus"},roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        fs::remove_dir_all(w.xdg[2].join("telar/acme")).unwrap();
        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],bindings:{worker:{by:"field",field:"title"}},seating:{runner:"acme/runner/alt/1",options:{bin:"agent-two",model:"sonnet"},roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        let log = w.log_text();
        let end_pos = log
            .find("END runner=fake bin=agent-one model=opus ref=thread-1 seat=s-000001")
            .unwrap_or_else(|| panic!("expected original runner end:\n{log}"));
        let wake2_pos = log
            .find(r#"WAKE_NEW runner=alt bin=agent-two model=sonnet seat=s-000002 binding={"kind":"field","field":"title","value":"Alpha"}"#)
            .unwrap_or_else(|| panic!("expected new runner wake:\n{log}"));
        assert!(end_pos < wake2_pos, "end must precede wake:\n{log}");
        assert!(!log.contains("END runner=alt"), "{log}");
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
        w.telar().arg("replay").assert().code(0);
    }

    fn assert_binding_change_refuses_when_original_runner_removed() {
        let w = World::new("host-runner-binding-removed-runner");
        write_tagged_agent(&w, "agent-one");
        init_multi(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],seating:{runner:"acme/runner/fake/1",options:{bin:"agent-one",model:"opus"},roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));
        let adopted_before = w.payloads("spec-adopted").len();

        let lock_before = fs::read_to_string(w.dir.join("telar.lock")).unwrap();
        let alt_module = multi_runner_installation("[alt]");
        fs::write(w.dir.join("installation.ts"), &alt_module).unwrap();
        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],bindings:{worker:{by:"field",field:"title"}},seating:{roles:{worker:{ manual: true }}}"#,
        );
        let upd = w.telar().arg("update").assert().code(1);
        let upd_stdout = String::from_utf8_lossy(&upd.get_output().stdout);
        assert!(upd_stdout.contains("ADOPTION_REFUSED"), "{upd_stdout}");
        assert_eq!(
            fs::read_to_string(w.dir.join("telar.lock")).unwrap(),
            lock_before
        );
        assert_eq!(w.payloads("spec-adopted").len(), adopted_before);

        let mut lock_doc: Value = serde_json::from_str(&lock_before).unwrap();
        let digest = sha256_bytes_hex(alt_module.as_bytes());
        lock_doc["imports"][0]["sha256"] = json!(digest);
        fs::write(
            w.dir.join("telar.lock"),
            format!("{}\n", serde_json::to_string_pretty(&lock_doc).unwrap()),
        )
        .unwrap();
        let out = w.telar().args(["host", "--once"]).assert().code(1);
        let stdout = String::from_utf8_lossy(&out.get_output().stdout);
        assert!(stdout.contains("ADOPTION_REFUSED"), "{stdout}");
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));
        assert_eq!(w.payloads("seat-closed"), Vec::<Value>::new());
        assert_eq!(w.payloads("spec-adopted").len(), adopted_before);
    }

    #[test]
    fn binding_change_preserves_displaced_runner_cleanup_route_across_seating_edits() {
        assert_binding_change_to_manual_ends_original_runner();
        assert_binding_change_with_switched_runner_uses_original_route();
        assert_binding_change_refuses_when_original_runner_removed();
    }

    #[test]
    fn displaced_live_ref_without_saved_route_refuses_adoption_in_check_and_host() {
        let w = World::new("host-runner-legacy-missing-route");
        write_tagged_agent(&w, "agent-one");
        write_tagged_agent(&w, "agent-two");
        init_multi(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],seating:{runner:"acme/runner/fake/1",options:{bin:"agent-one",model:"opus"},roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));
        let adopted_before = w.payloads("spec-adopted").len();

        fs::remove_file(w.xdg[1].join("telar/acme/seat-runners.json")).unwrap();
        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],bindings:{worker:{by:"field",field:"title"}},seating:{runner:"acme/runner/alt/1",options:{bin:"agent-two",model:"sonnet"},roles:{worker:{manual:false}}}"#,
        );
        let checked = w.telar().arg("check").assert().code(1);
        let check_err = String::from_utf8_lossy(&checked.get_output().stdout);
        assert!(check_err.contains("ADOPTION_REFUSED"), "{check_err}");

        let hosted = w.telar().args(["host", "--once"]).assert().code(1);
        let host_err = String::from_utf8_lossy(&hosted.get_output().stdout);
        assert!(host_err.contains("ADOPTION_REFUSED"), "{host_err}");

        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));
        assert_eq!(w.payloads("seat-closed"), Vec::<Value>::new());
        assert_eq!(w.payloads("spec-adopted").len(), adopted_before);
        assert!(!w.log_text().contains("END "), "{}", w.log_text());

        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],seating:{runner:"acme/runner/fake/1",options:{bin:"agent-one",model:"opus"},roles:{worker:{manual:false}}}"#,
        );
        w.finish("s-000001", "c-000001");
        w.host_once();
        assert!(
            w.log_text()
                .contains("END runner=fake bin=agent-one model=opus ref=thread-1 seat=s-000001"),
            "{}",
            w.log_text()
        );
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
    }

    #[test]
    fn interrupted_end_before_commit_retries_idempotently_and_settles() {
        let w = World::new("host-runner-end-commit-retry");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        let share = w.xdg[1].join("telar/acme");
        let saved_trail = fs::read(share.join("trail.sqlite")).unwrap();
        let saved_routes = fs::read(share.join("seat-runners.json")).unwrap();
        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],bindings:{worker:{by:"field",field:"title"}},seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
        );
        w.host_once();

        fs::write(share.join("trail.sqlite"), &saved_trail).unwrap();
        drop(fs::remove_file(share.join("trail.sqlite-wal")));
        drop(fs::remove_file(share.join("trail.sqlite-shm")));
        fs::write(share.join("seat-runners.json"), &saved_routes).unwrap();

        w.host_once();
        w.host_once();
        let end_count = w
            .log_text()
            .lines()
            .filter(|l| *l == "END ref=thread-1 seat=s-000001")
            .count();
        assert_eq!(end_count, 2, "{}", w.log_text());
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|p| p["seat_id"] == json!("s-000001"))
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn displaced_seat_cleanup_commits_before_pass_preparation_can_fail() {
        let w = World::new("host-runner-displaced-commit-before-prep");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}},{kind:"open",protocol:"work",data:{title:""}}],bindings:{worker:{by:"field",field:"title"}},seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
        );
        let failed = w.telar().args(["host", "--once"]).assert().code(1);
        let stdout = String::from_utf8_lossy(&failed.get_output().stdout);
        assert!(stdout.contains("INITIAL_CASE_REFUSED"), "{stdout}");
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|p| p["seat_id"] == json!("s-000001"))
        );

        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Alpha"}}],bindings:{worker:{by:"field",field:"title"}},seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        let end_count = w
            .log_text()
            .lines()
            .filter(|l| *l == "END ref=thread-1 seat=s-000001")
            .count();
        assert_eq!(end_count, 1, "{}", w.log_text());
        w.telar().arg("replay").assert().code(0);
    }

    const ANYOF_INST: &str = concat!(
        "import { answer, anyOf, check, contract, defineClass, defineInstallation, defineRunner, fields, installation, literal, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "import { compareString } from \"telar/std\";\n",
        "const lead = role(\"lead\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [lead] });\n",
        "const closeAns = contract(\"close-ans\", { _tag: t.literal(\"Close\") });\n",
        "const healthArgs = contract(\"health-args\", { repo: t.string({ nonEmpty: true }) });\n",
        "const health = check(\"health.no-regression\", { input: healthArgs });\n",
        "const data = fields({ repo: t.string({ nonEmpty: true }) });\n",
        "const outcome = protocol(\"outcome\", { data, states: [\"closing\", \"closed\"], start: \"closing\", final: [\"closed\"], steps: [\n",
        "  step(\"close\", { from: \"closing\", to: \"closed\", needs: [\n",
        "    answer(lead, closeAns),\n",
        "    anyOf(health({ repo: data.repo }), compareString({ left: data.repo, op: literal(\"eq\"), right: literal(\"telar\") }))\n",
        "  ] })\n",
        "] });\n",
        "const schema: StandardSchema<Record<string, unknown>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => ({ value: (raw ?? {}) as Record<string, unknown> }) } };\n",
        "const fake = defineRunner({ id: \"acme/runner/fake/1\", options: schema,\n",
        "  wake({ seat, prompt, ref }, p) {\n",
        "    const args = ref ? [\"wake-resume\", ref, JSON.stringify(seat.binding)] : [\"wake-new\", seat.seat, JSON.stringify(seat.binding)];\n",
        "    const j = JSON.parse(p.process({ executable: \"fake-agent\", args, stdin: prompt, env: { TELAR_SEAT: `${seat.installation}/${seat.seat}` } }).stdout);\n",
        "    return { ref: j.ref, state: j.state, holder: { runner: \"fake\", thread: j.ref } };\n  },\n",
        "  poll({ ref }, p) { return JSON.parse(p.process({ executable: \"fake-agent\", args: [\"poll\", ref] }).stdout); },\n",
        "  end({ seat, ref }, p) { if (p.process({ executable: \"fake-agent\", args: [\"end\", ref, seat.seat] }).exitCode !== 0) throw new Error(`end ${ref} failed`); },\n});\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\"], runners: [fake],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({\n",
        "    name, roles: [lead], classes: [ops], root: outcome, protocols: [outcome], checks: [health, compareString],\n",
        "    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: \"fake-agent\", argsPrefix: [] }] } } as never },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    #[test]
    fn anyof_closing_wakes_lead_and_closes_without_observer() {
        let w = World::new("host-anyof-closing-wakes-lead");
        write_agent(&w);
        fs::write(w.dir.join("installation.ts"), ANYOF_INST).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = "import { acme as installation } from \"./installation.ts\";\nexport default installation.config({ name: \"acme\", initialCases: [{ kind: \"open\", protocol: \"outcome\", data: { repo: \"telar\" } }], seating: { runner: \"acme/runner/fake/1\", roles: { lead: { manual: false } } } } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        fs::write(&w.mode, "working").unwrap();

        w.host_once();
        assert!(
            w.log_text().contains("WAKE_NEW seat=s-000001"),
            "{}",
            w.log_text()
        );

        let out = w.telar().args(["status", "--json"]).assert().code(0);
        let status: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert_eq!(status["waiting"], json!([]), "{status}");

        let show: Value = serde_json::from_slice(
            &w.telar()
                .env("TELAR_SEAT", "acme/s-000001")
                .args(["show", "--json"])
                .assert()
                .code(0)
                .get_output()
                .stdout,
        )
        .unwrap();
        assert_eq!(show["debts"][0]["waiting"], json!(true), "{show}");

        let ans = w.dir.join("close.json");
        fs::write(&ans, r#"{"_tag":"Close"}"#).unwrap();
        w.telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["answer", "c-000001", ans.to_str().unwrap()])
            .assert()
            .code(0);
        assert!(
            w.payloads("case-closed")
                .iter()
                .any(|p| p["case_id"] == json!("c-000001"))
        );
        w.telar().arg("replay").assert().code(0);
    }

    fn write_post_end_work_agent(w: &World) {
        let agent = format!(
            concat!(
                "#!/bin/sh\nset -eu\nLOG='{}'\nMODE='{}'\nFAIL='{}'\n",
                "if grep -qx \"$1-gone:$2\" \"$FAIL\" 2>/dev/null; then if [ \"$1\" = \"end\" ]; then printf 'END_GONE ref=%s seat=%s\\n' \"$2\" \"$3\" >> \"$LOG\"; rm -rf \"$LOG.ws/$3\"; fi; exit 44; fi\n",
                "if grep -qx \"$1-err:$2\" \"$FAIL\" 2>/dev/null; then exit 42; fi\n",
                "if grep -qx \"$1:$2\" \"$FAIL\" 2>/dev/null; then exit 1; fi\ncase \"$1\" in\n",
                "  wake-new) cat >/dev/null; printf 'WAKE_NEW seat=%s\\n' \"$2\" >> \"$LOG\"; printf '{{\"ref\":\"thread-%s\",\"state\":\"working\"}}\\n' \"${{2#s-00000}}\" ;;\n",
                "  poll) m=\"$(cat \"$MODE\")\"; printf 'POLL ref=%s mode=%s\\n' \"$2\" \"$m\" >> \"$LOG\"\n",
                "    case \"$m\" in\n",
                "      working) printf '{{\"ref\":\"%s\",\"state\":\"working\"}}\\n' \"$2\" ;;\n",
                "      post-end) printf '{{\"ref\":\"%s\",\"state\":\"idle\",\"work\":[{{\"id\":\"w-close\",\"startedAt\":\"2026-11-30T10:00:00.000Z\",\"endedAt\":\"2026-11-30T10:00:05.000Z\",\"evidence\":{{\"readings\":{{\"usd\":1.25}}}}}}]}}\\n' \"$2\" ;;\n",
                "    esac ;;\n",
                "  end) printf 'END ref=%s seat=%s\\n' \"$2\" \"$3\" >> \"$LOG\"; printf 'post-end' > \"$MODE\" ;;\n",
                "esac\n"
            ),
            w.log.display(),
            w.mode.display(),
            w.fail.display()
        );
        write_exec(&w.bin.join("fake-agent"), &agent);
    }

    #[test]
    fn ending_working_seat_records_post_end_poll_work_before_closing() {
        let w = World::new("host-runner-post-end-poll-work");
        write_post_end_work_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"CloseWork"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        w.finish("s-000001", "c-000001");
        w.host_once();

        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|p| p["seat_id"] == json!("s-000001"))
        );
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1, "{works:?}");
        assert_eq!(works[0]["work_id"], json!("w-close"));
        assert_eq!(works[0]["evidence"]["readings"]["usd"], json!(1.25));
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn failing_pre_end_poll_does_not_block_ending_and_closing_seat() {
        let w = World::new("host-runner-pre-end-poll-fail-soft");
        write_post_end_work_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"FailSoft"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        w.finish("s-000001", "c-000001");
        fs::write(&w.fail, "poll:thread-1\n").unwrap();
        w.host_once();

        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|p| p["seat_id"] == json!("s-000001"))
        );
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
        assert!(w.log_text().contains("END ref=thread-1 seat=s-000001"));
        w.telar().arg("replay").assert().code(0);
    }

    const TIMEOUT_INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, empty)] })] });\n",
        "interface Opts { readonly timeoutMs?: number; readonly nonFinite?: boolean; readonly sleepSec?: string; readonly sleeps?: readonly string[]; readonly pollSleepSec?: string; }\n",
        "const schema: StandardSchema<Opts> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => ({ value: (raw ?? {}) as Opts }) } };\n",
        "const slow = defineRunner({ id: \"acme/runner/slow/1\", options: schema,\n",
        "  wake({ options }, p) {\n",
        "    const timeoutMs = options.nonFinite ? Number.POSITIVE_INFINITY : options.timeoutMs;\n",
        "    const list = options.sleeps ?? [options.sleepSec ?? \"10\"];\n",
        "    for (const sec of list) {\n",
        "      p.process({ executable: \"sleep-probe\", args: [sec], ...(timeoutMs !== undefined ? { timeoutMs } : {}) });\n",
        "    }\n",
        "    return { ref: \"thread-1\", state: \"working\" };\n  },\n",
        "  poll({ ref, options }, p) {\n",
        "    if (options.pollSleepSec !== undefined) {\n",
        "      p.process({ executable: \"sleep-probe\", args: [options.pollSleepSec] });\n",
        "    }\n",
        "    return { ref, state: \"working\" };\n  },\n",
        "  end() {},\n});\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\"], runners: [slow],\n",
        "  spec: ({ name }: { readonly name: string }) => installation({\n",
        "    name, roles: [w], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: \"sleep-probe\", argsPrefix: [] }] } } as never },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    fn init_timeout_world_with_seating(
        tag: &str,
        seating_extra: &str,
        options: &str,
    ) -> (World, PathBuf) {
        let w = World::new(tag);
        let spawned = w.dir.join("spawned.marker");
        let probe = format!(
            "#!/bin/sh\nset -eu\ntouch '{}'\nexec sleep \"$1\"\n",
            spawned.display()
        );
        write_exec(&w.bin.join("sleep-probe"), &probe);
        fs::write(w.dir.join("installation.ts"), TIMEOUT_INST).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = format!(
            "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Timeout\" }} }}], seating: {{ runner: \"acme/runner/slow/1\", {seating_extra}options: {options}, roles: {{ worker: {{ manual: false }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        (w, spawned)
    }

    fn init_timeout_world(tag: &str, options: &str) -> (World, PathBuf) {
        init_timeout_world_with_seating(tag, "", options)
    }

    #[test]
    fn runner_process_timeout_ms_bounds_child_and_rejects_zero() {
        let (w_two, spawned_two) = init_timeout_world(
            "host-runner-timeout-2000",
            r#"{timeoutMs:2000,sleepSec:"10"}"#,
        );
        let start = Instant::now();
        let failure = w_two.seat_failure("s-000001");
        let elapsed = start.elapsed();
        assert!(
            spawned_two.exists(),
            "expected child to spawn before timing out"
        );
        assert!(
            failure.contains("process timed out after 2000ms"),
            "unexpected failure: {failure}"
        );
        assert!(
            elapsed >= Duration::from_millis(1_500) && elapsed < Duration::from_secs(8),
            "expected ~2s timeout, elapsed={elapsed:?}"
        );

        let (w_zero, spawned_zero) =
            init_timeout_world("host-runner-timeout-zero", r#"{timeoutMs:0,sleepSec:"10"}"#);
        let start = Instant::now();
        let failure = w_zero.seat_failure("s-000001");
        let elapsed = start.elapsed();
        assert!(
            !spawned_zero.exists(),
            "timeoutMs: 0 must be rejected before spawning"
        );
        assert!(
            failure.contains("process request timeoutMs must be at least 1"),
            "unexpected failure: {failure}"
        );
        assert!(
            elapsed < Duration::from_secs(6),
            "timeoutMs: 0 should fail immediately, elapsed={elapsed:?}"
        );
    }

    #[test]
    fn runner_process_timeout_ms_clamps_large_values_and_rejects_non_finite() {
        let (w_large, spawned_large) = init_timeout_world(
            "host-runner-timeout-1e20",
            r#"{timeoutMs:1e20,sleepSec:"0"}"#,
        );
        let stderr = w_large.host_once_stderr();
        assert!(
            stderr.is_empty(),
            "expected 1e20 to clamp and run: {stderr}"
        );
        assert!(
            spawned_large.exists(),
            "expected child to spawn under clamped 1e20 timeout"
        );
        assert_eq!(w_large.seat_trail_ref("s-000001"), json!("thread-1"));

        let (w_inf, spawned_inf) = init_timeout_world(
            "host-runner-timeout-inf",
            r#"{nonFinite:true,sleepSec:"10"}"#,
        );
        let failure = w_inf.seat_failure("s-000001");
        assert!(
            !spawned_inf.exists(),
            "non-finite timeoutMs must be rejected before spawning"
        );
        assert!(
            failure.contains("invalid process request"),
            "unexpected failure: {failure}"
        );
    }

    #[test]
    fn wake_timeout_ms_bounds_multi_child_wake_and_allows_raised_budget() {
        let (w_tight, _) = init_timeout_world_with_seating(
            "host-wake-timeout-tight",
            "wakeTimeoutMs: 1000, ",
            r#"{sleeps:["0.2","5"]}"#,
        );
        let start = Instant::now();
        let failure = w_tight.seat_failure("s-000001");
        let elapsed = start.elapsed();
        assert!(
            failure.contains("process timed out after 1000ms"),
            "unexpected failure: {failure}"
        );
        assert!(failure.contains("ran: sleep-probe 0.2"), "{failure}");
        assert!(failure.contains("(running at deadline)"), "{failure}");
        assert!(
            elapsed >= Duration::from_millis(800) && elapsed < Duration::from_secs(5),
            "expected ~1s tight wake timeout, elapsed={elapsed:?}"
        );

        let (w_raised, _) = init_timeout_world_with_seating(
            "host-wake-timeout-raised",
            "wakeTimeoutMs: 5000, ",
            r#"{sleeps:["0.6","0.6"],timeoutMs:15000}"#,
        );
        let stderr = w_raised.host_once_stderr();
        assert!(stderr.is_empty(), "expected raised wake to pass: {stderr}");
        assert_eq!(w_raised.seat_trail_ref("s-000001"), json!("thread-1"));
    }

    #[test]
    fn child_process_cannot_outlive_remaining_wake_deadline() {
        let (w, _) = init_timeout_world_with_seating(
            "host-wake-remaining-clamp",
            "wakeTimeoutMs: 1200, ",
            r#"{sleeps:["0.9","5"],timeoutMs:5000}"#,
        );
        let failure = w.seat_failure("s-000001");
        assert!(
            failure.contains("process timed out after 1200ms"),
            "unexpected failure: {failure}"
        );
        assert!(failure.contains("ran: sleep-probe 0.9"), "{failure}");
        assert!(failure.contains("sleep-probe 5"), "{failure}");
        assert!(failure.contains("(running at deadline)"), "{failure}");
        let second_dur = failure
            .split_once("sleep-probe 5 ")
            .and_then(|(_, rest)| rest.split_once("s (running at deadline)"))
            .and_then(|(num, _)| num.parse::<f64>().ok())
            .unwrap_or_else(|| panic!("missing second child duration in: {failure}"));
        assert!(
            second_dur <= 0.6,
            "second child must only get remaining ~0.3s, not a fresh budget; got {second_dur}s in {failure}"
        );
    }

    #[test]
    fn poll_timeout_ms_bounds_runner_poll() {
        let (w, _) = init_timeout_world_with_seating(
            "host-poll-timeout",
            "wakeTimeoutMs: 5000, pollTimeoutMs: 1000, ",
            r#"{sleeps:[],pollSleepSec:"5"}"#,
        );
        let wake_stderr = w.host_once_stderr();
        assert!(wake_stderr.is_empty(), "{wake_stderr}");
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        let start = Instant::now();
        let failure = w.seat_failure("s-000001");
        let elapsed = start.elapsed();
        assert!(
            failure.contains(
                "RUNNER_ERROR: runner:poll: process_error: process timed out after 1000ms"
            ),
            "unexpected poll failure: {failure}"
        );
        assert!(failure.contains("ran: sleep-probe 5"), "{failure}");
        assert!(failure.contains("(running at deadline)"), "{failure}");
        assert!(
            elapsed >= Duration::from_millis(800) && elapsed < Duration::from_secs(5),
            "expected ~1s poll timeout, elapsed={elapsed:?}"
        );
    }

    #[test]
    fn telar_check_validates_wake_and_poll_timeout_ms() {
        let (w, _) = init_timeout_world_with_seating(
            "host-check-timeouts",
            "wakeTimeoutMs: 1000, pollTimeoutMs: 300000, ",
            "{sleeps:[]}",
        );
        w.telar().arg("check").assert().code(0);
        let write_cfg = |seating_extra: &str| {
            let cfg = format!(
                "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Timeout\" }} }}], seating: {{ runner: \"acme/runner/slow/1\", {seating_extra}roles: {{ worker: {{ manual: false }} }} }} }} as never);\n"
            );
            fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        };
        write_cfg("wakeTimeoutMs: 300000, pollTimeoutMs: 1000, ");
        w.telar().arg("check").assert().code(0);

        for field in ["wakeTimeoutMs", "pollTimeoutMs"] {
            for bad in [
                "0",
                "-1",
                "999",
                "300001",
                "1000.5",
                "\"60000\"",
                "null",
                "Number.NaN",
                "Number.POSITIVE_INFINITY",
            ] {
                write_cfg(&format!("{field}: {bad}, "));
                let out = w.telar().arg("check").assert().code(1);
                let refusal = parse_refusal(&out.get_output().stdout);
                assert_eq!(
                    refusal["code"],
                    json!("INVALID_SEATING"),
                    "{field}={bad}: {refusal}"
                );
                let msg = refusal["message"].as_str().unwrap();
                assert!(
                    msg.contains(&format!("seating.{field}")),
                    "{field}={bad}: {msg}"
                );
            }
        }
    }

    #[test]
    fn telar_check_refuses_explicit_null_timeout_when_installation_sets_defaults() {
        let w = World::new("host-check-default-timeout-null");
        let inst = TIMEOUT_INST.replace(
            "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\"], runners: [slow],",
            "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\"], runners: [slow], seating: { wakeTimeoutMs: 2000, pollTimeoutMs: 3000 },",
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let write_cfg = |seating_extra: &str| {
            let cfg = format!(
                "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Defaults\" }} }}], seating: {{ runner: \"acme/runner/slow/1\", {seating_extra}roles: {{ worker: {{ manual: false }} }} }} }} as never);\n"
            );
            fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        };

        write_cfg("");
        w.telar().arg("check").assert().code(0);
        write_cfg("wakeTimeoutMs: undefined, pollTimeoutMs: undefined, ");
        w.telar().arg("check").assert().code(0);

        for field in ["wakeTimeoutMs", "pollTimeoutMs"] {
            write_cfg(&format!("{field}: null, "));
            let out = w.telar().arg("check").assert().code(1);
            let refusal = parse_refusal(&out.get_output().stdout);
            assert_eq!(
                refusal["code"],
                json!("INVALID_SEATING"),
                "{field}=null: {refusal}"
            );
            let msg = refusal["message"].as_str().unwrap();
            assert!(
                msg.contains(&format!("seating.{field}")),
                "{field}=null: {msg}"
            );
        }
    }

    fn expire_runner_backoff(w: &World, seat: &str) {
        let path = w.xdg[2].join("telar/acme/runner-errors.json");
        let mut map: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        map[seat]["nextRetryAtMs"] = json!(0);
        fs::write(&path, serde_json::to_string_pretty(&map).unwrap()).unwrap();
    }

    fn watch_env(w: &World) -> WatchEnv {
        WatchEnv {
            cwd: w.dir.clone(),
            xdg_config: w.xdg[0].clone(),
            xdg_data: w.xdg[1].clone(),
            xdg_state: w.xdg[2].clone(),
            seat: None,
        }
    }

    pub(crate) fn host_pass_at(w: &World, clock: &mut ManualClock, at_ms: i64) -> String {
        clock.set(TimestampMs::new(at_ms));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = host_once_with_clock(watch_env(w), clock, &mut out, &mut err).unwrap();
        assert_eq!(
            code,
            ExitCode::SUCCESS,
            "stdout={} stderr={}",
            String::from_utf8_lossy(&out),
            String::from_utf8_lossy(&err)
        );
        String::from_utf8(err).unwrap()
    }

    pub(crate) fn write_backoff_agent(w: &World) -> PathBuf {
        let bin = w.bin.join("backoff-agent");
        let counter = w.dir.join("attempt-counter.txt");
        let script = format!(
            concat!(
                "#!/bin/sh\nset -eu\nLOG='{}'\nMODE='{}'\nFAIL='{}'\nCNT='{}'\nEV='{}'\n",
                "if [ \"$1\" = 'events' ]; then cat \"$EV\" 2>/dev/null || printf '[]\\n'; exit 0; fi\n",
                "n=$(cat \"$CNT\" 2>/dev/null || printf '0')\nn=$((n + 1))\nprintf '%s' \"$n\" > \"$CNT\"\n",
                "printf 'CALL op=%s arg=%s n=%s\\n' \"$1\" \"$2\" \"$n\" >> \"$LOG\"\n",
                "if grep -qx \"$1:$2\" \"$FAIL\" 2>/dev/null; then\n",
                "  printf 'connection refused for %s seat s-000001 after %sms; ran: backoff-agent %s 0.%ss\\n' \"$2\" \"$((n * 100))\" \"$1\" \"$n\" >&2\n",
                "  exit 1\n",
                "fi\n",
                "custom=$(grep -m1 \"^$1:$2=\" \"$FAIL\" 2>/dev/null || true)\n",
                "if [ -n \"$custom\" ]; then\n",
                "  printf '%s\\n' \"${{custom#*=}}\" >&2\n",
                "  exit 1\n",
                "fi\n",
                "case \"$1\" in\n",
                "  wake-new) cat >/dev/null; printf '{{\"ref\":\"thread-%s\",\"state\":\"working\"}}\\n' \"${{2#s-00000}}\" ;;\n",
                "  wake-resume) cat >/dev/null; printf '{{\"ref\":\"%s\",\"state\":\"working\"}}\\n' \"$2\" ;;\n",
                "  poll) if [ -f \"$MODE.$2\" ]; then cat \"$MODE.$2\"; exit 0; fi; m=\"$(cat \"$MODE\" 2>/dev/null || printf 'working')\"; printf '{{\"ref\":\"%s\",\"state\":\"%s\"}}\\n' \"$2\" \"$m\" ;;\n",
                "  end) printf 'END ref=%s seat=%s\\n' \"$2\" \"$3\" >> \"$LOG\" ;;\n",
                "esac\n"
            ),
            w.log.display(),
            w.mode.display(),
            w.fail.display(),
            counter.display(),
            w.events.display()
        );
        write_exec(&bin, &script);
        bin
    }

    pub(crate) const BACKOFF_INST: &str = concat!(
        "import { RunnerError, answer, contract, defineClass, defineInstallation, defineRunner, defineSource, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const u = role(\"user\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w, u] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, empty)] })] });\n",
        "interface Opts { readonly bin: string; }\n",
        "const schema: StandardSchema<Opts> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => ({ value: raw as Opts }) } };\n",
        "const text: StandardSchema<string> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => typeof raw === \"string\" ? { value: raw } : { issues: [{ message: \"str\" }] } } };\n",
        "const fake = defineRunner({ id: \"acme/runner/fake/1\", options: schema,\n",
        "  wake({ seat, prompt, ref, options }, p) {\n",
        "    const args = ref ? [\"wake-resume\", ref] : [\"wake-new\", seat.seat];\n",
        "    const out = p.process({ executable: options.bin, args, stdin: prompt });\n",
        "    if (out.exitCode !== 0) {\n",
        "      const msg = out.stderr.trim() || \"wake failed\";\n",
        "      const eq = msg.indexOf(\"==\");\n",
        "      if (eq > 0) throw new RunnerError(msg.slice(0, eq), msg.slice(eq + 2));\n",
        "      throw new Error(msg);\n",
        "    }\n",
        "    const j = JSON.parse(out.stdout);\n",
        "    return { ref: j.ref, state: j.state, holder: { runner: \"fake\", thread: j.ref } };\n  },\n",
        "  poll({ ref, options }, p) {\n",
        "    const out = p.process({ executable: options.bin, args: [\"poll\", ref] });\n",
        "    if (out.exitCode !== 0) throw new Error(out.stderr.trim() || \"poll failed\");\n",
        "    return JSON.parse(out.stdout);\n  },\n",
        "  end({ seat, ref, options }, p) {\n",
        "    const out = p.process({ executable: options.bin, args: [\"end\", ref, seat.seat] });\n",
        "    if (out.exitCode !== 0) throw new Error(out.stderr.trim() || \"end failed\");\n  },\n});\n",
        "const more = defineSource({ id: \"acme/source/more/1\", options: schema, event: { title: text },\n",
        "  poll: ({ options }, p) => JSON.parse(p.process({ executable: options.bin, args: [\"events\", \"-\"] }).stdout) });\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\"], runners: [fake], sources: [more],\n",
        "  spec: ({ name, grants, bindings }: { readonly name: string; readonly grants?: Record<string, unknown>; readonly bindings?: Record<string, unknown> }) => installation({\n",
        "    name, roles: [w, u], classes: [ops], root: work, protocols: [work],\n",
        "    roster: { seating: {}, caps: {}, grants: (grants ?? {}) as never, ...(bindings ? { bindings: bindings as never } : {}) },\n",
        "  }) });\nexport const { declare, call } = acme;\n",
    );

    fn init_backoff_world_with(tag: &str, poll_ms: u64, extra: &str) -> World {
        let w = World::new(tag);
        let bin = write_backoff_agent(&w);
        fs::write(w.dir.join("installation.ts"), BACKOFF_INST).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let bin_str = serde_json::to_string(&bin.to_string_lossy().into_owned()).unwrap();
        let cfg = format!(
            "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{ name: \"acme\", pollIntervalMs: {poll_ms}, {extra}grants: {{ acme: {{ process: [{{ executable: {bin_str}, argsPrefix: [] }}] }} }}, initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Unreachable\" }} }}], sources: {{ more: {{ source: \"acme/source/more/1\", options: {{ bin: {bin_str} }}, opens: {{ protocol: \"work\", data: {{}} }} }} }}, seating: {{ runner: \"acme/runner/fake/1\", options: {{ bin: {bin_str} }}, roles: {{ worker: {{ manual: false }}, user: {{ manual: true }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        fs::write(&w.mode, "working").unwrap();
        w
    }

    fn init_backoff_world(tag: &str, poll_ms: u64) -> World {
        init_backoff_world_with(tag, poll_ms, "")
    }

    pub(crate) fn runner_errors_json(w: &World) -> Value {
        let path = w.xdg[2].join("telar/acme/runner-errors.json");
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    fn stuck_notices_json(w: &World) -> Value {
        let path = w.xdg[2].join("telar/acme/stuck-notices.json");
        fs::read_to_string(path)
            .ok()
            .map_or_else(|| json!({}), |raw| serde_json::from_str(&raw).unwrap())
    }

    pub(crate) fn count_calls(w: &World, op: &str) -> usize {
        let needle = format!("CALL op={op} ");
        w.log_text()
            .lines()
            .filter(|l| l.starts_with(&needle))
            .count()
    }

    fn real_now_ms() -> i64 {
        let grant = GrantIssuer::new(vec![PowerKind::Clock])
            .issue(PowerKind::Clock)
            .unwrap();
        ClockPower::from_grant(grant).unwrap().now_utc_ms().as_i64()
    }

    pub(crate) fn run_runner_backoff_skips_attempts_inside_window() {
        let w = init_backoff_world("runner-backoff-window", 5_000);
        let t0 = 1_796_800_000_000_i64;
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");
        assert_eq!(count_calls(&w, "wake-new"), 1);

        fs::write(&w.fail, "poll:thread-1\n").unwrap();
        assert_ne!(host_pass_at(&w, &mut clock, t0.saturating_add(1_000)), "");
        assert_eq!(count_calls(&w, "poll"), 1);
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["nextRetryAtMs"],
            json!(t0.saturating_add(6_000))
        );

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(2_000)), "");
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(5_999)), "");
        assert_eq!(count_calls(&w, "poll"), 1);

        drop(host_pass_at(&w, &mut clock, t0.saturating_add(6_000)));
        assert_eq!(count_calls(&w, "poll"), 2);
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["nextRetryAtMs"],
            json!(t0.saturating_add(16_000))
        );

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(15_999)), "");
        assert_eq!(count_calls(&w, "poll"), 2);

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(16_000)), "");
        assert_eq!(count_calls(&w, "poll"), 3);
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["nextRetryAtMs"],
            json!(t0.saturating_add(36_000))
        );

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(35_999)), "");
        assert_eq!(count_calls(&w, "poll"), 3);
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(36_000)), "");
        assert_eq!(count_calls(&w, "poll"), 4);

        assert_wake_backoff_retries_and_recovers(t0);
    }

    fn assert_wake_backoff_retries_and_recovers(t0: i64) {
        let w = init_backoff_world("runner-backoff-wake-window", 5_000);
        fs::write(&w.fail, "wake-new:s-000001\n").unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_ne!(host_pass_at(&w, &mut clock, t0), "");
        assert_eq!(count_calls(&w, "wake-new"), 1);
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(4_999)), "");
        assert_eq!(count_calls(&w, "wake-new"), 1);
        let p2 = host_pass_at(&w, &mut clock, t0.saturating_add(5_000));
        assert_eq!(count_calls(&w, "wake-new"), 2);
        assert!(p2.contains("STUCK_NOTICE "), "{p2}");
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["nextRetryAtMs"],
            json!(t0.saturating_add(15_000))
        );
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(14_999)), "");
        assert_eq!(count_calls(&w, "wake-new"), 2);
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(15_000)), "");
        assert_eq!(count_calls(&w, "wake-new"), 3);
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["nextRetryAtMs"],
            json!(t0.saturating_add(35_000))
        );
        fs::remove_file(&w.fail).unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(34_999)), "");
        assert_eq!(count_calls(&w, "wake-new"), 3);
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(35_000)), "");
        assert_eq!(count_calls(&w, "wake-new"), 4);
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));
        assert_eq!(w.turn_phase("s-000001"), json!("woken"));
        assert_eq!(runner_errors_json(&w), json!({}));
        assert_eq!(stuck_notices_json(&w), json!({}));
    }

    pub(crate) fn run_runner_failure_surfaces_once_as_stuck_notice() {
        let w = init_backoff_world("runner-failure-surfaces-once", 5_000);
        let t0 = 1_796_800_000_000_i64;
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");

        fs::write(&w.fail, "poll:thread-1\n").unwrap();
        let mut all_lines = Vec::new();
        for offset in [1_000, 2_000, 6_000, 10_000, 16_000, 36_000, 76_000, 156_000] {
            let stderr = host_pass_at(&w, &mut clock, t0.saturating_add(offset));
            all_lines.extend(stderr.lines().map(ToOwned::to_owned));
        }

        let err_count = all_lines
            .iter()
            .filter(|l| l.starts_with("seat s-000001:"))
            .count();
        let stuck_lines: Vec<&String> = all_lines
            .iter()
            .filter(|l| l.starts_with("STUCK_NOTICE "))
            .collect();
        assert_eq!(err_count, 1, "all={all_lines:?}");
        assert_eq!(stuck_lines.len(), 1, "all={all_lines:?}");
        assert!(
            stuck_lines[0].contains("reason=runner failed (poll):"),
            "{stuck_lines:?}"
        );
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["consecutiveFailures"],
            json!(6)
        );
        assert!(stuck_notices_json(&w).get("runner:s-000001").is_some());
        let trail_notices = w
            .payloads("message-recorded")
            .into_iter()
            .filter(|p| p["message_kind"] == json!("stuck-notice"))
            .count();
        assert_eq!(trail_notices, 1);
    }

    fn assert_status_json_shows_runner_failure(w: &World) {
        let raw = String::from_utf8(
            w.telar()
                .args(["status", "--json"])
                .assert()
                .code(0)
                .get_output()
                .stdout
                .clone(),
        )
        .unwrap();
        assert!(
            !raw.contains("s-000001")
                && !raw.contains("thread-1")
                && !raw.contains("connection refused"),
            "{raw}"
        );
        let doc: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(doc["running"], json!([]));
        assert_eq!(doc["stuck"].as_array().unwrap().len(), 1, "{doc}");
        assert_eq!(doc["stuck"][0]["case"], json!("c-000001"));
        assert_eq!(doc["stuck"][0]["role"], json!("worker"));
        let reason = doc["stuck"][0]["reason"].as_str().unwrap();
        assert_eq!(
            reason,
            "runner failed (poll): HANDLER_ERROR; inspect host.log or telar case <id>"
        );
        let errs = doc["instances"][0]["runnerErrors"].as_array().unwrap();
        assert_eq!(errs.len(), 1, "{doc}");
        assert_eq!(errs[0]["role"], json!("worker"));
        assert_eq!(errs[0]["operation"], json!("poll"));
        assert_eq!(errs[0]["consecutiveFailures"], json!(2));
        assert_eq!(
            errs[0]["message"],
            json!("runner poll failed; inspect host.log or telar case <id>")
        );
    }

    fn assert_status_text_and_check_show_runner_failure(w: &World) {
        let text = String::from_utf8(
            w.telar()
                .args(["status"])
                .assert()
                .code(0)
                .get_output()
                .stdout
                .clone(),
        )
        .unwrap();
        assert!(
            text.contains("runner error")
                && text.contains("runner failed (poll): HANDLER_ERROR")
                && text.contains("2 failures"),
            "{text}"
        );
        assert!(
            !text.contains("s-000001")
                && !text.contains("thread-1")
                && !text.contains("connection refused"),
            "{text}"
        );
        let check_out = w
            .telar()
            .args(["status", "--check", "--json"])
            .assert()
            .code(1);
        let check_doc: Value = serde_json::from_slice(&check_out.get_output().stdout).unwrap();
        let checks = check_doc["instances"][0]["checks"].as_array().unwrap();
        assert!(
            checks
                .iter()
                .any(|c| c["name"] == json!("runner") && c["ok"] == json!(false)),
            "{checks:?}"
        );
    }

    pub(crate) fn run_runner_failure_in_status_and_check() {
        let w = init_backoff_world("runner-failure-status", 5_000);
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");

        fs::write(&w.fail, "poll:thread-1\n").unwrap();
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(1_000)).contains("seat s-000001:"));
        let first_json: Value = serde_json::from_slice(
            &w.telar()
                .args(["status", "--json"])
                .assert()
                .code(0)
                .get_output()
                .stdout,
        )
        .unwrap();
        assert_eq!(first_json["stuck"], json!([]));
        assert!(first_json["instances"][0].get("runnerErrors").is_none());
        w.telar().args(["status", "--check"]).assert().code(0);

        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(6_000)).contains("STUCK_NOTICE "));
        assert_status_json_shows_runner_failure(&w);
        assert_status_text_and_check_show_runner_failure(&w);
    }

    pub(crate) fn run_runner_success_clears_failure_state() {
        let w = init_backoff_world("runner-success-clears", 5_000);
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");

        fs::write(&w.fail, "poll:thread-1\n").unwrap();
        drop(host_pass_at(&w, &mut clock, t0.saturating_add(1_000)));
        drop(host_pass_at(&w, &mut clock, t0.saturating_add(6_000)));
        assert!(runner_errors_json(&w).get("s-000001").is_some());
        assert!(stuck_notices_json(&w).get("runner:s-000001").is_some());
        w.telar().args(["status", "--check"]).assert().code(1);

        fs::remove_file(&w.fail).unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(16_000)), "");
        assert_eq!(runner_errors_json(&w), json!({}));
        assert!(stuck_notices_json(&w).get("runner:s-000001").is_none());

        let before = count_calls(&w, "poll");
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(16_001)), "");
        assert_eq!(count_calls(&w, "poll"), before.saturating_add(1));

        let doc: Value = serde_json::from_slice(
            &w.telar()
                .args(["status", "--json"])
                .assert()
                .code(0)
                .get_output()
                .stdout,
        )
        .unwrap();
        assert_eq!(doc["stuck"], json!([]));
        assert!(doc["instances"][0].get("runnerErrors").is_none());
        w.telar().args(["status", "--check"]).assert().code(0);
    }

    pub(crate) fn run_retire_bypasses_runner_backoff() {
        let w = init_backoff_world("retire-bypasses-backoff", 60_000);
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");
        w.finish("s-000001", "c-000001");

        fs::write(&w.fail, "end:thread-1\n").unwrap();
        let p1 = host_pass_at(&w, &mut clock, t0);
        assert!(p1.contains("seat s-000001:"), "{p1}");
        assert_eq!(count_calls(&w, "end"), 1);
        let retry_at: i64 =
            serde_json::from_value(runner_errors_json(&w)["s-000001"]["nextRetryAtMs"].clone())
                .unwrap();
        assert!(retry_at >= t0.saturating_add(60_000));

        fs::remove_file(&w.fail).unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(1_000)), "");
        assert_eq!(count_calls(&w, "end"), 1);
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        let retired = w.telar().args(["retire", "acme"]).assert().code(0);
        let stdout = String::from_utf8(retired.get_output().stdout.clone()).unwrap();
        assert!(stdout.contains("CLOSED s-000001"), "{stdout}");
        assert!(stdout.contains("RETIRED acme"), "{stdout}");
        assert_eq!(count_calls(&w, "end"), 2);
        assert_eq!(runner_errors_json(&w), json!({}));
    }

    #[test]
    fn ended_seat_with_unreachable_poll_and_end_backs_off_and_fails_status_check() {
        let w = init_backoff_world("ended-seat-poll-and-end-fail", 5_000);
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");
        w.finish("s-000001", "c-000001");

        fs::write(&w.fail, "poll:thread-1\nend:thread-1\n").unwrap();
        let p1 = host_pass_at(&w, &mut clock, t0);
        assert_eq!(
            p1.lines()
                .filter(|l| l.starts_with("seat s-000001:"))
                .count(),
            1,
            "{p1}"
        );
        assert_eq!(count_calls(&w, "poll"), 1);
        assert_eq!(count_calls(&w, "end"), 1);
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["operation"],
            json!("end")
        );
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["consecutiveFailures"],
            json!(1)
        );

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(1_000)), "");
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(4_999)), "");
        assert_eq!(count_calls(&w, "poll"), 1);
        assert_eq!(count_calls(&w, "end"), 1);

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(5_000)), "");
        assert_eq!(count_calls(&w, "end"), 2);
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["consecutiveFailures"],
            json!(2)
        );
        w.telar().args(["status", "--check"]).assert().code(1);
    }

    #[test]
    fn idle_persistent_seat_delivers_runner_notice_once_case_opens() {
        let w = init_backoff_world_with(
            "idle-persistent-seat-notice",
            5_000,
            "bindings: { worker: { by: \"all\" } }, ",
        );
        let t0 = 1_796_800_000_000_i64;
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");
        w.finish("s-000001", "c-000001");

        fs::write(&w.fail, "poll:thread-1\n").unwrap();
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(1_000)).contains("seat s-000001:"));
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(6_000)), "");
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["consecutiveFailures"],
            json!(2)
        );
        assert!(
            runner_errors_json(&w)["s-000001"]
                .get("notifiedEpisode")
                .is_none()
        );

        fs::write(
            &w.events,
            r#"[{"key":"e2","at":"2026-01-01T00:00:00.000Z","data":{"title":"Late"}}]"#,
        )
        .unwrap();
        let p3 = host_pass_at(&w, &mut clock, t0.saturating_add(16_000));
        assert!(p3.contains("STUCK_NOTICE "), "{p3}");
        assert!(p3.contains("c-000002"), "{p3}");
        assert!(
            runner_errors_json(&w)["s-000001"]
                .get("notifiedEpisode")
                .is_some()
        );
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(36_000)), "");
    }

    #[test]
    fn wake_outage_across_digest_change_emits_one_stuck_notice() {
        let w = init_backoff_world_with(
            "wake-outage-digest-change",
            5_000,
            "bindings: { worker: { by: \"all\" } }, ",
        );
        let t0 = 1_796_800_000_000_i64;
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        fs::write(&w.fail, "wake-new:s-000001\n").unwrap();

        let p1 = host_pass_at(&w, &mut clock, t0);
        assert!(
            p1.contains("seat s-000001:") && !p1.contains("STUCK_NOTICE "),
            "{p1}"
        );

        fs::write(
            &w.events,
            r#"[{"key":"e2","at":"2026-01-01T00:00:00.000Z","data":{"title":"Second"}}]"#,
        )
        .unwrap();
        let p2 = host_pass_at(&w, &mut clock, t0.saturating_add(1_000));
        assert!(
            p2.contains("STUCK_NOTICE ") && !p2.contains("seat s-000001:"),
            "{p2}"
        );

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(11_000)), "");
        assert_eq!(w.turn_phase("s-000001"), json!("stuck"));
        let trail_notices = w
            .payloads("message-recorded")
            .into_iter()
            .filter(|p| p["message_kind"] == json!("stuck-notice"))
            .count();
        assert_eq!(trail_notices, 1);
    }

    #[test]
    fn followup_wake_failure_clears_on_working_poll_and_due_recovery() {
        let w = init_backoff_world_with(
            "followup-wake-recovery",
            5_000,
            "bindings: { worker: { by: \"all\" } }, ",
        );
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");
        fs::write(&w.mode, "idle").unwrap();
        fs::write(
            &w.events,
            r#"[{"key":"e2","at":"2026-01-01T00:00:00.000Z","data":{"title":"More"}}]"#,
        )
        .unwrap();
        fs::write(&w.fail, "wake-resume:thread-1\n").unwrap();

        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(1_000)).contains("seat s-000001:"));
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(6_000)).contains("STUCK_NOTICE "));
        assert_eq!(w.turn_phase("s-000001"), json!("stuck"));
        w.telar().args(["status", "--check"]).assert().code(1);

        let polls_before = count_calls(&w, "poll");
        let wakes_before = count_calls(&w, "wake-resume");
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(7_000)), "");
        assert_eq!(count_calls(&w, "poll"), polls_before);
        assert_eq!(count_calls(&w, "wake-resume"), wakes_before);
        w.telar().args(["status", "--check"]).assert().code(1);

        fs::write(&w.mode, "working").unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(16_000)), "");
        assert_eq!(runner_errors_json(&w), json!({}));
        assert_eq!(stuck_notices_json(&w), json!({}));
        assert_eq!(w.turn_phase("s-000001"), json!("clear"));
        w.telar().args(["status", "--check"]).assert().code(0);

        fs::write(&w.mode, "idle").unwrap();
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(17_000)).contains("seat s-000001:"));
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(22_000)).contains("STUCK_NOTICE "));
        fs::remove_file(&w.fail).unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(32_000)), "");
        assert_eq!(w.turn_phase("s-000001"), json!("woken"));
        assert_eq!(runner_errors_json(&w), json!({}));
        assert_eq!(stuck_notices_json(&w), json!({}));
        w.telar().args(["status", "--check"]).assert().code(0);
    }

    #[test]
    fn followup_wake_failure_clears_on_idle_poll_when_work_clears() {
        let w = init_backoff_world_with(
            "followup-wake-idle-poll-clears",
            5_000,
            "bindings: { worker: { by: \"all\" } }, ",
        );
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");
        fs::write(&w.mode, "idle").unwrap();
        fs::write(
            &w.events,
            r#"[{"key":"e2","at":"2026-01-01T00:00:00.000Z","data":{"title":"More"}}]"#,
        )
        .unwrap();
        fs::write(&w.fail, "wake-resume:thread-1\n").unwrap();

        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(1_000)).contains("seat s-000001:"));
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(6_000)).contains("STUCK_NOTICE "));
        w.telar().args(["status", "--check"]).assert().code(1);

        w.finish("s-000001", "c-000001");
        w.finish("s-000001", "c-000002");
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(7_000)), "");
        assert_eq!(runner_errors_json(&w), json!({}));
        assert_eq!(stuck_notices_json(&w), json!({}));
        assert_eq!(w.turn_phase("s-000001"), json!("clear"));
        w.telar().args(["status", "--check"]).assert().code(0);
    }

    #[test]
    fn initial_wake_opaque_uuid_never_leaks_into_status() {
        let w = init_backoff_world("initial-wake-opaque-uuid", 5_000);
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        let uuid = "9ac6b9b1-f1a2-4411-8024-b33de666ef54";
        let raw_code = "THREAD_9AC6B9B1F1A244118024B33DE666EF54";
        fs::write(
            &w.fail,
            format!("wake-new:s-000001={raw_code}==could not initialize thread {uuid}\n"),
        )
        .unwrap();
        assert!(host_pass_at(&w, &mut clock, t0).contains(uuid));
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(5_000)).contains("STUCK_NOTICE "));

        let raw = String::from_utf8(
            w.telar()
                .args(["status", "--json"])
                .assert()
                .code(0)
                .get_output()
                .stdout
                .clone(),
        )
        .unwrap();
        let text = String::from_utf8(
            w.telar()
                .args(["status"])
                .assert()
                .code(0)
                .get_output()
                .stdout
                .clone(),
        )
        .unwrap();
        assert!(
            !raw.contains(uuid)
                && !text.contains(uuid)
                && !raw.contains(raw_code)
                && !text.contains(raw_code),
            "{raw}\n{text}"
        );
        let doc: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            doc["instances"][0]["runnerErrors"][0]["code"],
            json!("RUNNER_ERROR")
        );
        assert_eq!(
            doc["stuck"][0]["reason"],
            json!("runner failed (wake): RUNNER_ERROR; inspect host.log or telar case <id>")
        );
        w.telar().args(["status", "--check"]).assert().code(1);
    }

    #[test]
    fn changed_wake_error_restarts_streak_and_logs_once() {
        let w = init_backoff_world("changed-wake-error-streak", 5_000);
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        fs::write(&w.fail, "wake-new:s-000001=error alpha\n").unwrap();
        assert!(host_pass_at(&w, &mut clock, t0).contains("error alpha"));
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(5_000)).contains("STUCK_NOTICE "));
        assert_eq!(w.turn_phase("s-000001"), json!("stuck"));
        w.telar().args(["status", "--check"]).assert().code(1);

        fs::write(&w.fail, "wake-new:s-000001=error beta\n").unwrap();
        let p3 = host_pass_at(&w, &mut clock, t0.saturating_add(15_000));
        assert!(
            p3.contains("seat s-000001:")
                && p3.contains("error beta")
                && !p3.contains("STUCK_NOTICE "),
            "{p3}"
        );
        assert_eq!(w.turn_phase("s-000001"), json!("wake-failed"));
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["consecutiveFailures"],
            json!(1)
        );
        assert_eq!(stuck_notices_json(&w), json!({}));
        w.telar().args(["status", "--check"]).assert().code(0);

        let p4 = host_pass_at(&w, &mut clock, t0.saturating_add(20_000));
        assert!(
            p4.contains("STUCK_NOTICE ") && p4.contains("error beta"),
            "{p4}"
        );
        assert_eq!(w.turn_phase("s-000001"), json!("stuck"));
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["consecutiveFailures"],
            json!(2)
        );
        w.telar().args(["status", "--check"]).assert().code(1);
    }

    #[test]
    fn host_records_woken_cases_on_work_for_unbound_seats() {
        let unbound = World::new("host-work-cases-unbound");
        write_agent(&unbound);
        init(
            &unbound,
            r#"name:"acme",bindings:{worker:{by:"all"}},initialCases:[{kind:"open",protocol:"work",data:{title:"One"}},{kind:"open",protocol:"work",data:{title:"Two"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        unbound.host_once();
        fs::write(&unbound.mode, "work").unwrap();
        unbound.host_once();
        let unbound_work = unbound.payloads("work-recorded");
        assert_eq!(unbound_work.len(), 1);
        assert_eq!(
            unbound_work[0]["cases"],
            json!(["c-000001", "c-000002"]),
            "{unbound_work:?}"
        );
        unbound.telar().arg("replay").assert().code(0);

        let bound = World::new("host-work-cases-bound");
        write_agent(&bound);
        init(
            &bound,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Solo"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        bound.host_once();
        fs::write(&bound.mode, "work").unwrap();
        bound.host_once();
        let bound_work = bound.payloads("work-recorded");
        assert_eq!(bound_work.len(), 1);
        assert!(bound_work[0].get("cases").is_none(), "{bound_work:?}");
        bound.telar().arg("replay").assert().code(0);
    }

    fn case_cost_json(w: &World, case_id: &str) -> Value {
        let out = w
            .telar()
            .args(["-i", "acme", "case", case_id, "--json"])
            .assert()
            .code(0)
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice::<Value>(&out).unwrap()["cost"].clone()
    }

    fn drop_in_flight_cases(w: &World, seat: &str) {
        let path = w.xdg[2].join(format!("telar/acme/seats/{seat}.json"));
        let mut state: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        state.as_object_mut().unwrap().remove("inFlightCases");
        fs::write(&path, serde_json::to_string(&state).unwrap()).unwrap();
    }

    #[test]
    fn async_busy_poll_preserves_woken_cases_across_debt_clearance_and_new_case() {
        let w = World::new("host-busy-poll-woken-cases");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",bindings:{worker:{by:"all"}},initialCases:[{kind:"open",protocol:"work",data:{title:"A"}},{kind:"open",protocol:"work",data:{title:"B"}}],sources:{more:{source:"acme/source/more/1",options:{},opens:{protocol:"work",data:{}}}},seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        w.host_once();
        drop_in_flight_cases(&w, "s-000001");
        w.finish("s-000001", "c-000001");
        w.finish("s-000001", "c-000002");
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        assert_eq!(w.turn_phase("s-000001"), json!("clear"));
        assert_eq!(
            w.seat_state("s-000001")["inFlightCases"],
            json!(["c-000001", "c-000002"])
        );

        fs::write(
            &w.events,
            r#"[{"key":"gamma","at":"2026-01-01T00:00:00Z","data":{"title":"C"}}]"#,
        )
        .unwrap();
        let poll_path = format!("{}.thread-1", w.mode.display());
        fs::write(
            &poll_path,
            r#"{"ref":"thread-1","state":"idle","work":[{"id":"w-busy","startedAt":"2026-11-30T10:00:00.000Z","endedAt":"2026-11-30T10:00:05.000Z","evidence":{"readingsScope":"turn","readings":{"usd":2.0}}}]}"#,
        )
        .unwrap();
        w.host_once();
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1);
        assert_eq!(works[0]["cases"], json!(["c-000001", "c-000002"]));
        let (c1, c2, c3) = (
            case_cost_json(&w, "c-000001"),
            case_cost_json(&w, "c-000002"),
            case_cost_json(&w, "c-000003"),
        );
        assert_eq!((&c1["known"], &c1["usd"]), (&json!(true), &json!(1.0)));
        assert_eq!((&c2["known"], &c2["usd"]), (&json!(true), &json!(1.0)));
        assert_eq!((&c3["known"], &c3["turns"]), (&json!(false), &json!(0)));
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn host_runner_drops_unknown_work_cases_and_cleanup_skips_historical_cases() {
        let w = World::new("host-unknown-cases-and-cleanup");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",bindings:{worker:{by:"all"}},initialCases:[{kind:"open",protocol:"work",data:{title:"A"}},{kind:"open",protocol:"work",data:{title:"B"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        w.host_once();
        let poll_path = format!("{}.thread-1", w.mode.display());
        fs::write(
            &poll_path,
            r#"{"ref":"thread-1","state":"idle","work":[{"id":"w-bad","startedAt":"2026-11-30T10:00:00.000Z","endedAt":"2026-11-30T10:00:05.000Z","cases":["c-000001","c-999999"],"evidence":{"readingsScope":"turn","readings":{"usd":2.0}}}]}"#,
        )
        .unwrap();
        w.host_once();
        w.finish("s-000001", "c-000001");
        w.finish("s-000001", "c-000002");
        fs::write(
            &poll_path,
            r#"{"ref":"thread-1","state":"idle","work":[{"id":"w-clean","startedAt":"2026-11-30T10:05:00.000Z","endedAt":"2026-11-30T10:05:05.000Z","evidence":{"readingsScope":"turn","readings":{"usd":0.5}}}]}"#,
        )
        .unwrap();
        w.telar().args(["retire", "acme"]).assert().code(0);

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2, "{works:?}");
        assert_eq!(works[0]["cases"], json!(["c-000001"]));
        assert!(works[1].get("cases").is_none(), "{works:?}");
        let c1 = case_cost_json(&w, "c-000001");
        assert_eq!((&c1["known"], &c1["usd"]), (&json!(true), &json!(2.0)));
        w.telar().args(["-i", "acme", "replay"]).assert().code(0);
    }

    pub(crate) fn turn_json(w: &World, seat: &str) -> Value {
        let path = w.xdg[2].join(format!("telar/acme/turns/{seat}.json"));
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    fn stuck_notice_count(w: &World) -> usize {
        w.payloads("message-recorded")
            .into_iter()
            .filter(|p| p["message_kind"] == json!("stuck-notice"))
            .count()
    }

    const HTTP_503_INITIAL_FAIL: &str = "wake-new:s-000001=RUNNER_ERROR==runner:wake: upstream returned HTTP 503 Service Unavailable\n";

    fn assert_empty_thread_phase(w: &World, phase: &str, wakes: usize, notices: usize) {
        let turn = turn_json(w, "s-000001");
        assert_eq!(count_calls(w, "wake-new"), wakes);
        assert_eq!(turn["phase"], json!(phase));
        assert_eq!(turn["thread"], json!(""));
        assert_eq!(turn["reason"]["kind"], json!("wake-failed"));
        assert_eq!(stuck_notice_count(w), notices);
    }

    fn assert_recovered_initial_wake(w: &World, wakes: usize) {
        let turn = turn_json(w, "s-000001");
        assert_eq!(count_calls(w, "wake-new"), wakes);
        assert_eq!(turn["phase"], json!("woken"));
        assert_eq!(turn["thread"], json!("thread-1"));
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));
        assert_eq!(runner_errors_json(w), json!({}));
        assert_eq!(stuck_notices_json(w), json!({}));
        w.telar().args(["status", "--check"]).assert().code(0);
    }

    #[test]
    fn transient_http_503_initial_wake_recovers_with_backoff_and_no_empty_thread() {
        let w = init_backoff_world("http-503-initial-wake-recovery", 5_000);
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        fs::write(&w.fail, HTTP_503_INITIAL_FAIL).unwrap();

        let p1 = host_pass_at(&w, &mut clock, t0);
        assert!(
            p1.contains("HTTP 503") && !p1.contains("STUCK_NOTICE "),
            "{p1}"
        );
        assert_empty_thread_phase(&w, "wake-failed", 1, 0);
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(4_999)), "");
        assert_eq!(count_calls(&w, "wake-new"), 1);

        let p2 = host_pass_at(&w, &mut clock, t0.saturating_add(5_000));
        assert!(
            p2.contains("STUCK_NOTICE ") && p2.contains("HTTP 503"),
            "{p2}"
        );
        assert_empty_thread_phase(&w, "stuck", 2, 1);
        w.telar().args(["status", "--check"]).assert().code(1);

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(6_000)), "");
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(14_999)), "");
        assert_eq!(count_calls(&w, "wake-new"), 2);

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(15_000)), "");
        assert_empty_thread_phase(&w, "stuck", 3, 1);

        fs::remove_file(&w.fail).unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(34_999)), "");
        assert_eq!(count_calls(&w, "wake-new"), 3);

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(35_000)), "");
        assert_recovered_initial_wake(&w, 4);
    }

    fn seed_preexisting_empty_thread_stuck(tag: &str, t0: i64) -> (World, ManualClock) {
        let w = init_backoff_world(tag, 5_000);
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        fs::write(&w.fail, HTTP_503_INITIAL_FAIL).unwrap();
        assert!(host_pass_at(&w, &mut clock, t0).contains("HTTP 503"));
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(5_000)).contains("STUCK_NOTICE "));
        assert_eq!(turn_json(&w, "s-000001")["phase"], json!("stuck"));
        assert_eq!(turn_json(&w, "s-000001")["thread"], json!(""));
        fs::remove_file(w.xdg[2].join("telar/acme/runner-errors.json")).unwrap();
        (w, clock)
    }

    #[test]
    fn preexisting_stuck_empty_thread_wake_failed_recovers_without_duplicate_notice() {
        let t0 = real_now_ms();
        let (w, mut clock) = seed_preexisting_empty_thread_stuck("preexisting-503-outage", t0);

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(10_000)), "");
        assert_eq!(
            (count_calls(&w, "wake-new"), stuck_notice_count(&w)),
            (3, 1)
        );
        assert!(stuck_notices_json(&w).get("s-000001").is_some());
        w.telar().args(["status", "--check"]).assert().code(1);

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(14_999)), "");
        assert_eq!(count_calls(&w, "wake-new"), 3);

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(15_000)), "");
        assert_eq!(
            (count_calls(&w, "wake-new"), stuck_notice_count(&w)),
            (4, 1)
        );
        w.telar().args(["status", "--check"]).assert().code(1);

        fs::remove_file(&w.fail).unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(25_000)), "");
        assert_eq!(
            (
                count_calls(&w, "wake-new"),
                turn_json(&w, "s-000001")["phase"].clone(),
                turn_json(&w, "s-000001")["thread"].clone()
            ),
            (5, json!("woken"), json!("thread-1"))
        );
        assert_eq!(
            (runner_errors_json(&w), stuck_notices_json(&w)),
            (json!({}), json!({}))
        );
        w.telar().args(["status", "--check"]).assert().code(0);

        let (w2, mut clock2) = seed_preexisting_empty_thread_stuck("preexisting-503-ready", t0);
        fs::remove_file(&w2.fail).unwrap();
        assert_eq!(host_pass_at(&w2, &mut clock2, t0.saturating_add(6_000)), "");
        assert_eq!(
            (
                turn_json(&w2, "s-000001")["phase"].clone(),
                turn_json(&w2, "s-000001")["thread"].clone(),
                stuck_notices_json(&w2)
            ),
            (json!("woken"), json!("thread-1"), json!({}))
        );
        w2.telar().args(["status", "--check"]).assert().code(0);
    }

    fn seed_followup_http_503_stuck(tag: &str, t0: i64) -> (World, ManualClock) {
        let w = init_backoff_world_with(tag, 5_000, "bindings: { worker: { by: \"all\" } }, ");
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");
        fs::write(&w.mode, "idle").unwrap();
        fs::write(
            &w.events,
            r#"[{"key":"e2","at":"2026-01-01T00:00:00.000Z","data":{"title":"Second"}}]"#,
        )
        .unwrap();
        fs::write(
            &w.fail,
            "wake-resume:thread-1=RUNNER_ERROR==runner:wake: upstream returned HTTP 503 Service Unavailable\n",
        )
        .unwrap();
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(1_000)).contains("HTTP 503"));
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(6_000)).contains("STUCK_NOTICE "));
        assert_eq!(
            (
                turn_json(&w, "s-000001")["phase"].clone(),
                stuck_notice_count(&w)
            ),
            (json!("stuck"), 1)
        );
        (w, clock)
    }

    #[test]
    fn interrupted_stuck_notice_delivery_emits_one_notice_on_later_retry() {
        let w = init_backoff_world("interrupted-notice-delivery", 5_000);
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        fs::write(&w.fail, HTTP_503_INITIAL_FAIL).unwrap();
        assert!(host_pass_at(&w, &mut clock, t0).contains("HTTP 503"));

        let db = rusqlite::Connection::open(w.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
        db.execute_batch("CREATE TRIGGER block_notice BEFORE INSERT ON facts WHEN NEW.kind = 'message-recorded' BEGIN SELECT RAISE(ABORT, 'interrupted'); END;")
            .unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(5_000)), "");
        assert_empty_thread_phase(&w, "stuck", 2, 0);
        assert!(turn_json(&w, "s-000001").get("notifiedEpisode").is_some());
        assert!(
            runner_errors_json(&w)["s-000001"]
                .get("notifiedEpisode")
                .is_none()
        );
        assert_eq!(stuck_notices_json(&w), json!({}));

        db.execute_batch("DROP TRIGGER block_notice;").unwrap();
        let p3 = host_pass_at(&w, &mut clock, t0.saturating_add(15_000));
        assert!(p3.contains("STUCK_NOTICE "), "{p3}");
        assert_empty_thread_phase(&w, "stuck", 3, 1);
        assert!(
            runner_errors_json(&w)["s-000001"]
                .get("notifiedEpisode")
                .is_some()
        );
        assert!(stuck_notices_json(&w).get("runner:s-000001").is_some());

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(35_000)), "");
        assert_empty_thread_phase(&w, "stuck", 4, 1);

        fs::remove_file(&w.fail).unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(75_000)), "");
        assert_recovered_initial_wake(&w, 5);
    }

    #[test]
    fn interrupted_after_notice_commit_emits_no_second_notice_on_retry() {
        let w = init_backoff_world("interrupted-after-commit", 5_000);
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        fs::write(&w.fail, HTTP_503_INITIAL_FAIL).unwrap();
        assert!(host_pass_at(&w, &mut clock, t0).contains("HTTP 503"));
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(5_000)).contains("STUCK_NOTICE "));
        assert_empty_thread_phase(&w, "stuck", 2, 1);

        let err_path = w.xdg[2].join("telar/acme/runner-errors.json");
        let mut errs = runner_errors_json(&w);
        errs["s-000001"]
            .as_object_mut()
            .unwrap()
            .remove("notifiedEpisode");
        fs::write(&err_path, serde_json::to_string_pretty(&errs).unwrap()).unwrap();
        fs::write(w.xdg[2].join("telar/acme/stuck-notices.json"), "{}").unwrap();

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(15_000)), "");
        assert_empty_thread_phase(&w, "stuck", 3, 1);
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["consecutiveFailures"],
            json!(3)
        );
        assert!(
            runner_errors_json(&w)["s-000001"]
                .get("notifiedEpisode")
                .is_some()
        );

        fs::remove_file(&w.fail).unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(35_000)), "");
        assert_recovered_initial_wake(&w, 4);
    }

    #[test]
    fn legacy_record_without_outage_cursor_does_not_suppress_new_outage_notice() {
        let w = init_backoff_world("legacy-cursor-new-outage", 5_000);
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        fs::write(&w.fail, HTTP_503_INITIAL_FAIL).unwrap();
        assert!(host_pass_at(&w, &mut clock, t0).contains("HTTP 503"));
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(5_000)).contains("STUCK_NOTICE "));
        assert_empty_thread_phase(&w, "stuck", 2, 1);

        fs::write(
            &w.fail,
            "wake-new:s-000001=RUNNER_ERROR==runner:wake: upstream returned HTTP 502 Bad Gateway\n",
        )
        .unwrap();
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(15_000)).contains("HTTP 502"));
        assert_eq!(stuck_notices_json(&w), json!({}));

        fs::write(&w.fail, HTTP_503_INITIAL_FAIL).unwrap();
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(20_000)).contains("HTTP 503"));
        let err_path = w.xdg[2].join("telar/acme/runner-errors.json");
        let mut errs = runner_errors_json(&w);
        errs["s-000001"]
            .as_object_mut()
            .unwrap()
            .remove("firstFailedSeq");
        fs::write(&err_path, serde_json::to_string_pretty(&errs).unwrap()).unwrap();

        let p5 = host_pass_at(&w, &mut clock, t0.saturating_add(25_000));
        assert!(
            p5.contains("STUCK_NOTICE ") && p5.contains("HTTP 503"),
            "{p5}"
        );
        assert_empty_thread_phase(&w, "stuck", 5, 2);
        assert!(
            runner_errors_json(&w)["s-000001"]
                .get("notifiedEpisode")
                .is_some()
        );
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(35_000)), "");
        assert_empty_thread_phase(&w, "stuck", 6, 2);
    }

    #[test]
    fn idle_poll_at_backoff_deadline_clears_old_wake_failure() {
        let t0 = real_now_ms();
        let (w, mut clock) = seed_followup_http_503_stuck("idle-poll-deadline-clears", t0);
        let report = json!({
            "ref": "thread-1",
            "state": "idle",
            "answers": [
                {"case": "c-000001", "payload": {}},
                {"case": "c-000002", "payload": {}}
            ]
        });
        fs::write(w.mode.with_extension("txt.thread-1"), report.to_string()).unwrap();

        let (polls, resumes) = (count_calls(&w, "poll"), count_calls(&w, "wake-resume"));
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(15_999)), "");
        assert_eq!(
            (count_calls(&w, "poll"), count_calls(&w, "wake-resume")),
            (polls, resumes)
        );
        w.telar().args(["status", "--check"]).assert().code(1);

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(16_000)), "");
        assert_eq!(
            (
                count_calls(&w, "poll"),
                count_calls(&w, "wake-resume"),
                turn_json(&w, "s-000001")["phase"].clone()
            ),
            (polls.saturating_add(1), resumes, json!("clear"))
        );
        assert_eq!(
            (runner_errors_json(&w), stuck_notices_json(&w)),
            (json!({}), json!({}))
        );
        w.telar().args(["status", "--check"]).assert().code(0);
    }

    #[test]
    fn poll_returning_work_for_same_backed_off_digest_still_waits_out_backoff() {
        let t0 = real_now_ms();
        let (w, mut clock) = seed_followup_http_503_stuck("poll-work-same-digest-backoff", t0);
        let report = r#"{"ref":"thread-1","state":"idle","work":[{"id":"w-1","startedAt":"2026-11-30T10:00:00.000Z","endedAt":"2026-11-30T10:00:05.000Z"}]}"#;
        fs::write(w.mode.with_extension("txt.thread-1"), report).unwrap();

        let (polls, resumes) = (count_calls(&w, "poll"), count_calls(&w, "wake-resume"));
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(7_000)), "");
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(15_999)), "");
        assert_eq!(
            (count_calls(&w, "poll"), count_calls(&w, "wake-resume")),
            (polls, resumes)
        );
        assert_eq!(w.payloads("work-recorded").len(), 0);

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(16_000)), "");
        assert_eq!(
            (count_calls(&w, "poll"), count_calls(&w, "wake-resume")),
            (polls.saturating_add(1), resumes.saturating_add(1))
        );
        assert_eq!(w.payloads("work-recorded").len(), 1);
        assert_eq!(
            turn_json(&w, "s-000001")["reason"]["kind"],
            json!("wake-failed")
        );
        assert_eq!(
            runner_errors_json(&w)["s-000001"]["nextRetryAtMs"],
            json!(t0.saturating_add(36_000))
        );

        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(35_999)), "");
        assert_eq!(
            (count_calls(&w, "poll"), count_calls(&w, "wake-resume")),
            (polls.saturating_add(1), resumes.saturating_add(1))
        );

        fs::remove_file(&w.fail).unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(36_000)), "");
        assert_eq!(turn_json(&w, "s-000001")["phase"], json!("woken"));
        assert_eq!(
            (runner_errors_json(&w), stuck_notices_json(&w)),
            (json!({}), json!({}))
        );
        w.telar().args(["status", "--check"]).assert().code(0);
    }

    #[test]
    fn followup_wake_http_503_recovers_after_backoff() {
        let t0 = real_now_ms();
        let (w, mut clock) = seed_followup_http_503_stuck("followup-http-503-recovery", t0);

        let resumes = count_calls(&w, "wake-resume");
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(15_999)), "");
        assert_eq!(count_calls(&w, "wake-resume"), resumes);

        fs::remove_file(&w.fail).unwrap();
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(16_000)), "");
        assert_eq!(
            (
                count_calls(&w, "wake-resume"),
                turn_json(&w, "s-000001")["phase"].clone(),
                turn_json(&w, "s-000001")["thread"].clone()
            ),
            (resumes.saturating_add(1), json!("woken"), json!("thread-1"))
        );
        assert_eq!(
            (runner_errors_json(&w), stuck_notices_json(&w)),
            (json!({}), json!({}))
        );
        w.telar().args(["status", "--check"]).assert().code(0);
    }

    #[test]
    fn ended_idle_without_acting_stays_stopped_past_backoff() {
        let w = init_backoff_world("ended-idle-stays-stopped", 5_000);
        let t0 = real_now_ms();
        let mut clock = ManualClock::new(TimestampMs::new(t0));
        assert_eq!(host_pass_at(&w, &mut clock, t0), "");
        fs::write(&w.mode, "idle").unwrap();
        assert!(host_pass_at(&w, &mut clock, t0.saturating_add(1_000)).contains("STUCK_NOTICE "));
        assert_eq!(
            (
                turn_json(&w, "s-000001")["phase"].clone(),
                turn_json(&w, "s-000001")["reason"]["kind"].clone()
            ),
            (json!("stuck"), json!("ended-idle-without-acting"))
        );
        assert_eq!(host_pass_at(&w, &mut clock, t0.saturating_add(600_000)), "");
        assert_eq!(
            (
                count_calls(&w, "wake-resume"),
                turn_json(&w, "s-000001")["phase"].clone(),
                stuck_notice_count(&w)
            ),
            (0, json!("stuck"), 1)
        );
    }

    fn raw_seat_bound_payloads(w: &World) -> Vec<String> {
        let db = rusqlite::Connection::open(w.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
        let mut stmt = db
            .prepare("SELECT payload FROM facts WHERE kind = 'seat-bound' ORDER BY seq")
            .unwrap();
        stmt.query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn assert_clean_seat_bounds(payloads: &[String]) {
        assert_ne!(payloads.len(), 0);
        for raw in payloads {
            assert!(
                raw.len() < 1024,
                "seat-bound payload {} bytes exceeds 1024: {raw}",
                raw.len()
            );
            for key in [
                "pollRecentTurns",
                "pollLastSeq",
                "pollTranscriptHomes",
                "failedAccounts",
            ] {
                assert!(!raw.contains(key), "poll key {key} leaked to trail: {raw}");
            }
        }
    }

    #[test]
    fn seat_bound_payload_drops_poll_state_and_stays_under_1024_bytes() {
        let w = World::new("seat-bound-payload-under-1024");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Slim"}}],seating:{runner:"acme/runner/fake/1",options:{model:"opus"},roles:{worker:{manual:false}}}"#,
            " as never",
        );
        w.telar().arg("check").assert().code(0);
        w.host_once();
        let big_turns = "t".repeat(10_240);
        let report = json!({
            "ref": "thread-1", "state": "working",
            "holder": {
                "runner": "fake", "provider": "anthropic", "model": "claude-opus-4-6",
                "effort": "high", "account": "acct-1", "runtime": "claude-code",
                "thread": "thread-1", "rotations": "2", "pollLastSeq": "42",
                "pollRecentTurns": big_turns, "pollTranscriptHomes": "/home/a,/home/b",
                "failedAccounts": "acct-bad"
            }
        });
        fs::write(w.mode.with_extension("txt.thread-1"), report.to_string()).unwrap();
        w.host_once();

        let payloads = raw_seat_bound_payloads(&w);
        assert_clean_seat_bounds(&payloads);
        let latest: Value = serde_json::from_str(payloads.last().unwrap()).unwrap();
        assert_eq!(
            latest["holder"],
            json!({"account":"acct-1","effort":"high","model":"claude-opus-4-6","provider":"anthropic","ref":"thread-1","rotations":"2","runner":"fake","runtime":"claude-code","thread":"thread-1"})
        );
        let rt = &w.seat_state("s-000001")["runtimeState"];
        assert_eq!(rt["pollLastSeq"], json!("42"));
        assert_eq!(rt["pollRecentTurns"], json!(big_turns));
        assert_eq!(rt["pollTranscriptHomes"], json!("/home/a,/home/b"));
        assert_eq!(rt["failedAccounts"], json!("acct-bad"));
        let replay = w.telar().arg("replay").assert().code(0);
        let out = String::from_utf8(replay.get_output().stdout.clone()).unwrap();
        assert!(out.starts_with("REPLAY_OK acme"));
    }

    #[test]
    fn host_runner_poll_changing_only_poll_state_writes_no_seat_bound_fact() {
        let w = World::new("host-runner-poll-state-unchanged");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"NoChurn"}}],seating:{runner:"acme/runner/fake/1",options:{model:"opus"},roles:{worker:{manual:false}}}"#,
            " as never",
        );
        w.telar().arg("check").assert().code(0);
        w.host_once();
        let write_poll = |holder: Value| {
            let report = json!({"ref": "thread-1", "state": "working", "holder": holder});
            fs::write(w.mode.with_extension("txt.thread-1"), report.to_string()).unwrap();
            w.host_once();
        };
        let count_after_wake = raw_seat_bound_payloads(&w).len();
        write_poll(
            json!({"pollLastSeq": "1", "pollRecentTurns": "a".repeat(10_240), "failedAccounts": "acct-bad"}),
        );
        let turns_2 = "b".repeat(10_500);
        write_poll(json!({"pollLastSeq": "2", "pollRecentTurns": turns_2, "failedAccounts": ""}));
        assert_eq!(raw_seat_bound_payloads(&w).len(), count_after_wake);
        let runtime = w.seat_state("s-000001")["runtimeState"].clone();
        assert_eq!(
            (&runtime["pollLastSeq"], &runtime["pollRecentTurns"]),
            (&json!("2"), &json!(turns_2))
        );
        assert!(runtime.get("failedAccounts").is_none());

        write_poll(json!({"rotations": "3", "pollLastSeq": "3"}));
        let after_rot = raw_seat_bound_payloads(&w);
        assert_eq!(after_rot.len(), count_after_wake + 1);
        assert_clean_seat_bounds(&after_rot);
        let latest: Value = serde_json::from_str(after_rot.last().unwrap()).unwrap();
        assert_eq!(latest["holder"]["rotations"], json!("3"));
        assert_eq!(
            w.seat_state("s-000001")["runtimeState"]["pollLastSeq"],
            json!("3")
        );
        w.telar().arg("replay").assert().code(0);
    }

    const READ_STATE_INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const o = role(\"owner\", { view: \"all\" });\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [o, w] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const manual = protocol(\"manual\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"close\", { from: \"open\", to: \"done\", needs: [answer(o, empty)] })] });\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"mid\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"first\", { from: \"open\", to: \"mid\", needs: [answer(w, empty)] }), step(\"second\", { from: \"mid\", to: \"done\", needs: [answer(w, empty)] })] });\n",
        "const opts: StandardSchema<Record<string, never>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: () => ({ value: {} }) } };\n",
        "const r = defineRunner({ id: \"acme/runner/state/1\", options: opts,\n",
        "  wake({ seat }, p) {\n",
        "    const seen = p.read.seats({ role: \"worker\" }).find((s) => s.id === seat.seat)?.holder ?? {};\n",
        "    const prev = p.files.read(\"workspaces\", \"seen.log\") ?? \"\";\n",
        "    p.files.write(\"workspaces\", \"seen.log\", `${prev}wake:${JSON.stringify(seen)}\\n`);\n",
        "    return JSON.parse(p.files.read(\"workspaces\", \"wake.json\") ?? \"{}\");\n",
        "  },\n",
        "  poll({ ref }, p) {\n",
        "    const seen = p.read.seats({ role: \"worker\" }).find((s) => s.holder?.ref === ref)?.holder ?? {};\n",
        "    const prev = p.files.read(\"workspaces\", \"seen.log\") ?? \"\";\n",
        "    p.files.write(\"workspaces\", \"seen.log\", `${prev}poll:${JSON.stringify(seen)}\\n`);\n",
        "    return JSON.parse(p.files.read(\"workspaces\", \"poll.json\") ?? \"{}\");\n",
        "  },\n",
        "  end() {},\n",
        "});\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"read\", \"files\"], runners: [r],\n",
        "  spec: ({ name }) => installation({ name, roles: [o, w], classes: [ops], root: work, protocols: [work, manual],\n",
        "    roster: { seating: {}, bindings: { owner: { by: \"all\" }, worker: { by: \"case\" } }, caps: {}, grants: { acme: { read: true, roots: [{ root: \"workspaces\" }], files: [{ root: \"workspaces\" }] } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn init_read_state_world(tag: &str, cfg_body: &str) -> World {
        let w = World::new(tag);
        fs::write(w.dir.join("installation.ts"), READ_STATE_INST).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = format!(
            "import {{ acme as installation }} from \"./installation.ts\";\nexport default installation.config({{{cfg_body}}} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), cfg).unwrap();
        w.telar().arg("check").assert().code(0);
        w
    }

    fn write_ws_json(ws: &Path, name: &str, val: &Value) {
        fs::write(ws.join(name), val.to_string()).unwrap();
    }

    fn parse_seen_line(lines: &[String], idx: usize, prefix: &str) -> Value {
        serde_json::from_str(lines[idx].strip_prefix(prefix).unwrap()).unwrap()
    }

    fn run_restart_passes(w: &World, ws: &Path, big_turns: &str) {
        let wake_1 = json!({"ref":"thread-1","state":"working","holder":{"runner":"fake","thread":"thread-1","pollLastSeq":"7","pollRecentTurns":big_turns,"failedAccounts":"acct-bad"}});
        write_ws_json(ws, "wake.json", &wake_1);
        w.host_once();
        write_ws_json(
            ws,
            "poll.json",
            &json!({"ref":"thread-1","state":"idle","holder":{"pollLastSeq":"8","failedAccounts":""}}),
        );
        w.host_once();
        w.finish("s-000001", "c-000001");
        write_ws_json(
            ws,
            "poll.json",
            &json!({"ref":"thread-1","state":"idle","holder":{"pollLastSeq":"9"}}),
        );
        write_ws_json(
            ws,
            "wake.json",
            &json!({"ref":"thread-1","state":"working","holder":{"runner":"fake","thread":"thread-1","pollLastSeq":"10"}}),
        );
        w.host_once();
    }

    #[test]
    fn host_restart_preserves_poll_state_in_seat_state_via_powers_read_seats() {
        let w = init_read_state_world(
            "host-restart-poll-state",
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Restart"}}],seating:{runner:"acme/runner/state/1",roles:{owner:{manual:true},worker:{manual:false}}}"#,
        );
        let ws = w.xdg[2].join("telar/acme/roots/workspaces");
        fs::create_dir_all(&ws).unwrap();
        let big_turns = "z".repeat(10_240);
        run_restart_passes(&w, &ws, &big_turns);

        let seen: Vec<String> = fs::read_to_string(ws.join("seen.log"))
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        assert_eq!(seen.len(), 4, "{seen:?}");
        let poll_1 = parse_seen_line(&seen, 1, "poll:");
        assert_eq!(poll_1["pollLastSeq"], json!("7"));
        assert_eq!(poll_1["pollRecentTurns"], json!(big_turns));
        assert_eq!(poll_1["failedAccounts"], json!("acct-bad"));
        assert_eq!(
            (&poll_1["runner"], &poll_1["ref"]),
            (&json!("fake"), &json!("thread-1"))
        );

        let wake_2 = parse_seen_line(&seen, 3, "wake:");
        assert_eq!(wake_2["pollLastSeq"], json!("9"));
        assert_eq!(wake_2["pollRecentTurns"], json!(big_turns));
        assert_eq!(wake_2["ref"], json!("thread-1"));
        assert!(wake_2.get("failedAccounts").is_none());

        let rt = &w.seat_state("s-000001")["runtimeState"];
        assert_eq!(rt["pollLastSeq"], json!("10"));
        assert_eq!(rt["pollRecentTurns"], json!(big_turns));
        assert!(rt.get("failedAccounts").is_none());
        assert_clean_seat_bounds(&raw_seat_bound_payloads(&w));
    }

    #[derive(Clone, Copy)]
    enum ParityLayout {
        LegacyOnTrail,
        SplitLocal,
    }

    fn holder_pairs(items: &[(&str, &str)]) -> SeatHolder {
        use telar_core::protocol::NonEmptyString;
        items
            .iter()
            .map(|(k, v)| {
                (
                    NonEmptyString::new(*k).unwrap(),
                    NonEmptyString::new(*v).unwrap(),
                )
            })
            .collect()
    }

    fn write_split_runtime_state(w: &World, big_turns: &str) {
        use std::collections::BTreeMap;
        let seats_dir = w.xdg[2].join("telar/acme/seats");
        fs::create_dir_all(&seats_dir).unwrap();
        let state = SeatRunnerState {
            runtime_state: BTreeMap::from([
                (String::from("pollLastSeq"), String::from("5")),
                (String::from("pollRecentTurns"), big_turns.to_owned()),
                (String::from("failedAccounts"), String::from("acct-old")),
            ]),
            ..SeatRunnerState::default()
        };
        fs::write(
            seats_dir.join("s-000002.json"),
            serde_json::to_string_pretty(&state).unwrap(),
        )
        .unwrap();
    }

    fn open_granted_store(dir: &Path) -> SqliteTrailStore {
        use telar_powers::files::FilesPower;
        fs::create_dir_all(dir).unwrap();
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let db = FilesPower::from_grant(grant)
            .unwrap()
            .open_sqlite("trail.sqlite")
            .unwrap();
        SqliteTrailStore::open_granted(db).unwrap()
    }

    fn parity_holders(
        w: &World,
        layout: ParityLayout,
        big_turns: &str,
    ) -> (SeatHolder, SeatHolder) {
        match layout {
            ParityLayout::LegacyOnTrail => (
                holder_pairs(&[("runner", "manual"), ("pollLastSeq", "1")]),
                holder_pairs(&[
                    ("runner", "fake"),
                    ("ref", "thread-legacy"),
                    ("thread", "thread-legacy"),
                    ("rotations", "3"),
                    ("pollLastSeq", "5"),
                    ("pollRecentTurns", big_turns),
                    ("failedAccounts", "acct-old"),
                ]),
            ),
            ParityLayout::SplitLocal => {
                write_split_runtime_state(w, big_turns);
                (
                    holder_pairs(&[("runner", "manual")]),
                    holder_pairs(&[
                        ("runner", "fake"),
                        ("ref", "thread-legacy"),
                        ("thread", "thread-legacy"),
                        ("rotations", "3"),
                    ]),
                )
            }
        }
    }

    fn seed_parity_trail(w: &World, layout: ParityLayout, big_turns: &str) {
        use telar_core::case::{Engine, OpenCaseRequest};
        use telar_core::protocol::{
            DataMap, ExactJson, InstallationSpec, ProtocolName, RoleName, ValidatorRegistry,
        };
        use telar_core::seat::SeatKey;
        use telar_core::world::NoEvaluators;

        let spec_json = r#"{"format":"telar.spec/1","name":"acme","schemas":{"d":{"kind":"struct","fields":{"title":{"schema":{"kind":"string","nonEmpty":true}}}},"empty":{"kind":"struct","fields":{}}},"classes":{"ops":{"authorizedRoles":["owner","worker"],"requires":[],"admitsImpossible":false}},"roles":{"owner":{"view":"all"},"worker":{"view":"all"}},"checks":{},"actions":{},"messages":{},"root":"work","protocols":{"manual":{"states":["open","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"close","from":"open","to":"done","needs":[{"kind":"answer","roles":["owner"],"shape":"empty"}],"then":[]}]},"work":{"states":["open","mid","done"],"start":"open","final":["done"],"data":"d","children":[],"steps":[{"name":"first","from":"open","to":"mid","needs":[{"kind":"answer","roles":["worker"],"shape":"empty"}],"then":[]},{"name":"second","from":"mid","to":"done","needs":[{"kind":"answer","roles":["worker"],"shape":"empty"}],"then":[]}]}},"roster":{"seating":{},"bindings":{"owner":{"by":"all"},"worker":{"by":"case"}},"caps":{},"grants":{"acme":{"read":true,"roots":[{"root":"workspaces"}],"files":[{"root":"workspaces"}]}}}}"#;
        let trail_dir = w.xdg[1].join("telar/acme");
        let mut eng = Engine::new(
            InstallationSpec::from_json(spec_json).unwrap(),
            open_granted_store(&trail_dir),
            ManualClock::new(TimestampMs::new(1_767_225_600_000)),
            ValidatorRegistry::new(),
            (Box::new(NoEvaluators), None),
        )
        .unwrap();
        let open = |e: &mut Engine<SqliteTrailStore, ManualClock>, proto: &str, title: &str| {
            let data =
                DataMap::from([(String::from("title"), ExactJson::String(title.to_owned()))]);
            e.open_case_with(OpenCaseRequest {
                protocol: ProtocolName::new(proto).unwrap(),
                parent: None,
                for_role: None,
                scope: None,
                data,
            })
            .unwrap()
            .case_id
        };
        open(&mut eng, "manual", "ManualCase");
        let c2 = open(&mut eng, "work", "WorkerCase");
        let s1 = eng
            .bind_seat(RoleName::new("owner").unwrap(), SeatKey::All)
            .unwrap()
            .seat_id;
        let s2 = eng
            .bind_seat(
                RoleName::new("worker").unwrap(),
                SeatKey::Case { case_id: c2 },
            )
            .unwrap()
            .seat_id;
        let (h1, h2) = parity_holders(w, layout, big_turns);
        eng.hold_seat(&s1, h1, None).unwrap();
        eng.hold_seat(&s2, h2, None).unwrap();
    }

    fn normalize_status_json(mut doc: Value) -> Value {
        for section in ["yourTurn", "running", "stuck", "waiting"] {
            let Some(items) = doc.get_mut(section).and_then(Value::as_array_mut) else {
                continue;
            };
            for slot in items
                .iter_mut()
                .filter_map(|item| item.as_object_mut()?.get_mut("ageMs"))
            {
                *slot = json!(0);
            }
        }
        if let Some(instances) = doc.get_mut("instances").and_then(Value::as_array_mut) {
            for inst in instances.iter_mut().filter_map(Value::as_object_mut) {
                inst.remove("disk");
            }
        }
        doc
    }

    fn normalize_case_json(mut doc: Value) -> Value {
        let Some(times) = doc.get_mut("time").and_then(Value::as_array_mut) else {
            return doc;
        };
        for obj in times.iter_mut().filter_map(Value::as_object_mut) {
            obj.insert(String::from("durationMs"), json!(0));
        }
        doc
    }

    fn run_json(w: &World, seat: Option<&str>, args: &[&str]) -> Value {
        let mut cmd = w.telar();
        if let Some(s) = seat {
            cmd.env("TELAR_SEAT", s);
        }
        let out = cmd.args(args).assert().code(0);
        serde_json::from_slice(&out.get_output().stdout).unwrap()
    }

    fn assert_legacy_post_upgrade_migration(legacy: &World, big_turns: &str) {
        let ws = legacy.xdg[2].join("telar/acme/roots/workspaces");
        fs::create_dir_all(&ws).unwrap();
        write_ws_json(
            &ws,
            "poll.json",
            &json!({"ref":"thread-legacy","state":"working","holder":{"pollLastSeq":"6"}}),
        );
        legacy.host_once();
        let seen: Vec<String> = fs::read_to_string(ws.join("seen.log"))
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        let first_poll = parse_seen_line(&seen, 0, "poll:");
        assert_eq!(
            (&first_poll["pollLastSeq"], &first_poll["pollRecentTurns"]),
            (&json!("5"), &json!(big_turns))
        );
        let rt = &legacy.seat_state("s-000002")["runtimeState"];
        assert_eq!(
            (
                &rt["pollLastSeq"],
                &rt["pollRecentTurns"],
                &rt["failedAccounts"]
            ),
            (&json!("6"), &json!(big_turns), &json!("acct-old"))
        );
        let latest_raw = raw_seat_bound_payloads(legacy).pop().unwrap();
        assert!(latest_raw.len() < 1024 && !latest_raw.contains("pollRecentTurns"));
        legacy.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn legacy_seat_bound_with_poll_keys_replays_and_preserves_view_parity() {
        let cfg = r#"name:"acme",seating:{runner:"acme/runner/state/1",roles:{owner:{manual:true},worker:{manual:false}}}"#;
        let legacy = init_read_state_world("legacy-seat-bound-parity-old", cfg);
        let split = init_read_state_world("legacy-seat-bound-parity-new", cfg);
        let big_turns = "m".repeat(10_240);
        seed_parity_trail(&legacy, ParityLayout::LegacyOnTrail, &big_turns);
        seed_parity_trail(&split, ParityLayout::SplitLocal, &big_turns);

        assert!(raw_seat_bound_payloads(&legacy).last().unwrap().len() > 10_000);
        assert_clean_seat_bounds(&raw_seat_bound_payloads(&split));
        for w in [&legacy, &split] {
            let out = w.telar().arg("replay").assert().code(0);
            assert!(
                String::from_utf8(out.get_output().stdout.clone())
                    .unwrap()
                    .starts_with("REPLAY_OK acme")
            );
        }

        let status = normalize_status_json(run_json(&legacy, None, &["status", "--json"]));
        assert_eq!(
            status,
            normalize_status_json(run_json(&split, None, &["status", "--json"]))
        );
        assert_eq!(
            (
                &status["yourTurn"][0]["case"],
                &status["running"][0]["case"],
                &status["instances"][0]["rotatedSeats"][0]["rotations"]
            ),
            (&json!("c-000001"), &json!("c-000002"), &json!(3))
        );
        for seat in ["acme/s-000001", "acme/s-000002"] {
            assert_eq!(
                run_json(&legacy, Some(seat), &["show", "--json"]),
                run_json(&split, Some(seat), &["show", "--json"])
            );
        }
        for cid in ["c-000001", "c-000002"] {
            assert_eq!(
                normalize_case_json(run_json(&legacy, None, &["case", cid, "--json"])),
                normalize_case_json(run_json(&split, None, &["case", cid, "--json"]))
            );
        }
        assert_legacy_post_upgrade_migration(&legacy, &big_turns);
    }

    fn max_identity_report(id_val: &str) -> Value {
        let rep = |c: &str| c.repeat(128);
        json!({
            "ref": rep("f"),
            "state": "working",
            "identity": {"env": "FAKE_THREAD", "value": id_val},
            "holder": {
                "runner": rep("r"),
                "provider": rep("p"),
                "model": rep("m"),
                "effort": rep("e"),
                "account": rep("a"),
                "runtime": rep("u"),
                "thread": rep("t"),
                "rotations": "1"
            }
        })
    }

    #[test]
    fn seat_bound_payload_enforces_1024_byte_budget_on_full_encoded_fact() {
        let w = init_read_state_world(
            "seat-bound-full-fact-1024-budget",
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Budget"}}],seating:{runner:"acme/runner/state/1",roles:{owner:{manual:true},worker:{manual:false}}}"#,
        );
        let ws = w.xdg[2].join("telar/acme/roots/workspaces");
        fs::create_dir_all(&ws).unwrap();
        let full = max_identity_report(&"i".repeat(128));
        write_ws_json(&ws, "wake.json", &full);
        w.host_once();

        let payloads_1 = raw_seat_bound_payloads(&w);
        assert_clean_seat_bounds(&payloads_1);
        let count_after_wake = payloads_1.len();

        write_ws_json(&ws, "poll.json", &full);
        w.host_once();
        assert_eq!(raw_seat_bound_payloads(&w).len(), count_after_wake);

        let seen: Vec<String> = fs::read_to_string(ws.join("seen.log"))
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect();
        let poll_seen = parse_seen_line(&seen, 1, "poll:");
        assert_eq!(poll_seen["account"], json!("a".repeat(128)));
        assert_eq!(poll_seen["effort"], json!("e".repeat(128)));
        assert_eq!(poll_seen["runner"], json!("r".repeat(128)));

        let impossible = json!({"ref": "f".repeat(128), "state": "working", "identity": {"env": "FAKE_THREAD", "value": "v".repeat(950)}});
        write_ws_json(&ws, "poll.json", &impossible);
        let stderr = w.host_once_stderr();
        assert!(stderr.contains("INVALID_RUNNER_OUTPUT"), "{stderr}");
        assert_clean_seat_bounds(&raw_seat_bound_payloads(&w));
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn legacy_seat_bound_interrupted_first_poll_preserves_cursor_before_commit() {
        let cfg = r#"name:"acme",seating:{runner:"acme/runner/state/1",roles:{owner:{manual:true},worker:{manual:false}}}"#;
        let w = init_read_state_world("legacy-interrupted-first-poll", cfg);
        let big_turns = "k".repeat(10_240);
        seed_parity_trail(&w, ParityLayout::LegacyOnTrail, &big_turns);
        let ws = w.xdg[2].join("telar/acme/roots/workspaces");
        fs::create_dir_all(&ws).unwrap();
        write_ws_json(
            &ws,
            "poll.json",
            &json!({"ref":"thread-legacy","state":"working","holder":{"pollLastSeq":"6"}}),
        );

        let seats_dir = w.xdg[2].join("telar/acme/seats");
        fs::create_dir_all(&seats_dir).unwrap();
        fs::set_permissions(&seats_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let blocked_state = w.telar().args(["host", "--once"]).assert();
        fs::set_permissions(&seats_dir, fs::Permissions::from_mode(0o755)).unwrap();
        blocked_state.failure();
        assert!(!seats_dir.join("s-000002.json").exists());
        assert!(
            raw_seat_bound_payloads(&w)
                .last()
                .unwrap()
                .contains("pollLastSeq")
        );

        let db = rusqlite::Connection::open(w.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
        db.execute_batch("CREATE TRIGGER block_drop BEFORE INSERT ON facts BEGIN SELECT RAISE(ABORT, 'interrupted'); END;")
            .unwrap();
        w.telar().args(["host", "--once"]).assert().failure();
        db.execute_batch("DROP TRIGGER block_drop;").unwrap();

        let pre_commit = &w.seat_state("s-000002")["runtimeState"];
        assert_eq!(pre_commit["pollLastSeq"], json!("5"));
        assert_eq!(pre_commit["pollRecentTurns"], json!(big_turns));
        assert_eq!(pre_commit["failedAccounts"], json!("acct-old"));

        w.host_once();
        let after = &w.seat_state("s-000002")["runtimeState"];
        assert_eq!(after["pollLastSeq"], json!("6"));
        assert_eq!(after["pollRecentTurns"], json!(big_turns));
        let latest = raw_seat_bound_payloads(&w).pop().unwrap();
        assert!(latest.len() < 1024 && !latest.contains("pollLastSeq"));
        w.telar().arg("replay").assert().code(0);
    }

    fn write_stuck_turn_without_thread(w: &World, seat: &str, case: &str) {
        use telar_std::host::{StuckReason, TurnPhase, TurnRecord};
        let turns_dir = w.xdg[2].join("telar/acme/turns");
        fs::create_dir_all(&turns_dir).unwrap();
        let rec = TurnRecord {
            seat: seat.to_owned(),
            thread: String::new(),
            digest: String::from("d-1"),
            told_turn: String::from("turn:1"),
            phase: TurnPhase::Stuck,
            cases: vec![case.to_owned()],
            debt_digests: Vec::new(),
            standing_only: false,
            standing_digests: Vec::new(),
            reason: Some(StuckReason::EndedIdleWithoutActing),
            notified_episode: None,
            started_at_ms: None,
            prior: None,
        };
        let path = turns_dir.join(format!("{seat}.json"));
        fs::write(path, serde_json::to_string_pretty(&rec).unwrap()).unwrap();
    }

    fn seed_long_thread_world(w: &World, layout: ParityLayout, long_thread: &str) {
        use telar_core::case::Engine;
        use telar_core::protocol::ValidatorRegistry;
        use telar_core::seat::SeatId;
        use telar_core::world::NoEvaluators;

        let big_turns = "q".repeat(10_240);
        seed_parity_trail(w, layout, &big_turns);
        match layout {
            ParityLayout::LegacyOnTrail => {
                let mut eng = Engine::open_existing(
                    open_granted_store(&w.xdg[1].join("telar/acme")),
                    ManualClock::new(TimestampMs::new(1_767_225_600_000)),
                    ValidatorRegistry::new(),
                    (Box::new(NoEvaluators), |_| Ok(None)),
                )
                .unwrap();
                let sid = SeatId::new("s-000002").unwrap();
                let holder = holder_pairs(&[
                    ("runner", "fake"),
                    ("ref", "thread-legacy"),
                    ("thread", long_thread),
                    ("rotations", "3"),
                ]);
                eng.hold_seat(&sid, holder, None).unwrap();
            }
            ParityLayout::SplitLocal => {
                let ws = w.xdg[2].join("telar/acme/roots/workspaces");
                fs::create_dir_all(&ws).unwrap();
                write_ws_json(
                    &ws,
                    "poll.json",
                    &json!({"ref":"thread-legacy","state":"working","holder":{"thread":long_thread}}),
                );
                w.host_once();
                let latest = raw_seat_bound_payloads(w).pop().unwrap();
                assert!(latest.len() < 1024 && !latest.contains(long_thread));
                assert_eq!(
                    w.seat_state("s-000002")["runtimeState"]["thread"],
                    json!(long_thread)
                );
            }
        }
        write_stuck_turn_without_thread(w, "s-000002", "c-000002");
    }

    #[test]
    fn legacy_long_thread_id_preserves_case_and_status_parity() {
        let cfg = r#"name:"acme",seating:{runner:"acme/runner/state/1",roles:{owner:{manual:true},worker:{manual:false}}}"#;
        let legacy = init_read_state_world("legacy-long-thread-old", cfg);
        let split = init_read_state_world("legacy-long-thread-new", cfg);
        let long_thread = "x".repeat(129);
        seed_long_thread_world(&legacy, ParityLayout::LegacyOnTrail, &long_thread);
        seed_long_thread_world(&split, ParityLayout::SplitLocal, &long_thread);

        let mut legacy_case =
            normalize_case_json(run_json(&legacy, None, &["case", "c-000002", "--json"]));
        let mut split_case =
            normalize_case_json(run_json(&split, None, &["case", "c-000002", "--json"]));
        assert_eq!(legacy_case["status"]["kind"], json!("stuck"));
        assert_eq!(legacy_case["status"]["thread"], json!(long_thread));
        assert_eq!(legacy_case["status"], split_case["status"]);
        for c in [&mut legacy_case, &mut split_case] {
            c.as_object_mut().unwrap().remove("spec");
        }
        assert_eq!(legacy_case, split_case);

        let mut legacy_status =
            normalize_status_json(run_json(&legacy, None, &["status", "--json"]));
        let mut split_status = normalize_status_json(run_json(&split, None, &["status", "--json"]));
        for s in [&mut legacy_status, &mut split_status] {
            let inst = s["instances"][0].as_object_mut().unwrap();
            inst.insert(String::from("lastPassAt"), Value::Null);
            for k in ["lastPassAgeMs", "telarVersion", "cliVersion"] {
                inst.remove(k);
            }
        }
        assert_eq!(legacy_status, split_status);
        assert_eq!(
            run_json(&legacy, Some("acme/s-000002"), &["show", "--json"]),
            run_json(&split, Some("acme/s-000002"), &["show", "--json"])
        );
    }

    fn tight_identity(len: usize) -> Value {
        json!({"env": "FAKE_THREAD", "value": "i".repeat(len)})
    }

    fn seen_lines(ws: &Path) -> Vec<String> {
        fs::read_to_string(ws.join("seen.log"))
            .unwrap()
            .lines()
            .map(ToOwned::to_owned)
            .collect()
    }

    #[test]
    fn seat_bound_spilled_rotations_preserved_in_status_and_read_seats() {
        let cfg = r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Rot"}}],seating:{runner:"acme/runner/state/1",roles:{owner:{manual:true},worker:{manual:false}}}"#;
        let w = init_read_state_world("seat-bound-spilled-rotations", cfg);
        let ws = w.xdg[2].join("telar/acme/roots/workspaces");
        fs::create_dir_all(&ws).unwrap();
        let max_rot = u64::MAX.to_string();
        let ref_val = "f".repeat(128);
        write_ws_json(
            &ws,
            "wake.json",
            &json!({
                "ref": ref_val,
                "state": "working",
                "holder": {"rotations": max_rot},
                "identity": tight_identity(740),
            }),
        );
        w.host_once();
        let latest = raw_seat_bound_payloads(&w).pop().unwrap();
        assert!(
            latest.len() < 1024 && !latest.contains("rotations"),
            "{latest}"
        );
        assert_eq!(
            w.seat_state("s-000001")["runtimeState"]["rotations"],
            json!(max_rot)
        );
        let status = run_json(&w, None, &["status", "--json"]);
        assert_eq!(
            status["instances"][0]["rotatedSeats"],
            json!([{"role": "worker", "case": "c-000001", "rotations": u64::MAX}])
        );
        write_ws_json(
            &ws,
            "poll.json",
            &json!({"ref": ref_val, "state": "working"}),
        );
        w.host_once();
        let seen = seen_lines(&ws);
        assert_eq!(
            parse_seen_line(&seen, 1, "poll:")["rotations"],
            json!(max_rot)
        );
        w.telar().arg("replay").assert().code(0);
    }

    fn verify_on_trail_refusal_spills_on_later_no_answer_report(w: &World, ws: &Path) {
        let ref_val = "g".repeat(128);
        write_ws_json(
            ws,
            "poll.json",
            &json!({
                "ref": ref_val,
                "state": "working",
                "identity": tight_identity(20),
                "answers": [{"case": "c-000001", "payload": {"bad": true}}],
            }),
        );
        w.host_once();
        let on_trail = raw_seat_bound_payloads(w).pop().unwrap();
        assert!(
            on_trail.contains("relayRefused") && on_trail.len() < 1024,
            "{on_trail}"
        );
        write_ws_json(
            ws,
            "poll.json",
            &json!({"ref": ref_val, "state": "working", "identity": tight_identity(740)}),
        );
        w.host_once();
        let spilled = raw_seat_bound_payloads(w).pop().unwrap();
        assert!(
            spilled.len() < 1024 && !spilled.contains("relayRefused"),
            "{spilled}"
        );
        assert!(
            w.seat_state("s-000001")["runtimeState"]["relayRefused"]
                .as_str()
                .is_some_and(|s| s.contains("c-000001:"))
        );
        w.host_once();
        let lines = seen_lines(ws);
        let seen = parse_seen_line(&lines, lines.len().saturating_sub(1), "poll:");
        assert!(
            seen["relayRefused"]
                .as_str()
                .is_some_and(|s| s.contains("c-000001:")),
            "{seen}"
        );
    }

    fn assert_blocked_by_readonly_seats(w: &World) {
        let seats_dir = w.xdg[2].join("telar/acme/seats");
        fs::set_permissions(&seats_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let blocked = w.telar().args(["host", "--once"]).assert();
        fs::set_permissions(&seats_dir, fs::Permissions::from_mode(0o755)).unwrap();
        blocked.failure();
    }

    fn verify_spilled_refusal_omission_and_clear(w: &World, ws: &Path, ref_val: &str) {
        let latest = raw_seat_bound_payloads(w).pop().unwrap();
        assert!(
            latest.len() < 1024 && !latest.contains("relayRefused"),
            "{latest}"
        );
        let refused = w.seat_state("s-000001")["runtimeState"]["relayRefused"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(refused.contains("c-000001:"), "{refused}");
        write_ws_json(
            ws,
            "poll.json",
            &json!({"ref": ref_val, "state": "working"}),
        );
        w.host_once();
        let lines = seen_lines(ws);
        assert_eq!(
            parse_seen_line(&lines, lines.len().saturating_sub(1), "poll:")["relayRefused"],
            json!(refused)
        );
        assert_eq!(
            w.seat_state("s-000001")["runtimeState"]["relayRefused"],
            json!(refused)
        );
        write_ws_json(
            ws,
            "poll.json",
            &json!({"ref": ref_val, "state": "working", "answers": [{"case": "c-000001", "payload": {}}]}),
        );
        w.host_once();
        assert!(
            w.seat_state("s-000001")["runtimeState"]
                .get("relayRefused")
                .is_none()
        );
    }

    #[test]
    fn seat_bound_spilled_relay_refused_preserved_on_omission_and_cleared_on_success() {
        let cfg = r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Ref"}}],seating:{runner:"acme/runner/state/1",roles:{owner:{manual:true},worker:{manual:false}}}"#;
        let w = init_read_state_world("seat-bound-spilled-relay-refused", cfg);
        let ws = w.xdg[2].join("telar/acme/roots/workspaces");
        fs::create_dir_all(&ws).unwrap();
        let ref_val = "f".repeat(128);
        write_ws_json(
            &ws,
            "wake.json",
            &json!({"ref": ref_val, "state": "working", "identity": tight_identity(740)}),
        );
        w.host_once();
        write_ws_json(
            &ws,
            "poll.json",
            &json!({
                "ref": ref_val,
                "state": "working",
                "answers": [{"case": "c-000001", "payload": {"bad": true}}],
            }),
        );
        assert_blocked_by_readonly_seats(&w);
        w.host_once();
        verify_spilled_refusal_omission_and_clear(&w, &ws, &ref_val);
        verify_on_trail_refusal_spills_on_later_no_answer_report(&w, &ws);
        w.telar().arg("replay").assert().code(0);
    }

    fn capture_pre_commit_spill_state(w: &World) -> Vec<u8> {
        let db = rusqlite::Connection::open(w.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
        db.execute_batch("CREATE TRIGGER block_spill BEFORE INSERT ON facts BEGIN SELECT RAISE(ABORT, 'interrupted'); END;")
            .unwrap();
        w.telar().args(["host", "--once"]).assert().failure();
        db.execute_batch("DROP TRIGGER block_spill;").unwrap();
        let state_path = w.xdg[2].join("telar/acme/seats/s-000001.json");
        let pre_commit_bytes = fs::read(&state_path).unwrap();
        assert_eq!(
            w.seat_state("s-000001")["runtimeState"]["account"],
            json!("previous-account")
        );
        pre_commit_bytes
    }

    fn verify_spill_survives_stop_after_commit(
        w: &World,
        ws: &Path,
        ref_val: &str,
        pre_commit_bytes: Vec<u8>,
    ) {
        w.host_once();
        let committed = raw_seat_bound_payloads(w).pop().unwrap();
        assert!(
            committed.len() < 1024 && !committed.contains("previous-account"),
            "{committed}"
        );
        fs::write(
            w.xdg[2].join("telar/acme/seats/s-000001.json"),
            pre_commit_bytes,
        )
        .unwrap();
        write_ws_json(
            ws,
            "poll.json",
            &json!({"ref": ref_val, "state": "working"}),
        );
        w.host_once();
        let lines = seen_lines(ws);
        let seen = parse_seen_line(&lines, lines.len().saturating_sub(1), "poll:");
        assert_eq!(seen["account"], json!("previous-account"));
        assert_eq!(
            w.seat_state("s-000001")["runtimeState"]["account"],
            json!("previous-account")
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn seat_bound_interrupted_budget_spill_preserves_existing_holder_after_commit() {
        let cfg = r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Spill"}}],seating:{runner:"acme/runner/state/1",roles:{owner:{manual:true},worker:{manual:false}}}"#;
        let w = init_read_state_world("seat-bound-interrupted-spill", cfg);
        let ws = w.xdg[2].join("telar/acme/roots/workspaces");
        fs::create_dir_all(&ws).unwrap();
        write_ws_json(
            &ws,
            "wake.json",
            &json!({"ref": "thread-1", "state": "working", "holder": {"account": "previous-account"}}),
        );
        w.host_once();
        assert!(
            raw_seat_bound_payloads(&w)
                .last()
                .unwrap()
                .contains("previous-account")
        );
        assert!(w.seat_state("s-000001").get("runtimeState").is_none());
        let ref_val = "f".repeat(128);
        write_ws_json(
            &ws,
            "poll.json",
            &json!({"ref": ref_val, "state": "working", "identity": tight_identity(740)}),
        );
        assert_blocked_by_readonly_seats(&w);
        assert!(
            raw_seat_bound_payloads(&w)
                .last()
                .unwrap()
                .contains("previous-account")
        );
        let pre_commit_bytes = capture_pre_commit_spill_state(&w);
        verify_spill_survives_stop_after_commit(&w, &ws, &ref_val, pre_commit_bytes);
    }

    fn assert_map_missing_keys(file: &Path, keys: &[&str]) {
        let Ok(raw) = fs::read_to_string(file) else {
            return;
        };
        let map: Value = serde_json::from_str(&raw).unwrap();
        for key in keys {
            assert!(map.get(*key).is_none(), "{key} left in {}", file.display());
        }
    }

    fn assert_no_private_seat_state(w: &World, seat: &str) {
        let state = w.xdg[2].join("telar/acme");
        let share = w.xdg[1].join("telar/acme");
        assert!(!state.join(format!("seats/{seat}.json")).exists());
        assert!(!state.join(format!("turns/{seat}.json")).exists());
        let runner_key = format!("runner:{seat}");
        assert_map_missing_keys(&state.join("stuck-notices.json"), &[seat, &runner_key]);
        assert_map_missing_keys(&state.join("runner-errors.json"), &[seat]);
        assert_map_missing_keys(&share.join("seat-runners.json"), &[seat]);
    }

    fn merge_json_entries(file: &Path, entries: Vec<(String, Value)>) {
        let mut map: serde_json::Map<String, Value> = fs::read_to_string(file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        for (key, value) in entries {
            map.insert(key, value);
        }
        fs::write(file, format!("{}\n", Value::Object(map))).unwrap();
    }

    fn plant_leftover_private_state(w: &World, seat: &str) {
        let state = w.xdg[2].join("telar/acme");
        let share = w.xdg[1].join("telar/acme");
        fs::create_dir_all(state.join("seats")).unwrap();
        fs::create_dir_all(state.join("turns")).unwrap();
        fs::write(
            state.join(format!("seats/{seat}.json")),
            "{\"lastState\":\"idle\"}\n",
        )
        .unwrap();
        let turn = json!({
            "seat": seat, "thread": "t-1", "phase": "clear", "digest": "d",
            "cases": ["c-000001"], "toldTurn": "turn:1", "retries": 0
        });
        fs::write(
            state.join(format!("turns/{seat}.json")),
            format!("{turn}\n"),
        )
        .unwrap();
        let notice = |ep: &str| {
            json!({
                "episode": ep, "seat": seat, "role": "worker", "cases": ["c-000001"],
                "reason": { "kind": "wake-failed", "detail": "boom" },
                "target": { "kind": "role", "role": "worker" }
            })
        };
        merge_json_entries(
            &state.join("stuck-notices.json"),
            vec![
                (seat.to_owned(), notice("ep-1")),
                (format!("runner:{seat}"), notice("ep-2")),
            ],
        );
        merge_json_entries(
            &state.join("runner-errors.json"),
            vec![(
                seat.to_owned(),
                json!({
                    "role": "worker", "operation": "wake", "code": "RUNNER_ERROR", "message": "boom",
                    "fingerprint": "fp", "consecutiveFailures": 1, "firstFailedAtMs": 1,
                    "lastFailedAtMs": 1, "nextRetryAtMs": 2
                }),
            )],
        );
        merge_json_entries(
            &share.join("seat-runners.json"),
            vec![(
                seat.to_owned(),
                json!({ "runner": "acme/runner/fake/1", "options": {} }),
            )],
        );
    }

    fn write_fail_after_prepare_agent(w: &World) {
        let agent = format!(
            concat!(
                "#!/bin/sh\nset -eu\nLOG='{}'\n",
                "case \"$1\" in\n",
                "  wake-new) cat >/dev/null; mkdir -p \"$LOG.ws/$2\"; printf 'PREPARED seat=%s\\n' \"$2\" >> \"$LOG\"; exit 1 ;;\n",
                "  poll) printf 'POLL ref=%s\\n' \"$2\" >> \"$LOG\"; exit 1 ;;\n",
                "  end) printf 'END ref=%s seat=%s\\n' \"$2\" \"$3\" >> \"$LOG\"; rm -rf \"$LOG.ws/$3\" ;;\n",
                "esac\n"
            ),
            w.log.display()
        );
        write_exec(&w.bin.join("fake-agent"), &agent);
    }

    #[test]
    fn failed_first_wake_after_prepare_runs_end_with_empty_ref_and_cleans_private_state() {
        for retire_instead in [false, true] {
            let tag = if retire_instead {
                "host-first-wake-retire"
            } else {
                "host-first-wake-close"
            };
            let w = World::new(tag);
            write_fail_after_prepare_agent(&w);
            init(
                &w,
                r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Fail"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
                " as never",
            );
            w.host_once();
            let ws = PathBuf::from(format!("{}.ws/s-000001", w.log.display()));
            assert!(ws.is_dir(), "prepare should have created workspace");
            assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
            if retire_instead {
                w.telar().args(["retire", "acme"]).assert().code(0);
            } else {
                w.finish("s-000001", "c-000001");
                w.host_once();
            }
            let log = w.log_text();
            assert!(log.contains("END ref= seat=s-000001"), "{log}");
            assert!(!log.contains("POLL "), "{log}");
            assert!(!ws.exists(), "end should have removed prepared workspace");
            assert_no_private_seat_state(&w, "s-000001");
        }
    }

    #[test]
    fn failed_followup_wake_preserves_live_route_for_cleanup_end() {
        let w = World::new("host-live-route-followup-fail");
        write_tagged_agent(&w, "agent-one");
        let failing_two = format!(
            concat!(
                "#!/bin/sh\nset -eu\nLOG='{}'\n",
                "case \"$2\" in\n",
                "  poll) printf '{{\"ref\":\"%s\",\"state\":\"idle\"}}\\n' \"$3\" ;;\n",
                "  wake-resume) printf 'FAIL_RESUME runner=%s model=%s ref=%s\\n' \"$1\" \"$4\" \"$3\" >> \"$LOG\"; exit 1 ;;\n",
                "  end) printf 'END runner=%s bin=agent-two model=%s ref=%s seat=%s\\n' \"$1\" \"$5\" \"$3\" \"$4\" >> \"$LOG\" ;;\n",
                "esac\n"
            ),
            w.log.display()
        );
        write_exec(&w.bin.join("agent-two"), &failing_two);
        init_multi(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Live"}}],bindings:{worker:{by:"all"}},seating:{runner:"acme/runner/fake/1",options:{bin:"agent-one",model:"opus"},roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));

        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Live"}},{kind:"open",protocol:"work",data:{title:"Next"}}],bindings:{worker:{by:"all"}},seating:{runner:"acme/runner/alt/1",options:{bin:"agent-two",model:"sonnet"},roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        assert!(w.log_text().contains("FAIL_RESUME "), "{}", w.log_text());
        let routes: Value = serde_json::from_str(
            &fs::read_to_string(w.xdg[1].join("telar/acme/seat-runners.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(routes["s-000001"]["runner"], json!("acme/runner/fake/1"));
        assert_eq!(routes["s-000001"]["options"]["model"], json!("opus"));

        w.telar().args(["retire", "acme"]).assert().code(0);
        assert!(
            w.log_text()
                .contains("END runner=fake bin=agent-one model=opus ref=thread-1 seat=s-000001"),
            "{}",
            w.log_text()
        );
        assert_no_private_seat_state(&w, "s-000001");
    }

    #[test]
    fn interrupted_cleanup_finishes_on_next_host_pass_and_retire() {
        let w = World::new("host-interrupted-cleanup-sweep");
        write_agent(&w);
        init(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"Once"}}],seating:{runner:"acme/runner/fake/1",roles:{worker:{manual:false}}}"#,
            " as never",
        );
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        w.finish("s-000001", "c-000001");
        w.host_once();
        assert_no_private_seat_state(&w, "s-000001");

        plant_leftover_private_state(&w, "s-000001");
        w.host_once();
        assert_no_private_seat_state(&w, "s-000001");

        plant_leftover_private_state(&w, "s-000001");
        w.telar().args(["retire", "acme"]).assert().code(0);
        assert_no_private_seat_state(&w, "s-000001");
    }

    #[test]
    fn closed_seat_leftover_state_is_swept_without_affecting_active_seats() {
        let w = World::new("host-closed-seat-sweep");
        write_agent(&w);
        init(&w, TWO_CASES, " as never");
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        w.finish("s-000001", "c-000001");
        w.host_once();
        assert_no_private_seat_state(&w, "s-000001");
        assert!(w.xdg[2].join("telar/acme/seats/s-000002.json").exists());

        plant_leftover_private_state(&w, "s-000001");
        w.host_once();
        assert_no_private_seat_state(&w, "s-000001");
        assert!(w.xdg[2].join("telar/acme/seats/s-000002.json").exists());
        let routes: Value = serde_json::from_str(
            &fs::read_to_string(w.xdg[1].join("telar/acme/seat-runners.json")).unwrap(),
        )
        .unwrap();
        assert!(routes.get("s-000001").is_none());
        assert!(routes.get("s-000002").is_some());
    }

    fn init_shared_bare_repo(root: &Path) -> PathBuf {
        let origin = root.join("origin");
        let bare = root.join("app.git");
        fs::create_dir_all(&origin).unwrap();
        let run = |cwd: &Path, args: &[&str]| {
            Command::new("git")
                .args(args)
                .current_dir(cwd)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@e")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@e")
                .assert()
                .success();
        };
        run(&origin, &["init", "-q", "-b", "main"]);
        run(&origin, &["commit", "-q", "--allow-empty", "-m", "init"]);
        run(root, &["init", "-q", "--bare", "app.git"]);
        run(
            &bare,
            &["config", "remote.origin.url", origin.to_str().unwrap()],
        );
        run(
            &bare,
            &[
                "config",
                "remote.origin.fetch",
                "+refs/heads/*:refs/remotes/origin/*",
            ],
        );
        run(&bare, &["fetch", "-q", "origin"]);
        bare
    }

    fn git_ref_exists(bare: &Path, branch: &str) -> bool {
        Command::new("git")
            .args([
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .current_dir(bare)
            .output()
            .unwrap()
            .status
            .success()
    }

    fn write_fail_prepare_git_agent(
        w: &World,
        (name, branch): (&str, &str),
        (bare, ws_dir, fail_end): (&Path, &Path, &Path),
    ) {
        let script = format!(
            concat!(
                "#!/bin/sh\nset -eu\nLOG='{}'\nBARE='{}'\nWS='{}'\nFAIL='{}'\nBR='{}'\n",
                "case \"$2\" in\n",
                "  wake-new) cat >/dev/null; mkdir -p \"$WS/$3\"; ",
                "git -C \"$BARE\" config -- \"telar-workspace.$3:$WS/$3/app.branch\" \"$BR\"; ",
                "git -C \"$BARE\" worktree add -q -b \"$BR\" -- \"$WS/$3/app\" origin/main; ",
                "printf 'PREPARED runner=%s bin={name} seat=%s\\n' \"$1\" \"$3\" >> \"$LOG\"; exit 1 ;;\n",
                "  poll) printf 'POLL runner=%s bin={name} ref=%s\\n' \"$1\" \"$3\" >> \"$LOG\"; exit 1 ;;\n",
                "  end) if [ -f \"$FAIL\" ]; then printf 'END_FAIL runner=%s bin={name} seat=%s\\n' \"$1\" \"$4\" >> \"$LOG\"; exit 1; fi; ",
                "git -C \"$BARE\" worktree remove --force --force -- \"$WS/$4/app\"; ",
                "git -C \"$BARE\" branch -D -- \"$BR\"; ",
                "git -C \"$BARE\" config --unset-all -- \"telar-workspace.$4:$WS/$4/app.branch\"; ",
                "rm -rf \"$WS/$4\"; ",
                "printf 'END runner=%s bin={name} model=%s ref=%s seat=%s\\n' \"$1\" \"$5\" \"$3\" \"$4\" >> \"$LOG\" ;;\n",
                "esac\n"
            ),
            w.log.display(),
            bare.display(),
            ws_dir.display(),
            fail_end.display(),
            branch,
            name = name
        );
        write_exec(&w.bin.join(name), &script);
    }

    #[test]
    fn retried_initial_wake_under_new_route_retains_and_cleans_all_routes() {
        let w = World::new("host-initial-wake-multi-route");
        let bare = init_shared_bare_repo(&w.dir);
        let ws_one = w.dir.join("ws-one");
        let ws_two = w.dir.join("ws-two");
        let fail_end_one = w.dir.join("fail-end-one");
        let no_fail = w.dir.join("no-fail");
        write_fail_prepare_git_agent(
            &w,
            ("agent-one", "seat/one"),
            (&bare, &ws_one, &fail_end_one),
        );
        write_fail_prepare_git_agent(&w, ("agent-two", "seat/two"), (&bare, &ws_two, &no_fail));

        init_multi(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"One"}}],bindings:{worker:{by:"all"}},seating:{runner:"acme/runner/fake/1",options:{bin:"agent-one",model:"opus"},roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        assert!(ws_one.join("s-000001/app").is_dir());
        assert!(git_ref_exists(&bare, "seat/one"));

        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"One"}},{kind:"open",protocol:"work",data:{title:"Two"}}],bindings:{worker:{by:"all"}},seating:{runner:"acme/runner/alt/1",options:{bin:"agent-two",model:"sonnet"},roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        assert!(ws_two.join("s-000001/app").is_dir());
        assert!(git_ref_exists(&bare, "seat/two"));

        fs::write(&fail_end_one, "1").unwrap();
        w.telar().args(["retire", "acme"]).assert().code(1);
        assert_eq!(w.payloads("seat-closed"), Vec::<Value>::new());
        assert!(ws_one.join("s-000001/app").is_dir());
        assert!(git_ref_exists(&bare, "seat/one"));
        assert!(!ws_two.join("s-000001").exists());
        assert!(!git_ref_exists(&bare, "seat/two"));
        let routes: Value = serde_json::from_str(
            &fs::read_to_string(w.xdg[1].join("telar/acme/seat-runners.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(routes["s-000001"]["primaryDone"], json!(true));
        assert_eq!(
            routes["s-000001"]["pendingCleanup"][0]["runner"],
            json!("acme/runner/fake/1")
        );

        fs::remove_file(&fail_end_one).unwrap();
        w.telar().args(["retire", "acme"]).assert().code(0);
        assert_multi_route_cleanup_settled(&w, &bare, &ws_one);
    }

    #[test]
    fn retried_initial_wake_under_new_route_unavailable_older_runner_does_not_block_healthy_cleanup()
     {
        let w = World::new("host-initial-wake-unavailable-route");
        let bare = init_shared_bare_repo(&w.dir);
        let (ws_one, ws_two) = (w.dir.join("ws-one"), w.dir.join("ws-two"));
        let no_fail = w.dir.join("no-fail");
        write_fail_prepare_git_agent(&w, ("agent-one", "seat/one"), (&bare, &ws_one, &no_fail));
        write_fail_prepare_git_agent(&w, ("agent-two", "seat/two"), (&bare, &ws_two, &no_fail));

        init_multi(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"One"}}],bindings:{worker:{by:"all"}},seating:{runner:"acme/runner/fake/1",options:{bin:"agent-one",model:"opus"},roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        write_config(
            &w,
            r#"name:"acme",initialCases:[{kind:"open",protocol:"work",data:{title:"One"}},{kind:"open",protocol:"work",data:{title:"Two"}}],bindings:{worker:{by:"all"}},seating:{runner:"acme/runner/alt/1",options:{bin:"agent-two",model:"sonnet"},roles:{worker:{manual:false}}}"#,
        );
        w.host_once();
        assert!(ws_one.join("s-000001/app").is_dir() && ws_two.join("s-000001/app").is_dir());

        fs::write(
            w.dir.join("installation.ts"),
            multi_runner_installation("[alt]"),
        )
        .unwrap();
        w.telar().arg("update").assert().code(0);

        let first = w.telar().args(["retire", "acme"]).assert().code(1);
        let stderr = String::from_utf8_lossy(&first.get_output().stderr);
        assert!(stderr.contains("UNKNOWN_RUNNER"), "{stderr}");
        assert_eq!(w.payloads("seat-closed"), Vec::<Value>::new());
        assert!(ws_one.join("s-000001/app").is_dir() && git_ref_exists(&bare, "seat/one"));
        assert!(!ws_two.join("s-000001").exists() && !git_ref_exists(&bare, "seat/two"));
        let routes: Value = serde_json::from_str(
            &fs::read_to_string(w.xdg[1].join("telar/acme/seat-runners.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(routes["s-000001"]["primaryDone"], json!(true));
        assert_eq!(
            routes["s-000001"]["pendingCleanup"][0]["runner"],
            json!("acme/runner/fake/1")
        );

        fs::write(
            w.dir.join("installation.ts"),
            multi_runner_installation("[fake, alt]"),
        )
        .unwrap();
        w.telar().arg("update").assert().code(0);
        w.telar().args(["retire", "acme"]).assert().code(0);
        assert_multi_route_cleanup_settled(&w, &bare, &ws_one);
    }

    fn assert_multi_route_cleanup_settled(w: &World, bare: &Path, ws_one: &Path) {
        let log = w.log_text();
        assert_eq!(
            log.matches("END runner=fake bin=agent-one model=opus ref= seat=s-000001")
                .count(),
            1,
            "{log}"
        );
        assert_eq!(
            log.matches("END runner=alt bin=agent-two model=sonnet ref= seat=s-000001")
                .count(),
            1,
            "{log}"
        );
        assert!(!log.contains("POLL "), "{log}");
        assert!(!ws_one.join("s-000001").exists());
        assert!(!git_ref_exists(bare, "seat/one"));
        assert_no_private_seat_state(w, "s-000001");
    }
}
