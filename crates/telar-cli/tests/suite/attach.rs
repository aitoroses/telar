#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        Steps, assert_case_usd, install_acp_reviewer, read_acp_log, status_json, telar_bin_str,
        write_exec, write_fake_acp,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::Read as _;
    use std::path::{Path, PathBuf};
    use std::process::{self, Output};
    use std::thread;
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_powers::process::is_pid_alive;

    const TERMINAL: &str = "telar.std/surface/terminal/1";

    const FAKE_RESUME_PY: &str = r#"#!/usr/bin/env python3
import json, os, signal, sys

cfg_path, session_id = sys.argv[1], sys.argv[2]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)

with open(cfg["log"], "a", encoding="utf-8") as f:
    f.write(json.dumps({
        "session": session_id,
        "seat": os.environ.get("TELAR_SEAT", ""),
        "cwd": os.getcwd(),
        "pid": os.getpid(),
    }) + "\n")

if cfg.get("killParent"):
    os.kill(os.getppid(), signal.SIGKILL)
    devnull = os.open(os.devnull, os.O_WRONLY)
    os.dup2(devnull, 1)
    os.dup2(devnull, 2)

if cfg.get("interruptGroup"):
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    signal.signal(signal.SIGQUIT, signal.SIG_IGN)
    os.killpg(os.getpgrp(), signal.SIGINT)
    os.killpg(os.getpgrp(), signal.SIGQUIT)

if cfg.get("enterFifo"):
    with open(cfg["enterFifo"], "w", encoding="utf-8") as ef:
        ef.write("attached\n")

