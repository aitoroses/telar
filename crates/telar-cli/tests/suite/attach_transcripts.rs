#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{read_acp_log, telar_bin_str, write_exec, write_fake_acp};
    use crate::attach::tests::{
        combined_out, hold_file_path, latest_seat_held, wait_for_trail_hold,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::thread;
    use telar_scratch::socket_dir;

    const RUNTIME: &str = "acme/runtime/wt/1";

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Attach {
        Wait,
        Now,
    }

    const FAKE_NATIVE_PY: &str = r#"#!/usr/bin/env python3
import datetime, json, os, sys

cfg_path, session_id = sys.argv[1], sys.argv[2]
with open(cfg_path, "r", encoding="utf-8") as f:
    cfg = json.load(f)
seat = os.environ.get("TELAR_SEAT", "").split("/")[-1]
with open(cfg["log"], "a", encoding="utf-8") as f:
    f.write(json.dumps({"session": session_id, "seat": seat, "physical": os.getcwd(), "claude": os.environ.get("CLAUDE_CONFIG_DIR", ""), "codex": os.environ.get("CODEX_HOME", "")}) + "\n")
with open(os.path.join(cfg["holdDir"], seat + ".json"), "r", encoding="utf-8") as hf:
    hold = json.load(hf)
at_ms = int(hold["attachedAtMs"]) + 1
at = datetime.datetime.fromtimestamp(at_ms / 1000, datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")[:-3] + "Z"

def stamp(v):
    if v == "@AT":
        return at
    if isinstance(v, dict):
        return {k: stamp(x) for k, x in v.items()}
    if isinstance(v, list):
        return [stamp(x) for x in v]
    return v

for w in cfg.get("writes", {}).get(session_id, []):
    os.makedirs(os.path.dirname(w["path"]), exist_ok=True)
    body = w.get("raw", "") + "".join(json.dumps(stamp(r)) + "\n" for r in w.get("rows", []))
    with open(w["path"], w.get("mode", "a"), encoding="utf-8") as f:
        f.write(body)
"#;

    struct Wt {
        w: World,
        trees: PathBuf,
        native_cfg: PathBuf,
    }

    impl Wt {
        fn new(tag: &str, cases: usize, layout: &str, turn: &Value) -> Self {
            let w = World::new(tag);
            let trees = w.dir.join("trees");
            fs::create_dir_all(trees.join("c-000001")).unwrap();
            fs::create_dir_all(w.dir.join("real-2")).unwrap();
            symlink(w.dir.join("real-2"), trees.join("c-000002")).unwrap();
            let acp_cfg = json!({ "log": w.dir.join("acp.jsonl").display().to_string(), "counterFile": w.dir.join("turn.cnt").display().to_string(), "telarBin": telar_bin_str(), "answerFile": w.dir.join("ans.json").display().to_string(), "turns": [turn] });
            let acp = write_fake_acp(&w, &acp_cfg);
            let native = w.bin.join("fake-native");
            write_exec(&native, FAKE_NATIVE_PY);
            let native_cfg = w.dir.join("native-cfg.json");
            let wt = Self {
                w,
                trees,
                native_cfg,
            };
            wt.set_writes(&json!({}));
            let cfg = wt.profile_cfg(layout, &acp, &native);
            wt.install(cases, &cfg);
            wt
        }

        fn profile_cfg(&self, layout: &str, acp: &(String, String), native: &Path) -> Value {
            let (env_key, home) = match layout {
                "claude-project" => ("CLAUDE_CONFIG_DIR", self.claude_home("acct")),
                _ => ("CODEX_HOME", self.codex_home("acct")),
            };
            json!({
                "executable": acp.0, "args": [acp.1],
                "resumeCmd": [native.display().to_string(), self.native_cfg.display().to_string(), "{session}"],
                "env": { env_key: home.display().to_string() },
                "transcriptLayout": layout,
                "pricing": { "model-a": { "input": 2, "output": 10, "cacheRead": 0.5 } }
            })
        }

        fn install(&self, cases: usize, cfg: &Value) {
            let inst = format!(
                "const TREES = {};\n{}",
                json!(self.trees.display().to_string()),
                concat!(
                    "import { answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, step, t, type RunnerSeatRef } from \"telar/spec\";\n",
                    "import { acpRuntime } from \"telar/std\";\n",
                    "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
                    "const ops = defineClass(\"ops\", { authorized: [reviewer] });\n",
                    "const empty = contract(\"empty\", {});\n",
                    "const review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"mid\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"step1\", { from: \"open\", to: \"mid\", needs: [answer(reviewer, empty)] }), step(\"step2\", { from: \"mid\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
                    "const tree = (seat: RunnerSeatRef): string => `${TREES}/${seat.binding.kind === \"case\" ? seat.binding.case_id : seat.seat}`;\n",
                    "const { id: _id, admitCfg: _a, dispatch: _d, resumeCmd, ...acp } = acpRuntime;\n",
                    "const wt = defineRuntime({ ...acp, id: \"acme/runtime/wt/1\", start: (i, p) => ({ ...acp.start(i, p), cwd: tree(i.seat) }), resumeCmd: (p, s, ws, c) => { const cmd = resumeCmd?.(p, s, ws); return cmd && c ? { ...cmd, cwd: tree(c.seat) } : cmd; } });\n",
                    "export const acme = defineInstallation({ name: \"acme\", runtimes: [wt], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\n",
                    "export const { declare, call } = acme;\n",
                )
            );
            fs::write(self.w.dir.join("installation.ts"), inst).unwrap();
            self.w
                .telar()
                .args(["init", "./installation.ts"])
                .assert()
                .code(0);
            let case = r#"{ kind: "open", protocol: "review", data: { title: "Review PR" } }"#;
            let cases = vec![case; cases].join(", ");
            let config = format!(
                "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{cases}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profile: {{ runtime: \"{RUNTIME}\", account: \"acct-rev\", cfg: {cfg} }} }} }} }} }} as never);\n"
            );
            fs::write(self.w.dir.join("telar.config.ts"), config).unwrap();
        }

        fn claude_home(&self, acct: &str) -> PathBuf {
            self.w.dir.join(format!("claude-{acct}"))
        }

        fn codex_home(&self, acct: &str) -> PathBuf {
            self.w.dir.join(format!("codex-{acct}"))
        }

        fn tree(&self, case: &str) -> PathBuf {
            fs::canonicalize(self.trees.join(case)).unwrap()
        }

        fn host_workspace(&self, seat: &str) -> PathBuf {
            self.w.xdg[2].join(format!("telar/acme/seat-roots/{seat}/work"))
        }

        fn claude_file(&self, acct: &str, cwd: &Path, session: &str) -> PathBuf {
            let dir: String = cwd
                .display()
                .to_string()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            assert!(dir.len() <= 200, "{dir}");
            self.claude_home(acct)
                .join("projects")
                .join(dir)
                .join(format!("{session}.jsonl"))
        }

        fn codex_file(&self, acct: &str, date: &str, session: &str) -> PathBuf {
            let ymd: Vec<&str> = date.split('-').collect();
            self.codex_home(acct)
                .join("sessions")
                .join(ymd[0])
                .join(ymd[1])
                .join(ymd[2])
                .join(format!("rollout-{date}T03-04-05-{session}.jsonl"))
        }

        fn set_writes(&self, writes: &Value) {
            let cfg = json!({
                "log": self.w.dir.join("native.jsonl").display().to_string(),
                "holdDir": hold_file_path(&self.w).parent().unwrap().display().to_string(),
                "writes": writes
            });
            fs::write(&self.native_cfg, cfg.to_string()).unwrap();
        }

        fn attach(&self, seat: &str, mode: Attach) -> Value {
            let before = self.w.payloads("work-recorded").len();
            let mut cmd = self.w.telar();
            cmd.args(["attach", seat]);
            if mode == Attach::Now {
                cmd.arg("--now");
            }
            let out = cmd.output().unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
            let works = self.w.payloads("work-recorded");
            assert!(works.len() > before);
            assert_eq!(latest_seat_held(&self.w), None);
            works.last().unwrap().clone()
        }

        fn attach_after_turn(&self, mode: Attach) -> Value {
            let sockets = socket_dir("wt-hold").unwrap();
            let hold = sockets.join("acp.sock");
            let acp_cfg = self.w.dir.join("fake-acp-cfg.json");
            let mut rcfg: Value =
                serde_json::from_str(&fs::read_to_string(&acp_cfg).unwrap()).unwrap();
            rcfg["turns"][0]["holdSocket"] = json!(hold.display().to_string());
            rcfg["turns"][0]["waitForCancel"] = json!(mode == Attach::Now);
            fs::write(&acp_cfg, rcfg.to_string()).unwrap();
            let listener = UnixListener::bind(&hold).unwrap();
            thread::scope(|s| {
                let host = s.spawn(|| self.w.host_once());
                let (prompted, _) = listener.accept().unwrap();
                let work = self.attach_past(s, prompted, mode);
                host.join().unwrap();
                work
            })
        }

        fn attach_past<'scope, 'env: 'scope>(
            &'env self,
            s: &'scope thread::Scope<'scope, 'env>,
            prompted: UnixStream,
            mode: Attach,
        ) -> Value {
            if mode == Attach::Now {
                drop(prompted);
                return self.attach("s-000001", mode);
            }
            let attach = s.spawn(move || self.attach("s-000001", mode));
            wait_for_trail_hold(&self.w);
            assert!(!self.w.dir.join("native.jsonl").exists());
            drop(prompted);
            attach.join().unwrap()
        }

        fn attach_with(&self, session: &str, writes: &[Value]) -> Value {
            self.set_writes(&json!({ session: writes }));
            self.attach("s-000001", Attach::Wait)
        }

        fn native_log(&self) -> Vec<Value> {
            read_acp_log(&self.w.dir.join("native.jsonl"))
        }

        fn assert_replay_and_continuation(&self, session: &str) {
            assert!(!hold_file_path(&self.w).exists());
            self.w.host_once();
            assert!(
                read_acp_log(&self.w.dir.join("acp.jsonl"))
                    .iter()
                    .any(|e| e["method"] == "session/load" && e["params"]["sessionId"] == session)
            );
            let replay = self.w.telar().arg("replay").output().unwrap();
            assert!(String::from_utf8_lossy(&replay.stdout).contains("REPLAY_OK"));
        }
    }

    fn write_rows(path: &Path, rows: &[Value]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body: String = rows
            .iter()
            .flat_map(|r| [r.to_string(), String::from("\n")])
            .collect();
        fs::write(path, body).unwrap();
    }

    fn claude_row(session: &str, cwd: &Path, id: &str, at: &str, usage: &Value) -> Value {
        json!({ "type": "assistant", "sessionId": session, "cwd": cwd.display().to_string(), "uuid": format!("u-{id}-{}", usage["output_tokens"]), "timestamp": at, "message": { "id": id, "model": "model-a", "usage": usage } })
    }

    fn assert_priced(work: &Value, session: &str, tokens: (u64, u64, u64), usd: f64) {
        assert_eq!(work["session"], json!(session));
        assert_eq!(work["outcome"], json!("done"));
        assert_eq!(work["profile"], json!(format!("{RUNTIME}@acct-rev")));
        let r = &work["evidence"]["readings"];
        assert_eq!(r["tokens.input"], json!(tokens.0), "{work}");
        assert_eq!(r["tokens.output"], json!(tokens.1), "{work}");
        let cache = if tokens.2 == 0 {
            Value::Null
        } else {
            json!(tokens.2)
        };
        assert_eq!(r["tokens.cacheRead"], cache, "{work}");
        assert!((r["usd"].as_f64().unwrap() - usd).abs() < 1e-12, "{work}");
    }

    fn assert_unpriced(work: &Value, why: &str) {
        assert_eq!(work["outcome"], json!("done"), "{why}");
        let r = &work["evidence"]["readings"];
        for k in ["usd", "tokens.input", "tokens.output"] {
            assert!(r[k].is_null(), "{why}: {k}: {work}");
        }
    }

    const OLD: &str = "2026-01-02T03:04:05.000Z";

    fn claude_wt(tag: &str, session: &str) -> Wt {
        let turn = json!({ "sessionId": session, "currentModelId": "model-a", "usage": { "inputTokens": 10, "outputTokens": 5 } });
        Wt::new(tag, 1, "claude-project", &turn)
    }

    fn claude_decoys(wt: &Wt, session: &str, seat_ws: &Path, tree: &Path) -> Vec<Value> {
        let big = json!({ "input_tokens": 99_999, "output_tokens": 99_999 });
        let ws_row = claude_row(session, seat_ws, "msg-decoy", "@AT", &big);
        let acct_row = claude_row(session, tree, "msg-other-acct", "@AT", &big);
        vec![
            json!({ "path": wt.claude_file("acct", seat_ws, session).display().to_string(), "rows": [ws_row] }),
            json!({ "path": wt.claude_file("other", tree, session).display().to_string(), "rows": [acct_row] }),
        ]
    }

    fn claude_interval_writes(wt: &Wt, session: &str) -> Value {
        let tree = wt.tree("c-000001");
        let file = wt.claude_file("acct", &tree, session);
        let old = json!({ "input_tokens": 9000, "output_tokens": 900 });
        write_rows(&file, &[claude_row(session, &tree, "msg-old", OLD, &old)]);
        let first =
            json!({ "input_tokens": 2000, "output_tokens": 1, "cache_read_input_tokens": 1000 });
        let last =
            json!({ "input_tokens": 2000, "output_tokens": 300, "cache_read_input_tokens": 1000 });
        let user = json!({ "type": "user", "sessionId": session, "cwd": tree.display().to_string(), "uuid": "u-user", "timestamp": "@AT", "message": { "role": "user", "content": "hi" } });
        let mut writes = claude_decoys(wt, session, &wt.host_workspace("s-000001"), &tree);
        writes.push(json!({ "path": file.display().to_string(), "rows": [
            claude_row(session, &tree, "msg-new", "@AT", &first),
            claude_row(session, &tree, "msg-new", "@AT", &last),
            claude_row(session, &tree, "msg-old", "@AT", &old),
            user
        ] }));
        json!({ session: writes })
    }

    fn assert_claude_attach_prices_its_interval(tag: &str, mode: Attach) {
        let session = "sess-claude-1";
        let wt = claude_wt(tag, session);
        let tree = wt.tree("c-000001");
        wt.set_writes(&claude_interval_writes(&wt, session));
        let work = wt.attach_after_turn(mode);
        assert_priced(&work, session, (2000, 300, 1000), 0.0075);
        let log = wt.native_log();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0]["physical"], json!(tree.display().to_string()));
        assert_ne!(
            log[0]["physical"],
            json!(wt.host_workspace("s-000001").display().to_string())
        );
        assert_eq!(
            log[0]["claude"],
            json!(wt.claude_home("acct").display().to_string())
        );
        let bg = wt.w.payloads("work-recorded");
        assert_eq!(bg.len(), 2);
        assert_eq!(
            bg[0]["outcome"],
            json!(if mode == Attach::Now {
                "cancelled"
            } else {
                "done"
            })
        );
        wt.assert_replay_and_continuation(session);
    }

    #[test]
    fn attach_prices_claude_worktree_after_waiting_for_the_turn() {
        assert_claude_attach_prices_its_interval("claude-wait", Attach::Wait);
    }

    #[test]
    fn attach_prices_claude_worktree_with_now() {
        assert_claude_attach_prices_its_interval("claude-now", Attach::Now);
    }

    const CODEX_SESSION: &str = "0199a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";

    fn codex_usage(t: [u64; 4], l: Option<[u64; 4]>) -> Value {
        let c = |v: [u64; 4]| json!({ "input_tokens": v[0], "cached_input_tokens": v[1], "output_tokens": v[2], "reasoning_output_tokens": v[3], "cache_write_input_tokens": 0 });
        let info = json!({ "total_token_usage": c(t), "last_token_usage": l.map(c), "model_context_window": 200_000 });
        json!({ "timestamp": "@AT", "type": "event_msg", "payload": { "type": "token_count", "info": info } })
    }

    fn codex_turn(cwd: &Path, at: &str) -> Value {
        json!({ "timestamp": at, "type": "turn_context", "payload": { "cwd": cwd.display().to_string(), "model": "model-a" } })
    }

    fn codex_meta(session: &str, tree: &Path, at: &str) -> Value {
        json!({ "timestamp": at, "type": "session_meta", "payload": { "id": session, "cwd": tree.display().to_string() } })
    }

    fn codex_wt(tag: &str) -> (Wt, PathBuf) {
        let turn = json!({ "sessionId": CODEX_SESSION, "currentModelId": "model-a", "usage": { "inputTokens": 10, "outputTokens": 5 } });
        let wt = Wt::new(tag, 1, "codex-rollout", &turn);
        let tree = wt.tree("c-000001");
        let file = wt.codex_file("acct", "2026-01-02", CODEX_SESSION);
        let mut base = codex_usage([1000, 200, 100, 20], Some([1000, 200, 100, 20]));
        base["timestamp"] = json!(OLD);
        let meta = codex_meta(CODEX_SESSION, &tree, OLD);
        write_rows(&file, &[meta, codex_turn(&tree, OLD), base]);
        (wt, file)
    }

    fn codex_decoys(wt: &Wt, tree: &Path) -> Vec<Value> {
        let big = codex_usage([99_999, 0, 99_999, 0], Some([99_999, 0, 99_999, 0]));
        let other = "0199a1b2-0000-7000-8000-000000000000";
        let archive = wt.codex_home("acct").join(format!(
            "sessions/archive/rollout-2026-01-02T03-04-05-{CODEX_SESSION}.jsonl"
        ));
        [
            (wt.codex_file("acct", "2026-12-13", other), other),
            (wt.codex_file("acct", "2026-01-02", &format!("x-{CODEX_SESSION}")), CODEX_SESSION),
            (wt.codex_file("other", "2026-01-02", CODEX_SESSION), CODEX_SESSION),
            (archive, CODEX_SESSION),
        ]
        .into_iter()
        .map(|(p, id)| json!({ "path": p.display().to_string(), "rows": [codex_meta(id, tree, "@AT"), codex_turn(tree, "@AT"), big] }))
        .collect()
    }

    fn codex_interval_rows(tree: &Path) -> Vec<Value> {
        let step = Some([600, 100, 80, 10]);
        vec![
            codex_turn(tree, "@AT"),
            json!({ "timestamp": "@AT", "type": "event_msg", "payload": { "type": "token_count", "info": null } }),
            codex_usage([1600, 300, 180, 30], step),
            codex_usage([1600, 300, 180, 30], step),
            codex_usage([2200, 400, 260, 40], step),
        ]
    }

    fn assert_codex_attach_prices_its_interval(tag: &str, mode: Attach) {
        let (wt, file) = codex_wt(tag);
        let tree = wt.tree("c-000001");
        let mut writes = codex_decoys(&wt, &tree);
        writes.push(
            json!({ "path": file.display().to_string(), "rows": codex_interval_rows(&tree) }),
        );
        wt.set_writes(&json!({ CODEX_SESSION: writes }));
        let work = wt.attach_after_turn(mode);
        assert_priced(&work, CODEX_SESSION, (1000, 160, 200), 0.0037);
        assert_eq!(work["evidence"]["readings"]["tokens.thought"], json!(20));
        let log = wt.native_log();
        assert_eq!(
            log[0]["codex"],
            json!(wt.codex_home("acct").display().to_string())
        );
        assert_eq!(log[0]["physical"], json!(tree.display().to_string()));
        wt.assert_replay_and_continuation(CODEX_SESSION);
    }

    #[test]
    fn attach_prices_codex_dated_session_from_a_prior_date_after_waiting() {
        assert_codex_attach_prices_its_interval("codex-wait", Attach::Wait);
    }

    #[test]
    fn attach_prices_codex_dated_session_with_now() {
        assert_codex_attach_prices_its_interval("codex-now", Attach::Now);
    }

    fn seat_sessions(wt: &Wt) -> [(String, String); 2] {
        let works = wt.w.payloads("work-recorded");
        let of = |case: &str| {
            let w = works.iter().find(|w| w["cases"] == json!([case])).unwrap();
            w["session"].as_str().unwrap().to_owned()
        };
        [
            (String::from("s-000001"), of("c-000001")),
            (String::from("s-000002"), of("c-000002")),
        ]
    }

    #[test]
    fn attach_isolation_two_worktrees_share_one_claude_profile() {
        let by_seat = json!({ "acme/s-000001": "sess-wt-a", "acme/s-000002": "sess-wt-b" });
        let answers = json!({ "acme/s-000001": "c-000001", "acme/s-000002": "c-000002" });
        let turn = json!({ "sessionBySeat": by_seat, "answerBySeat": answers, "currentModelId": "model-a", "usage": { "inputTokens": 10, "outputTokens": 5 } });
        let wt = Wt::new("claude-two", 2, "claude-project", &turn);
        wt.w.host_once();
        let sessions = seat_sessions(&wt);
        let trees = [wt.tree("c-000001"), wt.tree("c-000002")];
        assert_eq!(trees[1], fs::canonicalize(wt.w.dir.join("real-2")).unwrap());
        let mut writes = json!({});
        for (((seat, sess), tree), n) in sessions
            .iter()
            .zip(&trees)
            .zip([(1000_u64, 100_u64), (3000, 300)])
        {
            let file = wt.claude_file("acct", tree, sess);
            write_rows(&file, &[]);
            let usage = json!({ "input_tokens": n.0, "output_tokens": n.1 });
            let mut list = claude_decoys(&wt, sess, &wt.host_workspace(seat), tree);
            list.push(json!({ "path": file.display().to_string(), "rows": [claude_row(sess, tree, &format!("m-{sess}"), "@AT", &usage)] }));
            writes[sess.as_str()] = json!(list);
        }
        wt.set_writes(&writes);
        let a = wt.attach(&sessions[0].0, Attach::Wait);
        let b = wt.attach(&sessions[1].0, Attach::Wait);
        assert_priced(&a, &sessions[0].1, (1000, 100, 0), 0.003);
        assert_priced(&b, &sessions[1].1, (3000, 300, 0), 0.009);
        assert!(a["evidence"]["readings"]["tokens.cacheRead"].is_null());
        assert_eq!(a["cases"], json!(["c-000001"]));
        assert_eq!(b["cases"], json!(["c-000002"]));
        let log = wt.native_log();
        assert_eq!(log[0]["physical"], json!(trees[0].display().to_string()));
        assert_eq!(log[1]["physical"], json!(trees[1].display().to_string()));
    }

    fn unpriced_round(wt: &Wt, why: &str, writes: &Value) {
        wt.set_writes(writes);
        assert_unpriced(&wt.attach("s-000001", Attach::Wait), why);
    }

    #[test]
    fn attach_unpriced_claude_evidence_stays_visible_and_never_guessed() {
        let session = "sess-claude-u";
        let wt = claude_wt("claude-unpriced", session);
        wt.w.host_once();
        let tree = wt.tree("c-000001");
        let file = wt.claude_file("acct", &tree, session);
        let path = file.display().to_string();
        let ok = json!({ "input_tokens": 100, "output_tokens": 10 });
        let row = |id: &str| claude_row(session, &tree, id, "@AT", &ok);
        let to = |mode: &str, raw: &str, rows: Vec<Value>| json!({ session: [{ "path": path, "mode": mode, "raw": raw, "rows": rows }] });
        assert!(wt.attach("s-000001", Attach::Wait)["evidence"].is_null());
        let user =
            json!({ "type": "user", "sessionId": session, "timestamp": "@AT", "uuid": "u-1" });
        wt.set_writes(&to("a", "", vec![user]));
        assert!(wt.attach("s-000001", Attach::Wait)["evidence"].is_null());
        let mut other_session = row("m-1");
        other_session["sessionId"] = json!("sess-elsewhere");
        unpriced_round(
            &wt,
            "session",
            &to("a", "", vec![row("m-2"), other_session]),
        );
        let mut other_cwd = row("m-3");
        other_cwd["cwd"] = json!("/elsewhere");
        unpriced_round(&wt, "cwd", &to("a", "", vec![other_cwd]));
        let replaced: Vec<Value> = (4..12).map(|n| row(&format!("m-{n}"))).collect();
        unpriced_round(&wt, "replaced", &to("w", "", replaced));
        unpriced_round(&wt, "truncated", &to("w", "", vec![]));
        fs::write(&file, "{\"type\":\"user\"").unwrap();
        unpriced_round(&wt, "incomplete", &to("a", "}\n", vec![row("m-16")]));
        let mut bad = row("m-17");
        bad["message"]["usage"]["input_tokens"] = json!(-5);
        unpriced_round(&wt, "malformed", &to("a", "", vec![bad]));
        let priced = wt.attach_with(session, &[json!({ "path": path, "rows": [row("m-18")] })]);
        assert_priced(&priced, session, (100, 10, 0), 0.0003);
    }

    #[test]
    fn attach_unpriced_codex_evidence_stays_visible_and_never_guessed() {
        let (wt, file) = codex_wt("codex-unpriced");
        wt.w.host_once();
        let tree = wt.tree("c-000001");
        let path = file.display().to_string();
        let w = |rows: Vec<Value>| json!({ CODEX_SESSION: [{ "path": path, "rows": rows }] });
        unpriced_round(
            &wt,
            "reset",
            &w(vec![codex_usage([10, 0, 1, 0], Some([10, 0, 1, 0]))]),
        );
        let cfg = fs::read_to_string(&file).unwrap();
        let reset_free: String = cfg.lines().take(3).flat_map(|l| [l, "\n"]).collect();
        fs::write(&file, &reset_free).unwrap();
        unpriced_round(
            &wt,
            "last disagrees",
            &w(vec![codex_usage([1600, 300, 180, 30], Some([1, 0, 1, 0]))]),
        );
        fs::write(&file, &reset_free).unwrap();
        let mut moved = codex_turn(&tree, "@AT");
        moved["payload"]["cwd"] = json!("/elsewhere");
        unpriced_round(
            &wt,
            "turn cwd",
            &w(vec![moved, codex_usage([1600, 300, 180, 30], None)]),
        );
        fs::write(&file, &reset_free).unwrap();
        let twin = wt.codex_file("acct", "2026-01-03", CODEX_SESSION);
        write_rows(&twin, &[]);
        unpriced_round(
            &wt,
            "two candidates",
            &w(vec![codex_usage([1600, 300, 180, 30], None)]),
        );
        fs::remove_file(&twin).unwrap();
        fs::write(&file, &reset_free).unwrap();
        let priced = wt.attach_with(
            CODEX_SESSION,
            &[json!({ "path": path, "rows": [codex_usage([1600, 300, 180, 30], None)] })],
        );
        assert_priced(&priced, CODEX_SESSION, (500, 80, 100), 0.00185);
    }

    #[test]
    fn attach_unpriced_codex_session_meta_must_name_the_session_and_cwd() {
        let (wt, file) = codex_wt("codex-meta");
        wt.w.host_once();
        let raw = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            raw.replace(CODEX_SESSION, "0199ffff-0000-7000-8000-000000000000"),
        )
        .unwrap();
        let rows = codex_interval_rows(&wt.tree("c-000001"));
        let path = file.display().to_string();
        unpriced_round(
            &wt,
            "meta id",
            &json!({ CODEX_SESSION: [{ "path": path, "rows": rows }] }),
        );
        assert_eq!(wt.native_log().len(), 1);
    }

    #[test]
    fn attach_unpriced_launch_failure_records_no_row() {
        let wt = claude_wt("claude-launch-fail", "sess-claude-f");
        wt.w.host_once();
        fs::remove_file(wt.w.bin.join("fake-native")).unwrap();
        let works = wt.w.payloads("work-recorded").len();
        let out = wt.w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(!out.status.success());
        assert!(
            combined_out(&out).contains("ATTACH_FAILED"),
            "{}",
            combined_out(&out)
        );
        assert_eq!(wt.w.payloads("work-recorded").len(), works);
        assert_eq!(latest_seat_held(&wt.w), None);
    }
}
