#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        Steps, ZombieFifoGuard, install_acp_reviewer, mkfifo_via_power, read_seat_state_json,
        read_turn_json,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use telar_powers::process::is_pgid_gone;

    const STALLED_ACP_PY: &str = r#"#!/usr/bin/env python3
import json, os, signal, subprocess, sys
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
cnt = cfg["counter"]
idx = int(open(cnt).read()) if os.path.exists(cnt) else 0
open(cnt, "w").write(str(idx + 1))
if idx > 0:
    sys.exit(0)
open(cfg["pidFile"], "w").write(str(os.getpid()))
mode = cfg["mode"]
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
def stall():
    while True:
        signal.pause()
for raw in sys.stdin:
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}})
        if mode == "stdoutClosed":
            os.close(1)
            alive = open(cfg["aliveFifo"], "w") if "aliveFifo" in cfg else None
            sys.stdin.read()
            os._exit(0)
    elif m == "session/new":
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "sess-stalled"}})
        if mode == "stdinStalled":
            stall()
    elif m == "session/prompt":
        zf = cfg["zombieFifos"]
        helper = "import os, sys\nc = os.fork()\nif c == 0:\n    os.pause()\nos.setpgid(0, 0)\nopen(sys.argv[1], 'w').close()\nopen(sys.argv[2]).read()\nos.waitpid(c, 0)\nopen(sys.argv[3], 'w').close()\n"
        subprocess.Popen([sys.executable, "-c", helper, zf["ready"], zf["release"], zf["reaped"]], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        open(zf["ready"]).read()
        stall()
"#;

    fn write_stalled_acp(w: &World, mode: &str, extra: &Value) -> (Value, PathBuf) {
        let exe = w.bin.join("stalled-acp");
        fs::write(&exe, STALLED_ACP_PY).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        let pid_file = w.dir.join("agent.pid");
        let mut cfg = json!({
            "mode": mode,
            "counter": w.dir.join("spawns").display().to_string(),
            "pidFile": pid_file.display().to_string(),
        });
        cfg.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let cfg_path = w.dir.join("stalled-acp.json");
        fs::write(&cfg_path, cfg.to_string()).unwrap();
        let profile = json!({ "executable": exe.display().to_string(), "args": [cfg_path.display().to_string()], "timeoutMs": 1_000 });
        (profile, pid_file)
    }

    fn adapter_pgid(pid_file: &PathBuf) -> u32 {
        fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    fn install_big_prompt_reviewer(w: &World, cfg: &Value) {
        let inst = concat!(
            "import { answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, step, t, type StandardSchema } from \"telar/spec\";\n",
            "import { acpRuntime, type AcpRuntimeCfg } from \"telar/std\";\n",
            "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
            "const ops = defineClass(\"ops\", { authorized: [reviewer] });\n",
            "const empty = contract(\"empty\", {});\n",
            "const review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
            "const schema: StandardSchema<AcpRuntimeCfg> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => ({ value: raw as AcpRuntimeCfg }) } };\n",
            "const big = defineRuntime({\n",
            "  id: \"acme/runtime/big/1\",\n",
            "  modes: [\"turn\"],\n",
            "  cfg: schema,\n",
            "  start: ({ profile, workspace }) => ({ transport: \"acp\", executable: profile.cfg.executable, args: profile.cfg.args, cwd: workspace, timeoutMs: profile.cfg.timeoutMs, promptPrefix: \"x\".repeat(1_200_000) }),\n",
            "  outcome: (input) => acpRuntime.outcome({ ...input, profile: { runtime: acpRuntime.id, account: input.profile.account, cfg: input.profile.cfg } }),\n",
            "});\n",
            "export const acme = defineInstallation({ name: \"acme\", runtimes: [big], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\n",
            "export const { declare, call } = acme;\n",
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Review PR\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profile: {{ runtime: \"acme/runtime/big/1\", account: \"acct-rev\", cfg: {cfg} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn assert_torn_down_by_pass(w: &World, pid_file: &PathBuf) {
        w.host_once();
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1);
        assert_eq!(works[0]["outcome"], json!("failed"));
        let st = read_seat_state_json(w, "s-000001");
        assert!(st.get("activePgid").is_none(), "{st}");
        assert!(st.get("launchUnresolved").is_none(), "{st}");
        let pgid = adapter_pgid(pid_file);
        assert!(is_pgid_gone(pgid), "adapter group {pgid} still alive");
        w.host_once();
    }

    #[test]
    fn acp_stdout_closed_adapter_alive_torn_down_by_pass() {
        let w = World::new("acp-stdout-closed-alive");
        let (cfg, pid_file) = write_stalled_acp(&w, "stdoutClosed", &json!({}));
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        assert_torn_down_by_pass(&w, &pid_file);
    }

    #[test]
    fn acp_stdin_stalled_during_large_prompt_torn_down_by_pass() {
        let w = World::new("acp-stdin-stalled-large-prompt");
        let (cfg, pid_file) = write_stalled_acp(&w, "stdinStalled", &json!({}));
        install_big_prompt_reviewer(&w, &cfg);
        assert_torn_down_by_pass(&w, &pid_file);
    }

    #[test]
    fn acp_unproven_exit_after_teardown_leaves_seat_stuck() {
        let w = World::new("acp-unproven-after-teardown");
        let mut zf = ZombieFifoGuard::new(&w.dir);
        let extra = json!({ "zombieFifos": zf.config_json() });
        let (cfg, pid_file) = write_stalled_acp(&w, "zombie", &extra);
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());

        w.host_once();
        let pgid = adapter_pgid(&pid_file);
        let st = read_seat_state_json(&w, "s-000001");
        assert_eq!(st["activePgid"], json!(pgid));
        let turn = read_turn_json(&w, "s-000001");
        assert_eq!(turn["phase"], json!("stuck"));
        assert_eq!(turn["reason"]["kind"], json!("turn-exit-unproven"));
        assert!(!is_pgid_gone(pgid));
        w.host_once();
        assert_eq!(fs::read_to_string(w.dir.join("spawns")).unwrap(), "1");

        zf.release_and_wait();
        assert!(is_pgid_gone(pgid));
    }

    struct HostGuard(Child);

    impl Drop for HostGuard {
        fn drop(&mut self) {
            drop(self.0.kill());
            drop(self.0.wait());
        }
    }

    fn spawn_host(w: &World, args: &[&str]) -> HostGuard {
        #[expect(
            clippy::disallowed_methods,
            reason = "runs the compiled telar host loop in an integration test"
        )]
        let child = Command::new(env!("CARGO_BIN_EXE_telar"))
            .args(args)
            .current_dir(&w.dir)
            .env_clear()
            .env("PATH", format!("{}:/usr/bin:/bin", w.bin.display()))
            .env("XDG_CONFIG_HOME", &w.xdg[0])
            .env("XDG_DATA_HOME", &w.xdg[1])
            .env("XDG_STATE_HOME", &w.xdg[2])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        HostGuard(child)
    }

    fn install_slow_polling_stall(w: &World) -> PathBuf {
        let alive = w.dir.join("adapter-alive.fifo");
        mkfifo_via_power(&alive);
        let extra = json!({ "aliveFifo": alive.display().to_string() });
        let (cfg, _pid_file) = write_stalled_acp(w, "stdoutClosed", &extra);
        install_acp_reviewer(w, Steps::One, &cfg.to_string());
        let path = w.dir.join("telar.config.ts");
        let config = fs::read_to_string(&path).unwrap();
        let slow = config.replacen(
            "name: \"acme\", ",
            "name: \"acme\", pollIntervalMs: 600000, ",
            1,
        );
        assert_ne!(slow, config);
        fs::write(&path, slow).unwrap();
        alive
    }

    fn wait_for_adapter_killed(alive: &Path) {
        assert_eq!(fs::read(alive).unwrap(), b"");
    }

    #[test]
    fn acp_host_loop_tears_down_a_stalled_turn_between_slow_passes() {
        let w = World::new("acp-loop-stall-slow-poll");
        let alive = install_slow_polling_stall(&w);
        let _host = spawn_host(&w, &["host"]);
        wait_for_adapter_killed(&alive);
    }

    #[test]
    fn acp_host_all_tears_down_a_stalled_turn_between_slow_passes() {
        let w = World::new("acp-all-stall-slow-poll");
        let alive = install_slow_polling_stall(&w);
        w.telar().args(["resume", "acme"]).assert().code(0);
        let _host = spawn_host(&w, &["host", "--all"]);
        wait_for_adapter_killed(&alive);
    }
}
