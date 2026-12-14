#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod tests {
    use crate::acp_runtime::tests::{
        mkfifo_via_power, read_acp_log, read_seat_state_json, read_turn_json, run_session_pass,
        telar_bin_str, world_watch_env, world_xdg_env_json, write_exec,
    };
    use crate::host_runners::tests::World;
    use crate::support::telar_bin;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::{BufRead, BufReader, Lines};
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStderr, Command, Stdio};
    use std::thread;
    use telar_cli::cli::HostSession;
    use telar_core::world::{GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_powers::process::is_pgid_gone;
    use telar_scratch::socket_dir;

    const TERMINAL: &str = "telar.std/surface/terminal/1";
    const SESSION_SLOT: &str = concat!("{", "session}");
    pub(crate) const MANUAL_OTHERS: &str = ", reviewer: { manual: true }, worker: { manual: true }";

    const LIVE_ACP_PY: &str = r#"#!/usr/bin/env python3
import json, os, socket, subprocess, sys
KEEPER_PY = "import os, signal, sys\nos.setpgid(0, 0)\nc = os.fork()\nif c == 0:\n    signal.pause()\n    os._exit(0)\nos.setpgid(c, int(sys.argv[1]))\nprint('joined', flush=True)\nopen(sys.argv[2]).read()\nos.waitpid(c, 0)\nopen(sys.argv[3], 'w').close()\n"
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
def log(entry):
    with open(cfg["log"], "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
fresh = not os.path.exists(cfg["log"])
prior = None
if os.path.exists(cfg["pidFile"]):
    try:
        os.killpg(int(open(cfg["pidFile"]).read()), 0)
        prior = "alive"
    except ProcessLookupError:
        prior = "gone"
open(cfg["pidFile"], "w").write(str(os.getpid()))
log({"spawn": os.getpid(), "prior": prior})
if cfg.get("spawnFifo"):
    open(cfg["spawnFifo"], "w").close()
if fresh and cfg.get("zombieKeeper"):
    zk = cfg["zombieKeeper"]
    keeper = subprocess.Popen([sys.executable, "-c", KEEPER_PY, str(os.getpgid(0)), zk["release"], zk["reaped"]], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)
    keeper.stdout.readline()
session, prompts = cfg.get("sessionId", "sess-live"), 0
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, method, params = msg.get("id"), msg.get("method"), msg.get("params", {})
    if method is None:
        continue
    log({"method": method, "params": params, "pid": os.getpid()})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}})
    elif method in ("session/new", "session/load"):
        session = params.get("sessionId", session)
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": session, "models": {"currentModelId": "model-a"}}})
        if method == "session/load" and cfg.get("loadFifo"):
            open(cfg["loadFifo"], "w").close()
    elif method == "session/prompt":
        steps = cfg["prompts"]
        step = steps[min(prompts, len(steps) - 1)]
        prompts += 1
        if step.get("holdSocket"):
            with socket.socket(socket.AF_UNIX) as hs:
                hs.connect(step["holdSocket"])
                while hs.recv(64):
                    pass
        if step.get("ignore"):
            for line in sys.stdin:
                note = json.loads(line)
                log({"method": note.get("method"), "params": note.get("params", {}), "pid": os.getpid()})
        if step.get("answer"):
            ans = cfg["answerFile"]
            open(ans, "w").write("{}")
            subprocess.run([cfg["telarBin"], "answer", step["answer"], ans], check=True)
        send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "ok"}}}})
        send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn", "usage": {"inputTokens": 1000, "outputTokens": 100}}})
if cfg.get("linger"):
    open(cfg["linger"]).read()
"#;

    const GROUP_PY: &str = r#"#!/usr/bin/env python3
import os, sys
try:
    os.killpg(int(sys.argv[1]), 0)
    print("alive")
except ProcessLookupError:
    print("gone")
"#;

    const RESUME_PY: &str = r#"#!/usr/bin/env python3
import json, os, sys
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
pgid = int(open(cfg["pidFile"]).read())
try:
    os.killpg(pgid, 0)
    alive = True
except ProcessLookupError:
    alive = False
with open(cfg["log"], "a", encoding="utf-8") as f:
    f.write(json.dumps({"session": sys.argv[2], "adapterAlive": alive}) + "\n")
