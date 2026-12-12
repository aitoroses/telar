#[cfg(test)]
mod tests {
    use crate::host_runners::tests::World;
    use core::time::Duration;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs::{self, File};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::time::UNIX_EPOCH;
    use telar_cli::cli::{HostSession, PassStats, WatchEnv};
    use telar_core::protocol::{parse_exact_json, validate_json_schema};
    use telar_core::world::{AllowedCommand, GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::process::{GrantedStdioProcess, ProcessPower, is_pgid_gone};
    use telar_scratch::scratch;
    use telar_std::host::{RunnerState, SeatRunnerState};

    const FAKE_ACP_PY: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys

cfg_path = sys.argv[1]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)

log_path = cfg["log"]
pid_path = cfg.get("pidFile")
if pid_path:
    with open(pid_path, "w", encoding="utf-8") as f:
        f.write(str(os.getpid()))

def log(entry):
    with open(log_path, "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

turn_idx_path = cfg.get("counterFile")
turn_idx = 0
if turn_idx_path:
    if os.path.exists(turn_idx_path):
        with open(turn_idx_path, "r", encoding="utf-8") as f:
            turn_idx = int(f.read().strip() or "0")
    with open(turn_idx_path, "w", encoding="utf-8") as f:
        f.write(str(turn_idx + 1))

turns = cfg.get("turns", [])
script = turns[min(turn_idx, len(turns) - 1)] if turns else {}
session_id = script.get("sessionId", "sess-default")

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if "method" not in msg:
        log({"dir": "rx-resp", "msg": msg})
        continue
    mid = msg.get("id")
    method = msg["method"]
    params = msg.get("params", {})
    log({
        "method": method,
        "params": params,
        "seat": os.environ.get("TELAR_SEAT", ""),
        "cwd": os.getcwd(),
        "env": {
            "TMPDIR": os.environ.get("TMPDIR", ""),
            "TEMP": os.environ.get("TEMP", ""),
            "TMP": os.environ.get("TMP", ""),
            "XDG_CACHE_HOME": os.environ.get("XDG_CACHE_HOME", ""),
            "PATH": os.environ.get("PATH", ""),
            "TELAR_BIN": os.environ.get("TELAR_BIN", ""),
        },
    })
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": True},
            "agentInfo": {"name": "fake-acp", "version": "1.0.0"}
        }})
    elif method == "session/new":
        if script.get("failSessionNew"):
            send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32000, "message": script["failSessionNew"]}})
            continue
        res = {"sessionId": session_id}
        if script.get("currentModelId"):
            res["models"] = {"currentModelId": script["currentModelId"]}
        send({"jsonrpc": "2.0", "id": mid, "result": res})
    elif method == "session/load":
        session_id = params.get("sessionId", session_id)
        for chunk in script.get("loadHistoryChunks", []):
            send({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": session_id,
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": chunk}}
            }})
        res = {"sessionId": session_id}
        if script.get("currentModelId"):
            res["models"] = {"currentModelId": script["currentModelId"]}
        send({"jsonrpc": "2.0", "id": mid, "result": res})
    elif method == "session/prompt":
        hold = script.get("holdSocket")
        if hold:
            import socket
            with socket.socket(socket.AF_UNIX) as hs:
                hs.connect(hold)
                while hs.recv(64):
                    pass
        zf = script.get("zombieFifos")
        if zf:
            helper = (
                "import os, sys\n"
                "c = os.fork()\n"
                "if c == 0:\n"
                "    os.pause()\n"
                "os.setpgid(0, 0)\n"
                "with open(sys.argv[1], 'w') as f: pass\n"
                "with open(sys.argv[2], 'r') as f: f.read()\n"
                "os.waitpid(c, 0)\n"
                "with open(sys.argv[3], 'w') as f: pass\n"
            )
            subprocess.Popen(
                [sys.executable, "-c", helper, zf["ready"], zf["release"], zf["reaped"]],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            with open(zf["ready"], "r", encoding="utf-8") as rf:
                rf.read()
        if script.get("requestPermission"):
            send({"jsonrpc": "2.0", "id": 99, "method": "session/request_permission", "params": {
                "options": [{"optionId": "allow-1", "kind": "allow_once"}]
            }})
            perm_line = sys.stdin.readline()
            if perm_line:
                log({"permReply": json.loads(perm_line)})
        if script.get("failReason"):
            err_obj = {"code": script.get("failCode", -32000), "message": script["failReason"]}
            if "failData" in script:
                err_obj["data"] = script["failData"]
            send({"jsonrpc": "2.0", "id": mid, "error": err_obj})
            continue
        if script.get("bogusUsageUpdateCost"):
            send({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": session_id,
                "update": {"sessionUpdate": "usage_update", "used": 999, "size": 100000, "cost": {"amount": 99.99, "currency": "USD"}}
            }})
        for chunk in script.get("promptChunks", ["review complete"]):
            send({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": session_id,
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": chunk}}
            }})
        if script.get("writeArtifacts"):
            for target_dir, name in [
                (os.getcwd(), "work-file.txt"),
                (os.environ["TMPDIR"], "tmp-file.txt"),
                (os.environ["XDG_CACHE_HOME"], "cache-file.txt"),
            ]:
                with open(os.path.join(target_dir, name), "w", encoding="utf-8") as wf:
                    wf.write(os.environ.get("TELAR_SEAT", "") + ":" + name)
        if script.get("checkCacheFile"):
            cache_file = os.path.join(os.environ["XDG_CACHE_HOME"], script["checkCacheFile"])
            log({
                "cacheCheck": {
                    "seat": os.environ.get("TELAR_SEAT", ""),
                    "dir": os.environ["XDG_CACHE_HOME"],
                    "existedBeforeTurn": os.path.exists(cache_file),
                }
            })
        if script.get("writeCacheFile"):
            with open(os.path.join(os.environ["XDG_CACHE_HOME"], script["writeCacheFile"]), "w", encoding="utf-8") as cf:
                cf.write("fresh")
        for check_cmd in script.get("runChecks", []):
            chk = subprocess.run(check_cmd, check=True, capture_output=True, text=True)
            log({"checkCmd": check_cmd, "stdout": chk.stdout.strip()})
        if script.get("readUnread"):
            telar_bin = cfg.get("telarBin", "telar")
            show_out = subprocess.run([telar_bin, "show", "--json"], check=True, capture_output=True, text=True)
            show_doc = json.loads(show_out.stdout)
            for item in show_doc.get("unread", []):
                subprocess.run([telar_bin, "read", item["message"]], check=True)
                log({"readMessage": item["message"], "case": item["case"]})
        if script.get("answerCases"):
            telar_bin = cfg.get("telarBin", "telar")
            ans_path = cfg["answerFile"]
            with open(ans_path, "w", encoding="utf-8") as af:
                json.dump(script.get("answerPayload", {}), af)
            for cid in script["answerCases"]:
                subprocess.run([telar_bin, "answer", cid, ans_path], check=True)
        elif script.get("answerCase"):
            telar_bin = cfg.get("telarBin", "telar")
            ans_path = cfg["answerFile"]
            with open(ans_path, "w", encoding="utf-8") as af:
                json.dump(script.get("answerPayload", {}), af)
            subprocess.run([telar_bin, "answer", script["answerCase"], ans_path], check=True)
        elif script.get("answerBySeat") and os.environ.get("TELAR_SEAT", "") in script["answerBySeat"]:
            telar_bin = cfg.get("telarBin", "telar")
            ans_path = cfg["answerFile"]
            with open(ans_path, "w", encoding="utf-8") as af:
                json.dump({}, af)
            subprocess.run([telar_bin, "answer", script["answerBySeat"][os.environ["TELAR_SEAT"]], ans_path], check=True)
        stop_reason = script.get("stopReason", "end_turn")
        if script.get("askQuestion"):
            telar_bin = cfg.get("telarBin", "telar")
            ask_out = subprocess.run(
                [telar_bin, "ask", script["askQuestion"]],
                check=True,
                capture_output=True,
                text=True,
            )
            log({"askStdout": ask_out.stdout.strip()})
            if script.get("waitForCancel"):
                while True:
                    cancel_raw = sys.stdin.readline()
                    if not cancel_raw:
                        break
                    cancel_msg = json.loads(cancel_raw.strip())
                    log({"method": cancel_msg.get("method"), "params": cancel_msg.get("params", {})})
                    if cancel_msg.get("method") == "session/cancel":
                        stop_reason = "cancelled"
                        break
        res = {"stopReason": stop_reason}
        if "usage" in script:
            res["usage"] = script["usage"]
        if "meta" in script:
            res["_meta"] = script["meta"]
        if "retryAfter" in script:
            res["retryAfter"] = script["retryAfter"]
        if "reason" in script:
            res["reason"] = script["reason"]
        send({"jsonrpc": "2.0", "id": mid, "result": res})
