#[cfg(test)]
mod real_start {
    use crate::acp_runtime::tests::{
        Steps, install_acp_reviewer, mkfifo_via_power, read_acp_log, telar_bin_str, write_exec,
        write_fake_acp, write_faulty_runtime_inst,
    };
    use crate::host_runners::tests::World;
    use crate::support::telar_process;
    use serde_json::json;
    use std::fs;
    use std::os::unix::process::ExitStatusExt;
    use std::path::PathBuf;
    use std::process::Stdio;

    const AGENT_PY: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
host, sid = os.getppid(), "sess-real"
def log(method):
    with open(cfg["log"], "a", encoding="utf-8") as out:
        out.write(json.dumps({"method": method, "session": sid}) + "\n")
for raw in sys.stdin:
    if not raw.strip():
        continue
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        res = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
    elif m in ("session/new", "session/load"):
        res = {"sessionId": sid}
    elif m == "session/prompt":
        if not os.path.exists(cfg["armed"]):
            open(cfg["armed"], "w").close()
            os.mkfifo(cfg["fifo"])
            group = str(os.getpgrp())
            subprocess.Popen([cfg["helper"], sys.argv[1], str(host), group], start_new_session=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        res = {"stopReason": cfg["stopReason"], "usage": {"inputTokens": 100, "outputTokens": 10}}
    else:
        continue
    log(m)
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
"#;

    const HELPER_PY: &str = r#"#!/usr/bin/env python3
import json, os, signal, stat, sys
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
host, group = int(sys.argv[2]), int(sys.argv[3])
marker = '"' + cfg["target"] + '"'
while stat.S_ISFIFO(os.lstat(cfg["fifo"]).st_mode):
    fd = os.open(cfg["fifo"], os.O_WRONLY)
    held = open(cfg["slot"], encoding="utf-8").read() if os.path.exists(cfg["slot"]) else ""
    if marker in held:
        os.kill(host, signal.SIGKILL)
        try:
            os.killpg(group, signal.SIGKILL)
        except ProcessLookupError:
            pass
        os.close(fd)
        break
    os.write(fd, b"{}")
    os.close(fd)
while True:
    try:
        os.killpg(group, 0)
    except ProcessLookupError:
        break
with open(cfg["done"], "w", encoding="utf-8") as done:
    done.write(cfg["target"])
"#;

    struct Armed {
        w: World,
        log: PathBuf,
        fifo: PathBuf,
        slot: PathBuf,
        done: PathBuf,
    }

    fn armed(tag: &str, target: &str, stop: &str) -> Armed {
        let w = World::new(tag);
        let state = w.xdg[2].join("telar/acme");
        let (agent, helper) = (w.bin.join("agent"), w.bin.join("stop-helper"));
        write_exec(&agent, AGENT_PY);
        write_exec(&helper, HELPER_PY);
        let log = w.dir.join("agent.jsonl");
        let fifo = state.join("runner-errors.json");
        let slot = state.join("completions/s-000001.json");
        let done = w.dir.join("done.fifo");
        mkfifo_via_power(&done);
        let script = json!({
            "log": log, "fifo": fifo, "slot": slot, "done": done, "target": target,
            "armed": w.dir.join("armed"), "helper": helper, "stopReason": stop,
        });
        let cfg_path = w.dir.join("agent.json");
        fs::write(&cfg_path, script.to_string()).unwrap();
        let cfg = json!({ "executable": agent, "args": [cfg_path] });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        Armed {
            w,
            log,
            fifo,
            slot,
            done,
        }
    }

    fn killed(a: &Armed, target: &str) {
        let w = &a.w;
        let mut host = telar_process()
            .args(["host", "--once"])
            .current_dir(&w.dir)
            .env("PATH", format!("{}:/usr/bin:/bin", w.bin.display()))
            .env("XDG_CONFIG_HOME", &w.xdg[0])
            .env("XDG_DATA_HOME", &w.xdg[1])
            .env("XDG_STATE_HOME", &w.xdg[2])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        assert_eq!(fs::read_to_string(&a.done).unwrap(), target);
        assert_eq!(host.wait().unwrap().signal(), Some(9));
        fs::remove_file(&a.fifo).unwrap();
    }

    fn prompts(a: &Armed) -> usize {
        let rows = read_acp_log(&a.log);
        rows.iter()
            .filter(|r| r["method"] == "session/prompt")
            .count()
    }

    fn replays(a: &Armed) {
        let out = a.w.telar().args(["-i", "acme", "replay"]).output().unwrap();
        let replay = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(replay.starts_with("REPLAY_OK acme"), "{replay}");
    }

    #[test]
    fn a_host_killed_after_resolving_blocks_every_restart_without_a_second_prompt() {
        let a = armed("r2-real-resolving", "resolving", "max_tokens");
        killed(&a, "resolving");
        assert!(
            fs::read_to_string(&a.slot)
                .unwrap()
                .contains("\"resolving\"")
        );
        for _ in 0..3 {
            let err = a.w.host_once_stderr();
            let line = "seat s-000001: COMPLETION_CONFLICT: seat s-000001: its paid result is still resolving";
            assert!(err.contains(line), "{err}");
            assert_eq!(prompts(&a), 1);
            assert_eq!(a.w.payloads("work-recorded").len(), 0);
            replays(&a);
        }
        assert!(a.slot.exists());
    }

    #[test]
    fn a_host_killed_after_ready_settles_one_charge_on_restart() {
        let a = armed("r2-real-ready", "ready", "end_turn");
        killed(&a, "ready");
        assert!(fs::read_to_string(&a.slot).unwrap().contains("\"ready\""));
        for _ in 0..3 {
            let err = a.w.host_once_stderr();
            assert!(!err.contains("COMPLETION_CONFLICT"), "{err}");
            let works = a.w.payloads("work-recorded");
            assert_eq!(works.len(), 1, "{works:?}");
            assert_eq!(works[0]["work_id"], "sess-real:turn-1");
            assert_eq!(prompts(&a), 1);
            replays(&a);
        }
        assert!(!a.slot.exists());
    }

    #[test]
    fn a_failing_outcome_hook_keeps_an_asked_turn_resolving() {
        let w = World::new("r2-real-asked-outcome");
        let log = w.dir.join("acp.jsonl");
        let turn = json!({ "sessionId": "sess-ask", "promptChunks": ["?"], "askQuestion": "Which branch?", "waitForCancel": true, "usage": { "inputTokens": 100, "outputTokens": 10 } });
        let script = json!({ "log": log, "telarBin": telar_bin_str(), "turns": [turn] });
        let (exe, cfg_path) = write_fake_acp(&w, &script);
        write_faulty_runtime_inst(&w, &exe, &cfg_path);
        let config = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", initialCases: [{ kind: \"open\", protocol: \"review\", data: { title: \"Fault\" } }], seating: { roles: { reviewer: { mode: \"turn\", profile: { runtime: \"acme/runtime/faulty/1\", account: \"acct\", cfg: { failAt: \"outcome\" } } } } } } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        let slot = w.xdg[2].join("telar/acme/completions/s-000001.json");
        for _ in 0..3 {
            let err = w.host_once_stderr();
            let line = "seat s-000001: COMPLETION_CONFLICT: seat s-000001: its paid result is still resolving";
            assert!(err.contains(line), "{err}");
            assert!(fs::read_to_string(&slot).unwrap().contains("\"resolving\""));
            assert_eq!(w.payloads("work-recorded").len(), 0);
            let rows = read_acp_log(&log);
            let asked = rows.iter().filter(|r| r.get("askStdout").is_some());
            assert_eq!(asked.count(), 1);
            let prompted = rows.iter().filter(|r| r["method"] == "session/prompt");
            assert_eq!(prompted.count(), 1);
        }
    }
}
