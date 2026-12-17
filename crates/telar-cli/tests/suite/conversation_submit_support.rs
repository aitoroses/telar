#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod support {
    use crate::acp_runtime::tests::{
        read_acp_log, run_session_pass, telar_bin_str, world_watch_env, write_exec,
    };
    use crate::attach::tests::{combined_out, mkfifo, write_fake_resume};
    use crate::conversation_kit::Keys;
    use crate::host_runners::tests::World;
    use crate::support::telar_process;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use telar_cli::cli::{Binding, ConversationRequests, HostSession, Receipt, RequestStatus};
    use telar_core::protocol::sha256_hex;
    use telar_core::world::{ManualClock, TimestampMs};

    pub(crate) const SEAT: &str = "s-000001";
    pub(crate) const CHAT: &str = "acme/surface/chat/1";
    pub(crate) const TERMINAL: &str = "telar.std/surface/terminal/1";
    pub(crate) const RUNTIME_ID: &str = "acme/runtime/submit-acp/1";
    pub(crate) const PROFILE_A: &str = "acme/runtime/submit-acp/1@acct-a";
    pub(crate) const PROFILE_B: &str = "acme/runtime/submit-acp/1@acct-b";
    pub(crate) const SESSION: &str = "sess-submit-1";
    pub(crate) const PREFIX: &str = "RUNTIME_PREFIX_MARKER";
    pub(crate) const T0: i64 = 1_700_000_000_000;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Mode {
        Live,
        Turn,
    }

    impl Mode {
        pub(crate) const ALL: [Self; 2] = [Self::Live, Self::Turn];

        pub(crate) const fn as_str(self) -> &'static str {
            match self {
                Self::Live => "live",
                Self::Turn => "turn",
            }
        }
    }

    const SUBMIT_INST: &str = r#"import { ack, answer, contract, defineClass, defineInstallation, defineRuntime, defineSurface, fields, guide, installation, message, protocol, role, step, t } from "telar/spec";
import { acpRuntime, terminalSurface } from "telar/std";
const reviewer = role("reviewer", { view: "all" });
const owner = role("owner", { view: "all" });
const ops = defineClass("ops", { authorized: [reviewer, owner] });
const empty = contract("empty", {});
const note = message("note", {
  payload: contract("note-p", { text: t.string({ nonEmpty: true }) }),
  template: (p) => guide`Note: ${p.text}`,
  ack: ack.none(),
});
const review = protocol("review", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["open", "waiting", "reopened", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("initial", { from: "open", to: "waiting", needs: [answer(reviewer, empty)] }),
    step("reopen", { from: "waiting", to: "reopened", needs: [answer(owner, empty)] }),
    step("finish", { from: "reopened", to: "done", needs: [answer(reviewer, empty)] }),
  ],
});
const { id: _id, ...acp } = acpRuntime;
const submitAcp = defineRuntime({
  ...acp,
  id: "acme/runtime/submit-acp/1",
  start(input, grants) {
    const started = acpRuntime.start(input, grants);
    const debts = Array.isArray(input.debts) ? input.debts.length : -1;
    const env = { ...(started.env ?? {}), SUBMIT_TEST_DEBTS: String(debts) };
    return { ...started, env, promptPrefix: `RUNTIME_PREFIX_MARKER:debts=${debts}` };
  },
});
const chat = defineSurface({
  id: "acme/surface/chat/1",
  mode: "conversation",
  conversation: 1,
  cfg: terminalSurface.cfg,
  inbox: terminalSurface.inbox,
  attach: () => ({ mode: "conversation" }),
});
export const acme = defineInstallation({
  name: "acme",
  runtimes: [acpRuntime, submitAcp],
  surfaces: [chat],
  spec: () => installation({
    name: "acme",
    roles: [reviewer, owner],
    classes: [ops],
    protocols: [review],
    messages: [note],
    root: review,
    roster: {
      seating: {},
      caps: {},
      bindings: { reviewer: { by: "case" }, owner: { by: "all" } },
    },
  }),
});
export const { declare, call } = acme;
"#;

    const SUBMIT_ACP_PY: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys

