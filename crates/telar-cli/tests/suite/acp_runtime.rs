#[cfg(test)]
mod tests {
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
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
    log({"method": method, "params": params, "seat": os.environ.get("TELAR_SEAT", "")})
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
        if script.get("requestPermission"):
            send({"jsonrpc": "2.0", "id": 99, "method": "session/request_permission", "params": {
                "options": [{"optionId": "allow-1", "kind": "allow_once"}]
            }})
            perm_line = sys.stdin.readline()
            if perm_line:
                log({"permReply": json.loads(perm_line)})
        if script.get("failReason"):
            send({"jsonrpc": "2.0", "id": mid, "error": {"code": -32000, "message": script["failReason"]}})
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
        if script.get("answerCase"):
            telar_bin = cfg["telarBin"]
            ans_path = cfg["answerFile"]
            with open(ans_path, "w", encoding="utf-8") as af:
                json.dump(script.get("answerPayload", {}), af)
            subprocess.run([telar_bin, "answer", script["answerCase"], ans_path], check=True)
        res = {"stopReason": script.get("stopReason", "end_turn")}
        if "usage" in script:
            res["usage"] = script["usage"]
        if "meta" in script:
            res["_meta"] = script["meta"]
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
            !Path::new(&format!("/proc/{pid}")).exists(),
            "agent pid {pid} still exists after turn end"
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
}
