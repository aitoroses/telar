#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod tests {
    use crate::acp_runtime::tests::{read_acp_log, write_fake_acp};
    use crate::attach::tests::{
        acp_turns, assert_replay_ok, attach_cfg, combined_out, hold_file_path, latest_seat_held,
        write_fake_resume,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::net::UnixListener;
    use std::thread;
    use telar_scratch::socket_dir;

    pub(crate) const CHAT: &str = "acme/surface/chat/1";
    pub(crate) const TERMINAL: &str = "telar.std/surface/terminal/1";

    const CHAT_INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineRuntime, defineSurface, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
        "import { acpRuntime, terminalSurface } from \"telar/std\";\n",
        "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [reviewer] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
        "const { id: _id, admitCfg: _a, dispatch: _d, ...acp } = acpRuntime;\n",
        "const hist = defineRuntime({ ...acp, id: \"acme/runtime/hist/1\", history: () => [] });\n",
        "const chat = defineSurface({ id: \"acme/surface/chat/1\", mode: \"conversation\", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({ mode: \"conversation\" }) });\n",
        "export const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime, hist], surfaces: [chat], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    pub(crate) fn install_chat(w: &World, cfg: &Value) {
        fs::write(w.dir.join("installation.ts"), CHAT_INST).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 250, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Chat\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", surface: \"{CHAT}\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    pub(crate) fn methods(w: &World, method: &str) -> usize {
        let log = read_acp_log(&w.dir.join("acp.jsonl"));
        log.iter().filter(|e| e["method"] == method).count()
    }

    pub(crate) fn assert_refused_unchanged(w: &World, args: &[&str]) {
        let out = w.telar().args(args).output().unwrap();
        let text = combined_out(&out);
        assert!(!out.status.success(), "{text}");
        assert!(
            text.contains("ATTACH_UNSUPPORTED") && text.contains(CHAT),
            "{text}"
        );
        assert!(!hold_file_path(w).exists());
        assert_eq!(latest_seat_held(w), None);
        assert_eq!(w.payloads("work-recorded").len(), 0);
        assert_eq!(methods(w, "session/prompt"), 1);
        assert_eq!(methods(w, "session/cancel"), 0);
        assert!(!w.dir.join("resume.jsonl").exists());
    }

    #[test]
    fn conversation_attach_is_refused_before_any_hold_while_the_seat_works() {
        let w = World::new("attach-conversation");
        let sockets = socket_dir("hold").unwrap();
        let hold = sockets.join("acp.sock");
        let turns = json!([
            { "sessionId": "sess-chat-1", "currentModelId": "model-a", "holdSocket": hold.display().to_string(), "waitForCancel": true, "usage": { "inputTokens": 20, "outputTokens": 4 } },
            { "sessionId": "sess-chat-1", "currentModelId": "model-a", "answerCase": "c-000001", "usage": { "inputTokens": 10, "outputTokens": 2 } }
        ]);
        let acp = write_fake_acp(&w, &acp_turns(&w, &turns));
        let log = w.dir.join("resume.jsonl").display().to_string();
        let res = write_fake_resume(&w, &json!({ "log": log }));
        install_chat(&w, &attach_cfg(&acp, &res, None));
        w.telar().arg("check").assert().code(0);
        let listener = UnixListener::bind(&hold).unwrap();
        thread::scope(|s| {
            let host = s.spawn(|| w.host_once());
            drop(listener.accept().unwrap());
            assert_refused_unchanged(&w, &["attach", "s-000001"]);
            assert_refused_unchanged(&w, &["attach", "reviewer", "--now"]);
            assert_refused_unchanged(&w, &["attach", "s-000001", "--surface", CHAT, "--now"]);
            let out = w
                .telar()
                .args(["attach", "s-000001", "--surface", TERMINAL, "--now"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
            host.join().unwrap();
        });
        assert_eq!(methods(&w, "session/cancel"), 1);
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2);
        assert_eq!(works[0]["outcome"], json!("cancelled"));
        assert_eq!(works[1]["outcome"], json!("done"));
        assert_eq!(read_acp_log(&w.dir.join("resume.jsonl")).len(), 1);
        assert!(!hold_file_path(&w).exists());
        assert_replay_ok(&w);
    }
}