"#;

    const INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "import { acpRuntime } from \"telar/std\";\n",
        "const chief = role(\"chief\", { view: \"all\" });\n",
        "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
        "const worker = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [chief, reviewer, worker] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const data = fields({ title: t.string({ nonEmpty: true }) });\n",
        "",
        "const brief = protocol(\"brief\", { data, states: [\"open\", \"mid\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"first\", { from: \"open\", to: \"mid\", needs: [answer(chief, empty)] }), step(\"second\", { from: \"mid\", to: \"done\", needs: [answer(chief, empty)] })] });\n",
        "const note = protocol(\"note\", { data, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(chief, empty)] })] });\n",
        "const review = protocol(\"review\", { data, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
        "const work = protocol(\"work\", { data, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(worker, empty)] })] });\n",
        "const emptySchema: StandardSchema<Record<string, never>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: () => ({ value: {} }) } };\n",
        "const legacy = defineRunner({\n",
        "  id: \"acme/runner/fake/1\",\n",
        "  options: emptySchema,\n",
        "  wake: ({ seat }) => ({ ref: `legacy-${seat.seat}`, state: \"idle\", holder: { runner: \"fake\" }, work: [{ id: `lw-${seat.seat}`, startedAt: \"2026-12-12T00:00:00.000Z\", endedAt: \"2026-12-12T00:00:01.000Z\" }] }),\n",
        "  poll: ({ ref }) => ({ ref, state: \"idle\" }),\n",
        "  end: () => {},\n",
        "});\n",
        "export const acme = defineInstallation({\n",
        "  name: \"acme\",\n",
        "  runners: [legacy],\n",
        "  runtimes: [acpRuntime],\n",
        "  spec: () => installation({ name: \"acme\", roles: [chief, reviewer, worker], classes: [ops], protocols: [brief, note, review, work], root: brief, roster: { seating: {}, caps: {}, bindings: { chief: { by: \"all\" } } } }),\n",
        "});\n",
        "export const { declare, call } = acme;\n",
    );

    pub(crate) struct Live {
        pub(crate) w: World,
        pub(crate) log: PathBuf,
        pid: PathBuf,
    }

    impl Live {
        pub(crate) fn adapter(&self) -> u32 {
            fs::read_to_string(&self.pid)
                .unwrap()
                .trim()
                .parse()
                .unwrap()
        }

        pub(crate) fn methods(&self) -> Vec<String> {
            read_acp_log(&self.log)
                .iter()
                .filter_map(|e| e["method"].as_str().map(ToOwned::to_owned))
                .collect()
        }

        pub(crate) fn spawns(&self) -> usize {
            read_acp_log(&self.log)
                .iter()
                .filter(|e| e.get("spawn").is_some())
                .count()
        }

        fn loaded(&self, session: &str) -> bool {
            read_acp_log(&self.log)
                .iter()
                .any(|e| e["method"] == "session/load" && e["params"]["sessionId"] == session)
        }
    }

    pub(crate) fn acp_profile(w: &World, name: &str, script: &Value) -> (Value, PathBuf, PathBuf) {
        let exe = w.bin.join("live-acp");
        write_exec(&exe, LIVE_ACP_PY);
        let (log, pid) = (
            w.dir.join(format!("{name}.jsonl")),
            w.dir.join(format!("{name}.pid")),
        );
        let mut cfg = json!({
            "log": log.display().to_string(),
            "pidFile": pid.display().to_string(),
            "telarBin": telar_bin_str(),
            "answerFile": w.dir.join(format!("{name}-ans.json")).display().to_string(),
        });
        cfg.as_object_mut()
            .unwrap()
            .extend(script.as_object().unwrap().clone());
        let cfg_path = w.dir.join(format!("{name}.json"));
        fs::write(&cfg_path, cfg.to_string()).unwrap();
        let profile = json!({
            "executable": exe.display().to_string(),
            "args": [cfg_path.display().to_string()],
            "pricing": { "model-a": { "input": 1, "output": 2 } },
            "env": world_xdg_env_json(w),
        });
        (profile, log, pid)
    }

    pub(crate) fn live_world(
        tag: &str,
        cases: &[&str],
        script: &Value,
        profile_extra: &Value,
    ) -> Live {
        let w = World::new(tag);
        let (mut profile, log, pid) = acp_profile(&w, "chief", script);
        profile
            .as_object_mut()
            .unwrap()
            .extend(profile_extra.as_object().unwrap().clone());
        fs::write(w.dir.join("installation.ts"), INST).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        write_config(&w, cases, &profile, MANUAL_OTHERS);
        Live { w, log, pid }
    }

    fn write_config(w: &World, cases: &[&str], chief: &Value, extra_roles: &str) {
        write_chief(w, (cases, "acct-cos"), chief, extra_roles);
    }

    pub(crate) fn write_chief(
        w: &World,
        (cases, account): (&[&str], &str),
        chief: &Value,
        extra_roles: &str,
    ) {
        let opened: Vec<String> = cases
            .iter()
            .map(|p| {
                format!("{{ kind: \"open\", protocol: \"{p}\", data: {{ title: \"{p} task\" }} }}")
            })
            .collect();
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 250, initialCases: [{}], seating: {{ roles: {{ chief: {{ mode: \"live\", surface: \"{TERMINAL}\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"{account}\", cfg: {chief} }} }}{extra_roles} }} }} }} as never);\n",
            opened.join(", ")
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        w.telar().arg("check").assert().code(0);
    }

    pub(crate) fn joined(w: &World) -> (HostSession, ManualClock) {
        let session = HostSession::open(world_watch_env(w)).unwrap().join_turns();
        (session, ManualClock::new(TimestampMs::new(1_000)))
    }

    pub(crate) fn stop(mut session: HostSession, clock: &ManualClock) {
        let mut err = Vec::new();
        session.stop(clock, &mut err).unwrap();
        assert_eq!(String::from_utf8(err).unwrap(), "");
    }

    fn assert_live_work(work: &Value) {
        assert_eq!(work["outcome"], json!("done"));
        assert_eq!(work["session"], json!("sess-live"));
        assert_eq!(work["profile"], json!("telar.std/runtime/acp/1@acct-cos"));
        let usd = work["evidence"]["readings"]["usd"].as_f64().unwrap();
        assert!((usd - 0.0012).abs() < 1e-9, "usd={usd}");
    }

    fn files_at(dir: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: dir.display().to_string(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    fn wait_for_trail(w: &World, done: impl Fn(&World) -> bool) {
        let files = files_at(&w.xdg[1].join("telar/acme"));
        let mut watcher = files.watch("trail.sqlite").unwrap();
        watcher.add_tree(&files_at(&w.xdg[2]), ".").unwrap();
        watcher.add_tree(&files, ".").unwrap();
        while !done(w) {
            watcher.recv().unwrap();
        }
    }

    #[test]
    fn live_mode_chief_of_staff_runs_a_prompt_and_records_work() {
        let script = json!({ "prompts": [{ "answer": "c-000001" }] });
        let l = live_world("live-cos-work", &["brief"], &script, &json!({}));
        let (mut session, mut clock) = joined(&l.w);
        run_session_pass(&mut session, &mut clock, 1_000);
        let first = l.adapter();
        assert!(
            !is_pgid_gone(first),
            "the live adapter exited after its turn"
        );
        assert_eq!(
            read_seat_state_json(&l.w, "s-000001")["activePgid"],
            json!(first)
        );
        run_session_pass(&mut session, &mut clock, 2_000);

        let works = l.w.payloads("work-recorded");
        assert_eq!(works.len(), 2, "works={works:?}");
        works.iter().for_each(assert_live_work);
        assert_eq!(works[1]["cases"], json!(["c-000001"]));
        assert_eq!(l.spawns(), 1);
        assert_eq!(
            l.methods(),
            [
                "initialize",
                "session/new",
                "session/prompt",
                "session/prompt"
            ]
        );
        assert_eq!(l.adapter(), first);
        assert!(!is_pgid_gone(first));
        stop(session, &clock);
        assert!(is_pgid_gone(first));
    }

    #[test]
    fn live_mode_one_adapter_and_one_prompt_in_flight() {
        let sockets = socket_dir("live").unwrap();
        let hold = sockets.join("hold.sock");
        let script = json!({ "prompts": [{ "holdSocket": hold.display().to_string(), "answer": "c-000001" }] });
        let l = live_world("live-one-prompt", &["brief"], &script, &json!({}));
        let listener = UnixListener::bind(&hold).unwrap();
        let mut session = HostSession::open(world_watch_env(&l.w)).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 1_000)
                .0
                .runner_spawns,
            1
        );
        let (prompted, _) = listener.accept().unwrap();
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 2_000)
                .0
                .runner_spawns,
            0
        );
        let prompts = || {
            l.methods()
                .iter()
                .filter(|m| *m == "session/prompt")
                .count()
        };
        assert_eq!(prompts(), 1);

        drop(prompted);
        let (mut session, adapter) = (session.join_turns(), l.adapter());
        run_session_pass(&mut session, &mut clock, 3_000);
        let release = thread::spawn(move || drop(listener.accept().unwrap()));
        run_session_pass(&mut session, &mut clock, 4_000);
        release.join().unwrap();
        assert_eq!(prompts(), 2);
        assert_eq!(l.spawns(), 1);
        let pids: Vec<Value> = read_acp_log(&l.log)
            .iter()
            .map(|e| e["pid"].clone())
            .filter(Value::is_number)
            .collect();
        assert!(pids.iter().all(|p| *p == json!(adapter)), "pids={pids:?}");
        assert_eq!(l.w.payloads("work-recorded").len(), 2);
        stop(session, &clock);
    }

    #[test]
    fn live_mode_graceful_stop_leaves_no_adapter_and_restart_reopens_the_session() {
        let script = json!({ "prompts": [{ "answer": "c-000001" }] });
        let l = live_world("live-stop-restart", &["note"], &script, &json!({}));
        let (mut session, mut clock) = joined(&l.w);
        run_session_pass(&mut session, &mut clock, 1_000);
        let first = l.adapter();
        assert!(!is_pgid_gone(first));
        stop(session, &clock);
        assert!(is_pgid_gone(first), "a graceful stop left adapter {first}");
        assert!(
            read_seat_state_json(&l.w, "s-000001")
                .get("activePgid")
                .is_none()
        );

        let (mut session, mut clock) = joined(&l.w);
        run_session_pass(&mut session, &mut clock, 2_000);
        let methods = l.methods();
        assert_eq!(methods[3..], ["initialize", "session/load"]);
        assert!(l.loaded("sess-live"));
        assert_eq!(l.spawns(), 2);
        let second = l.adapter();
        assert!(second != first && !is_pgid_gone(second));
        assert_eq!(l.w.payloads("work-recorded").len(), 1);
        stop(session, &clock);
        assert!(is_pgid_gone(second));
    }

    fn attach_world(tag: &str, script: &Value) -> (Live, PathBuf) {
        let l = live_world(tag, &["note"], script, &json!({}));
        let resume = l.w.bin.join("resume");
        write_exec(&resume, RESUME_PY);
        let resume_log = l.w.dir.join("resume.jsonl");
        let rcfg = l.w.dir.join("resume.json");
        let rjson = json!({ "pidFile": l.pid.display().to_string(), "log": resume_log.display().to_string() });
        fs::write(&rcfg, rjson.to_string()).unwrap();
        let (mut profile, _, _) = acp_profile(&l.w, "chief", script);
        profile["resumeCmd"] = json!([
            resume.display().to_string(),
            rcfg.display().to_string(),
            SESSION_SLOT
        ]);
        write_config(&l.w, &["note"], &profile, MANUAL_OTHERS);
        (l, resume_log)
    }

    #[test]
    fn live_mode_attach_parks_the_adapter_before_the_ready_mark() {
        let script = json!({ "prompts": [{ "answer": "c-000001" }] });
        let (l, resume_log) = attach_world("live-attach", &script);
        let (mut session, mut clock) = joined(&l.w);
        run_session_pass(&mut session, &mut clock, 1_000);
        let first = l.adapter();
        thread::scope(|s| {
            let attach = s.spawn(|| l.w.telar().args(["attach", "s-000001"]).output().unwrap());
            wait_for_trail(&l.w, |w| held_surface(w).is_some());
            assert_eq!(held_surface(&l.w).as_deref(), Some(TERMINAL));
            run_session_pass(&mut session, &mut clock, 2_000);
            let out = attach.join().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        });
        let resumed = read_acp_log(&resume_log);
        assert_eq!(
            resumed,
            [json!({ "session": "sess-live", "adapterAlive": false })]
        );
        assert!(is_pgid_gone(first));

        run_session_pass(&mut session, &mut clock, 3_000);
        assert_eq!(l.methods()[3..], ["initialize", "session/load"]);
        assert!(l.loaded("sess-live"));
        stop(session, &clock);
    }

    #[test]
    fn live_mode_attach_after_an_unproven_park_writes_no_ready_mark_and_leaves_the_seat_stuck() {
        let probe = World::new("live-attach-zombie-fifo");
        let zombie = Zombie::new(&probe);
        let script = json!({ "prompts": [{ "answer": "c-000001" }], "zombieKeeper": zombie.cfg });
        let (l, resume_log) = attach_world("live-attach-unproven", &script);
        let (mut session, mut clock) = joined(&l.w);
        run_session_pass(&mut session, &mut clock, 1_000);
        let adapter = l.adapter();
        thread::scope(|s| {
            let attach = s.spawn(|| l.w.telar().args(["attach", "s-000001"]).output().unwrap());
            wait_for_trail(&l.w, |w| held_surface(w).is_some());
            run_session_pass(&mut session, &mut clock, 2_000);
            run_session_pass(&mut session, &mut clock, 3_000);
            assert!(
                !resume_log.exists(),
                "attach resumed beside group {adapter}"
            );
            let turn = read_turn_json(&l.w, "s-000001");
            assert_eq!(turn["phase"], json!("stuck"));
            assert_eq!(turn["reason"]["kind"], json!("turn-exit-unproven"));
            assert_eq!(
                read_seat_state_json(&l.w, "s-000001")["activePgid"],
                json!(adapter)
            );

            zombie.reap();
            run_session_pass(&mut session, &mut clock, 4_000);
            run_session_pass(&mut session, &mut clock, 5_000);
            let out = attach.join().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        });
        assert_eq!(
            read_acp_log(&resume_log),
            [json!({ "session": "sess-live", "adapterAlive": false })]
        );
        stop(session, &clock);
    }

    fn held_surface(w: &World) -> Option<String> {
        w.payloads("seat-bound")
            .last()
            .and_then(|s| s["holder"]["held"].as_str())
            .map(ToOwned::to_owned)
    }

    struct HostGuard(Child, Lines<BufReader<ChildStderr>>);

    impl HostGuard {
        fn said(&mut self, words: &[&str]) -> String {
            self.1
                .find(|line| {
                    let line = line.as_deref().unwrap_or_default();
                    words.iter().any(|w| line.starts_with(w))
                })
                .unwrap()
                .unwrap()
        }
    }

    impl Drop for HostGuard {
        fn drop(&mut self) {
            drop(self.0.kill());
            drop(self.0.wait());
        }
    }

    fn spawn_host(w: &World, exe: &Path, args: &[&str]) -> HostGuard {
        #[expect(
            clippy::disallowed_methods,
            reason = "runs the compiled telar host loop in an integration test"
        )]
        let mut child = Command::new(exe)
            .args(args)
            .current_dir(&w.dir)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", w.bin.display()))
            .env("XDG_CONFIG_HOME", &w.xdg[0])
            .env("XDG_DATA_HOME", &w.xdg[1])
            .env("XDG_STATE_HOME", &w.xdg[2])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stderr.take().unwrap()).lines();
        HostGuard(child, lines)
    }

    pub(crate) struct Zombie {
        pub(crate) cfg: Value,
        release: PathBuf,
        reaped: PathBuf,
    }

    impl Zombie {
        pub(crate) fn new(probe: &World) -> Self {
            let (release, reaped) = (
                probe.dir.join("release.fifo"),
                probe.dir.join("reaped.fifo"),
            );
            mkfifo_via_power(&release);
            mkfifo_via_power(&reaped);
            let cfg = json!({ "release": release.display().to_string(), "reaped": reaped.display().to_string() });
            Self {
                cfg,
                release,
                reaped,
            }
        }

        pub(crate) fn reap(&self) {
            drop(OpenOptions::new().write(true).open(&self.release).unwrap());
            assert_eq!(fs::read(&self.reaped).unwrap(), b"");
        }
    }

    #[test]
    fn live_mode_a_crash_with_an_unproven_exit_leaves_the_seat_stuck() {
        let probe = World::new("live-crash-fifo");
        let (linger, spawned) = (probe.dir.join("linger.fifo"), probe.dir.join("spawn.fifo"));
        mkfifo_via_power(&linger);
        mkfifo_via_power(&spawned);
        let script = json!({
            "prompts": [{ "answer": "c-000001" }],
            "linger": linger.display().to_string(),
            "spawnFifo": spawned.display().to_string(),
        });
        let l = live_world("live-crash", &["note"], &script, &json!({}));
        let host = spawn_host(&l.w, telar_bin(), &["host"]);
        assert_eq!(fs::read(&spawned).unwrap(), b"");
        wait_for_trail(&l.w, |w| !w.payloads("work-recorded").is_empty());
        drop(host);
        let adapter = l.adapter();
        assert!(!is_pgid_gone(adapter));

        l.w.host_once();
        let turn = read_turn_json(&l.w, "s-000001");
        assert_eq!(turn["phase"], json!("stuck"));
        assert_eq!(turn["reason"]["kind"], json!("turn-exit-unproven"));
        assert_eq!(
            read_seat_state_json(&l.w, "s-000001")["activePgid"],
            json!(adapter)
        );
        assert!(
            !is_pgid_gone(adapter),
            "the host signalled an unproven group"
        );
        assert_eq!(l.spawns(), 1);
        drop(OpenOptions::new().write(true).open(&linger).unwrap());
    }

    fn host_locked(w: &World) -> bool {
        files_at(&w.xdg[2].join("telar/acme"))
            .is_locked("host.lock")
            .unwrap()
    }

    fn wait_for_unlock(w: &World) {
        let file = OpenOptions::new()
            .write(true)
            .open(w.xdg[2].join("telar/acme/host.lock"))
            .unwrap();
        file.lock().unwrap();
    }

    fn swap_in_probe(l: &Live, exe: &Path, (adapter, round): (u32, &str)) -> PathBuf {
        let group = l.w.bin.join("group-probe");
        write_exec(&group, GROUP_PY);
        let (next, seen) = (l.w.bin.join(round), l.w.dir.join(format!("{round}.seen")));
        let (group, seen_at, real) = (group.display(), seen.display(), telar_bin().display());
        let wrapper = format!(
            "#!/bin/sh\n{group} {adapter} >{seen_at}\ncat {seen_at} >&2\nexec {real} \"$@\"\n"
        );
        write_exec(&next, &wrapper);
        fs::rename(&next, exe).unwrap();
        seen
    }

    #[test]
    fn live_mode_host_all_reexecs_only_once_an_unproven_park_is_gone_and_reloads_the_session() {
        let probe = World::new("live-reexec-fifo");
        let zombie = Zombie::new(&probe);
        let (spawned, loaded) = (probe.dir.join("spawn.fifo"), probe.dir.join("load.fifo"));
        mkfifo_via_power(&spawned);
        mkfifo_via_power(&loaded);
        let script = json!({
            "prompts": [{ "answer": "c-000001" }],
            "spawnFifo": spawned.display().to_string(),
            "loadFifo": loaded.display().to_string(),
            "zombieKeeper": zombie.cfg,
        });
        let l = live_world("live-reexec", &["note"], &script, &json!({}));
        l.w.telar().args(["resume", "acme"]).assert().code(0);
        let exe = l.w.bin.join("telar-host");
        fs::copy(telar_bin(), &exe).unwrap();
        let mut host = spawn_host(&l.w, &exe, &["host", "--all"]);
        assert_eq!(fs::read(&spawned).unwrap(), b"");
        wait_for_trail(&l.w, |w| !w.payloads("work-recorded").is_empty());
        let adapter = l.adapter();
        let said = ["HOST_REEXEC_HELD", "alive", "gone"];

        let first = swap_in_probe(&l, &exe, (adapter, "first"));
        assert!(host.said(&said).starts_with("HOST_REEXEC_HELD"));
        assert!(
            !first.exists(),
            "the host re-executed beside unproven group {adapter}"
        );
        l.w.telar().args(["pause", "acme"]).assert().code(0);
        wait_for_unlock(&l.w);
        let second = swap_in_probe(&l, &exe, (adapter, "second"));
        assert!(
            host.said(&said).starts_with("HOST_REEXEC_HELD"),
            "a paused instance dropped the proof"
        );
        assert!(!second.exists());

        zombie.reap();
        assert_eq!(host.said(&said), "gone");
        l.w.telar().args(["resume", "acme"]).assert().code(0);
        assert_eq!(fs::read(&spawned).unwrap(), b"");
        assert_eq!(fs::read(&loaded).unwrap(), b"");
        assert!(l.loaded("sess-live"));
        assert_eq!(l.spawns(), 2);
        assert_ne!(l.adapter(), adapter);
    }

    #[test]
    fn live_mode_sigterm_holds_the_lock_until_an_unproven_adapter_group_is_gone() {
        let probe = World::new("live-sigterm-zombie-fifo");
        let (zombie, spawned) = (Zombie::new(&probe), probe.dir.join("spawn.fifo"));
        mkfifo_via_power(&spawned);
        let script = json!({ "prompts": [{ "answer": "c-000001" }], "spawnFifo": spawned.display().to_string(), "zombieKeeper": zombie.cfg });
        let l = live_world("live-sigterm-zombie", &["note"], &script, &json!({}));
        let mut host = spawn_host(&l.w, telar_bin(), &["host"]);
        assert_eq!(fs::read(&spawned).unwrap(), b"");
        wait_for_trail(&l.w, |w| !w.payloads("work-recorded").is_empty());
        let adapter = l.adapter();
        term(&host.0);

        assert!(
            host.said(&["HOST_STOP_WAITING"])
                .contains(&adapter.to_string())
        );
        assert!(host.0.try_wait().unwrap().is_none());
        assert!(host_locked(&l.w));
        zombie.reap();
        assert!(host.0.wait().unwrap().success());
        assert!(!host_locked(&l.w));
    }

    fn one_shot_holds_the_lock_until_the_parked_group_is_gone(tag: &str, args: &[&str]) {
        let probe = World::new(&format!("{tag}-fifo"));
        let zombie = Zombie::new(&probe);
        let script = json!({ "prompts": [{ "answer": "c-000001" }], "zombieKeeper": zombie.cfg });
        let l = live_world(tag, &["note"], &script, &json!({}));
        if args.contains(&"--all") {
            l.w.telar().args(["resume", "acme"]).assert().code(0);
        }
        let mut host = spawn_host(&l.w, telar_bin(), args);
        let waiting = host.said(&["HOST_STOP_WAITING"]);
        let adapter = l.adapter();
        assert!(waiting.contains(&format!("group {adapter} ")), "{waiting}");
        assert!(!is_pgid_gone(adapter));
        assert_eq!(
            read_seat_state_json(&l.w, "s-000001")["activePgid"],
            json!(adapter)
        );
        assert!(host.0.try_wait().unwrap().is_none());
        assert!(host_locked(&l.w));
        zombie.reap();
        assert!(host.0.wait().unwrap().success());
        assert!(is_pgid_gone(adapter));
        assert!(!host_locked(&l.w));

        l.w.telar().args(args).assert().code(0);
        assert_eq!(l.spawns(), 2);
        assert!(l.loaded("sess-live"));
        let methods = l.methods();
        let count = |name: &str| methods.iter().filter(|m| *m == name).count();
        assert_eq!((count("session/new"), count("session/prompt")), (1, 1));
        assert_eq!(l.w.payloads("work-recorded").len(), 1);
        assert!(is_pgid_gone(l.adapter()));
        assert!(!host_locked(&l.w));
    }

    #[test]
    fn live_mode_host_once_holds_the_lock_until_an_unproven_adapter_group_is_gone() {
        one_shot_holds_the_lock_until_the_parked_group_is_gone(
            "live-once-zombie",
            &["host", "--once"],
        );
    }

    #[test]
    fn live_mode_host_all_once_holds_the_lock_until_an_unproven_adapter_group_is_gone() {
        one_shot_holds_the_lock_until_the_parked_group_is_gone(
            "live-all-once-zombie",
            &["host", "--all", "--once"],
        );
    }

    fn term(host: &Child) {
        #[expect(
            clippy::disallowed_methods,
            reason = "delivers SIGTERM to the compiled host loop in an integration test"
        )]
        let term = Command::new("kill")
            .args(["-TERM", &host.id().to_string()])
            .status()
            .unwrap();
        assert!(term.success());
    }

    fn sigterm_parks_the_adapter_and_exits_cleanly(tag: &str, args: &[&str]) {
        let probe = World::new(&format!("{tag}-fifo"));
        let spawned = probe.dir.join("spawn.fifo");
        mkfifo_via_power(&spawned);
        let script = json!({ "prompts": [{ "answer": "c-000001" }], "spawnFifo": spawned.display().to_string() });
        let l = live_world(tag, &["note"], &script, &json!({}));
        if args.contains(&"--all") {
            l.w.telar().args(["resume", "acme"]).assert().code(0);
        }
        let mut host = spawn_host(&l.w, telar_bin(), args);
        assert_eq!(fs::read(&spawned).unwrap(), b"");
        wait_for_trail(&l.w, |w| !w.payloads("work-recorded").is_empty());
        let adapter = l.adapter();
        assert!(!is_pgid_gone(adapter));
        term(&host.0);
        let status = host.0.wait().unwrap();
        assert!(status.success(), "{args:?} ended with {status}");
        assert!(is_pgid_gone(adapter), "SIGTERM left adapter {adapter}");
        assert!(
            read_seat_state_json(&l.w, "s-000001")
                .get("activePgid")
                .is_none()
        );
        assert_eq!(l.w.payloads("work-recorded").len(), 1);
        assert!(!host_locked(&l.w));
        l.w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn live_mode_sigterm_to_the_host_loop_parks_the_adapter_and_exits_cleanly() {
        sigterm_parks_the_adapter_and_exits_cleanly("live-sigterm", &["host"]);
    }

    #[test]
    fn live_mode_sigterm_to_the_host_all_loop_parks_the_adapter_and_exits_cleanly() {
        sigterm_parks_the_adapter_and_exits_cleanly("live-all-sigterm", &["host", "--all"]);
    }

    const GATED: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(w, contract(\"empty\", {}))] })] });\n",
        "const none: StandardSchema<Record<string, never>> = { \"~standard\": { version: 1, vendor: \"aaa\", validate: () => ({ value: {} }) } };\n",
        "const gate = defineRunner({ id: \"aaa/runner/gate/1\", options: none,\n",
        "  wake: (_input, p) => { p.process({ executable: \"gate\", args: [] }); return { ref: \"gate-1\", state: \"working\" }; },\n",
        "  poll: ({ ref }) => ({ ref, state: \"working\" }), end: () => {} });\n",
        "export const aaa = defineInstallation({ name: \"aaa\", capabilities: [\"process\"], runners: [gate],\n",
        "  spec: () => installation({ name: \"aaa\", roles: [w], classes: [defineClass(\"ops\", { authorized: [w] })], protocols: [work], root: work, roster: { seating: {}, caps: {}, grants: { aaa: { process: [{ executable: \"gate\", argsPrefix: [] }] } } as never } }) });\n",
        "export const { declare, call } = aaa;\n",
    );

    #[test]
    fn live_mode_sigterm_during_one_installations_pass_starts_no_later_installation() {
        let l = live_world(
            "live-all-sigterm-mid-tick",
            &["note"],
            &json!({ "prompts": [{ "answer": "c-000001" }] }),
            &json!({}),
        );
        let (gated, entered, release) = (
            l.w.dir.join("aaa"),
            l.w.dir.join("entered.fifo"),
            l.w.dir.join("release.fifo"),
        );
        mkfifo_via_power(&entered);
        mkfifo_via_power(&release);
        write_exec(
            &l.w.bin.join("gate"),
            &format!(
                "#!/bin/sh\n: > '{}'\ncat '{}' > /dev/null\n",
                entered.display(),
                release.display()
            ),
        );
        fs::create_dir_all(&gated).unwrap();
        fs::write(gated.join("installation.ts"), GATED).unwrap();
        let run = |args: &[&str]| l.w.telar().current_dir(&gated).args(args).assert().code(0);
        run(&["init", "./installation.ts"]);
        fs::write(gated.join("telar.config.ts"), "import { aaa } from \"./installation.ts\";\nexport default aaa.config({ name: \"aaa\", initialCases: [{ kind: \"open\", protocol: \"work\", data: { title: \"gate\" } }], seating: { runner: \"aaa/runner/gate/1\", roles: { worker: { manual: false } } } } as never);\n").unwrap();
        for args in [&["check"][..], &["resume", "aaa"], &["resume", "acme"]] {
            run(args);
        }
        let mut host = spawn_host(&l.w, telar_bin(), &["host", "--all"]);
        assert_eq!(fs::read(&entered).unwrap(), b"");
        term(&host.0);
        fs::write(&release, "").unwrap();
        let status = host.0.wait().unwrap();
        assert!(status.success(), "host --all ended with {status}");
        assert!(l.w.xdg[2].join("telar/aaa/last-pass.json").is_file());
        assert!(!l.w.xdg[2].join("telar/acme/last-pass.json").exists());
        assert!(!l.log.exists(), "acme started a turn after the stop");
    }

    #[test]
    fn live_mode_a_prompt_past_its_deadline_is_cancelled_then_torn_down() {
        let script = json!({ "prompts": [{ "answer": "c-000001" }, { "ignore": true }] });
        let l = live_world(
            "live-deadline",
            &["brief"],
            &script,
            &json!({ "timeoutMs": 1_000 }),
        );
        let (mut session, mut clock) = joined(&l.w);
        run_session_pass(&mut session, &mut clock, 1_000);
        let adapter = l.adapter();
        run_session_pass(&mut session, &mut clock, 2_000);

        let cancel = read_acp_log(&l.log)
            .into_iter()
            .find(|e| e["method"] == "session/cancel")
            .unwrap();
        assert_eq!(cancel["params"]["sessionId"], json!("sess-live"));
        assert!(
            is_pgid_gone(adapter),
            "an ignoring adapter outlived its deadline"
        );
        assert!(
            read_seat_state_json(&l.w, "s-000001")
                .get("activePgid")
                .is_none()
        );
        let works = l.w.payloads("work-recorded");
        assert_eq!(works.len(), 2);
        assert_ne!(works[1]["outcome"], json!("done"));
        assert_eq!(l.spawns(), 1);
        stop(session, &clock);
    }

    #[test]
    fn live_mode_turn_and_legacy_runner_seats_are_unchanged_beside_a_live_seat() {
        let script = json!({ "prompts": [{ "answer": "c-000001" }] });
        let l = live_world("live-beside", &["note"], &script, &json!({}));
        let rev_script = json!({ "prompts": [{ "answer": "c-000002" }], "sessionId": "sess-rev" });
        let (rev, rev_log, rev_pid) = acp_profile(&l.w, "reviewer", &rev_script);
        let (chief, _, _) = acp_profile(&l.w, "chief", &script);
        let roles = format!(
            ", reviewer: {{ mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {rev} }} }}, worker: {{ runner: \"acme/runner/fake/1\" }}"
        );
        write_config(&l.w, &["note", "review", "work"], &chief, &roles);

        let (mut session, mut clock) = joined(&l.w);
        run_session_pass(&mut session, &mut clock, 1_000);
        let works = l.w.payloads("work-recorded");
        assert_eq!(works.len(), 3, "works={works:?}");
        assert!(
            works
                .iter()
                .any(|wk| wk["session"] == json!("sess-rev") && wk["outcome"] == json!("done"))
        );
        assert!(
            works
                .iter()
                .any(|wk| wk["work_id"].as_str().is_some_and(|s| s.starts_with("lw-")))
        );
        let reviewer = fs::read_to_string(&rev_pid)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            is_pgid_gone(reviewer),
            "a turn-mode adapter outlived its turn"
        );
        assert!(
            read_acp_log(&rev_log)
                .iter()
                .any(|e| e["method"] == "session/new")
        );
        let chief_pgid = l.adapter();
        assert!(!is_pgid_gone(chief_pgid));
        stop(session, &clock);
        assert!(is_pgid_gone(chief_pgid));
    }
}