cfg_path = sys.argv[1]
cfg = json.load(open(cfg_path, encoding="utf-8"))
log_path = cfg["log"]
idx_path = cfg["indexFile"]

def log(obj):
    obj["pid"] = os.getpid()
    obj["debtsEnv"] = os.environ.get("SUBMIT_TEST_DEBTS", "")
    with open(log_path, "a", encoding="utf-8") as out:
        out.write(json.dumps(obj) + "\n")

def next_script():
    idx = 0
    if os.path.exists(idx_path):
        idx = int(open(idx_path, encoding="utf-8").read().strip() or "0")
    with open(idx_path, "w", encoding="utf-8") as f:
        f.write(str(idx + 1))
    turns = cfg.get("turns", [])
    return turns[idx] if idx < len(turns) else (turns[-1] if turns else {})

def peek_script():
    idx = 0
    if os.path.exists(idx_path):
        idx = int(open(idx_path, encoding="utf-8").read().strip() or "0")
    turns = cfg.get("turns", [])
    return turns[idx] if idx < len(turns) else (turns[-1] if turns else {})

def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def wait_release_watching(rel):
    import select
    fd = os.open(rel, os.O_RDONLY | os.O_NONBLOCK)
    keep = os.open(rel, os.O_WRONLY | os.O_NONBLOCK)
    while True:
        ready, _, _ = select.select([fd, 0], [], [])
        if 0 in ready:
            chunk = os.read(0, 65536).decode("utf-8")
            for line in chunk.splitlines():
                if line.strip():
                    msg = json.loads(line)
                    log({"method": msg.get("method"), "params": msg.get("params", {})})
        if fd in ready:
            try:
                if os.read(fd, 3):
                    break
            except BlockingIOError:
                pass
    os.close(keep)
    os.close(fd)


def base36(n):
    if n == 0:
        return "0"
    digits = "0123456789abcdefghijklmnopqrstuvwxyz"
    out = []
    while n > 0:
        n, rem = divmod(n, 36)
        out.append(digits[rem])
    return "".join(reversed(out))

def claude_project_dir(cwd):
    slug = "".join(c if c.isascii() and c.isalnum() else "-" for c in cwd)
    if len(slug) <= 200:
        return slug
    h = 0
    for ch in cwd:
        h = (h * 31 + ord(ch)) & 0xFFFFFFFF
    if h >= 0x80000000:
        h -= 0x100000000
    return f"{slug[:200]}-{base36(abs(h))}"

def transcript_file(sid):
    root = os.environ.get("CLAUDE_CONFIG_DIR")
    if not root:
        return None
    cwd = os.path.realpath(os.getcwd())
    d = os.path.join(root, "projects", claude_project_dir(cwd))
    os.makedirs(d, exist_ok=True)
    return (cwd, os.path.join(d, f"{sid}.jsonl"))

def append_transcript(rows, sid):
    info = transcript_file(sid)
    if not info or not rows:
        return
    cwd, path = info
    with open(path, "a", encoding="utf-8") as out:
        for row in rows:
            if row.get("kind") == "assistant":
                rec = {
                    "sessionId": sid,
                    "cwd": cwd,
                    "timestamp": "2026-12-14T10:00:00.000Z",
                    "type": "assistant",
                    "uuid": row["uuid"],
                    "message": {
                        "id": row.get("msgId", "msg-1"),
                        "role": "assistant",
                        "content": [{"type": "text", "text": row["text"]}],
                    },
                }
            else:
                rec = {
                    "sessionId": sid,
                    "cwd": cwd,
                    "timestamp": "2026-12-14T10:00:00.000Z",
                    "type": "user",
                    "uuid": row["uuid"],
                    "message": {"role": "user", "content": row["text"]},
                }
            out.write(json.dumps(rec) + "\n")
        out.flush()

