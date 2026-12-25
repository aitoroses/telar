#[cfg(test)]
pub(super) mod recovery_r2 {
    pub(in super::super) mod seam {
        use std::sync::{Mutex, PoisonError};

        type Stop = Option<(String, String)>;

        static STOP: Mutex<Stop> = Mutex::new(None);

        pub(in super::super::super) fn stop_at(seat: &str, step: &str) {
            let mut held = STOP.lock().unwrap_or_else(PoisonError::into_inner);
            *held = Some((seat.to_owned(), step.to_owned()));
        }

        pub(in super::super::super) fn go_on() {
            *STOP.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }

        pub(in super::super::super) fn hit(seat: &str, step: &str) -> Result<(), String> {
            let held = STOP.lock().unwrap_or_else(PoisonError::into_inner);
            match held.as_ref() {
                Some((s, at)) if s == seat && at == step => Err(format!(
                    "CRASH_SEAM: settlement of {seat} stopped at {step}"
                )),
                Some(_) | None => Ok(()),
            }
        }
    }

    pub(in super::super) mod fixture {
        use super::super::super::Streams;
        use super::super::super::args::Format;
        use super::super::super::config_update::cmd_update;
        use super::super::super::draft::{OpenedTrail, TrailMode, open_home_trail};
        use super::super::super::home::{CliEnv, InstallationHome, Terminal};
        use super::super::super::host::{HostSession, ensure_trail_initialized, load_host_state};
        use super::super::super::query::open_readonly_store;
        use super::super::super::seat_hold::with_trail;
        use super::super::super::turn_completion::{Charge, Effects, Launch, Ready, Staged};
        use serde_json::{Value, json};
        use std::collections::BTreeMap;
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::path::{Path, PathBuf};
        use telar_core::protocol::{ExactJson, canonicalize_json, sha256_hex};
        use telar_core::seat::SeatId;
        use telar_core::trail::{Fact, TrailStore as _, Work, WorkOutcome};
        use telar_core::world::{ManualClock, TimestampMs};
        use telar_powers::process::ExitCode;
        use telar_scratch::{Scratch, scratch};
        use telar_std::host::{TurnPhase, TurnRecord, format_utc_iso};

        pub(in super::super::super) const T0: i64 = 1_797_069_600_000;
        pub(in super::super::super) const SEAT: &str = "s-000001";
        pub(in super::super::super) const SEAT_2: &str = "s-000002";
        pub(in super::super::super) const PROFILE_A: &str = "telar.std/runtime/acp/1@acct-a";

        const FAKE_ACP_PY: &str = r#"#!/usr/bin/env python3
import json, os, sys
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
seat = os.environ.get("TELAR_SEAT", "").replace("/", "_")
cnt_path = cfg["counter"] + "." + seat
idx = int(open(cnt_path).read().strip()) if os.path.exists(cnt_path) else 0
turn = cfg["turns"][min(idx, len(cfg["turns"]) - 1)]
sid = cfg["session"] + "-" + seat.rsplit("_", 1)[-1]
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
        res = {"sessionId": sid, "models": models}
    elif m == "session/load":
        sid = msg["params"]["sessionId"]
        res = {"sessionId": sid, "models": models}
    elif m == "session/prompt":
        open(cnt_path + ".tmp", "w").write(str(idx + 1))
        os.replace(cnt_path + ".tmp", cnt_path)
        if "jam" in turn:
            os.makedirs(turn["jam"], exist_ok=True)
        res = {"stopReason": turn.get("stopReason", "end_turn"), "usage": turn["usage"]}
        if "retryAfter" in turn:
            res["retryAfter"] = turn["retryAfter"]
    else:
        continue
    log(m)
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
"#;

