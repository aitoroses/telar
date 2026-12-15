#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod tests {
    use crate::acp_runtime::tests::{
        Steps, assert_case_usd, install_acp_reviewer, read_acp_log, status_json, telar_bin_str,
        write_exec, write_fake_acp,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::process::{self, Output};
    use std::thread;
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_powers::process::is_pid_alive;
    use telar_scratch::socket_dir;

    const TERMINAL: &str = "telar.std/surface/terminal/1";

    const FAKE_RESUME_PY: &str = r#"#!/usr/bin/env python3
import json, os, signal, sys

cfg_path, session_id = sys.argv[1], sys.argv[2]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)

def log(entry):
    with open(cfg["log"], "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")

def is_open(fd):
    try:
        os.fstat(fd)
        return True
    except OSError:
        return False

log({
    "openFds": [fd for fd in range(3, 64) if is_open(fd)],
    "session": session_id,
    "seat": os.environ.get("TELAR_SEAT", ""),
    "cwd": os.getcwd(),
    "pid": os.getpid(),
    "sigintIgnored": signal.getsignal(signal.SIGINT) == signal.SIG_IGN,
    "sigquitIgnored": signal.getsignal(signal.SIGQUIT) == signal.SIG_IGN,
})

if cfg.get("speak"):
    sys.stdout.write("native-out\n")
    sys.stdout.flush()
    sys.stderr.write("native-err\n")
    sys.stderr.flush()

if cfg.get("killParent"):
    os.kill(os.getppid(), signal.SIGKILL)
    devnull = os.open(os.devnull, os.O_WRONLY)
    os.dup2(devnull, 1)
    os.dup2(devnull, 2)

if cfg.get("enterFifo"):
    with open(cfg["enterFifo"], "wb", buffering=0) as ef:
        ef.write(b"A")
        with open(cfg["releaseFifo"], "rb") as rf:
            if rf.read(1) != b"R":
                raise RuntimeError("missing release")
            ef.write(b"D")

exit_fifo = open(cfg["exitFifo"], "w", encoding="utf-8") if cfg.get("exitFifo") else None

entry = cfg.get("transcriptEntry")
if entry and cfg.get("transcriptDir"):
    os.makedirs(cfg["transcriptDir"], exist_ok=True)
    with open(cfg["holdFile"], "r", encoding="utf-8") as hf:
        hold = json.load(hf)
    line = dict(entry)
    line["atMs"] = int(hold["attachedAtMs"]) + 1
    tpath = os.path.join(cfg["transcriptDir"], f"{session_id}.jsonl")
    with open(tpath, "a", encoding="utf-8") as tf:
        tf.write(json.dumps(line) + "\n")

if cfg.get("interruptGroup"):
    try:
        os.killpg(os.getpgrp(), signal.SIGINT)
        signal.pause()
    except KeyboardInterrupt:
        log({"got": "SIGINT"})
    os.killpg(os.getpgrp(), signal.SIGQUIT)
    signal.pause()

