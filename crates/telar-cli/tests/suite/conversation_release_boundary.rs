#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{read_acp_log, write_fake_acp};
    use crate::attach::tests::{acp_turns, attach_cfg, combined_out, files_at, write_fake_resume};
    use crate::attach_conversation::tests::{
        CHAT, TERMINAL, assert_refused_unchanged, install_chat,
    };
    use crate::conversation_kit::{Keys, OPERATOR_KEY, hex};
    use crate::host_runners::tests::World;
    use crate::support::telar_process;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Stdio};
    use telar_scratch::{Scratch, socket_dir};

    struct Rig {
        w: World,
        keys: Keys,
        hold: UnixListener,
        _sockets: Scratch,
    }

    impl Rig {
        fn new(tag: &str, surface: &str, turns: &Value) -> Self {
            let w = World::new(tag);
            let sockets = socket_dir(tag).unwrap();
            let hold = sockets.join("hold.sock");
            let turns = turns
                .to_string()
                .replace("HOLD_SOCKET", &hold.display().to_string());
            let acp = write_fake_acp(&w, &acp_turns(&w, &serde_json::from_str(&turns).unwrap()));
            let log = w.dir.join("resume.jsonl").display().to_string();
            let res = write_fake_resume(&w, &json!({ "log": log }));
            install_chat(&w, &attach_cfg(&acp, &res, None));
            let config = w.dir.join("telar.config.ts");
            let text = fs::read_to_string(&config).unwrap();
            let fast = text.replace("name: \"acme\",", "name: \"acme\", pollIntervalMs: 200,");
            fs::write(&config, fast.replace(CHAT, surface)).unwrap();
            w.telar().arg("check").assert().code(0);
            Self {
                keys: Keys::new(tag),
                hold: UnixListener::bind(&hold).unwrap(),
                _sockets: sockets,
                w,
            }
        }

        fn spawn(&self, args: &[&str]) -> Child {
            let mut cmd = telar_process();
            cmd.args(args)
                .current_dir(&self.w.dir)
                .env("PATH", format!("{}:/usr/bin:/bin", self.w.bin.display()))
                .env("XDG_CONFIG_HOME", &self.w.xdg[0])
                .env("XDG_DATA_HOME", &self.w.xdg[1])
                .env("XDG_STATE_HOME", &self.w.xdg[2])
                .env("TELAR_CONVERSATION_CREDENTIALS", &self.keys.host)
                .stdout(Stdio::null())
                .stderr(fs::File::create(self.w.dir.join("host.err")).unwrap());
            cmd.spawn().unwrap()
        }

        fn wait_works(&self, n: usize) {
            let data = files_at(&self.w.xdg[1].join("telar/acme"));
            let watch = data.watch("trail.sqlite").unwrap();
            while self.w.payloads("work-recorded").len() < n {
                watch.recv().unwrap();
            }
        }

        fn assert_no_route_and_no_credential(&self) {
            assert!(!self.w.xdg[2].join("telar/acme/conversation").exists());
            let needles = [hex(&OPERATOR_KEY), self.keys.host.display().to_string()];
            let mut roots = self.w.xdg.to_vec();
            roots.push(self.w.dir.join("host.err"));
            for path in files_under(roots) {
                let bytes = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
                let leaked = needles.iter().find(|n| bytes.contains(n.as_str()));
                assert!(leaked.is_none(), "{} holds {leaked:?}", path.display());
            }
            let log = read_acp_log(&self.w.dir.join("acp.jsonl"));
            let envs: Vec<&Value> = log
                .iter()
                .map(|e| &e["env"])
                .filter(|e| e.is_object())
                .collect();
            assert_ne!(envs.len(), 0);
            for env in envs {
                assert_eq!(env["TELAR_CONVERSATION_CREDENTIALS"], "<unset>");
            }
        }
    }

    fn files_under(mut stack: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut files = Vec::new();
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            } else if path.is_file() {
                files.push(path);
            }
        }
        files
    }

    fn stop(mut host: Child) {
        host.kill().unwrap();
        host.wait().unwrap();
    }

    fn held_turns() -> Value {
        json!([
            { "sessionId": "sess-chat-1", "currentModelId": "model-a", "holdSocket": "HOLD_SOCKET", "waitForCancel": true, "usage": { "inputTokens": 20, "outputTokens": 4 } },
            { "sessionId": "sess-chat-1", "currentModelId": "model-a", "answerCase": "c-000001", "usage": { "inputTokens": 10, "outputTokens": 2 } }
        ])
    }

    #[test]
    fn a_long_running_host_with_keys_binds_no_conversation_route_and_attach_stays_gated() {
        let rig = Rig::new("conv-rb-host", CHAT, &held_turns());
        let host = rig.spawn(&["host"]);
        let (held, _) = rig.hold.accept().unwrap();
        assert!(!rig.w.xdg[2].join("telar/acme/conversation").exists());
        assert_refused_unchanged(&rig.w, &["attach", "s-000001"]);
        assert_refused_unchanged(&rig.w, &["attach", "s-000001", "--now"]);
        let out = rig
            .w
            .telar()
            .args(["attach", "s-000001", "--surface", TERMINAL, "--now"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
        drop(held);
        rig.wait_works(2);
        assert!(!rig.w.xdg[2].join("telar/acme/conversation").exists());
        stop(host);
        rig.assert_no_route_and_no_credential();
    }

    fn answered(tag: &str, surface: &str, args: &[&str]) {
        let turn = json!([{ "sessionId": "sess-chat-1", "currentModelId": "model-a", "holdSocket": "HOLD_SOCKET", "answerCase": "c-000001", "usage": { "inputTokens": 5, "outputTokens": 1 } }]);
        let rig = Rig::new(tag, surface, &turn);
        if args.contains(&"--all") {
            rig.w.telar().args(["resume", "acme"]).assert().code(0);
        }
        let host = rig.spawn(args);
        let (held, _) = rig.hold.accept().unwrap();
        drop(held);
        rig.wait_works(1);
        assert!(!rig.w.xdg[2].join("telar/acme/conversation").exists());
        stop(host);
        rig.assert_no_route_and_no_credential();
        assert!(!Path::new(&rig.w.xdg[2].join("telar/acme/conversation")).exists());
    }

    #[test]
    fn a_host_all_loop_with_a_conversation_instance_binds_nothing() {
        answered("conv-rb-all", CHAT, &["host", "--all"]);
    }

    #[test]
    fn a_terminal_only_instance_binds_nothing() {
        answered("conv-rb-term", TERMINAL, &["host"]);
    }
}