        const INSTALLATION: &str = "import { answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, RuntimeError, step, t, type StandardSchema } from \"telar/spec\";\nimport { acpRuntime } from \"telar/std\";\ntype Cfg = { readonly executable: string; readonly args: readonly string[] };\nconst cfg: StandardSchema<Cfg> = { \"~standard\": { version: 1, vendor: \"acme\", validate: (raw) => ({ value: raw as Cfg }) } };\nconst faulty = defineRuntime({ id: \"acme/runtime/faulty/1\", modes: [\"turn\"], cfg, start({ profile }) { return { transport: \"acp\", executable: profile.cfg.executable, args: [...profile.cfg.args] }; }, outcome() { throw new RuntimeError(\"BOOM\", \"outcome failed\"); } });\nconst reviewer = role(\"reviewer\", { view: \"all\" });\nconst ops = defineClass(\"ops\", { authorized: [reviewer] });\nconst empty = contract(\"empty\", {});\nconst review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\nexport const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime, faulty], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\nexport const { declare, call } = acme;\n";

        type Turns<'a> = (&'a [Value], Option<&'a [Value]>);

        pub(in super::super::super) struct Team {
            _root: Scratch,
            pub(in super::super::super) dir: PathBuf,
            pub(in super::super::super) env: CliEnv,
            pub(in super::super::super) home: InstallationHome,
        }

        pub(in super::super::super) fn ended(stop: &str, input: u64) -> Value {
            json!({ "stopReason": stop, "usage": { "inputTokens": input, "outputTokens": input / 10 } })
        }

        fn profile_json(dir: &Path, name: &str, turns: &[Value]) -> String {
            let cfg = dir.join(format!("{name}.json"));
            let script = json!({
                "counter": dir.join(format!("cnt-{name}")),
                "log": dir.join(format!("acp-{name}.jsonl")),
                "session": format!("sess-{name}"),
                "turns": turns,
            });
            fs::write(&cfg, script.to_string()).unwrap();
            let (input, output) = if name == "a" { (18, 200) } else { (34, 200) };
            format!(
                "{{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-{name}\", cfg: {{ executable: {:?}, args: [{:?}], pricing: {{ \"model-a\": {{ input: {input}, output: {output} }} }} }} }}",
                dir.join("fake-acp").display().to_string(),
                cfg.display().to_string()
            )
        }

        fn update(t: &Team) {
            let mut streams = Streams {
                out: &mut Vec::new(),
                err: &mut Vec::new(),
                format: Format::Text,
            };
            let code = cmd_update(&t.dir, &t.env, &mut streams).unwrap();
            assert_eq!(code, ExitCode::SUCCESS);
        }

        pub(in super::super::super) fn edit_config(t: &Team, from: &str, to: &str) {
            let path = t.dir.join("telar.config.ts");
            let text = fs::read_to_string(&path).unwrap();
            assert!(text.contains(from), "the config lacks {from}");
            fs::write(&path, text.replace(from, to)).unwrap();
            update(t);
        }

        pub(in super::super::super) fn team(
            tag: &str,
            (a, b): Turns<'_>,
            (mode, cases): (&str, usize),
        ) -> Team {
            let root = scratch(tag).unwrap();
            let dir = root.join("team");
            fs::create_dir_all(&dir).unwrap();
            let exe = dir.join("fake-acp");
            fs::write(&exe, FAKE_ACP_PY).unwrap();
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
            fs::write(dir.join("installation.ts"), INSTALLATION).unwrap();
            let env = CliEnv {
                xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
                xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
                xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
                home: None,
                telar_seat: None,
                cwd: None,
                explicit_instance: None,
                terminal: Terminal::default(),
                argv: Vec::new(),
            };
            let mut profiles = vec![profile_json(&dir, "a", a)];
            profiles.extend(b.map(|b| profile_json(&dir, "b", b)));
            let opened = (1..=cases)
                .map(|i| format!("{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Recovery {i}\" }} }}"))
                .collect::<Vec<_>>()
                .join(", ");
            let cfg = format!(
                "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{opened}], seating: {{ roles: {{ reviewer: {{ mode: {mode:?}, profiles: [{}] }} }} }} }} as never);\n",
                profiles.join(", ")
            );
            fs::write(dir.join("telar.config.ts"), cfg).unwrap();
            let home = InstallationHome::resolve("acme", &env).unwrap();
            let t = Team {
                _root: root,
                dir,
                env,
                home,
            };
            update(&t);
            t.home.ensure_created(&t.dir).unwrap();
            t
        }