if cfg.get("releaseFifo"):
    with open(cfg["releaseFifo"], "r", encoding="utf-8") as rf:
        rf.read()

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
"#;

    const PGRUN_PY: &str = "#!/usr/bin/env python3\nimport os, sys\nos.setpgid(0, 0)\nos.execv(sys.argv[1], sys.argv[1:])\n";

    fn mkfifo(path: &Path) {
        assert_cmd::Command::new("mkfifo")
            .arg(path)
            .assert()
            .success();
    }

    fn read_fifo_signal(path: &Path) {
        let mut buf = String::new();
        fs::File::open(path)
            .unwrap()
            .read_to_string(&mut buf)
            .unwrap();
    }

    struct FifoGuard(PathBuf);
    impl Drop for FifoGuard {
        fn drop(&mut self) {
            drop(OpenOptions::new().write(true).open(&self.0).unwrap());
        }
    }

    fn write_fake_resume(w: &World, cfg: &Value) -> (String, String) {
        let exe = w.bin.join("fake-resume");
        write_exec(&exe, FAKE_RESUME_PY);
        let cfg_path = w.dir.join("fake-resume-cfg.json");
        fs::write(&cfg_path, serde_json::to_string_pretty(cfg).unwrap()).unwrap();
        (exe.display().to_string(), cfg_path.display().to_string())
    }

    fn write_attach_config(w: &World, cfg: &Value, surfaces_ts: &str) {
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Review PR\" }} }}], {surfaces_ts} seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn install(w: &World, steps: Steps, cfg: &Value) {
        install_acp_reviewer(w, steps, &cfg.to_string());
    }

    fn hold_file_path(w: &World) -> PathBuf {
        w.xdg[2].join("telar/acme/holds/s-000001.json")
    }

    fn latest_seat_held(w: &World) -> Option<String> {
        w.payloads("seat-bound")
            .last()
            .and_then(|s| s["holder"]["held"].as_str())
            .map(ToOwned::to_owned)
    }

    fn wait_for_trail_hold(w: &World) {
        let data_dir = w.xdg[1].join("telar/acme");
        let kind = PowerKind::Files {
            root: data_dir.display().to_string(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        let mut watcher = files.watch("trail.sqlite").unwrap();
        drop(watcher.add_dir_json(&files, ".", &[]));
        while latest_seat_held(w).is_none() || !hold_file_path(w).exists() {
            watcher.recv().unwrap();
        }
    }

    fn combined_out(out: &Output) -> String {
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }

    fn attach_cfg(acp: &(String, String), res: &(String, String), tdir: Option<&Path>) -> Value {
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

    fn two_answering_turns(w: &World, session_id: &str) -> Value {
        json!({
            "log": w.dir.join("acp.jsonl").display().to_string(),
            "counterFile": w.dir.join("turn.cnt").display().to_string(),
            "telarBin": telar_bin_str(),
            "answerFile": w.dir.join("ans.json").display().to_string(),
            "turns": [
                { "sessionId": session_id, "answerCase": "c-000001", "usage": { "inputTokens": 10, "outputTokens": 5 } },
                { "sessionId": session_id, "answerCase": "c-000001", "usage": { "inputTokens": 10, "outputTokens": 5 } }
            ]
        })
    }

    fn assert_replay_ok(w: &World) {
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

    fn blocking_resume_world(name: &str, session_id: &str) -> (World, PathBuf, PathBuf) {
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

    #[test]
    fn attach_waits_for_active_turn() {
        let w = World::new("attach-waits");
        let (acp_log, resume_log) = (w.dir.join("acp.jsonl"), w.dir.join("resume.jsonl"));
        let (enter_acp, release_acp) = (w.dir.join("enter-acp.fifo"), w.dir.join("rel-acp.fifo"));
        mkfifo(&enter_acp);
        mkfifo(&release_acp);
        let acp = write_fake_acp(
            &w,
            &json!({
                "log": acp_log.display().to_string(),
                "turns": [{
                    "sessionId": "sess-wait-1", "currentModelId": "model-a",
                    "enterFifo": enter_acp.display().to_string(),
                    "releaseFifo": release_acp.display().to_string(),
                    "usage": { "inputTokens": 100, "outputTokens": 50 }
                }]
            }),
        );
        let res = write_fake_resume(&w, &json!({ "log": resume_log.display().to_string() }));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.telar().arg("check").assert().code(0);
        thread::scope(|s| {
            let host = s.spawn(|| w.host_once());
            let rel = FifoGuard(release_acp);
            read_fifo_signal(&enter_acp);
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            wait_for_trail_hold(&w);
            assert!(!resume_log.exists());
            drop(rel);
            host.join().unwrap();
            let out = attach.join().unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
        });
        let rlog = read_acp_log(&resume_log);
        assert_eq!(rlog.len(), 1);
        assert_eq!(rlog[0]["session"], json!("sess-wait-1"));
        assert_eq!(rlog[0]["seat"], json!("acme/s-000001"));
        assert_eq!(rlog[0]["cwd"], json!(w.dir.display().to_string()));
        assert!(!hold_file_path(&w).exists());
        assert_eq!(latest_seat_held(&w), None);
        assert_replay_ok(&w);
    }

    #[test]
    fn attach_now_cancels_active_turn() {
        let w = World::new("attach-now");
        let tdir = w.dir.join("transcripts");
        let enter_acp = w.dir.join("enter-acp.fifo");
        mkfifo(&enter_acp);
        let acp = write_fake_acp(
            &w,
            &json!({
                "log": w.dir.join("acp.jsonl").display().to_string(),
                "counterFile": w.dir.join("turn.cnt").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [
                    { "sessionId": "sess-now-1", "currentModelId": "model-a", "enterFifo": enter_acp.display().to_string(), "waitForCancel": true, "usage": { "inputTokens": 200, "outputTokens": 40 } },
                    { "sessionId": "sess-now-1", "currentModelId": "model-a", "answerCase": "c-000001", "usage": { "inputTokens": 100, "outputTokens": 20 } }
                ]
            }),
        );
        let res = priced_resume(&w, &tdir, (500, 100));
        install(&w, Steps::One, &attach_cfg(&acp, &res, Some(&tdir)));
        thread::scope(|s| {
            let host = s.spawn(|| w.host_once());
            read_fifo_signal(&enter_acp);
            w.telar()
                .args(["attach", "s-000001", "--now"])
                .assert()
                .code(0);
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
        w.host_once();
        assert!(loaded_session(&w, "sess-now-1"));
    }

    #[test]
    fn attach_records_cost_and_resumes_same_session() {
        let w = World::new("attach-cost");
        let tdir = w.dir.join("transcripts");
        let mut acp_cfg = two_answering_turns(&w, "sess-cost-1");
        acp_cfg["turns"] = json!([
            { "sessionId": "sess-cost-1", "currentModelId": "model-a", "answerCase": "c-000001", "usage": { "inputTokens": 1000, "outputTokens": 200 } },
            { "sessionId": "sess-cost-1", "currentModelId": "model-a", "answerCase": "c-000001", "usage": { "inputTokens": 500, "outputTokens": 100 } }
        ]);
        let acp = write_fake_acp(&w, &acp_cfg);
        let res = priced_resume(&w, &tdir, (2000, 300));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, Some(&tdir)));
        w.host_once();
        fs::create_dir_all(&tdir).unwrap();
        fs::write(tdir.join("sess-cost-1.jsonl"), "{\"atMs\":1000,\"model\":\"model-a\",\"usage\":{\"input_tokens\":9999,\"output_tokens\":9999}}\n").unwrap();
        w.telar().args(["attach", "s-000001"]).assert().code(0);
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
    fn held_seat_gets_no_background_turn() {
        let (w, enter_r, rel_r) = blocking_resume_world("held-no-bg", "sess-held-1");
        let acp_log = w.dir.join("acp.jsonl");
        let before = read_acp_log(&acp_log).len();
        thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            let rel = FifoGuard(rel_r);
            read_fifo_signal(&enter_r);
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
    fn attach_hold_is_on_the_trail() {
        let (w, enter_r, rel_r) = blocking_resume_world("hold-on-trail", "sess-trail-1");
        let acp_log = w.dir.join("acp.jsonl");
        let before = read_acp_log(&acp_log).len();
        thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            let rel = FifoGuard(rel_r);
            read_fifo_signal(&enter_r);
            assert_eq!(latest_seat_held(&w).as_deref(), Some(TERMINAL));
            let want = json!([{ "role": "reviewer", "case": "c-000001", "surface": TERMINAL }]);
            assert_eq!(status_json(&w)["instances"][0]["heldSeats"], want);
            let st_txt =
                String::from_utf8(w.telar().arg("status").output().unwrap().stdout).unwrap();
            assert!(st_txt.contains("held") && st_txt.contains(TERMINAL));
            drop(rel);
            assert!(attach.join().unwrap().status.success());
        });
        assert_eq!(latest_seat_held(&w), None);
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
        assert_replay_ok(&w);
    }

    #[test]
    fn attach_recovers_dead_holder() {
        let (w, enter_r, rel_r) = blocking_resume_world("dead-holder", "sess-dead-1");
        let acp_log = w.dir.join("acp.jsonl");
        let before = read_acp_log(&acp_log).len();
        let cfg_path = w.dir.join("fake-resume-cfg.json");
        let mut rcfg: Value =
            serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
        rcfg["killParent"] = json!(true);
        fs::write(&cfg_path, rcfg.to_string()).unwrap();
        thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            let rel = FifoGuard(rel_r);
            read_fifo_signal(&enter_r);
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
        let mut rcfg: Value = serde_json::from_str(&fs::read_to_string(&res.1).unwrap()).unwrap();
        rcfg["interruptGroup"] = json!(true);
        fs::write(&res.1, rcfg.to_string()).unwrap();
        install(&w, Steps::Two, &attach_cfg(&acp, &res, Some(&tdir)));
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
    fn surface_check_refuses_unknown_and_invalid() {
        let w = World::new("surface-check");
        let cfg = json!({ "executable": "/bin/true" });
        install(&w, Steps::One, &cfg);
        write_attach_config(&w, &cfg, "surfaces: { \"acme/surface/unknown/1\": {} },");
        assert!(
            combined_out(&w.telar().arg("check").output().unwrap()).contains("UNKNOWN_SURFACE")
        );
        write_attach_config(
            &w,
            &cfg,
            &format!("surfaces: {{ \"{TERMINAL}\": {{ bad: true }} }},"),
        );
        assert!(
            combined_out(&w.telar().arg("check").output().unwrap()).contains("INVALID_SURFACE")
        );
    }
}