"#;

    fn write_exec(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    fn write_fake_acp(w: &World, script_cfg: &Value) -> (String, String) {
        let exe = w.bin.join("fake-acp");
        write_exec(&exe, FAKE_ACP_PY);
        let cfg_path = w.dir.join("fake-acp-cfg.json");
        fs::write(&cfg_path, serde_json::to_string_pretty(script_cfg).unwrap()).unwrap();
        (exe.display().to_string(), cfg_path.display().to_string())
    }

    #[derive(Clone, Copy)]
    enum Steps {
        One,
        Two,
    }

    fn install_acp_reviewer(w: &World, steps_kind: Steps, cfg_json: &str) {
        let steps = match steps_kind {
            Steps::Two => {
                r#"states: ["open", "mid", "done"], start: "open", final: ["done"], steps: [step("step1", { from: "open", to: "mid", needs: [answer(reviewer, empty)] }), step("step2", { from: "mid", to: "done", needs: [answer(reviewer, empty)] })]"#
            }
            Steps::One => {
                r#"states: ["open", "done"], start: "open", final: ["done"], steps: [step("finish", { from: "open", to: "done", needs: [answer(reviewer, empty)] })]"#
            }
        };
        let inst = format!(
            "import {{ answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t }} from \"telar/spec\";\nimport {{ acpRuntime }} from \"telar/std\";\nconst reviewer = role(\"reviewer\", {{ view: \"all\" }});\nconst ops = defineClass(\"ops\", {{ authorized: [reviewer] }});\nconst empty = contract(\"empty\", {{}});\nconst review = protocol(\"review\", {{ data: fields({{ title: t.string({{ nonEmpty: true }}) }}), {steps} }});\nexport const acme = defineInstallation({{ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({{ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: {{ seating: {{}}, caps: {{}}, bindings: {{ reviewer: {{ by: \"case\" }} }} }} }}) }});\nexport const {{ declare, call }} = acme;\n"
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Review PR\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg_json} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn read_acp_log(path: &Path) -> Vec<Value> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn read_seat_state_json(w: &World, seat: &str) -> Value {
        let p = w.xdg[2].join(format!("telar/acme/seats/{seat}.json"));
        serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
    }

    fn telar_bin_str() -> String {
        assert_cmd::cargo::cargo_bin!("telar").display().to_string()
    }

    fn assert_case_usd(w: &World, expected: f64) {
        let out = w
            .telar()
            .args(["case", "c-000001", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["cost"]["known"], json!(true));
        let usd = doc["cost"]["usd"].as_f64().unwrap();
        assert!((usd - expected).abs() < 1e-9, "case_usd={usd}");
    }

    fn assert_rev_work(work: &Value) {
        assert_eq!(work["session"], json!("sess-rev-1"));
        assert_eq!(work["outcome"], json!("done"));
        assert_eq!(work["profile"], json!("telar.std/runtime/acp/1@acct-rev"));
        assert_eq!(work["cases"], json!(["c-000001"]));
        assert_eq!(work["evidence"]["readingsScope"], json!("turn"));
        let r = &work["evidence"]["readings"];
        assert_eq!(r["tokens.input"], json!(1000));
        assert_eq!(r["tokens.output"], json!(200));
        assert_eq!(r["tokens.cacheRead"], json!(400));
        assert_eq!(r["tokens.cacheWrite"], json!(100));
        assert!((r["usd"].as_f64().unwrap() - 0.0045).abs() < 1e-9);
    }

    #[test]
    fn acp_reviewer_turn_records_session_outcome_profile_usage_and_cost() {
        let w = World::new("acp-rev-turn");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{
                    "sessionId": "sess-rev-1",
                    "currentModelId": "model-a",
                    "requestPermission": true,
                    "promptChunks": ["review ", "approved"],
                    "answerCase": "c-000001",
                    "usage": { "inputTokens": 1000, "outputTokens": 200, "cachedReadTokens": 400, "cachedWriteTokens": 100 }
                }]
            }),
        );
        let cfg = json!({
            "executable": exe, "args": [cfg_path],
            "pricing": { "model-a": { "input": 2, "output": 10, "cacheRead": 0.5, "cacheWrite": 3 } }
        });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.telar().arg("check").assert().code(0);
        w.host_once();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1, "works: {works:?}");
        assert_rev_work(&works[0]);
        assert!(
            w.payloads("seat-bound")
                .iter()
                .any(|s| s["holder"]["ref"] == json!("sess-rev-1"))
        );
        assert_case_usd(&w, 0.0045);
        let rpc = read_acp_log(&log_path);
        assert!(
            rpc.iter()
                .any(|e| e["method"] == "session/new" && e["seat"] == "acme/s-000001")
        );
        assert!(
            rpc.iter()
                .any(|e| e["permReply"]["result"]["outcome"]["optionId"] == "allow-1")
        );
    }

    #[test]
    fn acp_second_turn_resumes_with_session_load() {
        let w = World::new("acp-second-turn");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "counterFile": w.dir.join("counter.txt").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [
                    { "sessionId": "sess-resume-1", "currentModelId": "model-a", "promptChunks": ["turn-1"], "answerCase": "c-000001", "usage": { "inputTokens": 500, "outputTokens": 100 } },
                    { "currentModelId": "model-a", "promptChunks": ["turn-2"], "answerCase": "c-000001", "usage": { "inputTokens": 800, "outputTokens": 150 } }
                ]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "pricing": { "model-a": { "input": 1, "output": 2 } } });
        install_acp_reviewer(&w, Steps::Two, &cfg.to_string());
        w.host_once();
        w.host_once();

        let rpc = read_acp_log(&log_path);
        let methods: Vec<&str> = rpc.iter().filter_map(|e| e["method"].as_str()).collect();
        assert_eq!(
            methods,
            vec![
                "initialize",
                "session/new",
                "session/prompt",
                "initialize",
                "session/load",
                "session/prompt"
            ]
        );
        let load = rpc.iter().find(|e| e["method"] == "session/load").unwrap();
        assert_eq!(load["params"]["sessionId"], json!("sess-resume-1"));
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2);
        assert_eq!(
            (works[0]["session"].clone(), works[1]["session"].clone()),
            (json!("sess-resume-1"), json!("sess-resume-1"))
        );
    }

    #[test]
    fn acp_mid_turn_restart_relaunches_on_same_session() {
        let w = World::new("acp-mid-turn-restart");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "counterFile": w.dir.join("counter.txt").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [
                    {
                        "sessionId": "sess-restart-1",
                        "currentModelId": "model-a",
                        "promptChunks": ["turn-1"],
                        "answerCase": "c-000001",
                        "usage": { "inputTokens": 500, "outputTokens": 100 }
                    },
                    {
                        "currentModelId": "model-a",
                        "promptChunks": ["relaunched-turn-2"],
                        "answerCase": "c-000001",
                        "usage": { "inputTokens": 600, "outputTokens": 120 }
                    }
                ]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "pricing": { "model-a": { "input": 1, "output": 2 } } });
        install_acp_reviewer(&w, Steps::Two, &cfg.to_string());
        w.host_once();

        let state_path = w.xdg[2].join("telar/acme/seats/s-000001.json");
        let mut st: SeatRunnerState =
            serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
        st.last_state = RunnerState::Working;
        fs::write(&state_path, serde_json::to_string_pretty(&st).unwrap()).unwrap();
        w.host_once();

        let rpc = read_acp_log(&log_path);
        let load = rpc.iter().find(|e| e["method"] == "session/load").unwrap();
        assert_eq!(load["params"]["sessionId"], json!("sess-restart-1"));
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2);
        assert_eq!(works[1]["session"], json!("sess-restart-1"));
        assert_eq!(works[1]["outcome"], json!("done"));
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|s| s["seat_id"] == json!("s-000001"))
        );
        assert!(!state_path.exists());
    }

    #[test]
    fn acp_ignores_session_updates_before_session_load_resolves() {
        let w = World::new("acp-ignore-load-updates");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "counterFile": w.dir.join("counter.txt").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [
                    {
                        "sessionId": "sess-hist-1",
                        "currentModelId": "model-a",
                        "promptChunks": ["OLD-TURN-1"],
                        "answerCase": "c-000001",
                        "usage": { "inputTokens": 100, "outputTokens": 10 }
                    },
                    {
                        "currentModelId": "model-a",
                        "loadHistoryChunks": ["STALE-REPLAY-HISTORY"],
                        "promptChunks": ["FRESH-", "TURN-2"],
                        "usage": { "inputTokens": 100, "outputTokens": 10 }
                    }
                ]
            }),
        );
        let cfg = json!({
            "executable": exe,
            "args": [cfg_path],
            "pricing": { "model-a": { "input": 1, "output": 2 } }
        });
        install_acp_reviewer(&w, Steps::Two, &cfg.to_string());
        w.host_once();
        w.host_once();

        let st = read_seat_state_json(&w, "s-000001");
        assert_eq!(st["lastReply"], json!("FRESH-TURN-2"));
    }

    #[test]
    fn acp_cost_sums_every_quota_model_usage_entry() {
        let w = World::new("acp-quota-model-usage");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "turns": [{
                    "sessionId": "sess-quota-1",
                    "currentModelId": "model-primary",
                    "bogusUsageUpdateCost": true,
                    "promptChunks": ["ok"],
                    "usage": { "inputTokens": 999_999, "outputTokens": 999_999 },
                    "meta": {
                        "quota": {
                            "model_usage": [
                                { "model": "model-primary", "token_count": { "inputTokens": 1000, "outputTokens": 500, "cachedInputTokens": 0, "cachedWriteTokens": 0 } },
                                { "model": "model-aux", "token_count": { "inputTokens": 2000, "outputTokens": 100, "cachedInputTokens": 0, "cachedWriteTokens": 0 } }
                            ]
                        }
                    }
                }]
            }),
        );
        let cfg = json!({
            "executable": exe, "args": [cfg_path],
            "pricing": { "model-primary": { "input": 10, "output": 30 }, "model-aux": { "input": 1, "output": 5 } }
        });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.host_once();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1);
        let r = &works[0]["evidence"]["readings"];
        assert_eq!(
            (r["tokens.input"].clone(), r["tokens.output"].clone()),
            (json!(3000), json!(600))
        );
        assert!((r["usd"].as_f64().unwrap() - 0.0275).abs() < 1e-9);
    }

    #[test]
    fn acp_cost_prices_usage_at_current_model_when_no_quota_model_usage() {
        let w = World::new("acp-current-model-usage");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "turns": [{
                    "sessionId": "sess-model-1",
                    "currentModelId": "model-x[high]",
                    "promptChunks": ["ok"],
                    "usage": {
                        "inputTokens": 10000,
                        "cachedReadTokens": 20000,
                        "outputTokens": 1000,
                        "thoughtTokens": 400
                    }
                }]
            }),
        );
        let cfg = json!({
            "executable": exe,
            "args": [cfg_path],
            "pricing": { "model-x": { "input": 3, "output": 15, "cacheRead": 0.5 } }
        });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.host_once();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1);
        let r = &works[0]["evidence"]["readings"];
        assert_eq!(r["tokens.input"], json!(10000));
        assert_eq!(r["tokens.cacheRead"], json!(20000));
        assert_eq!(r["tokens.output"], json!(1000));
        assert_eq!(r["tokens.thought"], json!(400));
        let usd = r["usd"].as_f64().unwrap();
        assert!((usd - 0.055).abs() < 1e-9, "usd={usd}");
    }

    #[test]
    fn acp_turn_end_leaves_no_agent_process_for_the_seat() {
        let w = World::new("acp-zero-procs");
        let log_path = w.dir.join("acp.jsonl");
        let pid_path = w.dir.join("agent.pid");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "pidFile": pid_path.display().to_string(),
                "turns": [{
                    "sessionId": "sess-proc-1",
                    "currentModelId": "model-a",
                    "promptChunks": ["done"],
                    "usage": { "inputTokens": 10, "outputTokens": 5 }
                }]
            }),
        );
        let cfg = json!({
            "executable": exe,
            "args": [cfg_path],
            "pricing": { "model-a": { "input": 1, "output": 2 } }
        });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.host_once();

        let pid: u32 = fs::read_to_string(&pid_path)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            is_pgid_gone(pid),
            "agent pgid {pid} still alive after turn end"
        );
        assert_eq!(
            read_seat_state_json(&w, "s-000001")["lastState"],
            json!("idle")
        );
    }

    #[test]
    fn acp_failed_turn_records_failed_outcome() {
        let w = World::new("acp-failed-turn");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "turns": [{
                    "sessionId": "sess-fail-1",
                    "failReason": "adapter exploded"
                }]
            }),
        );
        let cfg = json!({
            "executable": exe,
            "args": [cfg_path]
        });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        let stderr = w.host_once_stderr();
        assert!(stderr.contains("adapter exploded"), "stderr={stderr}");

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1);
        assert_eq!(works[0]["outcome"], json!("failed"));
        assert_eq!(works[0]["session"], json!("sess-fail-1"));
        assert_eq!(
            works[0]["profile"],
            json!("telar.std/runtime/acp/1@acct-rev")
        );
        assert_eq!(
            read_seat_state_json(&w, "s-000001")["lastState"],
            json!("idle")
        );
        let err_path = w.xdg[2].join("telar/acme/runner-errors.json");
        let errs: Value = serde_json::from_str(&fs::read_to_string(err_path).unwrap()).unwrap();
        assert!(errs.get("s-000001").is_some(), "errs={errs}");
    }

    const LEGACY_AND_ACP_INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
        "import { acpRuntime } from \"telar/std\";\n",
        "const worker = role(\"worker\", { view: \"all\" });\n",
        "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [worker, reviewer] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(worker, empty)] })] });\n",
        "const review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
        "const emptySchema: StandardSchema<Record<string, never>> = { \"~standard\": { version: 1, vendor: \"acme\", validate: () => ({ value: {} }) } };\n",
        "const legacy = defineRunner({\n",
        "  id: \"acme/runner/fake/1\",\n",
        "  options: emptySchema,\n",
        "  wake: ({ seat }) => ({ ref: `legacy-${seat.seat}`, state: \"idle\", holder: { runner: \"fake\" }, work: [{ id: `lw-${seat.seat}`, startedAt: \"2026-12-12T00:00:00.000Z\", endedAt: \"2026-12-12T00:00:01.000Z\", evidence: { readingsScope: \"turn\", readings: { usd: 0.1 } } }] }),\n",
        "  poll: ({ ref }) => ({ ref, state: \"idle\" }),\n",
        "  end: () => {},\n",
        "});\n",
        "export const acme = defineInstallation({\n",
        "  name: \"acme\",\n",
        "  runners: [legacy],\n",
        "  runtimes: [acpRuntime],\n",
        "  spec: () => installation({ name: \"acme\", roles: [worker, reviewer], classes: [ops], protocols: [work, review], root: work, roster: { seating: {}, caps: {} } }),\n",
        "});\n",
        "export const { declare, call } = acme;\n",
    );

    #[test]
    fn legacy_runner_seat_runs_beside_acp_runtime_seat() {
        let w = World::new("acp-beside-legacy");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "turns": [{ "sessionId": "sess-side-1", "currentModelId": "model-a", "promptChunks": ["acp-ok"], "usage": { "inputTokens": 1000, "outputTokens": 500 } }]
            }),
        );
        fs::write(w.dir.join("installation.ts"), LEGACY_AND_ACP_INST).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = json!({ "executable": exe, "args": [cfg_path], "pricing": { "model-a": { "input": 2, "output": 4 } } });
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Legacy task\" }} }}, {{ kind: \"open\", protocol: \"review\", data: {{ title: \"ACP review\" }} }}], seating: {{ roles: {{ worker: {{ runner: \"acme/runner/fake/1\" }}, reviewer: {{ profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        w.telar().arg("check").assert().code(0);
        w.host_once();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2, "works={works:?}");
        assert!(
            works
                .iter()
                .any(|wk| wk["session"] == json!("sess-side-1") && wk["outcome"] == json!("done"))
        );
        assert!(
            works
                .iter()
                .any(|wk| wk["work_id"].as_str().is_some_and(|s| s.starts_with("lw-")))
        );
    }

    fn clear_retry_backoff(w: &World, seat: &str) {
        let p = w.xdg[2].join("telar/acme/runner-errors.json");
        let mut errs: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        errs[seat]["nextRetryAtMs"] = json!(0);
        fs::write(&p, serde_json::to_string(&errs).unwrap()).unwrap();
    }

    #[test]
    fn acp_pre_session_new_failure_records_failed_work_without_ref_and_retries_with_session_new() {
        let w = World::new("acp-pre-session-fail");
        let (log_path, counter_path) = (w.dir.join("acp.jsonl"), w.dir.join("turn.count"));
        let turns = json!([
            { "failSessionNew": "startup unavailable" },
            { "sessionId": "sess-recovered-1", "currentModelId": "model-a", "promptChunks": ["recovered"], "usage": { "inputTokens": 500, "outputTokens": 200 }, "answerCmd": [telar_bin_str(), "answer", "c-000001"] }
        ]);
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({ "log": log_path.display().to_string(), "counterFile": counter_path.display().to_string(), "turns": turns }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "pricing": { "model-a": { "input": 2, "output": 10 } } });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.host_once();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1);
        assert_eq!(works[0]["outcome"], json!("failed"));
        assert!(works[0].get("session").is_none());
        let seats = w.payloads("seat-bound");
        assert!(seats.iter().all(|s| s.pointer("/holder/ref").is_none()));
        assert_eq!(
            read_seat_state_json(&w, "s-000001")["lastState"],
            json!("idle")
        );

        clear_retry_backoff(&w, "s-000001");
        w.host_once();

        let log = read_acp_log(&log_path);
        let methods: Vec<&str> = log
            .iter()
            .filter_map(|e| e.get("method").and_then(Value::as_str))
            .collect();
        assert!(!methods.contains(&"session/load"), "methods={methods:?}");
        assert_eq!(methods.iter().filter(|m| **m == "session/new").count(), 2);
        let works2 = w.payloads("work-recorded");
        assert_eq!(works2.len(), 2);
        assert_eq!(works2[1]["outcome"], json!("done"));
        assert_eq!(works2[1]["session"], json!("sess-recovered-1"));
    }

    fn write_faulty_runtime_inst(w: &World, exe: &str, cfg_path: &str) {
        let inst = format!(
            concat!(
                "import {{ answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, RuntimeError, step, t, type StandardSchema }} from \"telar/spec\";\n",
                "const reviewer = role(\"reviewer\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [reviewer] }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "const review = protocol(\"review\", {{ data: fields({{ title: t.string({{ nonEmpty: true }}) }}), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", {{ from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] }})] }});\n",
                "const s: StandardSchema<{{ readonly failAt: string }}> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (raw) => ({{ value: raw as {{ readonly failAt: string }} }}) }} }};\n",
                "const faulty = defineRuntime({{ id: \"acme/runtime/faulty/1\", modes: [\"turn\"], cfg: s, start({{ profile }}) {{ if (profile.cfg.failAt === \"start\") throw new RuntimeError(\"BOOM\", \"start failed\"); return {{ transport: \"acp\", executable: {exe:?}, args: [{cfg_path:?}] }}; }}, outcome({{ profile }}) {{ if (profile.cfg.failAt === \"outcome\") throw new RuntimeError(\"BOOM\", \"outcome failed\"); return {{ kind: \"failed\", reason: \"nope\" }}; }} }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", runtimes: [faulty], spec: () => installation({{ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: {{ seating: {{}}, caps: {{}}, bindings: {{ reviewer: {{ by: \"case\" }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            exe = exe,
            cfg_path = cfg_path,
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
    }

    #[test]
    fn acp_prepare_and_finish_errors_reset_state_idle_and_record_wake_failure() {
        let w = World::new("acp-prepare-finish-err");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({ "log": log_path.display().to_string(), "turns": [{ "sessionId": "sess-boom", "promptChunks": ["ok"], "usage": { "inputTokens": 10, "outputTokens": 5 } }] }),
        );
        write_faulty_runtime_inst(&w, &exe, &cfg_path);
        for fail_at in ["start", "outcome"] {
            let config = format!(
                "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Fault\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profile: {{ runtime: \"acme/runtime/faulty/1\", account: \"acct\", cfg: {{ failAt: \"{fail_at}\" }} }} }} }} }} }} as never);\n"
            );
            fs::write(w.dir.join("telar.config.ts"), config).unwrap();
            let err_path = w.xdg[2].join("telar/acme/runner-errors.json");
            if err_path.exists() {
                fs::remove_file(&err_path).unwrap();
            }
            w.host_once();
            assert_eq!(
                read_seat_state_json(&w, "s-000001")["lastState"],
                json!("idle")
            );
            let errs: Value =
                serde_json::from_str(&fs::read_to_string(&err_path).unwrap()).unwrap();
            assert!(
                errs.get("s-000001").is_some(),
                "fail_at={fail_at} errs={errs}"
            );
        }
    }

    #[test]
    fn acp_max_tokens_turn_records_failed_work_with_usage_and_cost() {
        let w = World::new("acp-max-tokens-cost");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "turns": [{
                    "sessionId": "sess-max-1",
                    "currentModelId": "model-a",
                    "promptChunks": ["partial"],
                    "stopReason": "max_tokens",
                    "usage": { "inputTokens": 500, "outputTokens": 200 }
                }]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "pricing": { "model-a": { "input": 2, "output": 10 } } });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.host_once();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1, "works={works:?}");
        assert_eq!(works[0]["outcome"], json!("failed"));
        assert_eq!(works[0]["session"], json!("sess-max-1"));
        assert_eq!(works[0]["evidence"]["readings"]["tokens.input"], json!(500));
        assert_eq!(
            works[0]["evidence"]["readings"]["tokens.output"],
            json!(200)
        );
        let usd = works[0]["evidence"]["readings"]["usd"].as_f64().unwrap();
        assert!((usd - 0.003).abs() < 1e-9, "usd={usd}");
        assert_case_usd(&w, 0.003);
    }

    fn install_acp_with_extras(
        w: &World,
        steps_kind: Steps,
        cfg_json: &str,
        initial_cases_json: &str,
        extra_fields: &str,
    ) {
        install_acp_reviewer(w, steps_kind, cfg_json);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", {extra_fields} initialCases: {initial_cases_json}, seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg_json} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn seat_root_dir(w: &World, seat: &str) -> PathBuf {
        w.xdg[2].join(format!("telar/acme/seat-roots/{seat}"))
    }

    fn set_fixed_mtime(path: &Path, secs_since_epoch: u64) {
        let file = File::options().write(true).open(path).unwrap();
        let at = UNIX_EPOCH
            .checked_add(Duration::from_secs(secs_since_epoch))
            .unwrap();
        file.set_modified(at).unwrap();
    }

    #[test]
    fn seat_end_leaves_nothing_under_its_seat_root() {
        let w = World::new("acp-seat-end-clean");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "counterFile": w.dir.join("counter.txt").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [
                    { "sessionId": "sess-clean-1", "writeArtifacts": true, "answerCase": "c-000001" },
                    { "answerCase": "c-000001" }
                ]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path] });
        install_acp_reviewer(&w, Steps::Two, &cfg.to_string());
        w.host_once();

        let root = seat_root_dir(&w, "s-000001");
        assert!(root.join("work/work-file.txt").is_file());
        assert!(root.join("tmp/tmp-file.txt").is_file());
        assert!(root.join("cache/cache-file.txt").is_file());

        w.host_once();
        assert!(
            !root.exists(),
            "seat root still exists at {}",
            root.display()
        );
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|s| s["seat_id"] == json!("s-000001"))
        );
    }

    #[test]
    fn seat_env_points_temp_and_cache_inside_its_root() {
        let w = World::new("acp-seat-env");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "turns": [{ "sessionId": "sess-env-1", "promptChunks": ["ok"] }]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path] });
        let cases = json!([
            { "kind": "open", "protocol": "review", "data": { "title": "First" } },
            { "kind": "open", "protocol": "review", "data": { "title": "Second" } }
        ]);
        install_acp_with_extras(&w, Steps::One, &cfg.to_string(), &cases.to_string(), "");
        w.host_once();

        let rpc = read_acp_log(&log_path);
        let canon_state = fs::canonicalize(&w.xdg[2]).unwrap();
        let entry_for = |seat: &str| {
            rpc.iter()
                .find(|e| e["method"] == "session/prompt" && e["seat"] == format!("acme/{seat}"))
                .unwrap()
                .clone()
        };
        let (e1, e2) = (entry_for("s-000001"), entry_for("s-000002"));
        for (seat, entry) in [("s-000001", &e1), ("s-000002", &e2)] {
            let root = canon_state.join(format!("telar/acme/seat-roots/{seat}"));
            let prefix = format!("{}/", root.display());
            assert_eq!(entry["cwd"], json!(root.join("work").display().to_string()));
            for key in ["TMPDIR", "TEMP", "TMP"] {
                let val = entry["env"][key].as_str().unwrap();
                assert!(val.starts_with(&prefix), "{key}={val} prefix={prefix}");
                assert_eq!(val, root.join("tmp").display().to_string());
            }
            let cache = entry["env"]["XDG_CACHE_HOME"].as_str().unwrap();
            assert!(cache.starts_with(&prefix), "cache={cache} prefix={prefix}");
            assert_eq!(cache, root.join("cache").display().to_string());
        }
        assert_ne!(e1["cwd"], e2["cwd"]);
        assert_ne!(e1["env"]["TMPDIR"], e2["env"]["TMPDIR"]);
        assert_ne!(e1["env"]["XDG_CACHE_HOME"], e2["env"]["XDG_CACHE_HOME"]);
    }

    #[test]
    fn host_start_removes_roots_of_ended_seats_by_trail_not_age() {
        let w = World::new("acp-sweep-by-owner");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{
                    "sessionId": "sess-owner-1",
                    "answerBySeat": { "acme/s-000001": "c-000001" }
                }]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path] });
        let cases = json!([
            { "kind": "open", "protocol": "review", "data": { "title": "Close me" } },
            { "kind": "open", "protocol": "review", "data": { "title": "Keep me" } }
        ]);
        install_acp_with_extras(&w, Steps::One, &cfg.to_string(), &cases.to_string(), "");
        w.host_once();

        let ended_file = seat_root_dir(&w, "s-000001").join("work/brand-new.txt");
        fs::create_dir_all(ended_file.parent().unwrap()).unwrap();
        fs::write(&ended_file, "fresh-closed").unwrap();
        set_fixed_mtime(&ended_file, 1_893_456_000);

        let active_file = seat_root_dir(&w, "s-000002").join("work/very-old.txt");
        fs::create_dir_all(active_file.parent().unwrap()).unwrap();
        fs::write(&active_file, "old-active").unwrap();
        set_fixed_mtime(&active_file, 946_684_800);

        w.host_once();
        assert!(!seat_root_dir(&w, "s-000001").exists());
        assert_eq!(fs::read_to_string(&active_file).unwrap(), "old-active");
    }

    #[test]
    fn host_start_sweep_keeps_roots_the_trail_does_not_show_ended() {
        let w = World::new("acp-sweep-keeps-unknown");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "turns": [{ "sessionId": "sess-keep-1" }]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path] });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.host_once();

        let active = seat_root_dir(&w, "s-000001").join("work/active.txt");
        let unknown_seat = seat_root_dir(&w, "s-999999").join("work/unknown.txt");
        let custom_dir = seat_root_dir(&w, "manual-notes").join("keep.txt");
        for path in [&active, &unknown_seat, &custom_dir] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "keep").unwrap();
        }

        w.host_once();
        assert!(active.is_file());
        assert!(unknown_seat.is_file());
        assert!(custom_dir.is_file());
    }

    #[test]
    fn seat_root_removal_does_not_follow_a_symlink_out_of_the_root() {
        let w = World::new("acp-seat-root-nofollow");
        let outside = scratch("acp-seat-root-outside").unwrap();
        fs::write(outside.join("secret.txt"), "keep-outside").unwrap();
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "counterFile": w.dir.join("counter.txt").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [
                    { "sessionId": "sess-sym-1", "answerCase": "c-000001" },
                    { "answerCase": "c-000001" }
                ]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path] });
        install_acp_reviewer(&w, Steps::Two, &cfg.to_string());
        w.host_once();

        let root = seat_root_dir(&w, "s-000001");
        symlink(&*outside, root.join("work/escape-dir")).unwrap();
        symlink(outside.join("secret.txt"), root.join("tmp/escape-file")).unwrap();

        w.host_once();
        assert!(!root.exists());
        assert_eq!(
            fs::read_to_string(outside.join("secret.txt")).unwrap(),
            "keep-outside"
        );
    }

    fn prompt_env_for(rpc: &[Value], seat: &str) -> Value {
        rpc.iter()
            .find(|e| e["method"] == "session/prompt" && e["seat"] == format!("acme/{seat}"))
            .unwrap()["env"]
            .clone()
    }

    fn install_shared_cache_turn(
        w: &World,
        turn: &Value,
        env: &Value,
        shared_caches_expr: &str,
    ) -> PathBuf {
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            w,
            &json!({ "log": log_path.display().to_string(), "turns": [turn] }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "env": env });
        let cases = json!([{ "kind": "open", "protocol": "review", "data": { "title": "Cache" } }]);
        install_acp_with_extras(
            w,
            Steps::One,
            &cfg.to_string(),
            &cases.to_string(),
            shared_caches_expr,
        );
        log_path
    }

    #[test]
    fn over_cap_shared_cache_is_reset_before_reuse() {
        let w = World::new("acp-shared-cache-cap");
        let outside_tmp = w.dir.join("outside-tmp");
        let over_dir = w.xdg[2].join("telar/acme/shared-caches/over");
        let under_dir = w.xdg[2].join("telar/acme/shared-caches/under");
        for dir in [&outside_tmp, &over_dir, &under_dir] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(over_dir.join("stale.bin"), vec![b'x'; 64]).unwrap();
        fs::write(under_dir.join("keep.bin"), b"within-cap").unwrap();
        let log_path = install_shared_cache_turn(
            &w,
            &json!({ "sessionId": "sess-cache-1", "checkCacheFile": "stale.bin", "writeCacheFile": "fresh.bin" }),
            &json!({ "TMPDIR": outside_tmp.display().to_string(), "XDG_CACHE_HOME": over_dir.display().to_string() }),
            "sharedCaches: { over: { maxBytes: 16 }, under: { maxBytes: 1024 } },",
        );
        w.telar().arg("check").assert().code(0);
        w.host_once();

        let rpc = read_acp_log(&log_path);
        let seat_tmp = fs::canonicalize(&w.xdg[2])
            .unwrap()
            .join("telar/acme/seat-roots/s-000001/tmp");
        assert_eq!(
            prompt_env_for(&rpc, "s-000001")["TMPDIR"],
            json!(seat_tmp.display().to_string())
        );
        let check = rpc.iter().find(|e| e.get("cacheCheck").is_some()).unwrap();
        assert_eq!(check["cacheCheck"]["existedBeforeTurn"], json!(false));
        assert_eq!(
            check["cacheCheck"]["dir"],
            json!(fs::canonicalize(&over_dir).unwrap().display().to_string())
        );
        assert!(!over_dir.join("stale.bin").exists());
        assert_eq!(
            fs::read_to_string(over_dir.join("fresh.bin")).unwrap(),
            "fresh"
        );
        assert_eq!(
            fs::read_to_string(under_dir.join("keep.bin")).unwrap(),
            "within-cap"
        );
    }

    #[test]
    fn undeclared_temp_and_cache_env_overrides_are_normalized_to_seat_root() {
        let w = World::new("acp-env-normalize");
        let outside_tmp = w.dir.join("outside-tmp");
        let undeclared_cache = w.xdg[2].join("telar/acme/shared-caches/undeclared");
        fs::create_dir_all(&outside_tmp).unwrap();
        fs::create_dir_all(&undeclared_cache).unwrap();
        let tmp_str = outside_tmp.display().to_string();
        let log_path = install_shared_cache_turn(
            &w,
            &json!({ "sessionId": "sess-norm-1", "writeArtifacts": true }),
            &json!({ "TMPDIR": tmp_str, "TEMP": tmp_str, "TMP": tmp_str, "XDG_CACHE_HOME": undeclared_cache.display().to_string() }),
            "sharedCaches: { declared: { maxBytes: 1024 } },",
        );
        w.host_once();

        let env = prompt_env_for(&read_acp_log(&log_path), "s-000001");
        let root = fs::canonicalize(&w.xdg[2])
            .unwrap()
            .join("telar/acme/seat-roots/s-000001");
        for key in ["TMPDIR", "TEMP", "TMP"] {
            assert_eq!(env[key], json!(root.join("tmp").display().to_string()));
        }
        assert_eq!(
            env["XDG_CACHE_HOME"],
            json!(root.join("cache").display().to_string())
        );
        assert!(!outside_tmp.join("tmp-file.txt").exists());
        assert!(!undeclared_cache.join("cache-file.txt").exists());
        assert!(root.join("tmp/tmp-file.txt").is_file());
        assert!(root.join("cache/cache-file.txt").is_file());
    }

    const STATUS_V2_SCHEMA: &str =
        include_str!("../../../../docs/design/telar.status.v2.schema.json");

    fn status_json(w: &World) -> Value {
        let out = w.telar().args(["status", "--json"]).output().unwrap();
        assert!(
            out.status.success(),
            "status --json failed: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        let schema = parse_exact_json(STATUS_V2_SCHEMA).unwrap();
        let parsed = parse_exact_json(&text).unwrap();
        let errs = validate_json_schema(&schema, &[], &parsed);
        assert!(errs.is_empty(), "status schema errors: {errs:?}\n{text}");
        serde_json::from_str(&text).unwrap()
    }

    fn status_text(w: &World) -> String {
        let out = w.telar().arg("status").output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap()
    }

    fn install_acp_with_withdraw(w: &World, cfg_json: &str) {
        let inst = concat!(
            "import { ack, answer, contract, defineClass, defineInstallation, fields, guide, installation, message, protocol, role, step, t } from \"telar/spec\";\n",
            "import { acpRuntime } from \"telar/std\";\n",
            "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
            "const owner = role(\"owner\", { view: \"all\" });\n",
            "const ops = defineClass(\"ops\", { authorized: [reviewer, owner] });\n",
            "const empty = contract(\"empty\", {});\n",
            "const note = message(\"note\", { payload: contract(\"note-p\", { text: t.string({ nonEmpty: true }) }), template: (p) => guide`Note: ${p.text}`, ack: ack.none() });\n",
            "const review = protocol(\"review\", {\n",
            "  data: fields({ title: t.string({ nonEmpty: true }) }),\n",
            "  states: [\"open\", \"done\"],\n",
            "  start: \"open\",\n",
            "  final: [\"done\"],\n",
            "  steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })],\n",
            "  withdraw: { roles: [owner], then: [] },\n",
            "});\n",
            "export const acme = defineInstallation({\n",
            "  name: \"acme\",\n",
            "  runtimes: [acpRuntime],\n",
            "  spec: () => installation({\n",
            "    name: \"acme\",\n",
            "    roles: [reviewer, owner],\n",
            "    classes: [ops],\n",
            "    protocols: [review],\n",
            "    messages: [note],\n",
            "    root: review,\n",
            "    roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } },\n",
            "  }),\n",
            "});\n",
            "export const { declare, call } = acme;\n",
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Review PR\" }} }}], seating: {{ roles: {{ owner: {{ manual: true }}, reviewer: {{ mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg_json} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn assert_asked_work_and_cancel(w: &World, log_path: &Path, pid_path: &Path) {
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1, "works={works:?}");
        assert_eq!(works[0]["outcome"], json!("asked"));
        assert_eq!(works[0]["session"], json!("sess-ask-1"));
        assert_eq!(
            works[0]["profile"],
            json!("telar.std/runtime/acp/1@acct-rev")
        );
        assert_eq!(
            works[0]["evidence"]["readings"]["tokens.input"],
            json!(1000)
        );
        assert_eq!(
            works[0]["evidence"]["readings"]["tokens.output"],
            json!(400)
        );
        let usd = works[0]["evidence"]["readings"]["usd"].as_f64().unwrap();
        assert!((usd - 0.006).abs() < 1e-9, "usd={usd}");
        let rpc = read_acp_log(log_path);
        assert!(rpc.iter().any(|e| {
            e["method"] == "session/cancel" && e["params"]["sessionId"] == "sess-ask-1"
        }));
        assert!(rpc.iter().any(|e| {
            e["askStdout"]
                .as_str()
                .is_some_and(|s| s.starts_with("ASK_RECORDED s-000001 "))
        }));
        let pid: u32 = fs::read_to_string(pid_path)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(is_pgid_gone(pid), "pgid {pid} alive");
        assert_eq!(
            read_seat_state_json(w, "s-000001")["lastState"],
            json!("idle")
        );
    }

    #[test]
    fn acp_ask_ends_turn_as_asked_and_reaches_user_inbox() {
        let w = World::new("acp-ask-inbox");
        let (log_path, pid_path, counter_path) = (
            w.dir.join("acp.jsonl"),
            w.dir.join("agent.pid"),
            w.dir.join("turn.count"),
        );
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "pidFile": pid_path.display().to_string(),
                "counterFile": counter_path.display().to_string(),
                "telarBin": telar_bin_str(),
                "turns": [{ "sessionId": "sess-ask-1", "currentModelId": "model-a", "promptChunks": ["need clarification"], "askQuestion": "Which target branch?", "waitForCancel": true, "usage": { "inputTokens": 1000, "outputTokens": 400 } }]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "pricing": { "model-a": { "input": 2, "output": 10 } } });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.telar().arg("check").assert().code(0);
        w.host_once();

        assert_asked_work_and_cancel(&w, &log_path, &pid_path);
        let inbox = status_json(&w)["instances"][0]["inbox"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(inbox.len(), 1, "inbox={inbox:?}");
        assert_eq!(inbox[0]["seat"], json!("s-000001"));
        assert_eq!(inbox[0]["role"], json!("reviewer"));
        assert_eq!(inbox[0]["cases"], json!(["c-000001"]));
        assert_eq!(inbox[0]["question"], json!("Which target branch?"));
        let st_text = status_text(&w);
        assert!(st_text.contains("inbox") && st_text.contains("Which target branch?"));
        w.telar().arg("replay").assert().code(0);

        w.host_once();
        assert_eq!(fs::read_to_string(&counter_path).unwrap().trim(), "1");
        assert_eq!(w.payloads("work-recorded").len(), 1);
        assert_eq!(
            status_json(&w)["instances"][0]["inbox"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    fn assert_blank_ask_refused(w: &World) {
        let blank = w
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["ask", "   "])
            .output()
            .unwrap();
        assert_eq!(blank.status.code(), Some(1));
        let blank_out = String::from_utf8(blank.stdout).unwrap();
        assert!(blank_out.contains("(EMPTY_QUESTION)") && !blank_out.contains("ASK_RECORDED"));

        let blank_json = w
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["ask", "--json", ""])
            .output()
            .unwrap();
        assert_eq!(blank_json.status.code(), Some(1));
        let parsed: Value = serde_json::from_slice(&blank_json.stdout).unwrap();
        assert_eq!(parsed["error"]["code"], json!("EMPTY_QUESTION"));

        let blank_file = w.dir.join("blank.txt");
        fs::write(&blank_file, " \n\t ").unwrap();
        let blank_file_out = w
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["ask", "--file", blank_file.to_str().unwrap()])
            .output()
            .unwrap();
        assert_eq!(blank_file_out.status.code(), Some(1));
        assert!(
            String::from_utf8(blank_file_out.stdout)
                .unwrap()
                .contains("(EMPTY_QUESTION)")
        );
    }

    #[test]
    fn acp_ask_without_seat_or_with_blank_question_is_refused() {
        let w = World::new("acp-ask-refuse");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "turns": [{ "sessionId": "sess-refuse", "promptChunks": ["ok"], "usage": { "inputTokens": 10, "outputTokens": 5 } }]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path] });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.host_once();
        let before_replay =
            String::from_utf8(w.telar().arg("replay").output().unwrap().stdout).unwrap();

        let no_seat = w
            .telar()
            .env_remove("TELAR_SEAT")
            .args(["ask", "Which target branch?"])
            .output()
            .unwrap();
        assert_eq!(no_seat.status.code(), Some(1));
        let no_seat_out = String::from_utf8(no_seat.stdout).unwrap();
        assert!(no_seat_out.contains("(NO_SEAT)") && no_seat_out.contains("  try:"));

        assert_blank_ask_refused(&w);
        let after_replay =
            String::from_utf8(w.telar().arg("replay").output().unwrap().stdout).unwrap();
        assert_eq!(after_replay, before_replay);
        assert_eq!(w.payloads("extension-observed"), Vec::<Value>::new());
        assert!(status_json(&w)["instances"][0].get("inbox").is_none());
    }

    fn send_owner_note(w: &World, text: &str) {
        let msg_file = w.dir.join("msg.json");
        fs::write(
            &msg_file,
            json!({ "to": "reviewer", "kind": "note", "payload": { "text": text } }).to_string(),
        )
        .unwrap();
        w.telar()
            .args([
                "send",
                "c-000001",
                msg_file.to_str().unwrap(),
                "--as",
                "owner",
            ])
            .assert()
            .code(0);
    }

    fn setup_ask_close_world(w: &World, log_path: &Path, counter_path: &Path) {
        let (exe, cfg_path) = write_fake_acp(
            w,
            &json!({
                "log": log_path.display().to_string(),
                "counterFile": counter_path.display().to_string(),
                "telarBin": telar_bin_str(),
                "turns": [
                    { "sessionId": "sess-ask-close", "currentModelId": "model-a", "askQuestion": "First question?", "waitForCancel": true, "usage": { "inputTokens": 200, "outputTokens": 100 } },
                    { "sessionId": "sess-ask-close", "currentModelId": "model-a", "askQuestion": "Follow-up question?", "waitForCancel": true, "usage": { "inputTokens": 300, "outputTokens": 100 } }
                ]
            }),
        );
        let cfg = json!({
            "executable": exe,
            "args": [cfg_path],
            "pricing": { "model-a": { "input": 2, "output": 10 } }
        });
        install_acp_with_withdraw(w, &cfg.to_string());
        w.telar().arg("check").assert().code(0);
    }

    #[test]
    fn acp_ask_inbox_entry_is_removed_when_seat_closes() {
        let w = World::new("acp-ask-rewake-close");
        let (log_path, counter_path) = (w.dir.join("acp.jsonl"), w.dir.join("turn.count"));
        setup_ask_close_world(&w, &log_path, &counter_path);
        w.host_once();
        assert_eq!(fs::read_to_string(&counter_path).unwrap().trim(), "1");
        assert_eq!(
            status_json(&w)["instances"][0]["inbox"][0]["question"],
            json!("First question?")
        );

        w.host_once();
        assert_eq!(fs::read_to_string(&counter_path).unwrap().trim(), "1");

        send_owner_note(&w, "use main");
        w.host_once();
        assert_eq!(fs::read_to_string(&counter_path).unwrap().trim(), "2");
        let rpc = read_acp_log(&log_path);
        assert!(rpc.iter().any(|e| {
            e["method"] == "session/load" && e["params"]["sessionId"] == "sess-ask-close"
        }));
        let inbox_after = status_json(&w)["instances"][0]["inbox"]
            .as_array()
            .unwrap()
            .clone();
        assert!(
            inbox_after
                .iter()
                .any(|item| item["question"] == json!("Follow-up question?"))
        );

        w.telar()
            .args([
                "withdraw",
                "c-000001",
                "--reason",
                "superseded",
                "--as",
                "owner",
            ])
            .assert()
            .code(0);
        w.host_once();

        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|s| s["seat_id"] == json!("s-000001"))
        );
        assert!(status_json(&w)["instances"][0].get("inbox").is_none());
        w.telar().arg("replay").assert().code(0);
    }

    fn install_ignore_asked_runtime(w: &World, cfg_json: &str) {
        let inst = concat!(
            "import { answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
            "import { acpRuntime } from \"telar/std\";\n",
            "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
            "const ops = defineClass(\"ops\", { authorized: [reviewer] });\n",
            "const empty = contract(\"empty\", {});\n",
            "const review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
            "const ignoreAsked = defineRuntime({ id: \"acme/runtime/ignore-asked/1\", modes: [\"turn\"], cfg: acpRuntime.cfg, start: (input, powers) => acpRuntime.start(input, powers), outcome: (input) => acpRuntime.outcome({ ...input, asked: undefined }) });\n",
            "export const acme = defineInstallation({ name: \"acme\", runtimes: [ignoreAsked], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\n",
            "export const { declare, call } = acme;\n",
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Review PR\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profile: {{ runtime: \"acme/runtime/ignore-asked/1\", account: \"acct-rev\", cfg: {cfg_json} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn setup_ignore_asked_world(w: &World, log_path: &Path, counter_path: &Path) {
        let (exe, cfg_path) = write_fake_acp(
            w,
            &json!({
                "log": log_path.display().to_string(),
                "counterFile": counter_path.display().to_string(),
                "telarBin": telar_bin_str(),
                "turns": [{ "sessionId": "sess-custom-1", "currentModelId": "model-a", "askQuestion": "Which environment?", "waitForCancel": true, "usage": { "inputTokens": 500, "outputTokens": 200 } }]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "pricing": { "model-a": { "input": 2, "output": 10 } } });
        install_ignore_asked_runtime(w, &cfg.to_string());
        w.telar().arg("check").assert().code(0);
    }

    #[test]
    fn acp_ask_is_authoritative_when_runtime_ignores_asked_field() {
        let w = World::new("acp-ask-ignore-field");
        let (log_path, counter_path) = (w.dir.join("acp.jsonl"), w.dir.join("turn.count"));
        setup_ignore_asked_world(&w, &log_path, &counter_path);
        let stderr = w.host_once_stderr();
        assert!(!stderr.contains("ACP stopReason: cancelled"), "{stderr}");

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1, "works={works:?}");
        assert_eq!(works[0]["outcome"], json!("asked"));
        assert_eq!(works[0]["session"], json!("sess-custom-1"));
        assert_eq!(
            works[0]["profile"],
            json!("acme/runtime/ignore-asked/1@acct-rev")
        );
        let r = &works[0]["evidence"]["readings"];
        assert_eq!(r["tokens.input"], json!(500));
        assert_eq!(r["tokens.output"], json!(200));
        assert!((r["usd"].as_f64().unwrap() - 0.003).abs() < 1e-9);
        assert!(read_acp_log(&log_path).iter().any(|e| {
            e["method"] == "session/cancel" && e["params"]["sessionId"] == "sess-custom-1"
        }));

        let st = status_json(&w);
        let inbox = st["instances"][0]["inbox"].as_array().unwrap();
        assert_eq!(inbox.len(), 1, "inbox={inbox:?}");
        assert_eq!(inbox[0]["question"], json!("Which environment?"));
        assert_eq!(inbox[0]["seat"], json!("s-000001"));
        assert_eq!(inbox[0]["role"], json!("reviewer"));
        w.host_once();
        assert_eq!(fs::read_to_string(&counter_path).unwrap().trim(), "1");
        assert_eq!(
            status_json(&w)["instances"][0]["inbox"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        w.telar().arg("replay").assert().code(0);
    }

    fn write_named_fake_acp(w: &World, name: &str, script_cfg: &Value) -> (String, String) {
        let exe = w.bin.join("fake-acp");
        if !exe.exists() {
            write_exec(&exe, FAKE_ACP_PY);
        }
        let cfg_path = w.dir.join(format!("fake-acp-{name}.json"));
        fs::write(&cfg_path, serde_json::to_string_pretty(script_cfg).unwrap()).unwrap();
        (exe.display().to_string(), cfg_path.display().to_string())
    }

    fn install_acp_reviewer_profiles(w: &World, steps_kind: Steps, profiles_json: &str) {
        let steps = match steps_kind {
            Steps::Two => {
                r#"states: ["open", "mid", "done"], start: "open", final: ["done"], steps: [step("step1", { from: "open", to: "mid", needs: [answer(reviewer, empty)] }), step("step2", { from: "mid", to: "done", needs: [answer(reviewer, empty)] })]"#
            }
            Steps::One => {
                r#"states: ["open", "done"], start: "open", final: ["done"], steps: [step("finish", { from: "open", to: "done", needs: [answer(reviewer, empty)] })]"#
            }
        };
        let inst = format!(
            "import {{ answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t }} from \"telar/spec\";\nimport {{ acpRuntime }} from \"telar/std\";\nconst reviewer = role(\"reviewer\", {{ view: \"all\" }});\nconst ops = defineClass(\"ops\", {{ authorized: [reviewer] }});\nconst empty = contract(\"empty\", {{}});\nconst review = protocol(\"review\", {{ data: fields({{ title: t.string({{ nonEmpty: true }}) }}), {steps} }});\nexport const acme = defineInstallation({{ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({{ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: {{ seating: {{}}, caps: {{}}, bindings: {{ reviewer: {{ by: \"case\" }} }} }} }}) }});\nexport const {{ declare, call }} = acme;\n"
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Review PR\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profiles: {profiles_json} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn two_profile_json(
        (exe1, cfg1): (&str, &str),
        (exe2, cfg2): (&str, &str),
        pricing: &Value,
    ) -> Value {
        json!([
            {
                "runtime": "telar.std/runtime/acp/1",
                "account": "acct-1",
                "cfg": { "executable": exe1, "args": [cfg1], "pricing": pricing }
            },
            {
                "runtime": "telar.std/runtime/acp/1",
                "account": "acct-2",
                "cfg": { "executable": exe2, "args": [cfg2], "pricing": pricing }
            }
        ])
    }

    fn assert_pid_gone(pid_path: &Path) {
        let pid: u32 = fs::read_to_string(pid_path)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(is_pgid_gone(pid), "agent pgid {pid} still alive");
    }

    fn prompt_count(log_path: &Path) -> usize {
        read_acp_log(log_path)
            .iter()
            .filter(|e| e["method"] == "session/prompt")
            .count()
    }

    fn read_next_retry_at_ms(w: &World, seat: &str) -> i64 {
        let p = w.xdg[2].join("telar/acme/runner-errors.json");
        let map: BTreeMap<String, Value> =
            serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap();
        serde_json::from_value(map[seat]["nextRetryAtMs"].clone()).unwrap()
    }

    fn setup_two_profiles(w: &World, steps: Steps, cfg1: &Value, cfg2: &Value, pricing: &Value) {
        let p1 = write_named_fake_acp(w, "p1", cfg1);
        let p2 = write_named_fake_acp(w, "p2", cfg2);
        let profiles = two_profile_json((&p1.0, &p1.1), (&p2.0, &p2.1), pricing);
        install_acp_reviewer_profiles(w, steps, &profiles.to_string());
    }

    #[test]
    fn acp_limited_first_profile_fails_over_to_second_profile() {
        let w = World::new("acp-failover-answer");
        let (log1, log2) = (w.dir.join("acp-1.jsonl"), w.dir.join("acp-2.jsonl"));
        let (pid1, pid2) = (w.dir.join("p1.pid"), w.dir.join("p2.pid"));
        let c1 = json!({
            "log": log1.display().to_string(),
            "pidFile": pid1.display().to_string(),
            "turns": [{ "sessionId": "sess-acct-1", "stopReason": "rate_limited", "retryAfter": "2099-01-01T00:00:00Z", "reason": "quota window exhausted" }]
        });
        let c2 = json!({
            "log": log2.display().to_string(),
            "pidFile": pid2.display().to_string(),
            "telarBin": telar_bin_str(),
            "answerFile": w.dir.join("ans.json").display().to_string(),
            "turns": [{ "sessionId": "sess-acct-2", "currentModelId": "model-a", "promptChunks": ["approved on acct-2"], "answerCase": "c-000001", "usage": { "inputTokens": 1000, "outputTokens": 200 } }]
        });
        setup_two_profiles(
            &w,
            Steps::One,
            &c1,
            &c2,
            &json!({ "model-a": { "input": 2, "output": 10 } }),
        );
        w.telar().arg("check").assert().code(0);
        w.host_once();

        assert!(
            w.payloads("case-closed")
                .iter()
                .any(|c| c["state"] == json!("done")),
            "expected case c-000001 to close as done"
        );
        assert_eq!(prompt_count(&log1), 1);
        assert_eq!(prompt_count(&log2), 1);
        assert_pid_gone(&pid1);
        assert_pid_gone(&pid2);
    }

    fn assert_work_meta(work: &Value, outcome: &str, profile: &str, session: &str) {
        assert_eq!(work["outcome"], json!(outcome));
        assert_eq!(work["profile"], json!(profile));
        assert_eq!(work["session"], json!(session));
    }

    #[test]
    fn acp_failover_records_limited_turn_then_second_profile_session_usage_and_cost() {
        let w = World::new("acp-failover-trail");
        let (log1, log2) = (w.dir.join("acp-1.jsonl"), w.dir.join("acp-2.jsonl"));
        let c1 = json!({ "log": log1.display().to_string(), "turns": [{ "sessionId": "sess-lim-1", "stopReason": "rate_limited", "retryAfter": "2099-01-01T00:00:00Z" }] });
        let c2 = json!({ "log": log2.display().to_string(), "telarBin": telar_bin_str(), "answerFile": w.dir.join("ans.json").display().to_string(), "turns": [{ "sessionId": "sess-ok-2", "currentModelId": "model-a", "promptChunks": ["done on p2"], "answerCase": "c-000001", "usage": { "inputTokens": 2000, "outputTokens": 500, "cachedReadTokens": 1000 } }] });
        let pricing = json!({ "model-a": { "input": 2, "output": 10, "cacheRead": 0.5 } });
        setup_two_profiles(&w, Steps::One, &c1, &c2, &pricing);
        w.host_once();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2, "works={works:?}");
        assert_work_meta(
            &works[0],
            "limited",
            "telar.std/runtime/acp/1@acct-1",
            "sess-lim-1",
        );
        assert_work_meta(
            &works[1],
            "done",
            "telar.std/runtime/acp/1@acct-2",
            "sess-ok-2",
        );
        assert_eq!(works[1]["evidence"]["readingsScope"], json!("turn"));
        let r = &works[1]["evidence"]["readings"];
        assert_eq!(r["tokens.input"], json!(2000));
        assert_eq!(r["tokens.output"], json!(500));
        assert_eq!(r["tokens.cacheRead"], json!(1000));
        assert!((r["usd"].as_f64().unwrap() - 0.0095).abs() < 1e-9);
        let out = w
            .telar()
            .args(["case", "c-000001", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["cost"]["turns"], json!(2));
        assert_eq!(doc["cost"]["unknownTurns"], json!(1));
        assert!((doc["cost"]["usd"].as_f64().unwrap() - 0.0095).abs() < 1e-9);
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn acp_failover_never_loads_another_profiles_session() {
        let w = World::new("acp-failover-session-isolation");
        let (log1, log2) = (w.dir.join("acp-1.jsonl"), w.dir.join("acp-2.jsonl"));
        let c1 = json!({
            "log": log1.display().to_string(),
            "counterFile": w.dir.join("c1.txt").display().to_string(),
            "turns": [{ "sessionId": "sess-first-only", "stopReason": "rate_limited", "retryAfter": "2099-01-01T00:00:00Z" }]
        });
        let c2 = json!({
            "log": log2.display().to_string(),
            "counterFile": w.dir.join("c2.txt").display().to_string(),
            "telarBin": telar_bin_str(),
            "answerFile": w.dir.join("ans.json").display().to_string(),
            "turns": [
                { "sessionId": "sess-second-only", "currentModelId": "model-a", "promptChunks": ["step1"], "answerCase": "c-000001", "usage": { "inputTokens": 100, "outputTokens": 50 } },
                { "currentModelId": "model-a", "promptChunks": ["step2"], "answerCase": "c-000001", "usage": { "inputTokens": 120, "outputTokens": 60 } }
            ]
        });
        setup_two_profiles(
            &w,
            Steps::Two,
            &c1,
            &c2,
            &json!({ "model-a": { "input": 1, "output": 2 } }),
        );
        w.host_once();
        w.host_once();

        let rpc2 = read_acp_log(&log2);
        let methods2: Vec<&str> = rpc2.iter().filter_map(|e| e["method"].as_str()).collect();
        assert_eq!(
            methods2,
            vec![
                "initialize",
                "session/new",
                "session/prompt",
                "initialize",
                "session/load",
                "session/prompt"
            ]
        );
        let loads2: Vec<&Value> = rpc2
            .iter()
            .filter(|e| e["method"] == "session/load")
            .collect();
        assert_eq!(loads2.len(), 1);
        assert_eq!(loads2[0]["params"]["sessionId"], json!("sess-second-only"));
        assert!(
            !read_acp_log(&log1)
                .iter()
                .any(|e| e["method"] == "session/load")
        );
    }

    #[test]
    fn acp_all_profiles_limited_stops_the_pass_and_backs_off() {
        let w = World::new("acp-all-limited");
        let (log1, log2) = (w.dir.join("acp-1.jsonl"), w.dir.join("acp-2.jsonl"));
        let c1 = json!({
            "log": log1.display().to_string(),
            "turns": [{ "sessionId": "sess-a1", "stopReason": "rate_limited", "retryAfter": "2099-01-01T00:00:00Z", "reason": "acct-1 limited" }]
        });
        let c2 = json!({
            "log": log2.display().to_string(),
            "turns": [{ "sessionId": "sess-a2", "stopReason": "rate_limited", "retryAfter": "2099-01-02T00:00:00Z", "reason": "acct-2 limited" }]
        });
        setup_two_profiles(
            &w,
            Steps::One,
            &c1,
            &c2,
            &json!({ "model-a": { "input": 1, "output": 2 } }),
        );
        let stderr = w.host_once_stderr();
        assert!(stderr.contains("acct-2 limited"), "stderr={stderr}");

        assert_eq!((prompt_count(&log1), prompt_count(&log2)), (1, 1));
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2);
        assert_eq!(
            (&works[0]["outcome"], &works[1]["outcome"]),
            (&json!("limited"), &json!("limited"))
        );
        let next_retry = read_next_retry_at_ms(&w, "s-000001");
        assert!(next_retry >= 4_070_908_800_000, "next_retry={next_retry}");

        w.host_once();
        assert_eq!(w.payloads("work-recorded").len(), 2);
        assert_eq!((prompt_count(&log1), prompt_count(&log2)), (1, 1));
    }

    fn expire_profile_cooldown(w: &World, seat: &str, profile_key: &str) {
        let st_path = w.xdg[2].join(format!("telar/acme/seats/{seat}.json"));
        let mut st: Value = serde_json::from_str(&fs::read_to_string(&st_path).unwrap()).unwrap();
        st["profileRetryAfterMs"][profile_key] = json!(1);
        fs::write(&st_path, serde_json::to_string_pretty(&st).unwrap()).unwrap();
        clear_retry_backoff(w, seat);
    }

    #[test]
    fn acp_limited_profile_retry_after_expires_and_recovers() {
        let w = World::new("acp-retry-after-recover");
        let (log1, log2) = (w.dir.join("acp-1.jsonl"), w.dir.join("acp-2.jsonl"));
        let c1 = json!({
            "log": log1.display().to_string(),
            "counterFile": w.dir.join("c1.txt").display().to_string(),
            "telarBin": telar_bin_str(),
            "answerFile": w.dir.join("ans.json").display().to_string(),
            "turns": [
                { "sessionId": "sess-rec-1", "stopReason": "rate_limited", "retryAfter": "2099-01-01T00:00:00Z" },
                { "currentModelId": "model-a", "promptChunks": ["recovered p1"], "answerCase": "c-000001", "usage": { "inputTokens": 300, "outputTokens": 100 } }
            ]
        });
        let c2 = json!({
            "log": log2.display().to_string(),
            "counterFile": w.dir.join("c2.txt").display().to_string(),
            "telarBin": telar_bin_str(),
            "answerFile": w.dir.join("ans.json").display().to_string(),
            "turns": [
                { "sessionId": "sess-rec-2", "currentModelId": "model-a", "promptChunks": ["step1 p2"], "answerCase": "c-000001", "usage": { "inputTokens": 200, "outputTokens": 50 } },
                { "stopReason": "rate_limited", "retryAfter": "2099-01-02T00:00:00Z" }
            ]
        });
        setup_two_profiles(
            &w,
            Steps::Two,
            &c1,
            &c2,
            &json!({ "model-a": { "input": 1, "output": 2 } }),
        );
        w.host_once();
        drop(w.host_once_stderr());
        assert_eq!(prompt_count(&log1), 1);

        expire_profile_cooldown(&w, "s-000001", "telar.std/runtime/acp/1@acct-1");
        w.host_once();

        let rpc1 = read_acp_log(&log1);
        assert_eq!(prompt_count(&log1), 2);
        let load1 = rpc1.iter().find(|e| e["method"] == "session/load").unwrap();
        assert_eq!(load1["params"]["sessionId"], json!("sess-rec-1"));
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 4);
        assert_work_meta(
            &works[3],
            "done",
            "telar.std/runtime/acp/1@acct-1",
            "sess-rec-1",
        );
    }

    #[test]
    fn check_rejects_invalid_second_profile() {
        let w = World::new("acp-check-bad-second");
        let profiles = json!([
            { "runtime": "telar.std/runtime/acp/1", "account": "acct-1", "cfg": { "executable": "ok-bin" } },
            { "runtime": "telar.std/runtime/acp/1", "account": "acct-2", "cfg": { "executable": "" } }
        ]);
        install_acp_reviewer_profiles(&w, Steps::One, &profiles.to_string());
        let out = w.telar().args(["check", "--json"]).output().unwrap();
        assert!(!out.status.success());
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["error"]["code"], json!("INVALID_SEATING"));
        let msg = doc["error"]["message"].as_str().unwrap();
        assert!(msg.contains("profiles[1].cfg"), "msg={msg}");

        let bad_rt = json!([
            { "runtime": "telar.std/runtime/acp/1", "account": "acct-1", "cfg": { "executable": "ok-bin" } },
            { "runtime": "acme/runtime/missing/1", "account": "acct-2", "cfg": {} }
        ]);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Bad RT\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profiles: {bad_rt} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        let out2 = w.telar().args(["check", "--json"]).output().unwrap();
        assert!(!out2.status.success());
        let doc2: Value = serde_json::from_slice(&out2.stdout).unwrap();
        assert_eq!(doc2["error"]["code"], json!("UNKNOWN_RUNTIME"));
        let msg2 = doc2["error"]["message"].as_str().unwrap();
        assert!(msg2.contains("profiles[1].runtime"), "msg2={msg2}");
    }

    #[test]
    fn check_refuses_unknown_surface_and_invalid_surface_cfg() {
        let w = World::new("surface-check");
        install_acp_reviewer(&w, Steps::One, r#"{ "executable": "/bin/true" }"#);
        w.telar().arg("check").assert().code(0);
        for (surfaces, code) in [
            (r#"{ "acme/surface/unknown/1": {} }"#, "UNKNOWN_SURFACE"),
            (
                r#"{ "telar.std/surface/terminal/1": { bad: true } }"#,
                "INVALID_SURFACE",
            ),
            ("null", "INVALID_SURFACE"),
            (
                r#"{ "telar.std/surface/terminal/1": null }"#,
                "INVALID_SURFACE",
            ),
        ] {
            let config = format!(
                "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", surfaces: {surfaces}, seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {{ executable: \"/bin/true\" }} }} }} }} }} }} as never);\n"
            );
            fs::write(w.dir.join("telar.config.ts"), config).unwrap();
            let out = w.telar().args(["check", "--json"]).output().unwrap();
            assert!(!out.status.success());
            let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(doc["error"]["code"], json!(code), "{doc}");
        }
    }

    #[test]
    fn check_rejects_duplicate_profile_identity() {
        let w = World::new("acp-check-dup-profile");
        let dup = json!([
            { "runtime": "telar.std/runtime/acp/1", "account": "acct-1", "cfg": { "executable": "bin-a", "args": ["--one"] } },
            { "runtime": "telar.std/runtime/acp/1", "account": "acct-1", "cfg": { "executable": "bin-b", "args": ["--two"] } }
        ]);
        install_acp_reviewer_profiles(&w, Steps::One, &dup.to_string());
        let out = w.telar().args(["check", "--json"]).output().unwrap();
        assert!(!out.status.success());
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["error"]["code"], json!("INVALID_SEATING"));
        let msg = doc["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains("seating.roles.reviewer.profiles[1]"),
            "msg={msg}"
        );
        assert!(msg.contains("duplicate profile"), "msg={msg}");
    }

    #[test]
    fn acp_structured_429_rpc_error_fails_over_to_second_profile() {
        let w = World::new("acp-structured-429-failover");
        let (log1, log2) = (w.dir.join("acp-1.jsonl"), w.dir.join("acp-2.jsonl"));
        let c1 = json!({
            "log": log1.display().to_string(),
            "turns": [{ "sessionId": "sess-429-1", "failCode": 429, "failReason": "Request failed", "failData": { "retryAfter": "2099-01-01T00:00:00Z" } }]
        });
        let c2 = json!({
            "log": log2.display().to_string(),
            "telarBin": telar_bin_str(),
            "answerFile": w.dir.join("ans.json").display().to_string(),
            "turns": [{ "sessionId": "sess-429-2", "currentModelId": "model-a", "promptChunks": ["step1 ok on acct-2"], "answerCase": "c-000001", "usage": { "inputTokens": 600, "outputTokens": 150 } }]
        });
        setup_two_profiles(
            &w,
            Steps::Two,
            &c1,
            &c2,
            &json!({ "model-a": { "input": 2, "output": 10 } }),
        );
        w.telar().arg("check").assert().code(0);
        w.host_once();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2, "works={works:?}");
        assert_work_meta(
            &works[0],
            "limited",
            "telar.std/runtime/acp/1@acct-1",
            "sess-429-1",
        );
        assert_work_meta(
            &works[1],
            "done",
            "telar.std/runtime/acp/1@acct-2",
            "sess-429-2",
        );
        assert_eq!((prompt_count(&log1), prompt_count(&log2)), (1, 1));
        let st = read_seat_state_json(&w, "s-000001");
        assert_eq!(
            st["profileRetryAfterMs"]["telar.std/runtime/acp/1@acct-1"],
            json!(4_070_908_800_000_i64)
        );
        w.telar().arg("replay").assert().code(0);
    }

    fn first_prompt_text(log_path: &Path) -> String {
        read_acp_log(log_path)
            .into_iter()
            .find(|e| e["method"] == "session/prompt")
            .unwrap()["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn acp_limited_turn_paying_debt_does_not_reprompt_fallback_on_next_idle_pass() {
        let w = World::new("acp-failover-fresh-digest");
        let (log1, log2) = (w.dir.join("acp-1.jsonl"), w.dir.join("acp-2.jsonl"));
        let c1 = json!({
            "log": log1.display().to_string(),
            "telarBin": telar_bin_str(),
            "answerFile": w.dir.join("ans.json").display().to_string(),
            "turns": [{ "sessionId": "sess-step1-lim", "answerCase": "c-000001", "stopReason": "rate_limited", "retryAfter": "2099-01-01T00:00:00Z" }]
        });
        let c2 = json!({
            "log": log2.display().to_string(),
            "turns": [{ "sessionId": "sess-step2-idle", "currentModelId": "model-a", "promptChunks": ["did not answer step2"], "usage": { "inputTokens": 400, "outputTokens": 100 } }]
        });
        setup_two_profiles(
            &w,
            Steps::Two,
            &c1,
            &c2,
            &json!({ "model-a": { "input": 2, "output": 10 } }),
        );
        w.host_once();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2, "works={works:?}");
        assert_work_meta(
            &works[0],
            "limited",
            "telar.std/runtime/acp/1@acct-1",
            "sess-step1-lim",
        );
        assert_work_meta(
            &works[1],
            "done",
            "telar.std/runtime/acp/1@acct-2",
            "sess-step2-idle",
        );
        assert_eq!((prompt_count(&log1), prompt_count(&log2)), (1, 1));

        w.host_once();

        assert_eq!((prompt_count(&log1), prompt_count(&log2)), (1, 1));
        assert_eq!(w.payloads("work-recorded").len(), 2);
        let turn_path = w.xdg[2].join("telar/acme/turns/s-000001.json");
        let turn: Value = serde_json::from_str(&fs::read_to_string(turn_path).unwrap()).unwrap();
        assert_eq!(turn["phase"], json!("stuck"));
        let short: String = turn["digest"].as_str().unwrap().chars().take(12).collect();
        assert!(first_prompt_text(&log2).contains(&short));
        assert!(!first_prompt_text(&log1).contains(&short));
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn single_profile_and_legacy_runner_seating_unchanged() {
        let w = World::new("acp-single-and-legacy");
        let log_path = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{
                    "sessionId": "sess-single-1",
                    "currentModelId": "model-a",
                    "promptChunks": ["single-ok"],
                    "answerCase": "c-000002",
                    "usage": { "inputTokens": 400, "outputTokens": 100 }
                }]
            }),
        );
        fs::write(w.dir.join("installation.ts"), LEGACY_AND_ACP_INST).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg = json!({ "executable": exe, "args": [cfg_path], "pricing": { "model-a": { "input": 2, "output": 10 } } });
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Legacy\" }} }}, {{ kind: \"open\", protocol: \"review\", data: {{ title: \"Single ACP\" }} }}], seating: {{ roles: {{ worker: {{ runner: \"acme/runner/fake/1\" }}, reviewer: {{ mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-single\", cfg: {cfg} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        w.telar().arg("check").assert().code(0);
        w.host_once();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2, "works={works:?}");
        assert!(works.iter().any(|wk| {
            wk["session"] == json!("sess-single-1")
                && wk["outcome"] == json!("done")
                && wk["profile"] == json!("telar.std/runtime/acp/1@acct-single")
        }));
        assert!(
            works
                .iter()
                .any(|wk| wk["work_id"].as_str().is_some_and(|s| s.starts_with("lw-")))
        );
        w.telar().arg("replay").assert().code(0);
    }

    const MIXED_VERIFIER_TMPL: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRunner, fields, installation, protocol, role, RunnerError, step, t, type StandardSchema } from \"telar/spec\";\n",
        "import { acpRuntime } from \"telar/std\";\n",
        "const worker = role(\"worker\", { view: \"all\" });\n",
        "const verifier = role(\"verifier\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [worker, verifier] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const work = protocol(\"work\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(worker, empty)] })] });\n",
        "const verify = protocol(\"verify\", { data: fields({ title: t.string({ nonEmpty: true }) }), __V_STEPS__ });\n",
        "const optSchema: StandardSchema<{ readonly tag: string }> = { \"~standard\": { version: 1, vendor: \"acme\", validate(raw) { if (typeof raw !== \"object\" || raw === null || Array.isArray(raw)) return { issues: [{ path: [], message: \"object\" }] }; const rec = raw as Record<string, unknown>; const unk = Object.keys(rec).find((k) => k !== \"tag\"); if (unk) return { issues: [{ path: [unk], message: \"unknown\" }] }; if (typeof rec[\"tag\"] !== \"string\" || !rec[\"tag\"]) return { issues: [{ path: [\"tag\"], message: \"tag required\" }] }; return { value: { tag: rec[\"tag\"] } }; } } };\n",
        "const legacy = defineRunner({\n",
        "  id: \"acme/runner/fake/1\",\n",
        "  options: optSchema,\n",
        "  wake({ seat, options }, powers) { const prev = powers.files.read(\"logs\", \"legacy.jsonl\") ?? \"\"; powers.files.write(\"logs\", \"legacy.jsonl\", prev + JSON.stringify({ op: \"wake\", runner: \"fake\", seat: seat.seat, role: seat.role, tag: options.tag }) + \"\\n\"); return { ref: `legacy-${seat.seat}`, state: \"idle\", holder: { runner: \"fake\" }, work: [{ id: `lw-${seat.seat}`, startedAt: \"2026-12-12T00:00:00.000Z\", endedAt: \"2026-12-12T00:00:01.000Z\", evidence: { readingsScope: \"turn\", readings: { usd: 0.1 } } }] }; },\n",
        "  poll: ({ ref }) => ({ ref, state: \"idle\" }),\n",
        "  end({ seat, ref, options }, powers) { if (powers.files.read(\"logs\", \"fail-end.flag\")) throw new RunnerError(\"END_FAILED\", \"legacy teardown unavailable\"); const prev = powers.files.read(\"logs\", \"legacy.jsonl\") ?? \"\"; powers.files.write(\"logs\", \"legacy.jsonl\", prev + JSON.stringify({ op: \"end\", runner: \"fake\", seat: seat.seat, role: seat.role, ref, tag: options.tag }) + \"\\n\"); },\n",
        "});\n",
        "const legacyAlt = defineRunner({\n",
        "  id: \"acme/runner/alt/1\",\n",
        "  options: optSchema,\n",
        "  wake({ seat, options }, powers) { const prev = powers.files.read(\"logs\", \"legacy.jsonl\") ?? \"\"; powers.files.write(\"logs\", \"legacy.jsonl\", prev + JSON.stringify({ op: \"wake\", runner: \"alt\", seat: seat.seat, role: seat.role, tag: options.tag }) + \"\\n\"); return { ref: `legacy-${seat.seat}`, state: \"idle\", holder: { runner: \"claude-code\", runtime: \"claude-code\" }, work: [{ id: `la-${seat.seat}`, startedAt: \"2026-12-12T00:00:00.000Z\", endedAt: \"2026-12-12T00:00:01.000Z\", evidence: { readingsScope: \"turn\", readings: { usd: 0.1 } } }] }; },\n",
        "  poll: ({ ref }) => ({ ref, state: \"idle\" }),\n",
        "  end({ seat, ref, options }, powers) { const prev = powers.files.read(\"logs\", \"legacy.jsonl\") ?? \"\"; powers.files.write(\"logs\", \"legacy.jsonl\", prev + JSON.stringify({ op: \"end\", runner: \"alt\", seat: seat.seat, role: seat.role, ref, tag: options.tag }) + \"\\n\"); },\n",
        "});\n",
        "export const acme = defineInstallation({ name: \"acme\", capabilities: [\"files\"], runners: [legacy, legacyAlt], runtimes: [acpRuntime], spec: () => installation({ name: \"acme\", roles: [worker, verifier], classes: [ops], protocols: [work, verify], root: work, roster: { seating: {}, caps: {}, bindings: { worker: { by: \"case\" }, verifier: __V_BIND__ }, grants: { acme: { roots: [{ root: \"logs\" }], files: [{ root: \"logs\", mode: \"read-write\" }] } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn write_mixed_installation(w: &World, binding: &str, steps: Steps) {
        let v_steps = match steps {
            Steps::One => {
                r#"states: ["open", "done"], start: "open", final: ["done"], steps: [step("prove", { from: "open", to: "done", needs: [answer(verifier, empty)] })]"#
            }
            Steps::Two => {
                r#"states: ["open", "checked", "done"], start: "open", final: ["done"], steps: [step("step1", { from: "open", to: "checked", needs: [answer(verifier, empty)] }), step("step2", { from: "checked", to: "done", needs: [answer(verifier, empty)] })]"#
            }
        };
        let inst = MIXED_VERIFIER_TMPL
            .replace("__V_STEPS__", v_steps)
            .replace("__V_BIND__", binding);
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
    }

    fn write_mixed_config(w: &World, seating_json: &str) {
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"work\", data: {{ title: \"Sibling legacy work\" }} }}, {{ kind: \"open\", protocol: \"verify\", data: {{ title: \"Verify binary\" }} }}], seating: {seating_json} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn init_mixed_verifier(w: &World, binding: &str, steps: Steps, seating: &Value) {
        write_mixed_installation(w, binding, steps);
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        write_mixed_config(w, &seating.to_string());
    }

    fn mixed_seating_with_profiles(tag: &str, profiles: &Value) -> Value {
        json!({
            "runner": "acme/runner/fake/1",
            "options": { "tag": tag },
            "roles": { "verifier": { "mode": "turn", "profiles": profiles } }
        })
    }

    fn read_legacy_log(w: &World) -> Vec<Value> {
        let p = w.xdg[2].join("telar/acme/roots/logs/legacy.jsonl");
        read_acp_log(&p)
    }

    fn assert_case_cost_known(w: &World, case_id: &str, turns: u64, expected_usd: f64) {
        let out = w
            .telar()
            .args(["case", case_id, "--json"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["cost"]["known"], json!(true), "cost={}", doc["cost"]);
        assert_eq!(doc["cost"]["turns"], json!(turns), "cost={}", doc["cost"]);
        assert_eq!(doc["cost"]["unknownTurns"], json!(0));
        let usd = doc["cost"]["usd"].as_f64().unwrap();
        assert!((usd - expected_usd).abs() < 1e-9, "case_usd={usd}");
    }

    fn assert_legacy_seat_ended(w: &World, seat: &str, tag: &str) {
        let expected_ref = format!("legacy-{seat}");
        let legacy_log = read_legacy_log(w);
        assert!(
            legacy_log.iter().any(|e| {
                e["op"] == "end" && e["seat"] == seat && e["ref"] == expected_ref && e["tag"] == tag
            }),
            "legacy_log={legacy_log:?}"
        );
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|s| s["seat_id"] == json!(seat))
        );
    }

    #[test]
    fn mixed_seating_verifier_acp_failover_check_and_cost_alongside_legacy_runner() {
        let w = World::new("acp-mixed-verifier");
        let (log1, log2) = (w.dir.join("v-p1.jsonl"), w.dir.join("v-p2.jsonl"));
        let (pid1, pid2) = (w.dir.join("v-p1.pid"), w.dir.join("v-p2.pid"));
        write_exec(
            &w.bin.join("verify-probe"),
            "#!/bin/sh\nprintf 'probe-ok:%s\\n' \"$TELAR_SEAT\"\n",
        );
        let c1 = json!({
            "log": log1.display().to_string(), "pidFile": pid1.display().to_string(),
            "turns": [{ "sessionId": "sess-ver-p1", "currentModelId": "model-a", "stopReason": "rate_limited", "retryAfter": "2099-01-01T00:00:00Z", "usage": { "inputTokens": 500, "outputTokens": 100 } }]
        });
        let c2 = json!({
            "log": log2.display().to_string(), "pidFile": pid2.display().to_string(),
            "answerFile": w.dir.join("ans.json").display().to_string(),
            "turns": [{ "sessionId": "sess-ver-p2", "currentModelId": "model-a", "promptChunks": ["verified"], "runChecks": [["verify-probe"], ["telar", "show"], ["telar", "case", "c-000002", "--json"]], "answerCase": "c-000002", "usage": { "inputTokens": 1000, "outputTokens": 200 } }]
        });
        let (p1, p2) = (
            write_named_fake_acp(&w, "vp1", &c1),
            write_named_fake_acp(&w, "vp2", &c2),
        );
        let pricing = json!({ "model-a": { "input": 2, "output": 10 } });
        let seating = mixed_seating_with_profiles(
            "global-legacy",
            &json!([
                { "runtime": "telar.std/runtime/acp/1", "account": "acct-v1", "cfg": { "executable": p1.0, "args": [p1.1], "pricing": pricing } },
                { "runtime": "telar.std/runtime/acp/1", "account": "acct-v2", "cfg": { "executable": p2.0, "args": [p2.1], "env": { "PATH": "" }, "pricing": pricing } }
            ]),
        );
        init_mixed_verifier(&w, "{ by: \"case\" }", Steps::One, &seating);
        w.telar().arg("check").assert().code(0);
        w.host_once();
        assert_verifier_mixed_results(&w, (&log2, &pid1, &pid2));
    }

    fn assert_verifier_mixed_results(w: &World, (log2, pid1, pid2): (&Path, &Path, &Path)) {
        let works = w.payloads("work-recorded");
        let v_works: Vec<&Value> = works
            .iter()
            .filter(|wk| wk["cases"] == json!(["c-000002"]))
            .collect();
        assert_eq!(v_works.len(), 2, "v_works={v_works:?}");
        assert_work_meta(
            v_works[0],
            "limited",
            "telar.std/runtime/acp/1@acct-v1",
            "sess-ver-p1",
        );
        assert_work_meta(
            v_works[1],
            "done",
            "telar.std/runtime/acp/1@acct-v2",
            "sess-ver-p2",
        );
        assert!((v_works[0]["evidence"]["readings"]["usd"].as_f64().unwrap() - 0.002).abs() < 1e-9);
        assert!((v_works[1]["evidence"]["readings"]["usd"].as_f64().unwrap() - 0.004).abs() < 1e-9);
        assert_case_cost_known(w, "c-000002", 2, 0.006);

        let rpc2 = read_acp_log(log2);
        assert!(rpc2.iter().any(|e| {
            e["checkCmd"] == json!(["verify-probe"])
                && e["stdout"] == json!("probe-ok:acme/s-000002")
        }));
        assert!(
            rpc2.iter()
                .any(|e| e["checkCmd"] == json!(["telar", "show"]))
        );
        assert!(
            rpc2.iter()
                .any(|e| e["env"]["TELAR_BIN"].as_str() == Some(telar_bin_str().as_str()))
        );
        let legacy_log = read_legacy_log(w);
        assert!(
            legacy_log.iter().any(|e| {
                e["op"] == "wake" && e["role"] == "worker" && e["tag"] == "global-legacy"
            }),
            "legacy_log={legacy_log:?}"
        );
        assert_pid_gone(pid1);
        assert_pid_gone(pid2);
        assert!(!seat_root_dir(w, "s-000002").exists());
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|s| s["seat_id"] == json!("s-000002"))
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn mixed_seating_verifier_acp_ask_records_cost_and_reaches_inbox() {
        let w = World::new("acp-mixed-verifier-ask");
        let (log_path, pid_path) = (w.dir.join("v-ask.jsonl"), w.dir.join("v-ask.pid"));
        let c1 = json!({
            "log": log_path.display().to_string(), "pidFile": pid_path.display().to_string(),
            "turns": [{ "sessionId": "sess-vask-1", "currentModelId": "model-a", "askQuestion": "Confirm verification fixture?", "waitForCancel": true, "usage": { "inputTokens": 500, "outputTokens": 200 } }]
        });
        let p1 = write_named_fake_acp(&w, "vask", &c1);
        let pricing = json!({ "model-a": { "input": 2, "output": 10 } });
        let seating = mixed_seating_with_profiles(
            "global-legacy",
            &json!([{ "runtime": "telar.std/runtime/acp/1", "account": "acct-vask", "cfg": { "executable": p1.0, "args": [p1.1], "pricing": pricing } }]),
        );
        init_mixed_verifier(&w, "{ by: \"case\" }", Steps::One, &seating);
        w.telar().arg("check").assert().code(0);
        w.host_once();

        let v_works: Vec<Value> = w
            .payloads("work-recorded")
            .into_iter()
            .filter(|wk| wk["cases"] == json!(["c-000002"]))
            .collect();
        assert_eq!(v_works.len(), 1, "v_works={v_works:?}");
        assert_work_meta(
            &v_works[0],
            "asked",
            "telar.std/runtime/acp/1@acct-vask",
            "sess-vask-1",
        );
        assert_case_cost_known(&w, "c-000002", 1, 0.003);
        let inbox = status_json(&w)["instances"][0]["inbox"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(
            (inbox.len(), &inbox[0]["role"], &inbox[0]["question"]),
            (
                1,
                &json!("verifier"),
                &json!("Confirm verification fixture?")
            )
        );
        assert_pid_gone(&pid_path);
        assert!(
            read_legacy_log(&w)
                .iter()
                .any(|e| e["op"] == "wake" && e["role"] == "worker")
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn migrating_role_from_legacy_runner_to_acp_settles_displaced_seat_and_binds_acp() {
        let w = World::new("acp-migrate-legacy-seat");
        let log_path = w.dir.join("migrated.jsonl");
        let fail_flag = w.xdg[2].join("telar/acme/roots/logs/fail-end.flag");
        init_mixed_verifier(
            &w,
            "{ by: \"case\" }",
            Steps::Two,
            &json!({ "runner": "acme/runner/fake/1", "options": { "tag": "v1" } }),
        );
        w.host_once();

        let p1 = write_named_fake_acp(
            &w,
            "mig",
            &json!({
                "log": log_path.display().to_string(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{ "sessionId": "sess-migrated-1", "currentModelId": "model-a", "promptChunks": ["step1-acp"], "answerCase": "c-000002", "usage": { "inputTokens": 500, "outputTokens": 100 } }]
            }),
        );
        let seating = mixed_seating_with_profiles(
            "v1",
            &json!([{ "runtime": "telar.std/runtime/acp/1", "account": "acct-mig", "cfg": { "executable": p1.0, "args": [p1.1], "pricing": { "model-a": { "input": 2, "output": 10 } } } }]),
        );
        write_mixed_config(&w, &seating.to_string());
        w.telar().arg("check").assert().code(0);

        fs::write(&fail_flag, "1").unwrap();
        let err_out = w.host_once_stderr();
        assert!(err_out.contains("legacy teardown unavailable"), "{err_out}");
        assert!(!log_path.exists());

        fs::remove_file(&fail_flag).unwrap();
        clear_retry_backoff(&w, "s-000002");
        w.host_once();
        assert_migrated_legacy_settlement(&w, &log_path);
    }

    fn assert_migrated_legacy_settlement(w: &World, log_path: &Path) {
        assert_legacy_seat_ended(w, "s-000002", "v1");
        let rpc = read_acp_log(log_path);
        assert!(
            rpc.iter()
                .any(|e| e["method"] == "session/new" && e["seat"] == "acme/s-000003"),
            "rpc={rpc:?}"
        );
        assert!(!rpc.iter().any(|e| e["method"] == "session/load"));
        let sr_path = w.xdg[1].join("telar/acme/seat-runners.json");
        let sr: Value = serde_json::from_str(&fs::read_to_string(sr_path).unwrap()).unwrap();
        assert_eq!(sr["s-000003"]["runner"], json!("telar.std/runtime/acp/1"));
        assert_eq!(sr["s-000003"]["options"]["account"], json!("acct-mig"));
        assert!(sr["s-000003"]["options"]["cfg"].is_object());
        assert!(sr.get("s-000002").is_none());
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn binding_change_displacement_with_runner_to_runtime_migration_admits_and_settles_legacy_seat()
    {
        let w = World::new("acp-displaced-binding-mig");
        let log_path = w.dir.join("displaced.jsonl");
        init_mixed_verifier(
            &w,
            "{ by: \"all\" }",
            Steps::One,
            &json!({ "runner": "acme/runner/fake/1", "options": { "tag": "v1" } }),
        );
        w.host_once();

        let p1 = write_named_fake_acp(
            &w,
            "disp",
            &json!({
                "log": log_path.display().to_string(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{ "sessionId": "sess-disp-1", "currentModelId": "model-a", "promptChunks": ["proved"], "answerCase": "c-000002", "usage": { "inputTokens": 1000, "outputTokens": 200 } }]
            }),
        );
        write_mixed_installation(&w, "{ by: \"case\" }", Steps::One);
        let seating = mixed_seating_with_profiles(
            "v1",
            &json!([{ "runtime": "telar.std/runtime/acp/1", "account": "acct-disp", "cfg": { "executable": p1.0, "args": [p1.1], "pricing": { "model-a": { "input": 2, "output": 10 } } } }]),
        );
        write_mixed_config(&w, &seating.to_string());
        w.telar().arg("update").assert().code(0);
        w.telar().arg("check").assert().code(0);
        w.host_once();

        assert_legacy_seat_ended(&w, "s-000002", "v1");
        assert!(
            read_acp_log(&log_path)
                .iter()
                .any(|e| e["method"] == "session/new" && e["seat"] == "acme/s-000003")
        );
        assert!(!seat_root_dir(&w, "s-000003").exists());
        w.telar().arg("replay").assert().code(0);
    }

    fn assert_missing_route_migration_refused(label: &str, initial_runner: &str) {
        let w = World::new(label);
        let log_path = w.dir.join("never-acp.jsonl");
        init_mixed_verifier(
            &w,
            "{ by: \"case\" }",
            Steps::Two,
            &json!({ "runner": initial_runner, "options": { "tag": "v1" } }),
        );
        w.host_once();
        fs::remove_file(w.xdg[1].join("telar/acme/seat-runners.json")).unwrap();

        let p1 = write_named_fake_acp(
            &w,
            "missing",
            &json!({
                "log": log_path.display().to_string(),
                "turns": [{ "sessionId": "sess-never", "currentModelId": "model-a", "usage": { "inputTokens": 100, "outputTokens": 50 } }]
            }),
        );
        let seating = json!({
            "runner": initial_runner,
            "options": { "tag": "v1" },
            "roles": {
                "verifier": {
                    "mode": "turn",
                    "profiles": [{ "runtime": "telar.std/runtime/acp/1", "account": "acct-missing", "cfg": { "executable": p1.0, "args": [p1.1], "pricing": { "model-a": { "input": 2, "output": 10 } } } }]
                }
            }
        });
        write_mixed_config(&w, &seating.to_string());

        let checked = w.telar().arg("check").assert().code(1);
        let check_out = String::from_utf8_lossy(&checked.get_output().stdout);
        assert!(check_out.contains("ADOPTION_REFUSED"), "{check_out}");

        let hosted = w.telar().args(["host", "--once"]).assert().code(1);
        let host_out = String::from_utf8_lossy(&hosted.get_output().stdout);
        assert!(host_out.contains("ADOPTION_REFUSED"), "{host_out}");

        assert!(!log_path.exists());
        assert!(
            !w.payloads("seat-closed")
                .iter()
                .any(|s| s["seat_id"] == json!("s-000002"))
        );
        assert_eq!(w.seat_trail_ref("s-000002"), json!("legacy-s-000002"));
    }

    #[test]
    fn migrating_live_legacy_seat_without_saved_route_refuses_and_skips_acp() {
        assert_missing_route_migration_refused("acp-mig-missing-route", "acme/runner/fake/1");
        assert_missing_route_migration_refused("acp-mig-missing-claude-like", "acme/runner/alt/1");
    }

    fn assert_missing_route_role_override_cleanup(
        label: &str,
        worker_role_cfg: &Value,
        expected_runner: &str,
        expected_tag: &str,
    ) {
        let w = World::new(label);
        let log_path = w.dir.join("v-ok.jsonl");
        let p1 = write_named_fake_acp(
            &w,
            "ok",
            &json!({ "log": log_path.display().to_string(), "turns": [{ "sessionId": "sess-v-ok", "currentModelId": "model-a", "usage": { "inputTokens": 100, "outputTokens": 50 } }] }),
        );
        let seating = json!({
            "runner": "acme/runner/fake/1",
            "options": { "tag": "global-legacy" },
            "roles": {
                "worker": worker_role_cfg,
                "verifier": {
                    "mode": "turn",
                    "profiles": [{ "runtime": "telar.std/runtime/acp/1", "account": "acct-v", "cfg": { "executable": p1.0, "args": [p1.1], "pricing": { "model-a": { "input": 2, "output": 10 } } } }]
                }
            }
        });
        init_mixed_verifier(&w, "{ by: \"case\" }", Steps::One, &seating);
        w.telar().arg("check").assert().code(0);
        w.host_once();

        fs::remove_file(w.xdg[1].join("telar/acme/seat-runners.json")).unwrap();
        let ans = w.dir.join("worker-ans.json");
        fs::write(&ans, "{}").unwrap();
        w.telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["answer", "c-000001", ans.to_str().unwrap()])
            .assert()
            .code(0);
        w.host_once();

        let legacy_log = read_legacy_log(&w);
        assert!(
            legacy_log.iter().any(|e| {
                e["op"] == "end"
                    && e["runner"] == expected_runner
                    && e["seat"] == "s-000001"
                    && e["ref"] == "legacy-s-000001"
                    && e["tag"] == expected_tag
            }),
            "legacy_log={legacy_log:?}"
        );
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|s| s["seat_id"] == json!("s-000001"))
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn missing_route_cleanup_preserves_unmigrated_role_runner_and_options_override() {
        assert_missing_route_role_override_cleanup(
            "acp-missing-route-role-runner",
            &json!({ "runner": "acme/runner/alt/1", "options": { "tag": "worker-alt" } }),
            "alt",
            "worker-alt",
        );
        assert_missing_route_role_override_cleanup(
            "acp-missing-route-role-opts",
            &json!({ "options": { "tag": "worker-opt" } }),
            "fake",
            "worker-opt",
        );
    }

    #[test]
    fn mixed_seating_verifier_acp_structured_429_usage_fails_over_with_complete_cost() {
        let w = World::new("acp-mixed-429-usage");
        let (log1, log2) = (w.dir.join("v429-1.jsonl"), w.dir.join("v429-2.jsonl"));
        let c1 = json!({
            "log": log1.display().to_string(),
            "turns": [{ "sessionId": "sess-429-u1", "currentModelId": "model-a", "failCode": 429, "failReason": "Too Many Requests", "failData": { "retryAfter": "2099-01-01T00:00:00Z", "usage": { "inputTokens": 500, "outputTokens": 100 } } }]
        });
        let c2 = json!({
            "log": log2.display().to_string(),
            "answerFile": w.dir.join("ans.json").display().to_string(),
            "turns": [{ "sessionId": "sess-429-u2", "currentModelId": "model-a", "promptChunks": ["verified-after-429"], "answerCase": "c-000002", "usage": { "inputTokens": 1000, "outputTokens": 200 } }]
        });
        let (p1, p2) = (
            write_named_fake_acp(&w, "v429p1", &c1),
            write_named_fake_acp(&w, "v429p2", &c2),
        );
        let pricing = json!({ "model-a": { "input": 2, "output": 10 } });
        let seating = mixed_seating_with_profiles(
            "global-legacy",
            &json!([
                { "runtime": "telar.std/runtime/acp/1", "account": "acct-429-1", "cfg": { "executable": p1.0, "args": [p1.1], "pricing": pricing } },
                { "runtime": "telar.std/runtime/acp/1", "account": "acct-429-2", "cfg": { "executable": p2.0, "args": [p2.1], "pricing": pricing } }
            ]),
        );
        init_mixed_verifier(&w, "{ by: \"case\" }", Steps::One, &seating);
        w.telar().arg("check").assert().code(0);
        w.host_once();

        let v_works: Vec<Value> = w
            .payloads("work-recorded")
            .into_iter()
            .filter(|wk| wk["cases"] == json!(["c-000002"]))
            .collect();
        assert_eq!(v_works.len(), 2, "v_works={v_works:?}");
        assert_work_meta(
            &v_works[0],
            "limited",
            "telar.std/runtime/acp/1@acct-429-1",
            "sess-429-u1",
        );
        let r = &v_works[0]["evidence"]["readings"];
        assert_eq!(
            (&r["tokens.input"], &r["tokens.output"]),
            (&json!(500), &json!(100))
        );
        assert!((r["usd"].as_f64().unwrap() - 0.002).abs() < 1e-9);
        assert_case_cost_known(&w, "c-000002", 2, 0.006);
        w.telar().arg("replay").assert().code(0);
    }

    fn world_watch_env(w: &World) -> WatchEnv {
        WatchEnv {
            cwd: w.dir.clone(),
            xdg_config: w.xdg[0].clone(),
            xdg_data: w.xdg[1].clone(),
            xdg_state: w.xdg[2].clone(),
            seat: None,
        }
    }

    fn world_xdg_env_json(w: &World) -> Value {
        json!({
            "XDG_CONFIG_HOME": w.xdg[0].display().to_string(),
            "XDG_DATA_HOME": w.xdg[1].display().to_string(),
            "XDG_STATE_HOME": w.xdg[2].display().to_string(),
        })
    }

    fn run_session_pass(
        session: &mut HostSession,
        clock: &mut ManualClock,
        at_ms: i64,
    ) -> (PassStats, String) {
        clock.set(TimestampMs::new(at_ms));
        let mut err = Vec::new();
        let stats = session.run_pass_with_clock(clock, &mut err).unwrap();
        (stats, String::from_utf8(err).unwrap())
    }

    fn read_turn_json(w: &World, seat: &str) -> Value {
        let p = w.xdg[2].join(format!("telar/acme/turns/{seat}.json"));
        serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
    }

    fn read_case_cost(w: &World, case_id: &str) -> Value {
        let out = w
            .telar()
            .args(["case", case_id, "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "case {case_id} failed");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["cost"].clone()
    }

    fn worker_answer_case(w: &World, case_id: &str) {
        let ans = w.dir.join("worker-ans.json");
        fs::write(&ans, "{}").unwrap();
        w.telar()
            .args(["answer", case_id, ans.to_str().unwrap()])
            .assert()
            .code(0);
    }

    fn send_worker_note(w: &World, case_id: &str, text: &str) {
        let msg = w.dir.join("worker-msg.json");
        fs::write(
            &msg,
            json!({ "to": "lead", "kind": "note", "payload": { "text": text } }).to_string(),
        )
        .unwrap();
        w.telar()
            .args(["send", case_id, msg.to_str().unwrap(), "--as", "worker"])
            .assert()
            .code(0);
    }

    fn install_persistent_lead(w: &World, binding_expr: &str, cfg_expr: &str, initial_cases: &str) {
        let inst = format!(
            concat!(
                "import {{ ack, answer, contract, defineClass, defineInstallation, fields, guide, installation, message, openChild, protocol, role, step, t }} from \"telar/spec\";\n",
                "import {{ acpRuntime }} from \"telar/std\";\n",
                "const lead = role(\"lead\", {{ view: \"all\" }});\n",
                "const worker = role(\"worker\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [lead, worker] }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "const note = message(\"note\", {{ payload: contract(\"note-p\", {{ text: t.string({{ nonEmpty: true }}) }}), template: (p) => guide`Note: ${{p.text}}`, ack: ack.none() }});\n",
                "const subwork = protocol(\"subwork\", {{\n",
                "  data: fields({{ title: t.string({{ nonEmpty: true }}), area: t.string({{ nonEmpty: true }}) }}),\n",
                "  states: [\"triage\", \"building\", \"review\", \"done\"], start: \"triage\", final: [\"done\"],\n",
                "  steps: [\n",
                "    step(\"go\", {{ from: \"triage\", to: \"building\", needs: [answer(lead, empty)] }}),\n",
                "    step(\"deliver\", {{ from: \"building\", to: \"review\", needs: [answer(worker, empty)] }}),\n",
                "    step(\"close\", {{ from: \"review\", to: \"done\", needs: [answer(lead, empty)] }}),\n",
                "  ],\n",
                "}});\n",
                "const work = protocol(\"work\", {{\n",
                "  data: fields({{ title: t.string({{ nonEmpty: true }}), area: t.string({{ nonEmpty: true }}) }}),\n",
                "  states: [\"triage\", \"building\", \"spawned\", \"review\", \"approved\", \"done\"], start: \"triage\", final: [\"done\"],\n",
                "  children: [subwork],\n",
                "  steps: [\n",
                "    step(\"go\", {{ from: \"triage\", to: \"building\", needs: [answer(lead, empty)] }}),\n",
                "    step(\"spawn\", {{ from: \"building\", to: \"spawned\", needs: [answer(worker, empty)], then: [openChild(subwork, {{ for: worker, data: {{ title: \"Case 2\", area: \"core\" }} }})] }}),\n",
                "    step(\"deliver\", {{ from: \"spawned\", to: \"review\", needs: [answer(worker, empty)] }}),\n",
                "    step(\"approve\", {{ from: \"review\", to: \"approved\", needs: [answer(lead, empty)] }}),\n",
                "    step(\"close\", {{ from: \"approved\", to: \"done\", needs: [answer(worker, empty)] }}),\n",
                "  ],\n",
                "}});\n",
                "export const acme = defineInstallation({{ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({{ name: \"acme\", roles: [lead, worker], classes: [ops], protocols: [work, subwork], messages: [note], root: work, roster: {{ seating: {{}}, caps: {{}}, bindings: {{ lead: {binding_expr} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            binding_expr = binding_expr,
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: {initial_cases}, seating: {{ roles: {{ worker: {{ manual: true }}, lead: {{ mode: \"turn\", profiles: [{cfg_expr}] }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        w.telar().arg("check").assert().code(0);
    }

    fn make_persistent_profile(
        w: &World,
        account: &str,
        turns: &Value,
    ) -> (PathBuf, PathBuf, String) {
        let (log_path, pid_path) = (w.dir.join("acp.jsonl"), w.dir.join("lead.pid"));
        let (exe, cfg_path) = write_fake_acp(
            w,
            &json!({
                "log": log_path.display().to_string(),
                "pidFile": pid_path.display().to_string(),
                "counterFile": w.dir.join("counter.txt").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("lead-ans.json").display().to_string(),
                "turns": turns,
            }),
        );
        let prof = json!({
            "runtime": "telar.std/runtime/acp/1",
            "account": account,
            "cfg": { "executable": exe, "args": [cfg_path], "env": world_xdg_env_json(w), "pricing": { "model-a": { "input": 2, "output": 10 } } }
        });
        (log_path, pid_path, prof.to_string())
    }

    fn assert_case_cost_eq(w: &World, case_id: &str, (turns, shared): (u64, u64), usd: f64) {
        let c = read_case_cost(w, case_id);
        assert_eq!(
            (&c["known"], &c["turns"], &c["sharedTurns"]),
            (&json!(true), &json!(turns), &json!(shared)),
            "{case_id}={c}"
        );
        assert!(
            (c["usd"].as_f64().unwrap() - usd).abs() < 1e-9,
            "{case_id}={c}"
        );
    }

    fn assert_persistent_lead_costs_and_rpc(w: &World, log_path: &Path) {
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 3, "works={works:?}");
        let expected_cases = [
            json!(["c-000001"]),
            json!(["c-000002"]),
            json!(["c-000001", "c-000002"]),
        ];
        for (wk, cases) in works.iter().zip(expected_cases) {
            assert_work_meta(
                wk,
                "done",
                "telar.std/runtime/acp/1@acct-lead-1",
                "sess-lead-1",
            );
            assert_eq!(wk["cases"], cases);
        }
        assert_case_cost_eq(w, "c-000001", (2, 1), 0.009);
        assert_case_cost_eq(w, "c-000002", (2, 1), 0.011);
        let rpc = read_acp_log(log_path);
        let methods: Vec<&str> = rpc.iter().filter_map(|e| e["method"].as_str()).collect();
        assert_eq!(
            methods,
            vec![
                "initialize",
                "session/new",
                "session/prompt",
                "initialize",
                "session/load",
                "session/prompt",
                "initialize",
                "session/load",
                "session/prompt",
            ]
        );
        assert!(
            rpc.iter()
                .any(|e| e["case"] == json!("c-000002") && e.get("readMessage").is_some())
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn acp_persistent_lead_reuses_session_across_sequential_unread_and_shared_turns() {
        let w = World::new("acp-persistent-lead");
        let turns = json!([
            { "sessionId": "sess-lead-1", "currentModelId": "model-a", "promptChunks": ["triage-1"], "answerCase": "c-000001", "usage": { "inputTokens": 1000, "outputTokens": 200 } },
            { "currentModelId": "model-a", "promptChunks": ["triage-2"], "readUnread": true, "answerCase": "c-000002", "usage": { "inputTokens": 1500, "outputTokens": 300 } },
            { "currentModelId": "model-a", "promptChunks": ["close-both"], "answerCases": ["c-000002", "c-000001"], "usage": { "inputTokens": 2500, "outputTokens": 500 } }
        ]);
        let (log_path, pid_path, prof) = make_persistent_profile(&w, "acct-lead-1", &turns);
        let init_cases =
            r#"[{ kind: "open", protocol: "work", data: { title: "Case 1", area: "core" } }]"#;
        install_persistent_lead(&w, r#"{ by: "all" }"#, &prof, init_cases);

        let mut session = HostSession::open(world_watch_env(&w)).unwrap().join_turns();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 1_000)
                .0
                .runner_spawns,
            1
        );
        assert_pid_gone(&pid_path);

        let (p2, _) = run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!((p2.facts_replayed, p2.runner_spawns), (0, 0));
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("clear"));
        let (p3, _) = run_session_pass(&mut session, &mut clock, 3_000);
        assert_eq!((p3.facts_replayed, p3.runner_spawns), (0, 0));

        worker_answer_case(&w, "c-000001");
        send_worker_note(&w, "c-000002", "context for case 2");
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 4_000)
                .0
                .runner_spawns,
            1
        );
        assert_pid_gone(&pid_path);
        let (p5, _) = run_session_pass(&mut session, &mut clock, 5_000);
        assert_eq!((p5.facts_replayed, p5.runner_spawns), (0, 0));
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("clear"));

        worker_answer_case(&w, "c-000001");
        worker_answer_case(&w, "c-000002");
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 6_000)
                .0
                .runner_spawns,
            1
        );
        assert_pid_gone(&pid_path);
        let (p7, _) = run_session_pass(&mut session, &mut clock, 7_000);
        assert_eq!((p7.facts_replayed, p7.runner_spawns), (0, 0));
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("clear"));
        session.close(&mut Vec::new()).unwrap();

        assert_persistent_lead_costs_and_rpc(&w, &log_path);
    }

    #[test]
    fn acp_turn_runs_off_the_pass_and_a_later_pass_collects_it() {
        let w = World::new("acp-turn-off-pass");
        let (log_path, hold) = (w.dir.join("acp.jsonl"), w.dir.join("hold.sock"));
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "pidFile": w.dir.join("agent.pid").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{ "sessionId": "sess-long", "holdSocket": hold.display().to_string(), "answerCase": "c-000001" }]
            }),
        );
        let env = world_xdg_env_json(&w);
        let cfg = json!({ "executable": exe, "args": [cfg_path], "env": env, "timeoutMs": 20_000 });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        let listener = UnixListener::bind(&hold).unwrap();
        let mut session = HostSession::open(world_watch_env(&w)).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 1_000)
                .0
                .runner_spawns,
            1
        );
        let (prompted, _) = listener.accept().unwrap();
        let st = read_seat_state_json(&w, "s-000001");
        assert!(st["activePgid"].is_number() && st.get("launchUnresolved").is_none());

        let (p2, _) = run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!(p2.runner_spawns, 0);
        assert_eq!(w.payloads("work-recorded").len(), 0);
        assert_eq!(read_seat_state_json(&w, "s-000001"), st);

        drop(prompted);
        let mut session = session.join_turns();
        run_session_pass(&mut session, &mut clock, 3_000);
        let closed = w.payloads("seat-closed");
        assert!(closed.iter().any(|c| c["seat_id"] == json!("s-000001")));
        let works = w.payloads("work-recorded");
        let got = (works[0]["outcome"].clone(), works[0]["session"].clone());
        assert_eq!(got, (json!("done"), json!("sess-long")));
        assert_eq!(prompt_count(&log_path), 1);
        assert_pid_gone(&w.dir.join("agent.pid"));
        session.close(&mut Vec::new()).unwrap();
    }

    #[test]
    fn a_reload_to_manual_mid_turn_still_collects_the_running_turn() {
        let w = World::new("acp-turn-reload-manual");
        let (log_path, hold) = (w.dir.join("acp.jsonl"), w.dir.join("hold.sock"));
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{ "sessionId": "sess-reload", "holdSocket": hold.display().to_string(), "answerCase": "c-000001" }]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "env": world_xdg_env_json(&w) });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        let listener = UnixListener::bind(&hold).unwrap();
        let mut session = HostSession::open(world_watch_env(&w)).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        run_session_pass(&mut session, &mut clock, 1_000);
        let (prompted, _) = listener.accept().unwrap();
        let manual = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", initialCases: [{ kind: \"open\", protocol: \"review\", data: { title: \"Review PR\" } }], seating: { roles: { reviewer: { manual: true } } } } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), manual).unwrap();

        let (p2, _) = run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!(p2.runner_spawns, 0);
        assert_eq!(w.payloads("work-recorded").len(), 0);

        drop(prompted);
        let mut session = session.join_turns();
        run_session_pass(&mut session, &mut clock, 3_000);
        let works = w.payloads("work-recorded");
        let got = (works[0]["outcome"].clone(), works[0]["session"].clone());
        assert_eq!(got, (json!("done"), json!("sess-reload")));
        assert_eq!(prompt_count(&log_path), 1);
        session.close(&mut Vec::new()).unwrap();
    }

    fn simulate_crashed_idle_relaunch(w: &World, seat: &str) {
        let path = w.xdg[2].join(format!("telar/acme/seats/{seat}.json"));
        let mut st: SeatRunnerState =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        st.last_state = RunnerState::Working;
        st.in_flight_cases = vec![String::from("c-000001")];
        fs::write(&path, serde_json::to_string_pretty(&st).unwrap()).unwrap();
    }

    #[test]
    fn acp_persistent_field_seat_marks_stuck_without_rewake_and_resumes_on_new_work() {
        let w = World::new("acp-persistent-field-stuck");
        let turns = json!([
            { "sessionId": "sess-field-1", "currentModelId": "model-a", "promptChunks": ["forgot to answer"], "usage": { "inputTokens": 500, "outputTokens": 100 } },
            { "currentModelId": "model-a", "promptChunks": ["recovered"], "readUnread": true, "answerCase": "c-000001", "usage": { "inputTokens": 500, "outputTokens": 100 } }
        ]);
        let (log_path, pid_path, prof) = make_persistent_profile(&w, "acct-field", &turns);
        let init_cases =
            r#"[{ kind: "open", protocol: "work", data: { title: "Case 1", area: "core" } }]"#;
        install_persistent_lead(&w, r#"{ by: "field", field: "area" }"#, &prof, init_cases);

        let mut session = HostSession::open(world_watch_env(&w)).unwrap().join_turns();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 1_000)
                .0
                .runner_spawns,
            1
        );

        let (p2, err2) = run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!((p2.facts_replayed, p2.runner_spawns), (0, 0));
        assert!(err2.contains("STUCK_NOTICE "), "err2={err2}");
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("stuck"));

        let (p3, _) = run_session_pass(&mut session, &mut clock, 3_000);
        assert_eq!((p3.facts_replayed, p3.runner_spawns), (0, 0));
        assert_eq!(prompt_count(&log_path), 1);

        send_worker_note(&w, "c-000001", "please triage now");
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 4_000)
                .0
                .runner_spawns,
            1
        );
        assert_pid_gone(&pid_path);
        let (p5, _) = run_session_pass(&mut session, &mut clock, 5_000);
        assert_eq!((p5.facts_replayed, p5.runner_spawns), (0, 0));
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("clear"));

        simulate_crashed_idle_relaunch(&w, "s-000001");
        let (p6, _) = run_session_pass(&mut session, &mut clock, 6_000);
        assert_eq!((p6.facts_replayed, p6.runner_spawns), (0, 0));
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("clear"));
        let st = read_seat_state_json(&w, "s-000001");
        assert_eq!(
            (&st["lastState"], st.get("inFlightCases")),
            (&json!("idle"), None)
        );
        session.close(&mut Vec::new()).unwrap();

        let rpc = read_acp_log(&log_path);
        let load = rpc.iter().find(|e| e["method"] == "session/load").unwrap();
        assert_eq!(load["params"]["sessionId"], json!("sess-field-1"));
        w.telar().arg("replay").assert().code(0);
    }

    fn install_standing_and_real_lead(w: &World, prof_json: &str) {
        let inst = concat!(
            "import { ack, answer, contract, defineClass, defineInstallation, fields, guide, installation, message, openChild, protocol, role, step, t } from \"telar/spec\";\n",
            "import { acpRuntime } from \"telar/std\";\n",
            "const lead = role(\"lead\", { view: \"all\" });\n",
            "const worker = role(\"worker\", { view: \"all\" });\n",
            "const ops = defineClass(\"ops\", { authorized: [lead, worker] });\n",
            "const empty = contract(\"empty\", {});\n",
            "const note = message(\"note\", { payload: contract(\"note-p\", { text: t.string({ nonEmpty: true }) }), template: (p) => guide`Note: ${p.text}`, ack: ack.none() });\n",
            "const task = protocol(\"task\", {\n",
            "  data: fields({ title: t.string({ nonEmpty: true }) }),\n",
            "  states: [\"open\", \"wait\", \"done\"], start: \"open\", final: [\"done\"],\n",
            "  steps: [\n",
            "    step(\"triage\", { from: \"open\", to: \"wait\", needs: [answer(lead, empty)] }),\n",
            "    step(\"finish\", { from: \"wait\", to: \"done\", needs: [answer(worker, empty)] }),\n",
            "  ],\n",
            "});\n",
            "const area = protocol(\"area\", {\n",
            "  data: fields({ title: t.string({ nonEmpty: true }) }),\n",
            "  states: [\"open\", \"active\", \"closed\"], start: \"open\", final: [\"closed\"], standing: [\"open\", \"active\"],\n",
            "  children: [task],\n",
            "  steps: [\n",
            "    step(\"open-task\", { from: \"open\", to: \"active\", needs: [answer(worker, empty)], then: [openChild(task, { for: worker, data: { title: \"Task B\" } })] }),\n",
            "    step(\"retire\", { from: \"open\", to: \"closed\", needs: [answer(lead, empty)] }),\n",
            "    step(\"retire-active\", { from: \"active\", to: \"closed\", needs: [answer(lead, empty)] }),\n",
            "  ],\n",
            "});\n",
            "export const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({ name: \"acme\", roles: [lead, worker], classes: [ops], protocols: [area, task], messages: [note], root: area, roster: { seating: {}, caps: {}, bindings: { lead: { by: \"all\" } } } }) });\n",
            "export const { declare, call } = acme;\n",
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"area\", data: {{ title: \"Area 1\" }} }}, {{ kind: \"open\", protocol: \"task\", data: {{ title: \"Task A\" }} }}], seating: {{ roles: {{ worker: {{ manual: true }}, lead: {{ mode: \"turn\", profiles: [{prof_json}] }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        w.telar().arg("check").assert().code(0);
    }

    #[test]
    fn acp_persistent_seat_attributes_unread_and_excludes_standing_from_real_work_cases() {
        let w = World::new("acp-persistent-standing-unread");
        let turns = json!([
            { "sessionId": "sess-stand-1", "currentModelId": "model-a", "promptChunks": ["task-a"], "answerCase": "c-000002", "usage": { "inputTokens": 1000, "outputTokens": 200 } },
            { "currentModelId": "model-a", "promptChunks": ["msg-and-b"], "readUnread": true, "answerCase": "c-000003", "usage": { "inputTokens": 2000, "outputTokens": 400 } }
        ]);
        let (_, _, prof) = make_persistent_profile(&w, "acct-lead", &turns);
        install_standing_and_real_lead(&w, &prof);

        let mut session = HostSession::open(world_watch_env(&w)).unwrap().join_turns();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 1_000)
                .0
                .runner_spawns,
            1
        );

        let (p2, _) = run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!((p2.facts_replayed, p2.runner_spawns), (0, 0));
        let (p3, _) = run_session_pass(&mut session, &mut clock, 3_000);
        assert_eq!((p3.facts_replayed, p3.runner_spawns), (0, 0));

        worker_answer_case(&w, "c-000001");
        send_worker_note(&w, "c-000002", "update on task A");
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 4_000)
                .0
                .runner_spawns,
            1
        );
        session.close(&mut Vec::new()).unwrap();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2, "works={works:?}");
        assert_eq!(works[0]["cases"], json!(["c-000002"]));
        assert_eq!(works[1]["cases"], json!(["c-000002", "c-000003"]));
        assert_eq!(read_case_cost(&w, "c-000001")["turns"], json!(0));
        assert_case_cost_eq(&w, "c-000002", (2, 1), 0.008);
        assert_case_cost_eq(&w, "c-000003", (1, 1), 0.004);
        w.telar().arg("replay").assert().code(0);
    }

    fn read_case_state(w: &World, case_id: &str) -> Value {
        let out = w
            .telar()
            .args(["case", case_id, "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "case {case_id} failed");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["state"].clone()
    }

    #[test]
    fn acp_mixed_turn_includes_standing_case_actually_served_by_turn() {
        let w = World::new("acp-mixed-standing-served");
        let turns = json!([{
            "sessionId": "sess-mixed-1",
            "currentModelId": "model-a",
            "promptChunks": ["triaged task and retired standing area"],
            "answerCases": ["c-000002", "c-000001"],
            "usage": { "inputTokens": 1000, "outputTokens": 200 }
        }]);
        let (_, pid_path, prof) = make_persistent_profile(&w, "acct-lead", &turns);
        install_standing_and_real_lead(&w, &prof);

        let mut session = HostSession::open(world_watch_env(&w)).unwrap().join_turns();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 1_000)
                .0
                .runner_spawns,
            1
        );
        assert_pid_gone(&pid_path);
        let (p2, _) = run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!((p2.facts_replayed, p2.runner_spawns), (0, 0));
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("clear"));
        session.close(&mut Vec::new()).unwrap();

        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1, "works={works:?}");
        assert_eq!(works[0]["cases"], json!(["c-000001", "c-000002"]));
        assert_case_cost_eq(&w, "c-000001", (1, 1), 0.002);
        assert_case_cost_eq(&w, "c-000002", (1, 1), 0.002);
        assert_eq!(read_case_state(&w, "c-000001"), json!("closed"));
        assert_eq!(read_case_state(&w, "c-000002"), json!("wait"));
        w.telar().arg("replay").assert().code(0);
    }

    fn spawn_live_group(script: &str) -> (GrantedStdioProcess, u32) {
        let args = vec![String::from("-c"), script.to_owned()];
        let kind = PowerKind::Process {
            allowed_execs: vec![AllowedCommand::new("/bin/sh", args.clone()).unwrap()],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        let mut proc_handle = power.spawn_stdio("/bin/sh", &args).unwrap();
        assert_eq!(proc_handle.read_line().unwrap().as_deref(), Some("ready"));
        let pgid = proc_handle.pgid().expect("live pgid");
        assert!(!is_pgid_gone(pgid), "group {pgid} should be alive");
        (proc_handle, pgid)
    }

    fn install_owner_and_acp_reviewer(w: &World, steps_kind: Steps, cfg_json: &str) {
        let steps = match steps_kind {
            Steps::Two => {
                r#"states: ["open", "mid", "done"], start: "open", final: ["done"], steps: [step("step1", { from: "open", to: "mid", needs: [answer(reviewer, empty)] }), step("step2", { from: "mid", to: "done", needs: [answer(reviewer, empty)] })]"#
            }
            Steps::One => {
                r#"states: ["open", "done"], start: "open", final: ["done"], steps: [step("finish", { from: "open", to: "done", needs: [answer(reviewer, empty)] })]"#
            }
        };
        let inst = format!(
            "import {{ answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t }} from \"telar/spec\";\nimport {{ acpRuntime }} from \"telar/std\";\nconst owner = role(\"owner\", {{ view: \"all\" }});\nconst reviewer = role(\"reviewer\", {{ view: \"all\" }});\nconst ops = defineClass(\"ops\", {{ authorized: [owner, reviewer] }});\nconst empty = contract(\"empty\", {{}});\nconst review = protocol(\"review\", {{ data: fields({{ title: t.string({{ nonEmpty: true }}) }}), {steps} }});\nexport const acme = defineInstallation({{ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({{ name: \"acme\", roles: [owner, reviewer], classes: [ops], protocols: [review], root: review, roster: {{ seating: {{}}, caps: {{}}, bindings: {{ owner: {{ by: \"all\" }}, reviewer: {{ by: \"case\" }} }} }} }}) }});\nexport const {{ declare, call }} = acme;\n"
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Review PR\" }} }}], seating: {{ roles: {{ owner: {{ manual: true }}, reviewer: {{ mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg_json} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn read_status_json(w: &World) -> Value {
        let out = w.telar().args(["status", "--json"]).output().unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn stuck_notice_count(w: &World) -> usize {
        w.payloads("message-recorded")
            .iter()
            .filter(|m| m["message_kind"] == json!("stuck-notice"))
            .count()
    }

    #[derive(Clone, Copy)]
    enum MarkerMode {
        Working,
        KeepState,
    }

    fn write_active_pgid_marker(w: &World, seat: &str, pgid: u32, mode: MarkerMode) {
        let state_path = w.xdg[2].join(format!("telar/acme/seats/{seat}.json"));
        let mut st: SeatRunnerState =
            serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
        if matches!(mode, MarkerMode::Working) {
            st.last_state = RunnerState::Working;
        }
        st.active_pgid = Some(pgid);
        fs::write(&state_path, serde_json::to_string_pretty(&st).unwrap()).unwrap();
    }

    fn setup_owner_reviewer_turn_one(
        w: &World,
        session_id: &str,
        second_turn: Option<Value>,
    ) -> PathBuf {
        let log_path = w.dir.join("acp.jsonl");
        let mut turns = vec![json!({
            "sessionId": session_id,
            "currentModelId": "model-a",
            "promptChunks": ["turn-1"],
            "answerCase": "c-000001",
            "usage": { "inputTokens": 100, "outputTokens": 20 }
        })];
        if let Some(t2) = second_turn {
            turns.push(t2);
        }
        let (exe, cfg_path) = write_fake_acp(
            w,
            &json!({
                "log": log_path.display().to_string(),
                "counterFile": w.dir.join("counter.txt").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": turns
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "pricing": { "model-a": { "input": 1, "output": 2 } } });
        install_owner_and_acp_reviewer(w, Steps::Two, &cfg.to_string());
        w.host_once();
        log_path
    }

    #[test]
    fn post_restart_owned_live_group_is_not_signaled_and_leaves_seat_stuck() {
        let w = World::new("acp-restart-owned-live-group");
        let log_path = setup_owner_reviewer_turn_one(
            &w,
            "sess-live-1",
            Some(
                json!({ "currentModelId": "model-a", "promptChunks": ["turn-2"], "answerCase": "c-000001", "usage": { "inputTokens": 100, "outputTokens": 20 } }),
            ),
        );
        assert!(
            read_seat_state_json(&w, "s-000001")
                .get("activePgid")
                .is_none()
        );
        let keep = w.xdg[2].join("telar/acme/seat-roots/s-000001/work/keep.txt");
        fs::write(&keep, "alive").unwrap();
        let (mut live, live_pgid) = spawn_live_group("echo ready; sleep 60");
        write_active_pgid_marker(&w, "s-000001", live_pgid, MarkerMode::Working);

        w.host_once();
        w.host_once();
        assert!(
            !is_pgid_gone(live_pgid),
            "host must never signal persisted pgid"
        );
        assert!(keep.exists(), "seat root must be kept while pgid is alive");
        assert_eq!(
            prompt_count(&log_path),
            1,
            "must not relaunch while pgid is alive"
        );
        assert_eq!(
            read_seat_state_json(&w, "s-000001")["activePgid"],
            json!(live_pgid)
        );
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("stuck"));
        assert_eq!(stuck_notice_count(&w), 1);
        let status = read_status_json(&w);
        assert_eq!(status["stuck"].as_array().unwrap().len(), 1);
        assert_eq!(status["running"], json!([]));

        assert!(live.terminate_group());
        assert!(is_pgid_gone(live_pgid));
        w.host_once();
        assert_eq!(prompt_count(&log_path), 2);
        assert!(!w.xdg[2].join("telar/acme/seat-roots/s-000001").exists());
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|s| s["seat_id"] == json!("s-000001"))
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn post_restart_stale_marker_naming_unrelated_live_group_is_not_signaled_and_leaves_seat_stuck()
    {
        let w = World::new("acp-restart-stale-marker");
        let log_path = setup_owner_reviewer_turn_one(&w, "sess-stale-1", None);
        let keep = w.xdg[2].join("telar/acme/seat-roots/s-000001/work/keep.txt");
        fs::write(&keep, "root-present").unwrap();
        let (mut unrelated, unrelated_pgid) = spawn_live_group("echo ready; sleep 60");
        write_active_pgid_marker(&w, "s-000001", unrelated_pgid, MarkerMode::Working);

        w.host_once();
        w.host_once();
        assert!(
            !is_pgid_gone(unrelated_pgid),
            "unrelated live group {unrelated_pgid} must never be signaled"
        );
        assert_eq!(
            prompt_count(&log_path),
            1,
            "must not relaunch on stale marker"
        );
        assert!(keep.exists(), "seat root must remain intact");
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("stuck"));
        assert_eq!(stuck_notice_count(&w), 1);
        let status = read_status_json(&w);
        assert_eq!(status["stuck"].as_array().unwrap().len(), 1);
        assert_eq!(status["running"], json!([]));

        assert!(unrelated.terminate_group());
        assert!(is_pgid_gone(unrelated_pgid));
    }

    #[test]
    fn post_restart_child_with_cleared_env_keeps_seat_stuck_and_blocks_root_deletion() {
        let w = World::new("acp-restart-cleared-env");
        drop(setup_owner_reviewer_turn_one(&w, "sess-env-1", None));
        let keep = w.xdg[2].join("telar/acme/seat-roots/s-000001/work/marker.txt");
        fs::write(&keep, "do-not-delete").unwrap();
        let (mut clean_env, pgid) =
            spawn_live_group("SLEEP=$(command -v sleep); echo ready; exec env -i \"$SLEEP\" 60");
        write_active_pgid_marker(&w, "s-000001", pgid, MarkerMode::KeepState);

        let ans_path = w.dir.join("close-step2.json");
        fs::write(&ans_path, "{}").unwrap();
        w.telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["answer", "c-000001", ans_path.to_str().unwrap()])
            .assert()
            .code(0);

        w.host_once();
        w.host_once();
        assert!(
            !is_pgid_gone(pgid),
            "cleared-env child must not be signaled"
        );
        assert!(
            keep.exists(),
            "seat root must stay while cleared-env child is alive"
        );
        assert_eq!(w.payloads("seat-closed"), Vec::<Value>::new());
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("stuck"));

        assert!(clean_env.terminate_group());
        assert!(is_pgid_gone(pgid));
        w.host_once();
        assert!(!w.xdg[2].join("telar/acme/seat-roots/s-000001").exists());
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|s| s["seat_id"] == json!("s-000001"))
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[derive(Clone, Copy)]
    enum CustomEndMode {
        WithEnd,
        AbsentEndAllowLegacy,
        AbsentEndRejectLegacy,
    }

    fn write_end_and_prefix_runtime_inst(w: &World, mode: CustomEndMode) {
        let cfg_check = match mode {
            CustomEndMode::AbsentEndRejectLegacy => {
                "if (typeof r.legacyField !== \"undefined\") return { issues: [{ path: [\"legacyField\"], message: \"removed\" }] };"
            }
            CustomEndMode::WithEnd | CustomEndMode::AbsentEndAllowLegacy => "",
        };
        let end_hook = match mode {
            CustomEndMode::WithEnd => {
                "end({ profile, session, workspace, seat }, powers) { const prev = powers.files.read(\"logs\", \"runtime-end.jsonl\") ?? \"\"; powers.files.write(\"logs\", \"runtime-end.jsonl\", prev + JSON.stringify({ account: profile.account, session: session ?? null, workspace, seat: seat.seat }) + \"\\n\"); },"
            }
            CustomEndMode::AbsentEndAllowLegacy | CustomEndMode::AbsentEndRejectLegacy => "",
        };
        let inst = format!(
            concat!(
                "import {{ answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, step, t, type StandardSchema }} from \"telar/spec\";\n",
                "import {{ acpRuntime, type AcpRuntimeCfg }} from \"telar/std\";\n",
                "const reviewer = role(\"reviewer\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [reviewer] }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "const review = protocol(\"review\", {{ data: fields({{ title: t.string({{ nonEmpty: true }}) }}), states: [\"open\", \"mid\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"s1\", {{ from: \"open\", to: \"mid\", needs: [answer(reviewer, empty)] }}), step(\"s2\", {{ from: \"mid\", to: \"done\", needs: [answer(reviewer, empty)] }})] }});\n",
                "type Cfg = AcpRuntimeCfg & {{ readonly legacyField?: string | undefined; readonly prefix?: string | undefined }};\n",
                "const schema: StandardSchema<Cfg> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate(raw) {{ const r = (raw ?? {{}}) as Record<string, unknown>; {cfg_check} return {{ value: r as unknown as Cfg }}; }} }} }};\n",
                "const rt = defineRuntime({{\n",
                "  id: \"acme/runtime/custom/1\",\n",
                "  modes: [\"turn\"],\n",
                "  cfg: schema,\n",
                "  start({{ profile, workspace, seat }}, powers) {{\n",
                "    const prev = powers.files.read(\"logs\", \"runtime-start.jsonl\") ?? \"\";\n",
                "    powers.files.write(\"logs\", \"runtime-start.jsonl\", prev + JSON.stringify({{ account: profile.account, seat: seat.seat, workspace }}) + \"\\n\");\n",
                "    return {{ transport: \"acp\", executable: profile.cfg.executable, args: profile.cfg.args, cwd: workspace, promptPrefix: profile.cfg.prefix }};\n",
                "  }},\n",
                "  outcome: (input) => acpRuntime.outcome({{ ...input, profile: {{ runtime: acpRuntime.id, account: input.profile.account, cfg: input.profile.cfg }} }}),\n",
                "  {end_hook}\n",
                "}});\n",
                "export const acme = defineInstallation({{\n",
                "  name: \"acme\",\n",
                "  capabilities: [\"files\"],\n",
                "  runtimes: [rt],\n",
                "  spec: () => installation({{ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: {{ seating: {{}}, caps: {{}}, bindings: {{ reviewer: {{ by: \"case\" }} }}, grants: {{ acme: {{ roots: [{{ root: \"logs\" }}], files: [{{ root: \"logs\", mode: \"read-write\" }}] }} }} }} }}),\n",
                "}});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            cfg_check = cfg_check,
            end_hook = end_hook,
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
    }

    fn write_failover_end_profiles(w: &World) -> (PathBuf, Value) {
        let (log1, log2) = (w.dir.join("p1.jsonl"), w.dir.join("p2.jsonl"));
        let p1 = write_named_fake_acp(
            w,
            "p1",
            &json!({ "log": log1.display().to_string(), "turns": [{ "sessionId": "sess-a", "stopReason": "rate_limited", "retryAfter": "2099-01-01T00:00:00Z", "reason": "quota" }] }),
        );
        let p2 = write_named_fake_acp(
            w,
            "p2",
            &json!({
                "log": log2.display().to_string(),
                "counterFile": w.dir.join("p2.cnt").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [
                    { "sessionId": "sess-b", "currentModelId": "model-a", "promptChunks": ["p2-1"], "answerCase": "c-000001", "usage": { "inputTokens": 100, "outputTokens": 50 } },
                    { "currentModelId": "model-a", "promptChunks": ["p2-2"], "answerCase": "c-000001", "usage": { "inputTokens": 100, "outputTokens": 50 } }
                ]
            }),
        );
        let profiles = json!([
            { "runtime": "acme/runtime/custom/1", "account": "acct-a", "cfg": { "executable": p1.0, "args": [p1.1], "prefix": "PREFIX-A" } },
            { "runtime": "acme/runtime/custom/1", "account": "acct-b", "cfg": { "executable": p2.0, "args": [p2.1], "prefix": "PREFIX-B", "pricing": { "model-a": { "input": 2, "output": 10 } } } }
        ]);
        (log2, profiles)
    }

    #[test]
    fn acp_runtime_end_resolves_failover_own_session_and_prompt_prefix() {
        let w = World::new("acp-runtime-end-failover");
        let (log2, profiles) = write_failover_end_profiles(&w);
        write_end_and_prefix_runtime_inst(&w, CustomEndMode::WithEnd);
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Failover\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profiles: {profiles} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        w.host_once();
        w.host_once();

        let p2_rpc = read_acp_log(&log2);
        let prompt_text = p2_rpc
            .iter()
            .find(|e| e["method"] == "session/prompt")
            .unwrap()["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap();
        assert!(
            prompt_text.starts_with("PREFIX-B\n\n"),
            "prompt={prompt_text}"
        );

        let ended = read_acp_log(&w.xdg[2].join("telar/acme/roots/logs/runtime-end.jsonl"));
        assert_eq!(ended.len(), 2, "ended={ended:?}");
        assert!(
            ended
                .iter()
                .any(|e| e["account"] == "acct-a" && e["session"] == "sess-a")
        );
        assert!(
            ended
                .iter()
                .any(|e| e["account"] == "acct-b" && e["session"] == "sess-b")
        );
        assert!(!w.xdg[2].join("telar/acme/seat-roots/s-000001").exists());
    }

    #[test]
    fn acp_runtime_absent_end_settles_obsolete_cfg_after_schema_reload() {
        let w = World::new("acp-runtime-absent-end-obsolete-cfg");
        let log_obs = w.dir.join("obs.jsonl");
        let po = write_named_fake_acp(
            &w,
            "obs",
            &json!({
                "log": log_obs.display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{ "sessionId": "sess-obs", "currentModelId": "model-a", "promptChunks": ["t1"], "answerCase": "c-000001", "usage": { "inputTokens": 100, "outputTokens": 50 } }]
            }),
        );
        write_end_and_prefix_runtime_inst(&w, CustomEndMode::AbsentEndAllowLegacy);
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let cfg_v1 = json!({ "executable": po.0, "args": [po.1], "legacyField": "old-v1" });
        let config_v1 = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Obsolete\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profile: {{ runtime: \"acme/runtime/custom/1\", account: \"acct-obs\", cfg: {cfg_v1} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config_v1).unwrap();
        w.host_once();

        write_end_and_prefix_runtime_inst(&w, CustomEndMode::AbsentEndRejectLegacy);
        let cfg_v2 = json!({ "executable": po.0, "args": [po.1] });
        let config_v2 = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Obsolete\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profile: {{ runtime: \"acme/runtime/custom/1\", account: \"acct-obs\", cfg: {cfg_v2} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), &config_v2).unwrap();
        w.telar().arg("update").assert().code(0);
        let ans_path = w.dir.join("ans2.json");
        fs::write(&ans_path, "{}").unwrap();
        w.telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["answer", "c-000001", ans_path.to_str().unwrap()])
            .assert()
            .code(0);
        w.host_once();
        assert!(!w.xdg[2].join("telar/acme/seat-roots/s-000001").exists());
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|s| s["seat_id"] == json!("s-000001"))
        );
    }

    fn mkfifo_via_power(path: &Path) {
        let args = vec![path.display().to_string()];
        let kind = PowerKind::Process {
            allowed_execs: vec![AllowedCommand::new("mkfifo", args.clone()).unwrap()],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        let proc_handle = power.spawn_stdio("mkfifo", &args).unwrap();
        let out = proc_handle
            .close_stdin_and_wait_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(out.exit_code(), 0);
    }

    struct ZombieFifoGuard {
        ready: PathBuf,
        release: PathBuf,
        reaped: PathBuf,
        released: bool,
    }

    impl ZombieFifoGuard {
        fn new(dir: &Path) -> Self {
            let ready = dir.join("zombie-ready.fifo");
            let release = dir.join("zombie-release.fifo");
            let reaped = dir.join("zombie-reaped.fifo");
            mkfifo_via_power(&ready);
            mkfifo_via_power(&release);
            mkfifo_via_power(&reaped);
            Self {
                ready,
                release,
                reaped,
                released: false,
            }
        }

        fn config_json(&self) -> Value {
            json!({
                "ready": self.ready.display().to_string(),
                "release": self.release.display().to_string(),
                "reaped": self.reaped.display().to_string(),
            })
        }

        fn release_and_wait(&mut self) {
            if self.released {
                return;
            }
            self.released = true;
            drop(fs::write(&self.release, "go"));
            drop(fs::read(&self.reaped));
        }
    }

    impl Drop for ZombieFifoGuard {
        fn drop(&mut self) {
            self.release_and_wait();
        }
    }

    fn write_limited_unproven_failover_world(
        w: &World,
        zf: &ZombieFifoGuard,
    ) -> (PathBuf, PathBuf) {
        let (log1, log2) = (w.dir.join("p1.jsonl"), w.dir.join("p2.jsonl"));
        let p1 = write_named_fake_acp(
            w,
            "p1",
            &json!({
                "log": log1.display().to_string(),
                "pidFile": w.dir.join("p1.pid").display().to_string(),
                "turns": [{
                    "sessionId": "sess-a",
                    "zombieFifos": zf.config_json(),
                    "failCode": 429,
                    "failReason": "rate limit exceeded",
                    "failData": { "retryAfter": "2099-01-01T00:00:00Z" }
                }]
            }),
        );
        let p2 = write_named_fake_acp(
            w,
            "p2",
            &json!({
                "log": log2.display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{ "sessionId": "sess-b", "answerCase": "c-000001" }]
            }),
        );
        write_end_and_prefix_runtime_inst(w, CustomEndMode::WithEnd);
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let profiles = json!([
            { "runtime": "acme/runtime/custom/1", "account": "acct-a", "cfg": { "executable": p1.0, "args": [p1.1] } },
            { "runtime": "acme/runtime/custom/1", "account": "acct-b", "cfg": { "executable": p2.0, "args": [p2.1] } }
        ]);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Limited unproven\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profiles: {profiles} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        (log1, log2)
    }

    fn answer_case_n_times(w: &World, seat: &str, case_id: &str, count: usize) {
        let ans_path = w.dir.join("manual-ans.json");
        fs::write(&ans_path, "{}").unwrap();
        for _ in 0..count {
            w.telar()
                .env("TELAR_SEAT", seat)
                .args(["answer", case_id, ans_path.to_str().unwrap()])
                .assert()
                .code(0);
        }
    }

    fn assert_stuck_unproven_exit(w: &World, seat: &str, keep: &Path) {
        assert_eq!(read_turn_json(w, seat)["phase"], json!("stuck"));
        assert_eq!(
            read_turn_json(w, seat)["reason"]["kind"],
            json!("turn-exit-unproven")
        );
        assert_eq!(stuck_notice_count(w), 1);
        assert!(keep.exists());
    }

    #[test]
    fn limited_turn_with_unproven_group_exit_stops_failover_and_keeps_seat_stuck() {
        let w = World::new("acp-limited-unproven-exit");
        let mut zf = ZombieFifoGuard::new(&w.dir);
        let (_log1, log2) = write_limited_unproven_failover_world(&w, &zf);
        let keep = w.xdg[2].join("telar/acme/seat-roots/s-000001/work/keep.txt");
        fs::create_dir_all(keep.parent().unwrap()).unwrap();
        fs::write(&keep, "do-not-delete").unwrap();

        w.host_once();
        let pgid1: u32 = fs::read_to_string(w.dir.join("p1.pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(!log2.exists());
        assert_eq!(
            read_seat_state_json(&w, "s-000001")["activePgid"],
            json!(pgid1)
        );
        assert_stuck_unproven_exit(&w, "s-000001", &keep);

        answer_case_n_times(&w, "acme/s-000001", "c-000001", 2);
        w.host_once();
        assert!(keep.exists());
        assert!(
            !w.xdg[2]
                .join("telar/acme/roots/logs/runtime-end.jsonl")
                .exists()
        );

        zf.release_and_wait();
        assert!(is_pgid_gone(pgid1));
        w.host_once();
        assert!(!w.xdg[2].join("telar/acme/seat-roots/s-000001").exists());
        assert!(
            w.payloads("seat-closed")
                .iter()
                .any(|s| s["seat_id"] == json!("s-000001"))
        );
    }

    #[test]
    fn acp_spawn_error_clears_unresolved_launch_marker() {
        let w = World::new("acp-spawn-error-clears-unresolved");
        let cfg = json!({ "executable": w.dir.join("missing-acp-bin").display().to_string(), "args": [] });
        install_owner_and_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.host_once();
        let st = read_seat_state_json(&w, "s-000001");
        assert!(st.get("launchUnresolved").is_none());
        assert!(st.get("activePgid").is_none());
        assert_ne!(
            read_turn_json(&w, "s-000001")["reason"]["kind"],
            json!("turn-exit-unproven")
        );
    }
}