        pub(in super::super::super) fn session(t: &Team) -> HostSession {
            let loaded = load_host_state(&t.dir).unwrap();
            ensure_trail_initialized(&loaded.config, &loaded.plugins, &t.home).unwrap();
            HostSession::from_loaded(t.dir.clone(), loaded, t.home.clone(), None).join_turns()
        }

        pub(in super::super::super) fn adapter_logs(t: &Team) -> String {
            let log = |n: &str| fs::read_to_string(t.dir.join(format!("acp-{n}.jsonl")));
            ["a", "b"].map(|n| log(n).unwrap_or_default()).join("")
        }

        pub(in super::super::super) fn pass(
            t: &Team,
            (session, at): (&mut HostSession, i64),
            err: &mut Vec<u8>,
        ) {
            let clock = ManualClock::new(TimestampMs::new(at));
            if let Err(e) = session.run_loaded_pass_with_clock(&clock, err) {
                let (stderr, logs) = (String::from_utf8_lossy(err), adapter_logs(t));
                panic!("pass at {at} failed: {e}\nstderr:\n{stderr}\nadapter:\n{logs}");
            }
        }

        pub(in super::super::super) fn close(
            t: &Team,
            mut session: HostSession,
            err: &mut Vec<u8>,
        ) -> String {
            let closed = session.close(err);
            drop(session);
            let stderr = String::from_utf8(err.clone()).unwrap();
            assert!(closed.is_ok(), "{closed:?}\n{stderr}\n{}", adapter_logs(t));
            stderr
        }

        pub(in super::super::super) fn passes(t: &Team, at_ms: &[i64]) -> String {
            let (mut session, mut err) = (session(t), Vec::new());
            for at in at_ms {
                pass(t, (&mut session, *at), &mut err);
            }
            close(t, session, &mut err)
        }

        pub(in super::super::super) fn seat_prompts(t: &Team, seat: &str) -> usize {
            let log = adapter_logs(t);
            let rows = log
                .lines()
                .map(|l| serde_json::from_str::<Value>(l).unwrap());
            rows.filter(|v| v["method"] == "session/prompt")
                .filter(|v| v["seat"].as_str().is_some_and(|s| s.ends_with(seat)))
                .count()
        }

        pub(in super::super::super) fn opened(t: &Team) -> OpenedTrail {
            open_home_trail(&t.home, TrailMode::ReadWriteLazy).unwrap()
        }

        pub(in super::super::super) fn close_seat(t: &Team, seat: &str) {
            let loaded = load_host_state(&t.dir).unwrap();
            let sid = SeatId::new(seat).unwrap();
            with_trail(&mut opened(t), loaded.config.spec.cases(), |tr| {
                tr.engine
                    .close_seat(&sid)
                    .map(drop)
                    .map_err(|e| e.to_string())
            })
            .unwrap();
        }

        pub(in super::super::super) fn state_file(t: &Team, dir: &str, seat: &str) -> PathBuf {
            t.home.state_dir.join(format!("{dir}/{seat}.json"))
        }

        pub(in super::super::super) fn read_json(path: &Path) -> Value {
            serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
        }

