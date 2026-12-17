#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        install_acp_with_withdraw, prompt_count, read_acp_log, read_turn_json, send_owner_note,
        status_json, status_text, telar_bin_str, write_fake_acp,
    };
    use crate::host_runners::tests::World;
    use core::slice;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_core::case::{
        ASK_INPUT, Engine, REPLY_INPUT, REPLY_READ_INPUT, SeatProjection, replay_from_store,
    };
    use telar_core::protocol::{
        InstallationSpec, NamespacedName, NonEmptyString, RoleName, ValidatorRegistry,
    };
    use telar_core::seat::{SeatId, SeatKey};
    use telar_core::trail::{ExtensionObservation, ExtensionPoint, InputDigest, StepIndex};
    use telar_core::world::{
        EvaluatorRegistry, GrantIssuer, ManualClock, NoEvaluators, PowerKind, TimestampMs,
    };
    use telar_powers::files::FilesPower;
    use telar_scratch::scratch;
    use telar_store::sqlite::SqliteTrailStore;

    const SEAT: &str = "acme/s-000001";

    type Asked = Vec<(String, String)>;

    struct Agent {
        log: PathBuf,
        counter: PathBuf,
    }

    impl Agent {
        fn script(&self, w: &World, turns: &Value) {
            self.script_with(w, turns, install_acp_with_withdraw);
        }

        fn script_with(&self, w: &World, turns: &Value, install: fn(&World, &str)) {
            let (exe, cfg_path) = write_fake_acp(
                w,
                &json!({
                    "log": self.log.display().to_string(),
                    "counterFile": self.counter.display().to_string(),
                    "telarBin": telar_bin_str(),
                    "turns": turns,
                }),
            );
            let pricing = json!({ "model-a": { "input": 2, "output": 10 } });
            let cfg = json!({ "executable": exe, "args": [cfg_path], "pricing": pricing });
            if !w.dir.join("telar.config.ts").exists() {
                install(w, &cfg.to_string());
                w.telar().arg("check").assert().code(0);
            }
        }

        fn turns(&self) -> usize {
            let raw = fs::read_to_string(&self.counter).unwrap_or_default();
            raw.trim().parse().unwrap_or(0)
        }
    }

    fn turn(extra: &Value) -> Value {
        let mut base = json!({
            "sessionId": "sess-reply",
            "currentModelId": "model-a",
            "usage": { "inputTokens": 100, "outputTokens": 50 },
        });
        for (key, value) in extra.as_object().unwrap() {
            base[key] = value.clone();
        }
        base
    }

    fn ask(question: &str) -> Value {
        turn(&json!({ "askQuestion": question, "waitForCancel": true }))
    }

    #[derive(Clone, Copy)]
    enum Area {
        Standing,
        Optional,
    }
    fn install_area(w: &World, cfg: &str, area: Area) {
        let optional = matches!(area, Area::Optional);
        let inst = concat!(
            "import { answer, contract, defineClass, defineInstallation, fields, guide, installation, protocol, role, step, t } from \"telar/spec\";\n",
            "import { acpRuntime } from \"telar/std\";\n",
            "const lead = role(\"lead\", { view: \"all\", guide: guide`Preserve the accepted scope.` });\n",
            "const ops = defineClass(\"ops\", { authorized: [lead] });\n",
            "const area = protocol(\"area\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"closed\"], start: \"open\", final: [\"closed\"], standing: [\"open\"],\n",
            "  steps: [step(\"retire\", { from: \"open\", to: \"closed\", needs: [answer(lead, contract(\"empty\", {}))] })] });\n",
            "export const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({ name: \"acme\", roles: [lead], classes: [ops], protocols: [area], messages: [], root: area, roster: { seating: {}, caps: {}, bindings: { lead: { by: \"all\" } } } }) });\n",
            "export const { declare, call } = acme;\n",
        );
        let inst = if optional {
            inst.replace("standing: [\"open\"],", "")
                .replace("needs:", "optional: true, needs:")
        } else {
            inst.to_owned()
        };
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let policy = if optional { "wakeOnReply: true," } else { "" };
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"area\", data: {{ title: \"Area\" }} }}], seating: {{ roles: {{ lead: {{ {policy} mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-lead\", cfg: {cfg} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn inbox(w: &World) -> Vec<Value> {
        let doc = status_json(w);
        doc["instances"][0]["inbox"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    fn rows(items: &[Value]) -> Vec<(String, String)> {
        let pick = |v: &Value, k: &str| v[k].as_str().unwrap().to_owned();
        items
            .iter()
            .map(|i| (pick(i, "id"), pick(i, "question")))
            .collect()
    }

    fn seat_show(w: &World) -> Value {
        let out = w
            .telar()
            .env("TELAR_SEAT", SEAT)
            .args(["show", "--json"])
            .output();
        serde_json::from_slice(&out.unwrap().stdout).unwrap()
    }

    fn picked(w: &World, args: &[&str]) -> String {
        let mut cmd = w.telar();
        cmd.env("TELAR_SEAT", SEAT).args(["show", "--fields"]);
        let out = cmd.args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    fn picked_replies(w: &World) -> (Value, String) {
        let doc = serde_json::from_str(&picked(w, &["digest,replies", "--json"])).unwrap();
        (doc, picked(w, &["replies"]))
    }

    fn outcomes(w: &World) -> Vec<String> {
        let works = w.payloads("work-recorded");
        let outcome = |p: &Value| p["outcome"].as_str().unwrap_or_default().to_owned();
        works.iter().map(outcome).collect()
    }

    fn reply_inputs(w: &World, point: &str) -> usize {
        let observed = w.payloads("extension-observed");
        observed
            .iter()
            .filter(|p| p["point"] == json!(point))
            .count()
    }

    fn refusal(w: &World, args: &[&str], seat: Option<&str>) -> String {
        let mut cmd = w.telar();
        if let Some(seat) = seat {
            cmd.env("TELAR_SEAT", seat);
        }
        let out = cmd.arg("reply").args(args).arg("--json").output().unwrap();
        assert!(!out.status.success());
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        doc["error"]["code"].as_str().unwrap().to_owned()
    }

    fn settle(w: &World, agent: &Agent) -> usize {
        let mut turns = agent.turns();
        for _ in 0..4 {
            w.host_once();
            if agent.turns() == turns {
                return turns;
            }
            turns = agent.turns();
        }
        panic!("the seat kept waking: {turns} turns")
    }

    fn two_questions_and_a_done_turn(w: &World, agent: &Agent) -> (Asked, usize) {
        let done = turn(&json!({ "readUnread": true, "promptChunks": ["noted"] }));
        agent.script(w, &json!([ask("Which branch?"), ask("Which tag?"), done]));
        w.host_once();
        assert_eq!(
            (agent.turns(), outcomes(w)),
            (1, vec![String::from("asked")])
        );
        w.host_once();
        assert_eq!(agent.turns(), 1, "a pending question alone wakes no turn");
        send_owner_note(w, "first note");
        w.host_once();
        assert_eq!(agent.turns(), 2);
        let asked = rows(&inbox(w));
        assert_eq!(asked.len(), 2, "{asked:?}");
        send_owner_note(w, "unrelated note");
        w.host_once();
        assert_eq!(agent.turns(), 3);
        assert_eq!(outcomes(w), ["asked", "asked", "done"]);
        assert!(
            read_acp_log(&agent.log)
                .iter()
                .any(|e| e.get("readMessage").is_some())
        );
        assert_eq!(
            rows(&inbox(w)),
            asked,
            "a done turn and a read clear no question"
        );
        let settled = settle(w, agent);
        assert!(
            settled <= 4,
            "reading the notes is new evidence at most once"
        );
        assert_eq!(rows(&inbox(w)), asked, "a restart clears no question");
        (asked, settled)
    }

    fn reply_to_first(w: &World, asked: &[(String, String)]) -> (String, String) {
        let ((q1, _), (q2, text2)) = (asked[0].clone(), asked[1].clone());
        let (empty, _) = picked_replies(w);
        assert!(
            empty["digest"].is_string() && empty.get("replies").is_none(),
            "{empty}"
        );
        let mut typo = w.telar();
        typo.env("TELAR_SEAT", SEAT);
        let typo = typo
            .args(["show", "--json", "--fields", "repliez"])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&typo.stdout);
        assert!(!typo.status.success() && said.contains("replies"), "{said}");
        assert_eq!(refusal(w, &[&q1, "  "], None), "EMPTY_REPLY");
        assert_eq!(refusal(w, &["nope", "main"], None), "INVALID_QUESTION");
        assert_eq!(refusal(w, &["f-999999", "main"], None), "QUESTION_NOT_OPEN");
        assert_eq!(refusal(w, &[&q1, "main"], Some(SEAT)), "SEAT_VIEW_REFUSED");
        assert_eq!(reply_inputs(w, "input:telar.reply"), 0);
        let out = w
            .telar()
            .args(["reply", &q1, "Target main.", "--json"])
            .output();
        let reply: Value = serde_json::from_slice(&out.unwrap().stdout).unwrap();
        assert_eq!(
            (reply["askId"].as_str(), reply["seat"].as_str()),
            (Some(q1.as_str()), Some("s-000001"))
        );
        assert_eq!(refusal(w, &[&q1, "again"], None), "QUESTION_NOT_OPEN");
        assert_eq!(rows(&inbox(w)), vec![(q2.clone(), text2)]);
        assert!(status_text(w).contains(&q2) && !status_text(w).contains(&q1));
        let id = reply["id"].as_str().unwrap().to_owned();
        let shown = seat_show(w)["replies"].clone();
        let want = json!([{ "id": id, "askId": q1, "question": "Which branch?", "answer": "Target main." }]);
        assert_eq!(shown, want);
        assert_eq!(seat_show(w)["replies"], want, "show is read-only");
        let (doc, text) = picked_replies(w);
        assert!(doc["replies"] == want && text.contains(&id), "{doc} {text}");
        (id, q1)
    }

    fn reply_wakes_and_is_read_once(
        w: &World,
        (agent, base): (&Agent, usize),
        (id, q1): (&str, &str),
    ) {
        let run = json!([[telar_bin_str(), "read", id]]);
        let read = turn(&json!({ "runChecks": run, "promptChunks": ["read"] }));
        let filler = turn(&json!({ "promptChunks": ["idle"] }));
        let mut script = vec![json!({}); base];
        script.extend([read, filler.clone(), filler]);
        agent.script(w, &Value::Array(script));
        let prompts = prompt_count(&agent.log);
        w.host_once();
        let woken = base.saturating_add(1);
        assert_eq!(agent.turns(), woken, "a fresh reply wakes a seat");
        let rpc = read_acp_log(&agent.log);
        let last_prompt = rpc
            .iter()
            .rev()
            .find(|e| e["method"] == "session/prompt")
            .unwrap();
        assert!(last_prompt.to_string().contains(id), "{last_prompt}");
        assert_eq!(prompt_count(&agent.log), prompts.saturating_add(1));
        let read_out = rpc
            .iter()
            .find_map(|e| e["stdout"].as_str().filter(|s| s.contains(id)));
        let want = format!("READ_RECORDED {q1} s-000001 {id} (1 entries)");
        assert_eq!(read_out, Some(want.as_str()));
        assert!(seat_show(w).get("replies").is_none());
        let (doc, text) = picked_replies(w);
        assert!(
            doc.get("replies").is_none() && !text.contains(id),
            "{doc} {text}"
        );
        let settled = settle(w, agent);
        assert!(
            settled <= woken.saturating_add(1),
            "reading the reply is new evidence once"
        );
        let with_id = |e: &&Value| e["method"] == "session/prompt" && e.to_string().contains(id);
        assert_eq!(read_acp_log(&agent.log).iter().filter(with_id).count(), 1);
        assert_eq!(reply_inputs(w, "input:telar.reply-read"), 1);
        assert_eq!(reply_inputs(w, "input:telar.reply"), 1);
        let again = w
            .telar()
            .env("TELAR_SEAT", SEAT)
            .args(["read", id])
            .output()
            .unwrap();
        assert!(!again.status.success());
        assert_eq!(reply_inputs(w, "input:telar.reply-read"), 1);
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn a_question_survives_unrelated_turns_until_the_user_replies_and_reaches_its_seat_once() {
        let w = World::new("ask-reply");
        let agent = Agent {
            log: w.dir.join("acp.jsonl"),
            counter: w.dir.join("turn.count"),
        };
        let (asked, base) = two_questions_and_a_done_turn(&w, &agent);
        let (id, q1) = reply_to_first(&w, &asked);
        reply_wakes_and_is_read_once(&w, (&agent, base), (&id, &q1));
        assert_eq!(rows(&inbox(&w)), vec![asked[1].clone()]);
        let withdraw = ["withdraw", "c-000001", "--reason", "done", "--as", "owner"];
        w.telar().args(withdraw).assert().code(0);
        w.host_once();
        assert_eq!(inbox(&w), Vec::<Value>::new());
        assert_eq!(
            refusal(&w, &[&asked[1].0, "late"], None),
            "QUESTION_NOT_OPEN"
        );
        w.telar().arg("replay").assert().code(0);
        assert!(Path::new(&agent.log).exists());
    }

    #[test]
    fn a_reply_wakes_a_standing_only_seat_without_making_its_idle_turn_stuck() {
        let w = World::new("ask-reply-standing");
        let agent = Agent {
            log: w.dir.join("acp.jsonl"),
            counter: w.dir.join("turn.count"),
        };
        let idle = turn(&json!({ "promptChunks": ["idle"] }));
        agent.script_with(&w, &json!([ask("Retire the area?"), idle]), |w, cfg| {
            install_area(w, cfg, Area::Standing);
        });
        w.host_once();
        w.host_once();
        assert_eq!(
            (agent.turns(), outcomes(&w)),
            (1, vec![String::from("asked")])
        );
        let ask_id = rows(&inbox(&w))[0].0.clone();
        let out = w.telar().args(["reply", &ask_id, "Keep it."]).output();
        let text = String::from_utf8(out.unwrap().stdout).unwrap();
        let recorded = text
            .trim()
            .strip_prefix(&format!("REPLY_RECORDED {ask_id} "));
        let id = recorded.unwrap().to_owned();
        w.host_once();
        assert_eq!(agent.turns(), 2, "the reply wakes the standing-only seat");
        let with_id = |e: &&Value| e["method"] == "session/prompt" && e.to_string().contains(&id);
        assert_eq!(read_acp_log(&agent.log).iter().filter(with_id).count(), 1);
        w.host_once();
        w.host_once();
        assert_eq!(agent.turns(), 2);
        assert_ne!(read_turn_json(&w, "s-000001")["phase"], json!("stuck"));
        assert_eq!(status_json(&w)["stuck"], json!([]));
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn reply_alone_wakes_an_opted_in_seat_once() {
        let w = World::new("ask-reply-alone");
        let agent = Agent {
            log: w.dir.join("acp.jsonl"),
            counter: w.dir.join("turn.count"),
        };
        agent.script_with(
            &w,
            &json!([turn(&json!({"promptChunks":["idle"]}))]),
            |w, cfg| install_area(w, cfg, Area::Optional),
        );
        w.host_once();
        assert_eq!(agent.turns(), 0);
        w.telar()
            .env("TELAR_SEAT", SEAT)
            .args(["ask", "Which scope?"])
            .assert()
            .code(0);
        let id = rows(&inbox(&w))[0].0.clone();
        w.telar().args(["reply", &id, "Keep it."]).assert().code(0);
        w.host_once();
        w.host_once();
        assert_eq!(agent.turns(), 1);
        let prompts = read_acp_log(&agent.log);
        assert!(prompts.iter().any(|e| e["method"] == "session/prompt"
            && e.to_string().contains("Preserve the accepted scope.")));
        assert_eq!(status_json(&w)["stuck"], json!([]));
        w.telar().arg("replay").assert().code(0);
    }

    type SqlEngine = Engine<SqliteTrailStore, ManualClock>;

    fn input(e: &mut SqlEngine, name: &str, val: Value, by: String) -> String {
        let next = e.extension_observations().keys().next_back();
        let step = StepIndex::new(next.map_or(0, |s| s.as_u64().saturating_add(1))).unwrap();
        let (name, digest) = (
            NamespacedName::new(name).unwrap(),
            InputDigest::from_call(&val, None),
        );
        let point = ExtensionPoint::Input(name.clone());
        let obs =
            ExtensionObservation::new(step, point, digest.unwrap(), BTreeMap::from([(name, val)]));
        let entry = e
            .record_extension_observation(obs.unwrap(), Some(by))
            .unwrap();
        entry.id().as_str().to_owned()
    }

    fn rehold(e: &mut SqlEngine, seat: &SeatId, model: &str) {
        let key = NonEmptyString::new("model").unwrap();
        let holder = BTreeMap::from([(key, NonEmptyString::new(model).unwrap())]);
        assert_eq!(e.hold_seat(seat, holder, None).unwrap().len(), 1);
    }

    fn sql_engine(dir: &Path) -> (SqlEngine, SeatId) {
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let power =
            FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap());
        let db = power.unwrap().open_sqlite("trail.sqlite").unwrap();
        let spec = include_str!("../../../../docs/design/examples/t7a-plugin-check.spec.json");
        let clock = ManualClock::new(TimestampMs::new(100));
        let (store, vals) = (
            SqliteTrailStore::open_granted(db).unwrap(),
            ValidatorRegistry::new(),
        );
        let spec = InstallationSpec::from_json(spec).unwrap();
        let mut e = Engine::new(spec, store, clock, vals, (Box::new(NoEvaluators), None)).unwrap();
        let bound = e.bind_seat(RoleName::new("lead").unwrap(), SeatKey::All);
        (e, bound.unwrap().seat_id)
    }

    fn compact_replies(e: &SqlEngine, seat: &SeatId) -> usize {
        let (vals, mut evals) = (ValidatorRegistry::new(), EvaluatorRegistry::new());
        let full = replay_from_store(e.store(), &vals).unwrap();
        for target in [Some(seat.as_str()), None] {
            let inputs = e.store().read_active_projection(target).unwrap();
            let proj = SeatProjection::from_active_inputs(inputs, &[], (&vals, &mut evals));
            let seats = slice::from_ref(seat);
            let world = proj
                .unwrap()
                .build_world_for_seats(seats, (&vals, &mut evals));
            assert_eq!(
                world.seat_replies(seat),
                full.seat_replies(seat),
                "{target:?}"
            );
        }
        full.seat_replies(seat).len()
    }

    #[test]
    fn compact_show_keeps_questions_asked_before_the_seat_was_held_again() {
        let dir = scratch("ask-reply-projection").unwrap();
        let (mut e, seat) = sql_engine(&dir);
        let asked = |q: &str| json!({"seat": seat.as_str(), "role": "lead", "question": q});
        let q1 = input(&mut e, ASK_INPUT, asked("Which branch?"), seat.to_string());
        rehold(&mut e, &seat, "model-b");
        input(&mut e, ASK_INPUT, asked("Which tag?"), seat.to_string());
        rehold(&mut e, &seat, "model-a");
        let val = json!({"askId": q1, "seat": seat.as_str(), "answer": "main"});
        let id = input(&mut e, REPLY_INPUT, val, format!("{REPLY_INPUT}:{q1}"));
        assert_eq!(compact_replies(&e, &seat), 1);
        let read = json!({"seat": seat.as_str(), "replyId": id});
        input(&mut e, REPLY_READ_INPUT, read, seat.to_string());
        assert_eq!(compact_replies(&e, &seat), 0);
    }
}
