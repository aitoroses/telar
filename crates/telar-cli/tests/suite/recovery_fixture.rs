#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod tests {
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use telar_cli::cli::{HostSession, WatchEnv};
    use telar_core::case::Engine;
    use telar_core::protocol::{NonEmptyString, ValidatorRegistry};
    use telar_core::seat::SeatId;
    use telar_core::trail::{Work, WorkOutcome};
    use telar_core::world::{
        AllowedCommand, GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs,
    };
    use telar_powers::files::FilesPower;
    use telar_powers::process::{GrantedStdioProcess, ProcessPower, is_pgid_gone};
    use telar_std::host::format_utc_iso;
    use telar_store::sqlite::SqliteTrailStore;

    pub(crate) const T0: i64 = 1_797_069_600_000;
    pub(crate) const TA: i64 = T0 + 300_000;
    pub(crate) const TB: i64 = T0 + 600_000;
    pub(crate) const SEAT: &str = "s-000001";
    pub(crate) const PROFILE_A: &str = "telar.std/runtime/acp/1@acct-a";

    const FAKE_ACP_PY: &str = r#"#!/usr/bin/env python3
import json, os, sys
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
cnt_path = cfg["counter"] + "." + os.environ.get("TELAR_SEAT", "").replace("/", "_")
idx = int(open(cnt_path).read().strip()) if os.path.exists(cnt_path) else 0
turn = cfg["turns"][min(idx, len(cfg["turns"]) - 1)]
sid = cfg["session"]
models = {"currentModelId": "model-a"}
def log(method):
    with open(cfg["log"], "a", encoding="utf-8") as out:
        out.write(json.dumps({"session": sid, "method": method, "seat": os.environ.get("TELAR_SEAT")}) + "\n")
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        res = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
    elif m == "session/new":
        res = {"models": models} if cfg.get("noSession") else {"sessionId": sid, "models": models}
    elif m == "session/load":
        sid = msg["params"]["sessionId"]
        res = {"sessionId": sid, "models": models}
    elif m == "session/prompt":
        open(cnt_path + ".tmp", "w").write(str(idx + 1))
        os.replace(cnt_path + ".tmp", cnt_path)
        res = {"stopReason": turn.get("stopReason", "end_turn"), "usage": turn["usage"]}
        if "retryAfter" in turn:
            res["retryAfter"] = turn["retryAfter"]
    else:
        continue
    log(m)
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
"#;

    const INSTALLATION: &str = "import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from \"telar/spec\";\nimport { acpRuntime } from \"telar/std\";\nconst reviewer = role(\"reviewer\", { view: \"all\" });\nconst ops = defineClass(\"ops\", { authorized: [reviewer] });\nconst empty = contract(\"empty\", {});\nconst review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\nexport const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\nexport const { declare, call } = acme;\n";

    pub(crate) type AcpFact<'a> = (&'a str, &'a str, WorkOutcome);

    pub(crate) struct Team {
        pub(crate) w: World,
    }

    pub(crate) fn limited(until_ms: i64, input: u64) -> Value {
        json!({ "stopReason": "rate_limited", "retryAfter": format_utc_iso(until_ms), "usage": { "inputTokens": input, "outputTokens": input / 10 } })
    }

    pub(crate) fn ended(stop: &str, input: u64) -> Value {
        json!({ "stopReason": stop, "usage": { "inputTokens": input, "outputTokens": input / 10 } })
    }

    fn profile_json(t: &Team, name: &str, turns: &[Value]) -> String {
        let dir = &t.w.dir;
        let cfg = dir.join(format!("{name}.json"));
        let script = json!({
            "counter": dir.join(format!("cnt-{name}")),
            "log": dir.join(format!("acp-{name}.jsonl")),
            "session": format!("sess-{name}"),
            "turns": turns,
        });
        fs::write(&cfg, script.to_string()).unwrap();
        let (input, output) = if name == "a" { (2, 10) } else { (3, 20) };
        format!(
            "{{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-{name}\", cfg: {{ executable: {:?}, args: [{:?}], pricing: {{ \"model-a\": {{ input: {input}, output: {output} }} }} }} }}",
            dir.join("fake-acp").display().to_string(),
            cfg.display().to_string()
        )
    }

    fn update(t: &Team) {
        t.w.telar().arg("update").assert().success();
    }

    pub(crate) fn edit_file(t: &Team, file: &str, (from, to): (&str, &str)) {
        let path = t.w.dir.join(file);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "{file} lacks {from}");
        fs::write(&path, text.replace(from, to)).unwrap();
        update(t);
    }

    pub(crate) fn team(tag: &str, a: &[Value], b: Option<&[Value]>, cases: usize) -> Team {
        let t = Team { w: World::new(tag) };
        let exe = t.w.dir.join("fake-acp");
        fs::write(&exe, FAKE_ACP_PY).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(t.w.dir.join("installation.ts"), INSTALLATION).unwrap();
        let mut profiles = vec![profile_json(&t, "a", a)];
        profiles.extend(b.map(|b| profile_json(&t, "b", b)));
        let opened = (1..=cases)
            .map(|i| format!("{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Recovery {i}\" }} }}"))
            .collect::<Vec<_>>()
            .join(", ");
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{opened}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profiles: [{}] }} }} }} }} as never);\n",
            profiles.join(", ")
        );
        fs::write(t.w.dir.join("telar.config.ts"), cfg).unwrap();
        update(&t);
        t
    }

    pub(crate) fn adapter_logs(t: &Team) -> String {
        ["a", "b"]
            .map(|n| fs::read_to_string(t.w.dir.join(format!("acp-{n}.jsonl"))).unwrap_or_default())
            .join("")
    }

    pub(crate) fn session(t: &Team) -> HostSession {
        let env = WatchEnv {
            cwd: t.w.dir.clone(),
            xdg_config: t.w.xdg[0].clone(),
            xdg_data: t.w.xdg[1].clone(),
            xdg_state: t.w.xdg[2].clone(),
            seat: None,
        };
        HostSession::open(env).unwrap().join_turns()
    }

    pub(crate) fn pass(t: &Team, (session, at): (&mut HostSession, i64), err: &mut Vec<u8>) {
        let clock = ManualClock::new(TimestampMs::new(at));
        if let Err(e) = session.run_pass_with_clock(&clock, err) {
            let stderr = String::from_utf8_lossy(err);
            let logs = adapter_logs(t);
            panic!("pass at {at} for {SEAT} failed: {e}\nstderr:\n{stderr}\nadapter:\n{logs}");
        }
    }

    pub(crate) fn close(t: &Team, mut session: HostSession, err: &mut Vec<u8>) -> String {
        let closed = session.close(err);
        drop(session);
        let stderr = String::from_utf8(err.clone()).unwrap();
        assert!(
            closed.is_ok(),
            "close failed: {closed:?}\n{stderr}\n{}",
            adapter_logs(t)
        );
        stderr
    }

    pub(crate) fn passes(t: &Team, at_ms: &[i64]) -> String {
        let mut session = session(t);
        let mut err = Vec::new();
        for at in at_ms {
            pass(t, (&mut session, *at), &mut err);
        }
        close(t, session, &mut err)
    }

    pub(crate) fn restarts(t: &Team, at_ms: &[i64]) -> Vec<String> {
        at_ms.iter().map(|at| passes(t, &[*at])).collect()
    }

    pub(crate) fn calls(t: &Team, name: &str, method: &str) -> Vec<Value> {
        let log = t.w.dir.join(format!("acp-{name}.jsonl"));
        fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|v| v["method"] == method)
            .collect()
    }

    pub(crate) fn prompts(t: &Team) -> [usize; 2] {
        ["a", "b"].map(|n| calls(t, n, "session/prompt").len())
    }

    pub(crate) fn seat_prompts(t: &Team, seat: &str) -> usize {
        let all = calls(t, "a", "session/prompt");
        all.iter()
            .filter(|c| c["seat"].as_str().unwrap().ends_with(seat))
            .count()
    }

    pub(crate) fn works(t: &Team) -> Vec<Value> {
        t.w.payloads("work-recorded")
    }

    pub(crate) fn ids(t: &Team) -> Vec<String> {
        let all = works(t).into_iter();
        all.map(|p| p["work_id"].as_str().unwrap().to_owned())
            .collect()
    }

    pub(crate) fn engine(t: &Team) -> Engine<SqliteTrailStore, ManualClock> {
        let root = t.w.xdg[1].join("telar/acme").to_str().unwrap().to_owned();
        let kind = PowerKind::Files { root };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let db = FilesPower::from_grant(grant)
            .unwrap()
            .open_sqlite("trail.sqlite")
            .unwrap();
        let store = SqliteTrailStore::open_granted(db).unwrap();
        let clock = ManualClock::new(TimestampMs::new(T0));
        let validators = ValidatorRegistry::new();
        Engine::open_existing(
            store,
            clock,
            validators,
            (Box::new(NoEvaluators), |_| Ok(None)),
        )
        .unwrap()
    }

    pub(crate) fn state_files(t: &Team) -> FilesPower {
        let root = t.w.xdg[2].join("telar/acme").to_str().unwrap().to_owned();
        let kind = PowerKind::Files { root };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    fn ne(s: &str) -> NonEmptyString {
        NonEmptyString::new(s).unwrap()
    }

    pub(crate) fn record(t: &Team, seat: &str, id: &str, acp: Option<AcpFact<'_>>) {
        let at = ne(&format_utc_iso(T0));
        let work = Work {
            id: ne(id),
            started_at: at.clone(),
            ended_at: at,
            evidence: None,
            cases: Vec::new(),
            outcome: acp.map(|a| a.2),
            profile: acp.map(|a| ne(a.0)),
            session: acp.map(|a| ne(a.1)),
        };
        let sid = SeatId::new(seat).unwrap();
        assert_eq!(engine(t).record_work(&sid, work).unwrap().len(), 1);
    }

    pub(crate) fn close_seat(t: &Team, seat: &str) {
        let sid = SeatId::new(seat).unwrap();
        assert_ne!(engine(t).close_seat(&sid).unwrap(), Vec::new());
    }

    pub(crate) fn state_file(t: &Team, dir: &str, seat: &str) -> PathBuf {
        t.w.xdg[2].join(format!("telar/acme/{dir}/{seat}.json"))
    }

    pub(crate) fn read_json(path: &PathBuf) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    pub(crate) fn edit_json(path: &PathBuf, change: impl FnOnce(&mut Value)) {
        let mut doc = read_json(path);
        change(&mut doc);
        fs::write(path, doc.to_string()).unwrap();
    }

    pub(crate) fn edit_seat(t: &Team, change: impl FnOnce(&mut Value)) {
        edit_json(&state_file(t, "seats", SEAT), change);
    }

    pub(crate) fn files(t: &Team) -> [Value; 2] {
        ["seats", "turns"].map(|d| read_json(&state_file(t, d, SEAT)))
    }

    pub(crate) fn told(t: &Team) -> (String, String) {
        let turn = read_json(&state_file(t, "turns", SEAT));
        let field = |k: &str| turn[k].as_str().unwrap().to_owned();
        (field("phase"), field("toldTurn"))
    }

    pub(crate) fn seed_working(t: &Team, count: u64, launch: &Value, profile_index: u64) {
        edit_seat(t, |s| {
            s["lastState"] = json!("working");
            s["completedTurns"] = json!(count);
            let obj = s.as_object_mut().unwrap();
            obj.remove("activeProfileIndex");
            if profile_index > 0 {
                obj.insert(String::from("activeProfileIndex"), json!(profile_index));
            }
        });
        fs::write(state_file(t, "turns", SEAT), launch.to_string()).unwrap();
    }

    pub(crate) fn launch_record(t: &Team, told: u64) -> Value {
        let mut rec = read_json(&state_file(t, "turns", SEAT));
        let obj = rec.as_object_mut().unwrap();
        obj.remove("reason");
        obj.remove("notifiedEpisode");
        obj.insert(String::from("phase"), json!("woken"));
        obj.insert(String::from("toldTurn"), json!(format!("turn:{told}")));
        obj.insert(String::from("startedAtMs"), json!(T0 + 60_000));
        rec
    }

    pub(crate) fn a_then_b(tag: &str) -> Team {
        let a = [
            limited(T0 + 60_000, 100),
            limited(TA, 200),
            ended("end_turn", 300),
        ];
        let b = [limited(TB, 400), ended("end_turn", 500)];
        team(tag, &a, Some(&b), 1)
    }

    pub(crate) fn committed_a3(tag: &str) -> (Team, Value, Value) {
        let t = a_then_b(tag);
        let err = passes(&t, &[T0, T0 + 60_000]);
        assert!(!err.contains("CONFLICT"), "{err}");
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-b:turn-2", "sess-a:turn-3"]);
        let [state, _] = files(&t);
        let launch = launch_record(&t, 2);
        (t, state, launch)
    }

    pub(crate) fn conflict_line(seat: &str, detail: &str) -> String {
        format!("seat {seat}: COMPLETION_CONFLICT: seat {seat}: {detail}")
    }

    pub(crate) fn assert_blocked(t: &Team, before: &[Value; 2], err: &str, detail: &str) {
        assert!(err.contains(&conflict_line(SEAT, detail)), "{err}");
        let [mut state, turn] = files(t);
        let marked = state.as_object_mut().unwrap().remove("completionConflict");
        let kept = marked.as_ref().and_then(Value::as_str);
        assert!(kept.is_none_or(|m| m.contains(detail)), "{marked:?}");
        let mut expected = before.clone();
        let counted = expected[0].as_object_mut().unwrap();
        counted.entry("completedTurns").or_insert(json!(0));
        drop(counted.remove("completionConflict"));
        assert_eq!([state, turn], expected);
    }

    pub(crate) struct Group {
        proc: GrantedStdioProcess,
        pub(crate) pgid: u32,
    }

    pub(crate) fn spawn_group() -> Group {
        let args = vec![
            String::from("-c"),
            String::from("echo ready; read _; exit 0"),
        ];
        let allowed = AllowedCommand::new("/bin/sh", args.clone()).unwrap();
        let kind = PowerKind::Process {
            allowed_execs: vec![allowed],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        let mut proc = power.spawn_stdio("/bin/sh", &args).unwrap();
        assert_eq!(proc.read_line().unwrap().as_deref(), Some("ready"));
        let pgid = proc.pgid().unwrap();
        assert!(!is_pgid_gone(pgid));
        Group { proc, pgid }
    }

    impl Group {
        pub(crate) fn assert_alive(&self) {
            assert!(!is_pgid_gone(self.pgid), "group {} ended", self.pgid);
        }

        pub(crate) fn end(self) {
            self.assert_alive();
            let shutdown = self.proc.close_stdin_and_wait().unwrap();
            assert!(shutdown.group_gone(), "group {} survived", self.pgid);
            assert!(is_pgid_gone(self.pgid), "group {} survived", self.pgid);
        }
    }
}