        pub(in super::super::super) fn stage_text(t: &Team, seat: &str, text: &str) {
            let path = state_file(t, "completions", seat);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        pub(in super::super::super) fn envelope(staged: &Staged) -> Value {
            let body = serde_json::to_value(staged).unwrap();
            let checksum = sha256_hex(&canonicalize_json(&body).unwrap());
            json!({ "format": "telar.completion/1", "checksum": checksum, "body": body })
        }

        pub(in super::super::super) fn stage(t: &Team, seat: &str, staged: &Staged) {
            stage_text(t, seat, &envelope(staged).to_string());
        }

        pub(in super::super::super) fn staged_text(t: &Team, seat: &str) -> Option<String> {
            fs::read_to_string(state_file(t, "completions", seat)).ok()
        }

        fn woken(seat: &str, told: u64) -> TurnRecord {
            TurnRecord {
                seat: seat.to_owned(),
                thread: format!("sess-a-{seat}"),
                digest: String::from("digest"),
                told_turn: format!("turn:{told}"),
                phase: TurnPhase::Woken,
                cases: Vec::new(),
                debt_digests: Vec::new(),
                standing_only: false,
                standing_digests: Vec::new(),
                reason: None,
                notified_episode: None,
                started_at_ms: Some(T0),
                prior: None,
                idle_retry: None,
            }
        }

        pub(in super::super::super) fn launch(seat: &str, ordinal: u64) -> Launch {
            Launch {
                instance: String::from("acme"),
                seat: seat.to_owned(),
                ordinal,
                start_seq: 1,
                profile: String::from(PROFILE_A),
                session: Some(format!("sess-a-{seat}")),
                grant: None,
                prior: None,
                woken: Some(woken(seat, ordinal.saturating_sub(1))),
                submit: None,
            }
        }

        pub(in super::super::super) fn ready(seat: &str, ordinal: u64) -> Staged {
            let launch = launch(seat, ordinal);
            let at = format_utc_iso(T0);
            let work = Charge {
                id: format!("sess-a-{seat}:turn-{ordinal}"),
                started_at: at.clone(),
                ended_at: at,
                evidence: None,
                cases: Vec::new(),
                outcome: String::from(WorkOutcome::Done.as_str()),
                profile: String::from(PROFILE_A),
                session: launch.session.clone(),
            };
            let record = Box::new(launch.woken.clone().unwrap());
            Staged::Ready(Box::new(Ready {
                launch,
                work,
                served: Vec::new(),
                observed_ms: T0,
                holder: BTreeMap::new(),
                runtime: BTreeMap::new(),
                reply: None,
                effects: Effects::Settled { record },
                deferred: false,
            }))
        }

        pub(in super::super::super) struct Lease {
            pub(in super::super::super) phase: String,
            pub(in super::super::super) returns: usize,
        }

        pub(in super::super::super) fn leases(
            machine: &InstallationHome,
        ) -> BTreeMap<String, Lease> {
            let opened = open_home_trail(machine, TrailMode::ReadOnly).unwrap();
            let mut cases: BTreeMap<_, _> = opened
                .engine
                .case_snapshots()
                .map(|s| {
                    (
                        s.id().as_str().to_owned(),
                        Lease {
                            phase: s.state().as_str().to_owned(),
                            returns: 0,
                        },
                    )
                })
                .collect();
            for raw in opened.engine.store().read_all().unwrap() {
                count_return(&mut cases, raw.check().unwrap().fact());
            }
            cases
        }

        fn count_return(cases: &mut BTreeMap<String, Lease>, fact: &Fact) {
            if let Fact::AnswerRecorded {
                case_id, payload, ..
            } = fact
                && payload.get("kind") == Some(&ExactJson::String(String::from("return")))
            {
                let lease = cases.get_mut(case_id.as_str()).unwrap();
                lease.returns = lease.returns.checked_add(1).unwrap();
            }
        }

        #[derive(Debug, Default, PartialEq, Eq)]
        pub(in super::super::super) struct Recorded {
            pub(in super::super::super) charges: Vec<Work>,
            pub(in super::super::super) notices: usize,
        }

        fn observe(records: &mut Recorded, fact: &Fact) {
            if let Fact::WorkRecorded { seat_id, work } = fact
                && seat_id.as_str() == SEAT
            {
                records.charges.push(work.clone());
            }
            if let Fact::MessageRecorded { message_kind, .. } = fact
                && message_kind.as_str() == "stuck-notice"
            {
                records.notices = records.notices.saturating_add(1);
            }
        }

        pub(in super::super::super) fn recorded(t: &Team) -> Recorded {
            let store = open_readonly_store(&t.home).unwrap();
            let mut records = Recorded::default();
            for raw in store.read_all().unwrap() {
                observe(&mut records, raw.check().unwrap().fact());
            }
            records
        }

        pub(in super::super::super) fn try_passes(t: &Team, at_ms: &[i64]) -> String {
            let (mut session, mut err) = (session(t), Vec::new());
            for at in at_ms {
                let clock = ManualClock::new(TimestampMs::new(*at));
                let passed = session.run_loaded_pass_with_clock(&clock, &mut err);
                let failed = passed.err().map(|e| format!("PASS_FAILED: {e}\n"));
                err.extend(failed.unwrap_or_default().into_bytes());
            }
            close(t, session, &mut err)
        }
    }
}