sys.exit(cfg.get("exitCode", 0))
"#;

    const PGRUN_PY: &str = "#!/usr/bin/env python3\nimport os, sys\nos.setpgid(0, 0)\nos.execv(sys.argv[1], sys.argv[1:])\n";

    pub(crate) fn mkfifo(path: &Path) {
        assert_cmd::Command::new("mkfifo")
            .arg(path)
            .assert()
            .success();
    }

    pub(crate) struct FifoGuard(fs::File, fs::File);
    pub(crate) fn wait_for_attach(enter: &Path, release: &Path) -> FifoGuard {
        let mut reader = fs::File::open(enter).unwrap();
        let mut signal = [0];
        reader.read_exact(&mut signal).unwrap();
        assert_eq!(&signal, b"A");
        FifoGuard(
            reader,
            OpenOptions::new().write(true).open(release).unwrap(),
        )
    }

    impl Drop for FifoGuard {
        fn drop(&mut self) {
            self.1.write_all(b"R").unwrap();
            let mut signal = [0];
            self.0.read_exact(&mut signal).unwrap();
            assert_eq!(&signal, b"D");
        }
    }

    pub(crate) fn write_fake_resume(w: &World, cfg: &Value) -> (String, String) {
        let exe = w.bin.join("fake-resume");
        write_exec(&exe, FAKE_RESUME_PY);
        let cfg_path = w.dir.join("fake-resume-cfg.json");
        fs::write(&cfg_path, serde_json::to_string_pretty(cfg).unwrap()).unwrap();
        (exe.display().to_string(), cfg_path.display().to_string())
    }

    fn set_resume_flag(w: &World, key: &str) {
        let cfg_path = w.dir.join("fake-resume-cfg.json");
        let mut rcfg: Value =
            serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
        rcfg[key] = json!(true);
        fs::write(&cfg_path, rcfg.to_string()).unwrap();
    }

    pub(crate) fn install(w: &World, steps: Steps, cfg: &Value) {
        install_acp_reviewer(w, steps, &cfg.to_string());
    }

    pub(crate) fn hold_file_path(w: &World) -> PathBuf {
        w.xdg[2].join("telar/acme/holds/s-000001.json")
    }

    fn surface_rows(w: &World) -> Vec<String> {
        let out = w.telar().args(["status", "--surface", TERMINAL]).output();
        let out = out.unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        text.lines().skip(1).map(ToOwned::to_owned).collect()
    }

    pub(crate) fn attach_targets(w: &World) -> Vec<String> {
        let out = w
            .telar()
            .env("COMPLETE", "fish")
            .args(["--", "telar", "attach", ""])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| line.split('\t').next().map(str::to_owned))
            .collect()
    }

    pub(crate) fn latest_seat_held(w: &World) -> Option<String> {
        w.payloads("seat-bound")
            .last()
            .and_then(|s| s["holder"]["held"].as_str())
            .map(ToOwned::to_owned)
    }

    pub(crate) fn files_at(dir: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: dir.display().to_string(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    pub(crate) fn wait_for_trail_hold(w: &World) {
        let files = files_at(&w.xdg[1].join("telar/acme"));
        let mut watcher = files.watch("trail.sqlite").unwrap();
        watcher.add_tree(&files_at(&w.xdg[2]), ".").unwrap();
        while latest_seat_held(w).is_none() || !hold_file_path(w).exists() {
            watcher.recv().unwrap();
        }
    }

    pub(crate) fn combined_out(out: &Output) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    pub(crate) fn attach_cfg(
        acp: &(String, String),
        res: &(String, String),
        tdir: Option<&Path>,
    ) -> Value {
        let mut cfg = json!({
            "executable": acp.0, "args": [acp.1],
            "resumeCmd": [res.0, res.1, "{session}"],
            "pricing": { "model-a": { "input": 2, "output": 10 } }
        });
        if let Some(d) = tdir {
            cfg["transcriptDir"] = json!(d.display().to_string());
        }
        cfg
    }

    fn priced_resume(w: &World, tdir: &Path, tokens: (u64, u64)) -> (String, String) {
        write_fake_resume(
            w,
            &json!({
                "log": w.dir.join("resume.jsonl").display().to_string(),
                "transcriptDir": tdir.display().to_string(),
                "holdFile": hold_file_path(w).display().to_string(),
                "transcriptEntry": { "model": "model-a", "usage": { "input_tokens": tokens.0, "output_tokens": tokens.1 } }
            }),
        )
    }

    pub(crate) fn acp_turns(w: &World, turns: &Value) -> Value {
        json!({
            "log": w.dir.join("acp.jsonl").display().to_string(),
            "counterFile": w.dir.join("turn.cnt").display().to_string(),
            "telarBin": telar_bin_str(),
            "answerFile": w.dir.join("ans.json").display().to_string(),
            "turns": turns
        })
    }

    pub(crate) fn two_answering_turns(w: &World, session_id: &str) -> Value {
        let turn = json!({ "sessionId": session_id, "answerCase": "c-000001", "usage": { "inputTokens": 10, "outputTokens": 5 } });
        acp_turns(w, &json!([turn, turn]))
    }

    pub(crate) fn assert_replay_ok(w: &World) {
        let replay = w.telar().arg("replay").output().unwrap();
        assert!(
            replay.status.success()
                && String::from_utf8_lossy(&replay.stdout).contains("REPLAY_OK")
        );
    }

    fn loaded_session(w: &World, sid: &str) -> bool {
        read_acp_log(&w.dir.join("acp.jsonl"))
            .iter()
            .any(|e| e["method"] == "session/load" && e["params"]["sessionId"] == sid)
    }

    pub(crate) fn blocking_resume_world(name: &str, session_id: &str) -> (World, PathBuf, PathBuf) {
        let w = World::new(name);
        let (enter_r, rel_r) = (w.dir.join("enter-r.fifo"), w.dir.join("rel-r.fifo"));
        mkfifo(&enter_r);
        mkfifo(&rel_r);
        let acp = write_fake_acp(&w, &two_answering_turns(&w, session_id));
        let res = write_fake_resume(
            &w,
            &json!({
                "log": w.dir.join("resume.jsonl").display().to_string(),
                "enterFifo": enter_r.display().to_string(),
                "releaseFifo": rel_r.display().to_string()
            }),
        );
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.host_once();
        (w, enter_r, rel_r)
    }

    fn assert_attach_fails_unlaunched(name: &str, resume: Option<(&str, bool)>, want: &str) {
        let w = World::new(name);
        let acp_log = w.dir.join("acp.jsonl");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-unlaunched-1"));
        let exe = w.bin.join("resume");
        match resume {
            Some((body, true)) => write_exec(&exe, body),
            Some((body, false)) => fs::write(&exe, body).unwrap(),
            None => {}
        }
        let res = (exe.display().to_string(), String::from("cfg.json"));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.host_once();
        let works = w.payloads("work-recorded").len();
        let before = read_acp_log(&acp_log).len();
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(!out.status.success());
        let text = combined_out(&out);
        assert!(
            text.contains("ATTACH_FAILED") && text.contains(want),
            "{text}"
        );
        assert_eq!(w.payloads("work-recorded").len(), works);
        assert_eq!(latest_seat_held(&w), None);
        assert!(!hold_file_path(&w).exists());
        w.host_once();
        assert!(read_acp_log(&acp_log).len() > before);
        assert_replay_ok(&w);
    }

    const CTX_INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, step, t, type RunnerSeatRef, type WorldPowers } from \"telar/spec\";\n",
        "import { acpRuntime } from \"telar/std\";\n",
        "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [reviewer] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"mid\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"step1\", { from: \"open\", to: \"mid\", needs: [answer(reviewer, empty)] }), step(\"step2\", { from: \"mid\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
        "const pick = (seat: RunnerSeatRef, powers: Pick<WorldPowers, \"read\" | \"roots\">): string => {\n",
        "  const c = seat.binding.kind === \"case\" ? powers.read.case(seat.binding.case_id) : undefined;\n",
        "  if (c === undefined) throw new Error(\"bound case not visible\");\n",
        "  return `${powers.roots[\"work\"] ?? \"\"}/${c.id}`;\n",
        "};\n",
        "const { id: _id, admitCfg: _a, dispatch: _d, resumeCmd, ...acp } = acpRuntime;\n",
        "const ctx = defineRuntime({ ...acp, id: \"acme/runtime/ctx/1\", start: (i, p) => ({ ...acp.start(i, p), cwd: pick(i.seat, p) }), resumeCmd: (p, s, ws, c) => { const cmd = resumeCmd?.(p, s, ws); return cmd && c ? { ...cmd, cwd: pick(c.seat, c.powers) } : cmd; } });\n",
        "const bare = defineRuntime({ ...acp, id: \"acme/runtime/bare/1\" });\n",
        "const lookup = defineRuntime({ ...acp, id: \"acme/runtime/lookup/1\", resumeCmd: ctx.resumeCmd });\n",
        "const swap = defineRuntime({ ...acp, id: \"acme/runtime/swap/1\", resumeCmd: (p, s, ws, c) => { const cmd = ctx.resumeCmd?.(p, s, ws, c); return cmd && { ...cmd, env: { ...cmd.env, CLAUDE_CONFIG_DIR: `${cmd.env?.[\"CLAUDE_CONFIG_DIR\"] ?? \"\"}-b` } }; } });\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"process\", \"read\"], runtimes: [acpRuntime, ctx, bare, lookup, swap], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } }, grants: { acme: GRANTS } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    pub(crate) fn install_ctx(w: &World, grants: &str, runtime: &str, cfg: &Value) {
        let inst = format!("const GRANTS = {grants};\n{CTX_INST}");
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Review PR\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profile: {{ runtime: \"{runtime}\", account: \"acct-rev\", cfg: {cfg} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn ctx_world(name: &str, grants: &str, runtime: &str, strip: &[&str]) -> (World, PathBuf) {
        let w = World::new(name);
        let chosen = w.xdg[2].join("telar/acme/roots/work/c-000001");
        fs::create_dir_all(&chosen).unwrap();
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-ctx-1"));
        let log = w.dir.join("resume.jsonl");
        let res = write_fake_resume(&w, &json!({ "log": log.display().to_string() }));
        let mut cfg = attach_cfg(&acp, &res, None);
        for key in strip {
            cfg.as_object_mut().unwrap().remove(*key);
        }
        install_ctx(&w, grants, runtime, &cfg);
        w.host_once();
        (w, chosen)
    }

    fn assert_attach_refused_unlaunched(w: &World, want: &str) {
        let works = w.payloads("work-recorded").len();
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(!out.status.success());
        let text = combined_out(&out);
        assert!(text.contains(want), "{text}");
        assert!(!w.dir.join("resume.jsonl").exists());
        assert_eq!(w.payloads("work-recorded").len(), works);
        assert_eq!(latest_seat_held(w), None);
        assert!(!hold_file_path(w).exists());
        assert_replay_ok(w);
    }

    pub(crate) const READ_ROOTS: &str = r#"{ read: true, roots: [{ root: "work" }] }"#;

    #[test]
    fn resume_context_runtime_attaches_in_the_held_seats_directory() {
        let (w, chosen) = ctx_world("ctx-dir", READ_ROOTS, "acme/runtime/ctx/1", &[]);
        let chosen = chosen.display().to_string();
        let fallback = w.xdg[2].join("telar/acme/seat-roots/s-000001/work");
        assert_eq!(
            read_acp_log(&w.dir.join("acp.jsonl"))[0]["cwd"],
            json!(chosen)
        );
        let works = w.payloads("work-recorded").len();
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
        let rlog = read_acp_log(&w.dir.join("resume.jsonl"));
        assert_eq!(rlog.len(), 1);
        assert_eq!(rlog[0]["cwd"], json!(chosen));
        assert_ne!(rlog[0]["cwd"], json!(fallback.display().to_string()));
        assert_eq!(rlog[0]["session"], json!("sess-ctx-1"));
        assert_eq!(rlog[0]["seat"], json!("acme/s-000001"));
        assert_eq!(w.payloads("work-recorded").len(), works + 1);
        assert_eq!(latest_seat_held(&w), None);
        assert!(!hold_file_path(&w).exists());
        w.host_once();
        assert!(loaded_session(&w, "sess-ctx-1"));
        assert_replay_ok(&w);
    }

    #[test]
    fn resume_context_without_a_resume_command_is_attach_unsupported() {
        let three = ctx_world(
            "ctx-three-arg",
            READ_ROOTS,
            "telar.std/runtime/acp/1",
            &["resumeCmd"],
        );
        assert_attach_refused_unlaunched(&three.0, "ATTACH_UNSUPPORTED");
        let bare = ctx_world("ctx-no-hook", READ_ROOTS, "acme/runtime/bare/1", &[]);
        assert_attach_refused_unlaunched(&bare.0, "ATTACH_UNSUPPORTED");
    }

    #[test]
    fn resume_context_with_a_denied_read_fails_without_launching() {
        let (w, _) = ctx_world(
            "ctx-denied",
            r#"{ roots: [{ root: "work" }] }"#,
            "acme/runtime/lookup/1",
            &[],
        );
        assert_attach_refused_unlaunched(&w, "GRANT_REFUSED");
    }

    #[test]
    fn attach_with_a_missing_resume_command_fails_and_records_no_work() {
        assert_attach_fails_unlaunched("attach-missing-exe", None, "not found");
    }

    #[test]
    fn attach_with_a_non_executable_resume_command_fails_and_records_no_work() {
        let plain = Some((FAKE_RESUME_PY, false));
        assert_attach_fails_unlaunched("attach-plain-exe", plain, "not permitted");
    }

    #[test]
    fn attach_with_a_missing_interpreter_fails_and_records_no_work() {
        let orphan = Some(("#!/nonexistent/interpreter\n", true));
        assert_attach_fails_unlaunched("attach-missing-interp", orphan, "not found");
    }

    #[test]
    fn attach_holds_and_records_on_an_installation_with_a_send_hook() {
        let w = World::new("attach-send-hook");
        let log = w.dir.join("resume.jsonl");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-hook-1"));
        let res = write_fake_resume(&w, &json!({ "log": log.display().to_string() }));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        let inst = w.dir.join("installation.ts");
        let hooked = fs::read_to_string(&inst)
            .unwrap()
            .replace(
                "roles: [reviewer], ",
                "roles: [reviewer], hooks: { send: \"acme.send\" }, ",
            )
            .replace(
                "runtimes: [acpRuntime], ",
                "runtimes: [acpRuntime], fills: { \"hook:acme.send\": () => ({ allow: true }) }, ",
            );
        fs::write(&inst, hooked).unwrap();
        w.telar().args(["update"]).assert().code(0);
        w.host_once();
        let works = w.payloads("work-recorded").len();
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
        assert_eq!(read_acp_log(&log)[0]["session"], json!("sess-hook-1"));
        assert_eq!(w.payloads("work-recorded").len(), works + 1);
        assert_eq!(latest_seat_held(&w), None);
        assert_replay_ok(&w);
    }

    #[test]
    fn attach_records_a_started_command_that_exits_127() {
        let w = World::new("attach-native-127");
        let log = w.dir.join("resume.jsonl");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-127-1"));
        let cfg = json!({ "log": log.display().to_string(), "exitCode": 127 });
        let res = write_fake_resume(&w, &cfg);
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.host_once();
        let works = w.payloads("work-recorded").len();
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
        assert_eq!(read_acp_log(&log).len(), 1);
        assert_eq!(w.payloads("work-recorded").len(), works + 1);
        assert_eq!(latest_seat_held(&w), None);
    }

    #[test]
    fn attach_keeps_native_stderr_off_a_redirected_stdout_and_closes_the_gate() {
        let w = World::new("attach-split-stdio");
        let log = w.dir.join("resume.jsonl");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-split-1"));
        let res = write_fake_resume(
            &w,
            &json!({ "log": log.display().to_string(), "speak": true }),
        );
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.host_once();
        let redirect = w.dir.join("attach.out");
        let out = assert_cmd::Command::new("/bin/sh")
            .current_dir(&w.dir)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", w.bin.display()))
            .env("XDG_CONFIG_HOME", &w.xdg[0])
            .env("XDG_DATA_HOME", &w.xdg[1])
            .env("XDG_STATE_HOME", &w.xdg[2])
            .args(["-c", "out=$1; shift; exec \"$@\" >\"$out\"", "sh"])
            .arg(&redirect)
            .args([telar_bin_str().as_str(), "attach", "s-000001"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{err}");
        let captured = fs::read_to_string(&redirect).unwrap();
        assert!(captured.contains("native-out"), "{captured}");
        assert!(!captured.contains("native-err"), "{captured}");
        assert!(err.contains("native-err"), "{err}");
        assert_eq!(read_acp_log(&log)[0]["openFds"], json!([]));
    }

    #[test]
    fn attach_waits_for_running_turn() {
        let w = World::new("attach-waits");
        let sockets = socket_dir("hold").unwrap();
        let (hold, resume_log) = (sockets.join("acp.sock"), w.dir.join("resume.jsonl"));
        let turn = json!({ "sessionId": "sess-wait-1", "currentModelId": "model-a", "holdSocket": hold.display().to_string(), "usage": { "inputTokens": 100, "outputTokens": 50 } });
        let acp = write_fake_acp(&w, &acp_turns(&w, &json!([turn])));
        let res = write_fake_resume(&w, &json!({ "log": resume_log.display().to_string() }));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        let listener = UnixListener::bind(&hold).unwrap();
        thread::scope(|s| {
            let host = s.spawn(|| w.host_once());
            let (prompted, _) = listener.accept().unwrap();
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            wait_for_trail_hold(&w);
            assert!(!resume_log.exists());
            drop(prompted);
            host.join().unwrap();
            let out = attach.join().unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
        });
        let rlog = read_acp_log(&resume_log);
        assert_eq!(rlog.len(), 1);
        assert_eq!(rlog[0]["session"], json!("sess-wait-1"));
        assert_eq!(rlog[0]["seat"], json!("acme/s-000001"));
        let workspace = w.xdg[2].join("telar/acme/seat-roots/s-000001/work");
        assert_eq!(rlog[0]["cwd"], json!(workspace.display().to_string()));
        assert_eq!(
            read_acp_log(&w.dir.join("acp.jsonl"))[0]["cwd"],
            rlog[0]["cwd"]
        );
        let works = w.payloads("work-recorded");
        assert_eq!(works[0]["outcome"], json!("done"));
        assert!(!hold_file_path(&w).exists());
        assert_eq!(latest_seat_held(&w), None);
        assert_replay_ok(&w);
    }

    #[test]
    fn attach_now_records_cancelled_turn_without_backoff() {
        let w = World::new("attach-now");
        let sockets = socket_dir("hold").unwrap();
        let (tdir, hold) = (w.dir.join("transcripts"), sockets.join("acp.sock"));
        let acp = write_fake_acp(
            &w,
            &acp_turns(
                &w,
                &json!([
                    { "sessionId": "sess-now-1", "currentModelId": "model-a", "holdSocket": hold.display().to_string(), "waitForCancel": true, "usage": { "inputTokens": 200, "outputTokens": 40 } },
                    { "sessionId": "sess-now-1", "currentModelId": "model-a", "answerCase": "c-000001", "usage": { "inputTokens": 100, "outputTokens": 20 } }
                ]),
            ),
        );
        let res = priced_resume(&w, &tdir, (500, 100));
        install(&w, Steps::One, &attach_cfg(&acp, &res, Some(&tdir)));
        let listener = UnixListener::bind(&hold).unwrap();
        thread::scope(|s| {
            let host = s.spawn(|| w.host_once());
            drop(listener.accept().unwrap());
            let out = w
                .telar()
                .args(["attach", "s-000001", "--now"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
            host.join().unwrap();
        });
        assert!(
            read_acp_log(&w.dir.join("acp.jsonl")).iter().any(
                |e| e["method"] == "session/cancel" && e["params"]["sessionId"] == "sess-now-1"
            )
        );
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2);
        assert_eq!(works[0]["outcome"], json!("cancelled"));
        assert_eq!(works[0]["session"], json!("sess-now-1"));
        assert_eq!(works[0]["evidence"]["readings"]["tokens.input"], json!(200));
        assert_eq!(works[1]["outcome"], json!("done"));
        assert_eq!(works[1]["evidence"]["readings"]["tokens.input"], json!(500));
        assert!(!w.xdg[2].join("telar/acme/runner-errors.json").exists());
        assert_eq!(status_json(&w)["stuck"], json!([]));
        w.host_once();
        assert!(loaded_session(&w, "sess-now-1"));
        assert_replay_ok(&w);
    }

    #[test]
    fn attach_records_cost_and_resumes_same_session() {
        let w = World::new("attach-cost");
        let tdir = w.dir.join("transcripts");
        let acp = write_fake_acp(
            &w,
            &acp_turns(
                &w,
                &json!([
                    { "sessionId": "sess-cost-1", "currentModelId": "model-a", "answerCase": "c-000001", "usage": { "inputTokens": 1000, "outputTokens": 200 } },
                    { "sessionId": "sess-cost-1", "currentModelId": "model-a", "answerCase": "c-000001", "usage": { "inputTokens": 500, "outputTokens": 100 } }
                ]),
            ),
        );
        let res = priced_resume(&w, &tdir, (2000, 300));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, Some(&tdir)));
        w.host_once();
        fs::create_dir_all(&tdir).unwrap();
        fs::write(tdir.join("sess-cost-1.jsonl"), "{\"atMs\":1000,\"model\":\"model-a\",\"usage\":{\"input_tokens\":9999,\"output_tokens\":9999}}\n").unwrap();
        assert!(attach_targets(&w).iter().any(|target| target == "reviewer"));
        w.telar().args(["attach", "reviewer"]).assert().code(0);
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2);
        assert_eq!(works[1]["session"], json!("sess-cost-1"));
        assert_eq!(works[1]["outcome"], json!("done"));
        assert_eq!(
            works[1]["profile"],
            json!("telar.std/runtime/acp/1@acct-rev")
        );
        assert_eq!(
            works[1]["evidence"]["readings"]["tokens.input"],
            json!(2000)
        );
        assert!((works[1]["evidence"]["readings"]["usd"].as_f64().unwrap() - 0.007).abs() < 1e-9);
        assert_case_usd(&w, 0.011);
        w.host_once();
        let new_sessions = read_acp_log(&w.dir.join("acp.jsonl"))
            .iter()
            .filter(|e| e["method"] == "session/new")
            .count();
        assert_eq!(new_sessions, 1);
        assert!(loaded_session(&w, "sess-cost-1"));
        assert_case_usd(&w, 0.013);
    }

    #[test]
    fn held_seat_gets_no_turn_and_refuses_a_second_attach() {
        let (w, enter_r, rel_r) = blocking_resume_world("held-no-bg", "sess-held-1");
        let acp_log = w.dir.join("acp.jsonl");
        let before = read_acp_log(&acp_log).len();
        thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            let rel = wait_for_attach(&enter_r, &rel_r);
            w.host_once();
            assert_eq!(read_acp_log(&acp_log).len(), before);
            let second = w.telar().args(["attach", "s-000001"]).output().unwrap();
            assert!(!second.status.success());
            assert!(combined_out(&second).contains("SEAT_HELD"));
            drop(rel);
            assert!(attach.join().unwrap().status.success());
        });
        w.host_once();
        assert!(read_acp_log(&acp_log).len() > before);
        assert!(loaded_session(&w, "sess-held-1"));
    }

    #[test]
    fn attach_hold_is_on_the_trail_and_a_stray_hold_file_holds_nothing() {
        let (w, enter_r, rel_r) = blocking_resume_world("hold-on-trail", "sess-trail-1");
        let acp_log = w.dir.join("acp.jsonl");
        let before = read_acp_log(&acp_log).len();
        thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            let rel = wait_for_attach(&enter_r, &rel_r);
            assert_eq!(latest_seat_held(&w).as_deref(), Some(TERMINAL));
            let want = json!([{ "role": "reviewer", "case": "c-000001", "surface": TERMINAL }]);
            assert_eq!(status_json(&w)["instances"][0]["heldSeats"], want);
            let st_txt =
                String::from_utf8(w.telar().arg("status").output().unwrap().stdout).unwrap();
            assert!(st_txt.contains("held") && st_txt.contains(TERMINAL));
            let held_row = format!("  held  reviewer  c-000001  on {TERMINAL}");
            assert!(surface_rows(&w).contains(&held_row), "{held_row}");
            drop(rel);
            assert!(attach.join().unwrap().status.success());
        });
        assert_eq!(latest_seat_held(&w), None);
        assert!(!surface_rows(&w).iter().any(|row| row.contains("held")));
        let stray = hold_file_path(&w);
        fs::create_dir_all(stray.parent().unwrap()).unwrap();
        let body = format!(
            "{{\"pid\":{},\"force\":true,\"requestedAtMs\":1}}\n",
            process::id()
        );
        fs::write(&stray, body).unwrap();
        assert!(status_json(&w)["instances"][0].get("heldSeats").is_none());
        w.host_once();
        assert!(read_acp_log(&acp_log).len() > before);
        let works = w.payloads("work-recorded");
        assert_eq!(works.last().unwrap()["outcome"], json!("done"));
        assert_replay_ok(&w);
    }

    #[test]
    fn dead_holder_with_a_live_child_keeps_the_hold_until_the_child_exits() {
        let (w, enter_r, rel_r) = blocking_resume_world("dead-holder", "sess-dead-1");
        let acp_log = w.dir.join("acp.jsonl");
        let before = read_acp_log(&acp_log).len();
        set_resume_flag(&w, "killParent");
        thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            let rel = wait_for_attach(&enter_r, &rel_r);
            assert!(!attach.join().unwrap().status.success());
            w.host_once();
            assert_eq!(latest_seat_held(&w).as_deref(), Some(TERMINAL));
            assert_eq!(read_acp_log(&acp_log).len(), before);
            let refused = w.telar().args(["attach", "s-000001"]).output().unwrap();
            assert!(combined_out(&refused).contains("SEAT_HELD"));
            drop(rel);
        });
        let resumes = read_acp_log(&w.dir.join("resume.jsonl"));
        let child: u32 = resumes[0]["pid"].to_string().parse().unwrap();
        assert!(
            (0..50_000_000).any(|_| {
                thread::yield_now();
                !is_pid_alive(child)
            }),
            "the attached child never exited"
        );
        w.host_once();
        assert_eq!(latest_seat_held(&w), None);
        assert!(!hold_file_path(&w).exists());
        assert!(read_acp_log(&acp_log).len() > before);
        assert!(loaded_session(&w, "sess-dead-1"));
        assert_replay_ok(&w);
    }

    #[test]
    fn trail_hold_without_hold_file_is_released() {
        let w = World::new("hold-no-file");
        let acp_log = w.dir.join("acp.jsonl");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-nofile-1"));
        let res = write_fake_resume(
            &w,
            &json!({ "log": w.dir.join("resume.jsonl").display().to_string(), "killParent": true }),
        );
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.host_once();
        let before = read_acp_log(&acp_log).len();
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(!out.status.success());
        assert_eq!(latest_seat_held(&w).as_deref(), Some(TERMINAL));
        fs::remove_file(hold_file_path(&w)).unwrap();
        w.host_once();
        assert_eq!(latest_seat_held(&w), None);
        assert!(read_acp_log(&acp_log).len() > before);
        assert_replay_ok(&w);
    }

    #[test]
    fn interrupt_in_attached_session_still_records_and_releases() {
        let w = World::new("attach-sigint");
        let tdir = w.dir.join("transcripts");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-int-1"));
        let res = priced_resume(&w, &tdir, (700, 70));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, Some(&tdir)));
        set_resume_flag(&w, "interruptGroup");
        w.host_once();
        let pgrun = w.bin.join("pgrun");
        write_exec(&pgrun, PGRUN_PY);
        let out = assert_cmd::Command::new(&pgrun)
            .current_dir(&w.dir)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", w.bin.display()))
            .env("XDG_CONFIG_HOME", &w.xdg[0])
            .env("XDG_DATA_HOME", &w.xdg[1])
            .env("XDG_STATE_HOME", &w.xdg[2])
            .args([telar_bin_str().as_str(), "attach", "s-000001"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
        let rlog = read_acp_log(&w.dir.join("resume.jsonl"));
        assert_eq!(rlog[0]["sigintIgnored"], json!(false));
        assert_eq!(rlog[0]["sigquitIgnored"], json!(false));
        assert_eq!(rlog[1]["got"], json!("SIGINT"));
        assert_eq!(rlog.len(), 2);
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2);
        assert_eq!(works[1]["evidence"]["readings"]["tokens.input"], json!(700));
        assert_eq!(latest_seat_held(&w), None);
        assert!(!hold_file_path(&w).exists());
    }

    #[test]
    fn attach_defaults_to_terminal_without_declared_surfaces() {
        let w = World::new("attach-default-surface");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-def-1"));
        let res = write_fake_resume(
            &w,
            &json!({ "log": w.dir.join("resume.jsonl").display().to_string() }),
        );
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.telar().arg("check").assert().code(0);
        w.host_once();
        w.telar().args(["attach", "s-000001"]).assert().code(0);
        let rlog = read_acp_log(&w.dir.join("resume.jsonl"));
        assert_eq!(rlog[0]["session"], json!("sess-def-1"));
        let unknown = w
            .telar()
            .args(["attach", "s-000001", "--surface", "acme/surface/none/1"])
            .output()
            .unwrap();
        assert!(combined_out(&unknown).contains("UNKNOWN_SURFACE"));
        assert_eq!(latest_seat_held(&w), None);
    }

    #[test]
    fn attach_now_records_cancelled_when_the_agent_ignores_cancel() {
        let w = World::new("attach-now-grace");
        let sockets = socket_dir("hold").unwrap();
        let hold = sockets.join("acp.sock");
        let turns = json!([
            { "sessionId": "sess-grace-1", "currentModelId": "model-a", "holdSocket": hold.display().to_string() },
            { "sessionId": "sess-grace-1", "currentModelId": "model-a", "answerCase": "c-000001" }
        ]);
        let acp = write_fake_acp(&w, &acp_turns(&w, &turns));
        let res = write_fake_resume(
            &w,
            &json!({ "log": w.dir.join("resume.jsonl").display().to_string() }),
        );
        install(&w, Steps::One, &attach_cfg(&acp, &res, None));
        let listener = UnixListener::bind(&hold).unwrap();
        thread::scope(|s| {
            let host = s.spawn(|| w.host_once());
            let (prompted, _) = listener.accept().unwrap();
            let out = w
                .telar()
                .args(["attach", "s-000001", "--now"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
            host.join().unwrap();
            drop(prompted);
        });
        let works = w.payloads("work-recorded");
        assert_eq!(works[0]["outcome"], json!("cancelled"));
        assert_eq!(works[1]["outcome"], json!("done"));
        assert!(!w.xdg[2].join("telar/acme/runner-errors.json").exists());
        assert_eq!(status_json(&w)["stuck"], json!([]));
        assert_replay_ok(&w);
    }

    #[test]
    fn attach_stops_waiting_when_the_host_is_gone() {
        let w = World::new("attach-host-gone");
        let resume_log = w.dir.join("resume.jsonl");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-gone-1"));
        let res = write_fake_resume(&w, &json!({ "log": resume_log.display().to_string() }));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.host_once();
        let state = files_at(&w.xdg[2].join("telar/acme"));
        let host_lock = state.try_lock("host.lock").unwrap().unwrap();
        thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            wait_for_trail_hold(&w);
            assert!(!resume_log.exists());
            drop(host_lock);
            let out = attach.join().unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
        });
        assert_eq!(
            read_acp_log(&resume_log)[0]["session"],
            json!("sess-gone-1")
        );
        assert_eq!(latest_seat_held(&w), None);
    }

    #[test]
    fn attach_refuses_a_seat_whose_last_turn_exit_is_unproven() {
        let w = World::new("attach-unproven");
        let resume_log = w.dir.join("resume.jsonl");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-unp-1"));
        let res = write_fake_resume(&w, &json!({ "log": resume_log.display().to_string() }));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.host_once();
        let seat_file = w.xdg[2].join("telar/acme/seats/s-000001.json");
        let mut seat: Value =
            serde_json::from_str(&fs::read_to_string(&seat_file).unwrap()).unwrap();
        seat["launchUnresolved"] = json!(true);
        fs::write(&seat_file, seat.to_string()).unwrap();
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(
            combined_out(&out).contains("ATTACH_BLOCKED"),
            "{}",
            combined_out(&out)
        );
        assert!(!resume_log.exists());
        assert_eq!(latest_seat_held(&w), None);
        assert!(!hold_file_path(&w).exists());
    }

    #[test]
    fn attach_refuses_a_turn_record_that_names_another_seat() {
        let w = World::new("attach-foreign-turn");
        let resume_log = w.dir.join("resume.jsonl");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-for-1"));
        let res = write_fake_resume(&w, &json!({ "log": resume_log.display().to_string() }));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.host_once();
        let turn_file = w.xdg[2].join("telar/acme/turns/s-000001.json");
        let mut turn: Value =
            serde_json::from_str(&fs::read_to_string(&turn_file).unwrap()).unwrap();
        turn["seat"] = json!("s-000002");
        fs::write(&turn_file, turn.to_string()).unwrap();
        let works = w.payloads("work-recorded").len();
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        let text = combined_out(&out);
        let named = "seat s-000001: its turn record names seat s-000002; the seat stays blocked (ATTACH_BLOCKED)";
        assert!(!out.status.success() && text.contains(named), "{text}");
        assert!(!resume_log.exists());
        assert_eq!(fs::read_to_string(&turn_file).unwrap(), turn.to_string());
        assert_eq!(w.payloads("work-recorded").len(), works);
        assert_eq!(latest_seat_held(&w), None);
    }

    #[test]
    fn dead_attach_without_a_child_releases_the_hold() {
        let w = World::new("dead-attach-no-child");
        let acp_log = w.dir.join("acp.jsonl");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-nochild-1"));
        let res = write_fake_resume(
            &w,
            &json!({ "log": w.dir.join("resume.jsonl").display().to_string(), "killParent": true }),
        );
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.host_once();
        let before = read_acp_log(&acp_log).len();
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(!out.status.success());
        let mut hold: Value =
            serde_json::from_str(&fs::read_to_string(hold_file_path(&w)).unwrap()).unwrap();
        hold.as_object_mut().unwrap().remove("childPid");
        fs::write(hold_file_path(&w), hold.to_string()).unwrap();
        w.host_once();
        assert_eq!(latest_seat_held(&w), None);
        assert!(!hold_file_path(&w).exists());
        assert!(read_acp_log(&acp_log).len() > before);
    }

    #[test]
    fn attach_after_a_failed_turn_starts_only_once_its_stuck_notice_is_settled() {
        let w = World::new("attach-after-stuck");
        let sockets = socket_dir("hold").unwrap();
        let (hold, resume_log) = (sockets.join("acp.sock"), w.dir.join("resume.jsonl"));
        let fail = json!({ "sessionId": "sess-stuck-1", "failReason": "adapter exploded" });
        let mut held_fail = fail.clone();
        held_fail["holdSocket"] = json!(hold.display().to_string());
        let acp = write_fake_acp(&w, &acp_turns(&w, &json!([fail, held_fail])));
        let res = write_fake_resume(&w, &json!({ "log": resume_log.display().to_string() }));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.host_once();
        let errors = w.xdg[2].join("telar/acme/runner-errors.json");
        let mut map: Value = serde_json::from_str(&fs::read_to_string(&errors).unwrap()).unwrap();
        map["s-000001"]["nextRetryAtMs"] = json!(0);
        fs::write(&errors, map.to_string()).unwrap();
        let listener = UnixListener::bind(&hold).unwrap();
        thread::scope(|s| {
            let host = s.spawn(|| w.host_once_stderr());
            let (prompted, _) = listener.accept().unwrap();
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            wait_for_trail_hold(&w);
            drop(prompted);
            assert!(host.join().unwrap().contains("STUCK_NOTICE"));
            let out = attach.join().unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
        });
        assert_eq!(read_acp_log(&resume_log).len(), 1);
        assert_eq!(status_json(&w)["stuck"], json!([]));
        let notices = w.xdg[2].join("telar/acme/stuck-notices.json");
        assert!(
            !fs::read_to_string(notices)
                .unwrap_or_default()
                .contains("s-000001")
        );
    }
}