def append_raw(raw_text, sid):
    info = transcript_file(sid)
    if not info or not raw_text:
        return
    _, path = info
    with open(path, "a", encoding="utf-8") as out:
        out.write(raw_text)
        out.flush()

sid = cfg.get("sessionId", "sess-submit-1")
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    params = msg.get("params", {})
    log({"method": m, "params": params})
    if m == "initialize":
        send({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}})
    elif m == "session/new":
        by_seat = cfg.get("sessionBySeat", {})
        seat_key = os.environ.get("TELAR_SEAT", "")
        s = peek_script()
        sid = by_seat.get(seat_key, s.get("sessionId", sid))
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": sid, "models": {"currentModelId": "model-a"}}})
    elif m == "session/load":
        s = peek_script()
        sid = s.get("loadSessionId", params.get("sessionId", sid))
        lready, lrel = s.get("loadReadyFile"), s.get("loadReleaseFifo")
        if lready and lrel and not os.path.exists(lready):
            with open(lready, "w", encoding="utf-8") as w:
                w.write("go\n")
            with open(lrel, "rb") as r:
                r.read(3)
        send({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": sid, "models": {"currentModelId": "model-a"}}})
    elif m == "session/prompt":
        s = next_script()
        if s.get("appendRaw"):
            append_raw(s["appendRaw"], sid)
        if s.get("appendRows"):
            append_transcript(s["appendRows"], sid)
        ready, rel = s.get("readyFile"), s.get("releaseFifo")
        if ready and rel:
            tmp = f"{ready}.tmp.{os.getpid()}"
            with open(tmp, "w", encoding="utf-8") as w:
                w.write("go\n")
                w.flush()
            os.replace(tmp, ready)
            if s.get("watchCancel"):
                wait_release_watching(rel)
            else:
                with open(rel, "rb") as r:
                    r.read(3)
        if s.get("answerCase"):
            ans = cfg["answerFile"]
            with open(ans, "w", encoding="utf-8") as af:
                json.dump({}, af)
            subprocess.run([cfg["telarBin"], "answer", s["answerCase"], ans], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
        if s.get("askQuestion"):
            env = dict(os.environ)
            env["XDG_CONFIG_HOME"], env["XDG_DATA_HOME"], env["XDG_STATE_HOME"] = cfg["xdg"]
            subprocess.run([cfg["telarBin"], "ask", s["askQuestion"]], cwd=cfg["teamDir"], env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=True)
        if s.get("appendAfterRows"):
            append_transcript(s["appendAfterRows"], sid)
        if s.get("failCode") is not None:
            err = {"code": s["failCode"], "message": s.get("failReason", "error")}
            if "failData" in s:
                err["data"] = s["failData"]
            send({"jsonrpc": "2.0", "id": mid, "error": err})
            continue
        res = {"stopReason": s.get("stopReason", "end_turn")}
        if "usage" in s:
            res["usage"] = s["usage"]
        if "retryAfter" in s:
            res["retryAfter"] = s["retryAfter"]
        if "reason" in s:
            res["reason"] = s["reason"]
        send({"jsonrpc": "2.0", "id": mid, "result": res})
"#;

    pub(crate) fn binding_for(profile: &str, session: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: String::from(SEAT),
            generation: sha256_hex(&format!("{profile}\0{session}")),
        }
    }

    pub(crate) fn binding() -> Binding {
        binding_for(PROFILE_A, SESSION)
    }

    pub(crate) fn pricing() -> Value {
        json!({ "model-a": { "input": 1000, "output": 2000 } })
    }

    pub(crate) fn unit_usage() -> Value {
        json!({ "inputTokens": 1000, "outputTokens": 500 })
    }

    pub(crate) fn write_submit_acp(
        w: &World,
        name: &str,
        log: &Path,
        turns: &Value,
    ) -> (String, String) {
        write_submit_acp_cfg(w, name, log, turns, &json!({}))
    }

    pub(crate) fn write_submit_acp_cfg(
        w: &World,
        name: &str,
        log: &Path,
        turns: &Value,
        session_by_seat: &Value,
    ) -> (String, String) {
        let exe = w.bin.join(format!("acp-{name}"));
        write_exec(&exe, SUBMIT_ACP_PY);
        let idx = w.dir.join(format!("acp-{name}.idx"));
        let ans = w.dir.join(format!("ans-{name}.json"));
        let script = json!({
            "log": log.display().to_string(),
            "indexFile": idx.display().to_string(),
            "answerFile": ans.display().to_string(),
            "teamDir": w.dir.display().to_string(),
            "xdg": [
                w.xdg[0].display().to_string(),
                w.xdg[1].display().to_string(),
                w.xdg[2].display().to_string(),
            ],
            "telarBin": telar_bin_str(),
            "sessionId": SESSION,
            "sessionBySeat": session_by_seat,
            "turns": turns,
        });
        let cfg = w.dir.join(format!("acp-{name}.json"));
        fs::write(&cfg, serde_json::to_string_pretty(&script).unwrap()).unwrap();
        (exe.display().to_string(), cfg.display().to_string())
    }

    pub(crate) fn profile_cfg(
        w: &World,
        acp: &(String, String),
        resume: &(String, String),
    ) -> Value {
        json!({
            "executable": acp.0,
            "args": [acp.1],
            "pricing": pricing(),
            "env": { "CLAUDE_CONFIG_DIR": w.dir.join("claude").display().to_string() },
            "transcriptLayout": "claude-project",
            "resumeCmd": [resume.0, resume.1, "{session}"]
        })
    }

    pub(crate) fn base36(mut n: u32) -> String {
        const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        if n == 0 {
            return String::from("0");
        }
        let mut out = Vec::new();
        while n > 0 {
            let rem = usize::try_from(n % 36).unwrap();
            out.push(DIGITS[rem]);
            n /= 36;
        }
        out.reverse();
        String::from_utf8(out).unwrap()
    }

    pub(crate) fn claude_project_dir(cwd: &str) -> String {
        let dir: String = cwd
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        if dir.len() <= 200 {
            return dir;
        }
        let mut h: i32 = 0;
        for unit in cwd.encode_utf16() {
            h = h.wrapping_mul(31).wrapping_add(i32::from(unit));
        }
        let prefix: String = dir.chars().take(200).collect();
        format!("{prefix}-{}", base36(h.unsigned_abs()))
    }

    pub(crate) fn write_config_profiles(
        w: &World,
        mode: Mode,
        profiles: &[(&str, Value)],
        extra_seating: &str,
    ) {
        write_config_cases(w, mode, profiles, extra_seating, 1);
    }

    pub(crate) fn write_config_cases(
        w: &World,
        mode: Mode,
        profiles: &[(&str, Value)],
        extra_seating: &str,
        case_count: usize,
    ) {
        let list: Vec<String> = profiles
            .iter()
            .map(|(acct, cfg)| {
                format!("{{ runtime: \"{RUNTIME_ID}\", account: \"{acct}\", cfg: {cfg} }}")
            })
            .collect();
        let cases: Vec<String> = (1..=case_count)
            .map(|i| {
                format!(
                    "{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Submit {i}\" }} }}"
                )
            })
            .collect();
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 250, initialCases: [{}], seating: {{ {extra_seating} roles: {{ owner: {{ manual: true }}, reviewer: {{ mode: \"{}\", surface: \"{CHAT}\", profiles: [{}] }} }} }} }} as never);\n",
            cases.join(", "),
            mode.as_str(),
            list.join(", ")
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    pub(crate) struct SubmitRig {
        pub(crate) w: World,
        pub(crate) keys: Keys,
        pub(crate) host: Option<HostSession>,
        pub(crate) clock: ManualClock,
        pub(crate) at: i64,
        pub(crate) acp_log: PathBuf,
        pub(crate) fifos: (PathBuf, PathBuf),
    }

    impl SubmitRig {
        pub(crate) fn new(tag: &str, mode: Mode, turns: &Value) -> Self {
            Self::with_profiles(tag, mode, turns, None, "")
        }

        pub(crate) fn with_profiles(
            tag: &str,
            mode: Mode,
            turns_a: &Value,
            turns_b: Option<&Value>,
            extra_seating: &str,
        ) -> Self {
            let full_tag = format!("{tag}-{}", mode.as_str());
            let w = World::new(&full_tag);
            fs::write(w.dir.join("installation.ts"), SUBMIT_INST).unwrap();
            w.telar()
                .args(["init", "./installation.ts"])
                .assert()
                .code(0);
            let acp_log = w.dir.join("acp-a.jsonl");
            let acp_a = write_submit_acp(&w, "a", &acp_log, turns_a);
            let fifos = (w.dir.join("enter.fifo"), w.dir.join("release.fifo"));
            mkfifo(&fifos.0);
            mkfifo(&fifos.1);
            let resume = write_fake_resume(
                &w,
                &json!({
                    "log": w.dir.join("resume.jsonl").display().to_string(),
                    "enterFifo": fifos.0.display().to_string(),
                    "releaseFifo": fifos.1.display().to_string(),
                }),
            );
            let mut profiles = vec![("acct-a", profile_cfg(&w, &acp_a, &resume))];
            if let Some(tb) = turns_b {
                let log_b = w.dir.join("acp-b.jsonl");
                let acp_b = write_submit_acp(&w, "b", &log_b, tb);
                profiles.push(("acct-b", profile_cfg(&w, &acp_b, &resume)));
            }
            write_config_profiles(&w, mode, &profiles, extra_seating);
            w.telar().arg("check").assert().code(0);
            let mut rig = Self {
                keys: Keys::new(&format!("{full_tag}-keys")),
                host: None,
                clock: ManualClock::new(TimestampMs::new(T0)),
                at: T0,
                acp_log,
                fifos,
                w,
            };
            rig.open_joined();
            rig
        }

        pub(crate) fn open_joined(&mut self) {
            self.host = None;
            let mut host = HostSession::open(world_watch_env(&self.w))
                .unwrap()
                .join_turns();
            host.enable_conversation_submit(&self.keys.host);
            self.host = Some(host);
        }

        pub(crate) fn open_joined_disabled(&mut self) {
            self.host = None;
            let host = HostSession::open(world_watch_env(&self.w))
                .unwrap()
                .join_turns();
            self.host = Some(host);
        }

        pub(crate) fn open_async(&mut self) {
            self.host = None;
            let mut host = HostSession::open(world_watch_env(&self.w)).unwrap();
            host.enable_conversation_submit(&self.keys.host);
            self.host = Some(host);
        }

        pub(crate) fn host(&mut self) -> &mut HostSession {
            self.host.as_mut().unwrap()
        }

        pub(crate) fn pass(&mut self) -> String {
            self.pass_by(1_000)
        }

        pub(crate) fn pass_by(&mut self, delta_ms: i64) -> String {
            self.at = self.at.checked_add(delta_ms).unwrap();
            let host = self.host.as_mut().unwrap();
            run_session_pass(host, &mut self.clock, self.at).1
        }

        pub(crate) fn pass_raw(&mut self) -> Result<String, String> {
            self.at = self.at.checked_add(1_000).unwrap();
            self.clock.set(TimestampMs::new(self.at));
            let mut err = Vec::new();
            let host = self.host.as_mut().unwrap();
            host.run_pass_with_clock(&self.clock, &mut err)?;
            Ok(String::from_utf8_lossy(&err).into_owned())
        }

        pub(crate) fn submit(&mut self, id: &str, text: &str) -> Result<Receipt, String> {
            let keys = self.keys.host.clone();
            self.host().submit_request(&keys, (&binding(), id), text)
        }

        pub(crate) fn status(&mut self, id: &str) -> Option<RequestStatus> {
            self.host().request_status(&binding(), id).unwrap()
        }

        pub(crate) fn journal_receipt(&self, id: &str) -> Option<Receipt> {
            ConversationRequests::open(&self.state(), "acme")
                .status(&binding(), id)
                .unwrap()
        }

        pub(crate) fn state(&self) -> PathBuf {
            self.w.xdg[2].join("telar/acme")
        }

        pub(crate) fn acp_events(&self) -> Vec<Value> {
            read_acp_log(&self.acp_log)
        }

        pub(crate) fn prompt_events(&self) -> Vec<Value> {
            self.acp_events()
                .into_iter()
                .filter(|e| e["method"] == "session/prompt")
                .collect()
        }

        pub(crate) fn method_count(&self, method: &str) -> usize {
            self.acp_events()
                .iter()
                .filter(|e| e["method"] == method)
                .count()
        }

        pub(crate) fn works(&self) -> Vec<Value> {
            self.w.payloads("work-recorded")
        }

        pub(crate) fn total_usd(&self) -> f64 {
            self.works()
                .iter()
                .filter_map(|w| w["evidence"]["readings"]["usd"].as_f64())
                .sum()
        }

        pub(crate) fn transcript_path(&self) -> PathBuf {
            let cwd = self.seat_cwd();
            let slug = claude_project_dir(&cwd);
            let dir = self.w.dir.join("claude/projects").join(slug);
            fs::create_dir_all(&dir).unwrap();
            dir.join(format!("{SESSION}.jsonl"))
        }

        pub(crate) fn seat_cwd(&self) -> String {
            let work = self.state().join(format!("seat-roots/{SEAT}/work"));
            fs::canonicalize(work).unwrap().display().to_string()
        }

        pub(crate) fn append_user_row(&self, uuid: &str, text: &str) {
            let work = self.state().join(format!("seat-roots/{SEAT}/work"));
            let cwd = fs::canonicalize(work).unwrap().display().to_string();
            let path = self.transcript_path();
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .unwrap();
            let row = json!({
                "sessionId": SESSION,
                "cwd": cwd,
                "timestamp": "2026-12-14T10:00:00.000Z",
                "type": "user",
                "uuid": uuid,
                "message": { "role": "user", "content": text },
            });
            writeln!(f, "{row}").unwrap();
            f.flush().unwrap();
        }

        pub(crate) fn answer_as_reviewer(&self) {
            let ans = self.w.dir.join("rev-ans.json");
            fs::write(&ans, "{}").unwrap();
            let out = self
                .w
                .telar()
                .env("TELAR_SEAT", format!("acme/{SEAT}"))
                .args(["answer", "c-000001"])
                .arg(&ans)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
        }

        pub(crate) fn reopen_case_as_owner(&self) {
            let ans = self.w.dir.join("owner-ans.json");
            fs::write(&ans, "{}").unwrap();
            let out = self
                .w
                .telar()
                .env("TELAR_SEAT", "acme/s-000002")
                .args(["answer", "c-000001"])
                .arg(&ans)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
        }

        pub(crate) fn send_message_to_reviewer(&self, body: &str) {
            let msg = self.w.dir.join("msg.json");
            let payload = json!({ "to": "reviewer", "kind": "note", "payload": { "text": body } });
            fs::write(&msg, payload.to_string()).unwrap();
            let out = self
                .w
                .telar()
                .args(["send", "c-000001"])
                .arg(&msg)
                .args(["--as", "owner"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", combined_out(&out));
        }
    }

    pub(crate) fn prompt_text(event: &Value) -> String {
        event["params"]["prompt"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("")
    }

    pub(crate) fn make_idle_seat(tag: &str, mode: Mode, extra_turns: Vec<Value>) -> SubmitRig {
        let mut turns = vec![json!({
            "sessionId": SESSION,
            "usage": unit_usage(),
        })];
        turns.extend(extra_turns);
        let mut rig = SubmitRig::new(tag, mode, &json!(turns));
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 1);
        assert_eq!(rig.works().len(), 1);
        rig.answer_as_reviewer();
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 1);
        rig
    }

    pub(crate) fn attach_fails_with(rig: &SubmitRig, args: &[&str], needle: &str) {
        let out = rig.w.telar().args(args).output().unwrap();
        let text = combined_out(&out);
        assert!(!out.status.success(), "{text}");
        assert!(text.contains(needle), "expected {needle} in: {text}");
    }

    pub(crate) fn run_once_cli(rig: &SubmitRig, args: &[&str], creds: Option<&Path>) {
        let mut cmd = telar_process();
        cmd.args(args)
            .current_dir(&rig.w.dir)
            .env("PATH", format!("{}:/usr/bin:/bin", rig.w.bin.display()))
            .env("XDG_CONFIG_HOME", &rig.w.xdg[0])
            .env("XDG_DATA_HOME", &rig.w.xdg[1])
            .env("XDG_STATE_HOME", &rig.w.xdg[2]);
        match creds {
            Some(dir) => {
                cmd.env("TELAR_CONVERSATION_CREDENTIALS", dir);
            }
            None => {
                cmd.env_remove("TELAR_CONVERSATION_CREDENTIALS");
            }
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
    }

    pub(crate) fn work_ids(rig: &SubmitRig) -> Vec<String> {
        rig.works()
            .iter()
            .filter_map(|w| w["work_id"].as_str().map(str::to_owned))
            .collect()
    }

    pub(crate) fn work_outcomes(rig: &SubmitRig) -> Vec<String> {
        rig.works()
            .iter()
            .filter_map(|w| w["outcome"].as_str().map(str::to_owned))
            .collect()
    }

    pub(crate) fn assert_usd_close(got: f64, expected: f64) {
        assert!(
            (got - expected).abs() < 1e-6,
            "expected USD {expected}, got {got}"
        );
    }

    pub(crate) fn copy_trail_files(state: &Path, dst: &Path) {
        fs::create_dir_all(dst).unwrap();
        for name in ["trail.sqlite", "trail.sqlite-wal", "trail.sqlite-shm"] {
            let src = state.join(name);
            if src.exists() {
                fs::copy(&src, dst.join(name)).unwrap();
            }
        }
    }

    fn ready_marker_present(ready: &Path) -> bool {
        fs::read_to_string(ready).ok().as_deref() == Some("go\n")
    }

    pub(crate) fn try_wait_for_prompt_ready(
        rig: &mut SubmitRig,
        ready: &Path,
    ) -> Result<(), String> {
        if ready_marker_present(ready) {
            return Ok(());
        }
        let exited = rig
            .host()
            .wait_for_turn_until(|| ready_marker_present(ready));
        if ready_marker_present(ready) {
            return Ok(());
        }
        if exited {
            let err = rig.pass();
            return Err(format!(
                "worker exited before publishing ready marker {}: err={err:?} events={:?}",
                ready.display(),
                rig.acp_events()
            ));
        }
        Err(format!(
            "no worker running while waiting for ready marker {}: events={:?}",
            ready.display(),
            rig.acp_events()
        ))
    }

    pub(crate) fn wait_for_prompt_ready(rig: &mut SubmitRig, ready: &Path) {
        if let Err(msg) = try_wait_for_prompt_ready(rig, ready) {
            panic!("{msg}");
        }
    }

    pub(crate) fn restore_trail_files(src: &Path, state: &Path) {
        for name in ["trail.sqlite", "trail.sqlite-wal", "trail.sqlite-shm"] {
            let dst = state.join(name);
            if dst.exists() {
                drop(fs::remove_file(&dst));
            }
            let saved = src.join(name);
            if saved.exists() {
                fs::copy(&saved, &dst).unwrap();
            }
        }
    }
}
