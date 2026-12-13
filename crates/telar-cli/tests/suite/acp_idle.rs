#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        make_persistent_profile, prompt_count, read_acp_log, read_case_cost, read_turn_json,
        run_session_pass, simulate_crashed_idle_relaunch, stuck_notice_count, telar_bin_str,
        world_watch_env, world_xdg_env_json, write_fake_acp,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use telar_cli::cli::HostSession;
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::socket_dir;
    use telar_std::host::{IDLE_RETRY_DELAY_MS, IDLE_RETRY_LINE};

    const SEAT: &str = "s-000001";

    const BUILDER_INSTALLATION: &str = r#"import { ack, answer, bound, contract, defineClass, defineInstallation, fields, guide, installation, message, openChild, protocol, role, step, t } from "telar/spec";
import { acpRuntime } from "telar/std";
const builder = role("builder", { view: "all" });
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [builder, lead] });
const empty = contract("empty", {});
const buildResult = contract("build-result", {});
const note = message("note", { payload: contract("note-p", { text: t.string({ nonEmpty: true }) }), template: (p) => guide`Note: ${p.text}`, ack: ack.none() });
const part = protocol("part", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["building", "built"], start: "building", final: ["built"],
  steps: [step("result", { from: "building", to: "built", needs: [answer(builder, buildResult)] })],
});
const outcome = protocol("outcome", {
  data: fields({ title: t.string({ nonEmpty: true }) }),
  states: ["building", LEAD_STATES"built"], start: "building", final: ["built"],
  children: [part],
  steps: [
    step("result", { from: "building", to: "built", needs: [answer(builder, buildResult)] }),
    LEAD_STEPS,
  ],
});
export const acme = defineInstallation({ name: "acme", runtimes: [acpRuntime], spec: () => installation({ name: "acme", roles: [builder, lead], classes: [ops], protocols: [outcome, part], messages: [note], root: outcome, roster: { seating: {}, caps: {}, bindings: { builder: BINDING } } }) });
export const { declare, call } = acme;
"#;

    const RESCOPE: (&str, &str) = (
        r#""rebuilding", "#,
        r#"step("rescope", { from: "building", to: "rebuilding", needs: [answer(lead, empty)] }), step("rebuild", { from: "rebuilding", to: "built", needs: [answer(builder, buildResult)] })"#,
    );
    const SPLIT: (&str, &str) = (
        "",
        r#"step("split", { from: "building", to: "building", bound: bound({ max: 2, onLimit: lead }), needs: [answer(lead, empty)], then: [openChild(part, { for: builder, data: { title: "Part" } })] })"#,
    );

    fn usage() -> Value {
        json!({ "inputTokens": 500, "outputTokens": 100 })
    }

    type Shape<'a> = (&'a str, (&'a str, &'a str));

    fn render(binding: &str, (states, steps): (&str, &str)) -> String {
        BUILDER_INSTALLATION
            .replace("BINDING", binding)
            .replace("LEAD_STATES", states)
            .replace("LEAD_STEPS", steps)
    }

    fn builder_config(profiles: &str) -> String {
        format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"outcome\", data: {{ title: \"Case 1\" }} }}], seating: {{ roles: {{ lead: {{ manual: true }}, builder: {{ mode: \"turn\", profiles: [{profiles}] }} }} }} }} as never);\n"
        )
    }

    fn install(w: &World, inst: &str, config: &str) {
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        w.telar().arg("check").assert().code(0);
    }

    fn install_builder(w: &World, (binding, shape): Shape<'_>, profiles: &str) {
        install(w, &render(binding, shape), &builder_config(profiles));
    }

    fn builder_world(tag: &str, shape: Shape<'_>, turns: &Value) -> (World, PathBuf) {
        let w = World::new(tag);
        let (log_path, _, prof) = make_persistent_profile(&w, "acct-build", turns);
        install_builder(&w, shape, &prof);
        (w, log_path)
    }

    fn by_case(tag: &str, turns: &Value) -> (World, PathBuf) {
        builder_world(tag, (r#"{ by: "case" }"#, RESCOPE), turns)
    }

    fn send_note(w: &World, case_id: &str, text: &str) {
        let msg = w.dir.join("lead-msg.json");
        let body = json!({ "to": "builder", "kind": "note", "payload": { "text": text } });
        fs::write(&msg, body.to_string()).unwrap();
        w.telar()
            .args(["send", case_id, msg.to_str().unwrap(), "--as", "lead"])
            .assert()
            .code(0);
    }

    fn lead_answers(w: &World, case_id: &str) {
        let ans = w.dir.join("lead-ans-manual.json");
        fs::write(&ans, "{}").unwrap();
        w.telar()
            .args(["answer", case_id, ans.to_str().unwrap()])
            .assert()
            .code(0);
    }

    fn all_prompts(w: &World) -> usize {
        let logs = fs::read_dir(&w.dir).unwrap().map(|e| e.unwrap().path());
        logs.filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
            .map(|p| prompt_count(&p))
            .sum()
    }

    fn host_passes(w: &World, clock: &mut ManualClock, at_ms: &[i64]) -> usize {
        let before = all_prompts(w);
        let mut session = HostSession::open(world_watch_env(w)).unwrap().join_turns();
        for at in at_ms {
            run_session_pass(&mut session, clock, *at);
        }
        session.close(&mut Vec::new()).unwrap();
        all_prompts(w).saturating_sub(before)
    }

    fn delivered_notices(w: &World) -> usize {
        let db = rusqlite::Connection::open(w.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
        let sql = "SELECT count(*) FROM facts d JOIN facts r ON json_extract(d.payload, '$.message') = r.id WHERE d.kind = 'message-delivered' AND r.kind = 'message-recorded' AND json_extract(r.payload, '$.message_kind') = 'stuck-notice'";
        usize::try_from(db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap()).unwrap()
    }

    fn phase(w: &World) -> Value {
        read_turn_json(w, SEAT)["phase"].clone()
    }

    fn assert_built_and_settled(w: &World, ctx: &str) {
        let turn = w.xdg[2].join(format!("telar/acme/turns/{SEAT}.json"));
        assert!(!turn.exists(), "{ctx}");
        let out = w
            .telar()
            .args(["case", "c-000001", "--json"])
            .output()
            .unwrap();
        let case: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(case["state"], json!("built"), "{ctx}: {case}");
        w.telar().arg("replay").assert().code(0);
    }

    fn seat_debts(w: &World) -> usize {
        let show = w
            .telar()
            .args(["show", "--json", "--seat", &format!("acme/{SEAT}")])
            .output()
            .unwrap();
        let shown: Value = serde_json::from_slice(&show.stdout).unwrap();
        shown["debts"].as_array().map_or(0, Vec::len)
    }

    fn assert_cost(w: &World, prompts: usize) {
        assert_eq!(w.payloads("work-recorded").len(), prompts);
        let cost = read_case_cost(w, "c-000001");
        assert_eq!(
            (&cost["known"], &cost["turns"]),
            (&json!(true), &json!(prompts))
        );
        let usd = cost["usd"].as_f64().unwrap();
        let priced = f64::from(u32::try_from(prompts).unwrap());
        assert!(priced.mul_add(-0.002, usd).abs() < 1e-9, "{usd}");
    }

    fn stuck_status(w: &World) -> String {
        let out = w.telar().args(["status", "--json"]).output().unwrap();
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["stuck"].to_string()
    }

    fn assert_idle_stop(w: &World, clock: &mut ManualClock, at_ms: [i64; 4], prompts: usize) {
        assert_eq!(host_passes(w, clock, &at_ms[..2]), 0);
        simulate_crashed_idle_relaunch(w, SEAT);
        assert_eq!(host_passes(w, clock, &at_ms[2..]), 0);
        assert_eq!(prompt_count(&w.dir.join("acp.jsonl")), prompts);
        assert_cost(w, prompts);
        assert_eq!(phase(w), json!("stuck"));
        assert_eq!(
            read_turn_json(w, SEAT)["idleRetry"]["kind"],
            json!("pending")
        );
        let stuck = stuck_status(w);
        assert!(
            stuck.contains("c-000001")
                && stuck.contains("ended idle without acting; host retries at"),
            "{stuck}"
        );
        assert_eq!([stuck_notice_count(w), delivered_notices(w)], [0; 2]);
    }

    fn idle_turn() -> Value {
        json!({ "sessionId": "sess-build", "currentModelId": "model-a", "promptChunks": ["looked, did nothing"], "usage": usage() })
    }

    fn prompt_texts(log: &Path) -> Vec<String> {
        let rpc = read_acp_log(log);
        let prompts = rpc.iter().filter(|e| e["method"] == "session/prompt");
        prompts
            .map(|e| {
                e["params"]["prompt"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    fn retry_prompts(log: &Path) -> usize {
        let texts = prompt_texts(log);
        texts.iter().filter(|t| t.contains(IDLE_RETRY_LINE)).count()
    }

    fn assert_one_retry_then_notice(w: &World, log: &Path, prompts: usize) {
        assert_eq!(prompt_count(log), prompts);
        assert_eq!(retry_prompts(log), 1);
        assert_cost(w, prompts);
        assert_eq!(phase(w), json!("stuck"));
        assert_eq!([stuck_notice_count(w), delivered_notices(w)], [1; 2]);
        assert_eq!(seat_debts(w), 1);
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn idle_retry_wakes_once_after_backoff() {
        let (w, log) = by_case("acp-idle-retry-once", &json!([idle_turn()]));
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        let at_ms = 2_000 + IDLE_RETRY_DELAY_MS;
        let pending = json!({ "kind": "pending", "atMs": at_ms });
        assert_eq!(read_turn_json(&w, SEAT)["idleRetry"], pending);
        let stuck = stuck_status(&w);
        assert!(
            stuck.contains("host retries at 1970-01-01T00:05:02.000Z"),
            "{stuck}"
        );
        assert_eq!(stuck_notice_count(&w), 0);
        assert_eq!(host_passes(&w, &mut clock, &[3_000, at_ms - 1]), 0);
        assert_eq!(host_passes(&w, &mut clock, &[at_ms]), 1);
        let texts = prompt_texts(&log);
        let retry = texts.last().unwrap();
        let first_line = retry.lines().next().unwrap();
        assert!(first_line.ends_with(IDLE_RETRY_LINE), "{retry}");
        assert!(
            retry.contains("builder owes `build-result` on case c-000001"),
            "{retry}"
        );
        assert_eq!(host_passes(&w, &mut clock, &[at_ms + 1, 10 * at_ms]), 0);
        assert_one_retry_then_notice(&w, &log, 2);
        let ids: Vec<Value> = w
            .payloads("work-recorded")
            .iter()
            .map(|p| p["work_id"].clone())
            .collect();
        assert_eq!(
            ids,
            [json!("sess-build:turn-1"), json!("sess-build:turn-2")]
        );
    }

    fn record_retry_launch(w: &World, at_ms: i64) {
        let path = w.xdg[2].join(format!("telar/acme/turns/{SEAT}.json"));
        let mut turn = read_turn_json(w, SEAT);
        let rec = turn.as_object_mut().unwrap();
        rec.remove("reason");
        rec.insert(String::from("phase"), json!("woken"));
        rec.insert(String::from("startedAtMs"), json!(at_ms));
        rec.insert(String::from("idleRetry"), json!({ "kind": "sent" }));
        fs::write(path, turn.to_string()).unwrap();
        simulate_crashed_idle_relaunch(w, SEAT);
    }

    #[test]
    fn idle_retry_restart_never_repeats_it_and_relaunches_an_interrupted_retry() {
        for interrupted in [false, true] {
            let tag = format!("acp-idle-retry-restart-{interrupted}");
            let (w, log) = by_case(&tag, &json!([idle_turn()]));
            let mut clock = ManualClock::new(TimestampMs::new(1_000));
            assert_eq!(host_passes(&w, &mut clock, &[1_000]), 1);
            simulate_crashed_idle_relaunch(&w, SEAT);
            assert_idle_stop(&w, &mut clock, [2_000, 3_000, 4_000, 5_000], 1);
            let at_ms = 2_000 + IDLE_RETRY_DELAY_MS;
            if interrupted {
                record_retry_launch(&w, at_ms);
            }
            assert_eq!(host_passes(&w, &mut clock, &[at_ms]), 1, "{interrupted}");
            assert_eq!(host_passes(&w, &mut clock, &[at_ms + 1, 3_600_000]), 0);
            simulate_crashed_idle_relaunch(&w, SEAT);
            assert_eq!(host_passes(&w, &mut clock, &[7_200_000, 10_800_000]), 0);
            assert_one_retry_then_notice(&w, &log, 2);
        }
    }

    #[test]
    fn idle_retry_cleared_by_work_change() {
        let turns = json!([idle_turn(), reading_turn(), idle_turn(), reading_turn()]);
        let (w, log) = by_case("acp-idle-retry-cleared", &turns);
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        send_note(&w, "c-000001", "fresh evidence");
        assert_eq!(host_passes(&w, &mut clock, &[100_000, 200_000]), 1);
        assert_eq!(retry_prompts(&log), 0);
        let at_ms = 200_000 + IDLE_RETRY_DELAY_MS;
        let pending = json!({ "kind": "pending", "atMs": at_ms });
        assert_eq!(read_turn_json(&w, SEAT)["idleRetry"], pending);
        assert_eq!(host_passes(&w, &mut clock, &[302_000, at_ms - 1]), 0);
        assert_eq!(host_passes(&w, &mut clock, &[at_ms, at_ms + 1]), 1);
        assert_eq!((retry_prompts(&log), stuck_notice_count(&w)), (1, 1));
        send_note(&w, "c-000001", "more evidence");
        assert_eq!(host_passes(&w, &mut clock, &[at_ms + 2, at_ms + 3]), 1);
        assert_eq!(prompt_count(&log), 4);
        assert_eq!(retry_prompts(&log), 1);
        assert_eq!(
            read_turn_json(&w, SEAT)["idleRetry"]["kind"],
            json!("pending")
        );
        w.telar().arg("replay").assert().code(0);
    }

    fn standing_world(tag: &str, turns: &Value) -> (World, PathBuf) {
        let w = World::new(tag);
        let (log, _, prof) = make_persistent_profile(&w, "acct-build", turns);
        let inst = render(r#"{ by: "case" }"#, RESCOPE).replace(
            "final: [\"built\"],\n  children",
            "final: [\"built\"], standing: [\"building\"],\n  children",
        );
        install(&w, &inst, &builder_config(&prof));
        (w, log)
    }

    #[test]
    fn idle_seat_without_debt_gets_no_retry() {
        for with_note in [false, true] {
            let tag = format!("acp-idle-no-debt-{with_note}");
            let (w, log) = standing_world(&tag, &json!([idle_turn()]));
            let mut clock = ManualClock::new(TimestampMs::new(1_000));
            assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
            let prompts = 1 + usize::from(with_note);
            if with_note {
                send_note(&w, "c-000001", "unread only");
                assert_eq!(host_passes(&w, &mut clock, &[3_000, 4_000]), 1);
            }
            let later = [3_600_000, 7_200_000, 10_800_000];
            assert_eq!(host_passes(&w, &mut clock, &later), 0, "{with_note}");
            assert_eq!((prompt_count(&log), retry_prompts(&log)), (prompts, 0));
            assert_eq!(w.payloads("work-recorded").len(), prompts);
            assert_eq!(read_turn_json(&w, SEAT).get("idleRetry"), None);
            let stopped = if with_note { "stuck" } else { "woken" };
            assert_eq!(phase(&w), json!(stopped));
            assert_eq!(stuck_notice_count(&w), usize::from(with_note));
            w.telar().arg("replay").assert().code(0);
        }
    }

    fn notice_targets(w: &World) -> Vec<Value> {
        let path = w.xdg[2].join("telar/acme/stuck-notices.json");
        let notices: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        let rows = notices.as_object().unwrap().values();
        rows.map(|n| n["target"]["role"].clone()).collect()
    }

    fn chief_world(tag: &str, own_recipient: Option<&str>) -> (World, PathBuf) {
        let w = World::new(tag);
        let (log, _, prof) = make_persistent_profile(&w, "acct-build", &json!([idle_turn()]));
        let inst = render(r#"{ by: "case" }"#, RESCOPE)
            .replace("const lead = role(\"lead\", { view: \"all\" });", "const lead = role(\"lead\", { view: \"all\" });\nconst chief = role(\"chief\", { view: \"all\" });")
            .replace("[builder, lead]", "[builder, lead, chief]");
        let own = own_recipient.map_or_else(String::new, |r| format!("onStuckRole: \"{r}\", "));
        let config = builder_config(&prof)
            .replace("seating: { roles: { lead: { manual: true }, ", "seating: { onStuckRole: \"chief\", roles: { lead: { manual: true }, chief: { manual: true }, ")
            .replace("builder: { mode: \"turn\", ", &format!("builder: {{ mode: \"turn\", {own}"));
        install(&w, &inst, &config);
        (w, log)
    }

    #[test]
    fn a_role_stuck_recipient_must_be_a_declared_role() {
        let (w, _) = chief_world("acp-idle-retry-unknown-recipient", Some("lead"));
        let path = w.dir.join("telar.config.ts");
        let cfg = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            cfg.replace("onStuckRole: \"lead\"", "onStuckRole: \"ghost\""),
        )
        .unwrap();
        let out = w.telar().arg("check").output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "{text}");
        let refusal = "seating.roles.builder.onStuckRole: unknown role \"ghost\"";
        assert!(
            text.contains("INVALID_SEATING") && text.contains(refusal),
            "{text}"
        );
    }

    #[test]
    fn idle_retry_second_idle_notifies_role_stuck_recipient() {
        for (own, recipient) in [(Some("lead"), "lead"), (None, "chief")] {
            let tag = format!("acp-idle-retry-notice-{recipient}");
            let (w, log) = chief_world(&tag, own);
            let mut clock = ManualClock::new(TimestampMs::new(1_000));
            assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
            let at_ms = 2_000 + IDLE_RETRY_DELAY_MS;
            assert_eq!(host_passes(&w, &mut clock, &[at_ms, at_ms + 1]), 1);
            assert_eq!(notice_targets(&w), [json!(recipient)], "{own:?}");
            assert_eq!(host_passes(&w, &mut clock, &[3_600_000, 7_200_000]), 0);
            assert_one_retry_then_notice(&w, &log, 2);
        }
    }

    fn note_mid_turn(w: &World) {
        send_note(w, "c-000001", "arrived mid-turn");
    }

    fn held_turn_with_arrival(
        w: &World,
        clock: &mut ManualClock,
        hold: &UnixListener,
        arrive: impl FnOnce(&World),
    ) {
        let mut session = HostSession::open(world_watch_env(w)).unwrap();
        run_session_pass(&mut session, clock, 10_000);
        let (prompted, _) = hold.accept().unwrap();
        arrive(w);
        drop(prompted);
        let mut session = session.join_turns();
        run_session_pass(&mut session, clock, 10_500);
        session.close(&mut Vec::new()).unwrap();
    }

    fn set_account(w: &World, from: &str, to: &str) {
        let path = w.dir.join("telar.config.ts");
        let cfg = fs::read_to_string(&path).unwrap();
        fs::write(&path, cfg.replace(from, to)).unwrap();
        w.telar().arg("check").assert().code(0);
    }

    fn reading_turn() -> Value {
        json!({ "currentModelId": "model-a", "readUnread": true, "promptChunks": ["read it"], "usage": usage() })
    }

    #[test]
    fn an_idle_build_seat_resumes_once_per_new_evidence_including_an_arrival_during_the_turn() {
        let sockets = socket_dir("hold").unwrap();
        let hold = sockets.join("read.sock");
        let turns = json!([
            { "sessionId": "sess-build", "currentModelId": "model-a", "promptChunks": ["looked"], "usage": usage() },
            { "currentModelId": "model-a", "readUnreadFirst": true, "holdSocket": hold.display().to_string(), "usage": usage() },
            reading_turn(),
            reading_turn(),
            { "currentModelId": "model-a", "promptChunks": ["saw the new step"], "usage": usage() },
            { "currentModelId": "model-a", "readUnread": true, "answerCase": "c-000001", "usage": usage() }
        ]);
        let (w, log) = by_case("acp-idle-wake-once", &turns);
        let listener = UnixListener::bind(&hold).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        send_note(&w, "c-000001", "fresh evidence");
        held_turn_with_arrival(&w, &mut clock, &listener, note_mid_turn);
        assert_eq!(prompt_count(&log), 2);
        assert_eq!(host_passes(&w, &mut clock, &[11_000, 12_000]), 1);
        assert_idle_stop(&w, &mut clock, [13_000, 14_000, 15_000, 16_000], 3);

        set_account(&w, "acct-build", "acct-other");
        assert_eq!(host_passes(&w, &mut clock, &[100_000, 200_000]), 0);
        set_account(&w, "acct-other", "acct-build");
        assert_eq!(host_passes(&w, &mut clock, &[250_000]), 0);
        assert_eq!(prompt_count(&log), 3);

        send_note(&w, "c-000001", "fresh evidence");
        assert_eq!(host_passes(&w, &mut clock, &[260_000]), 1);
        let drained = [270_000, 280_000, 290_000, 295_000];
        assert_idle_stop(&w, &mut clock, drained, 4);
        lead_answers(&w, "c-000001");
        assert_eq!(host_passes(&w, &mut clock, &[400_000]), 1);
        let rescoped = [410_000, 420_000, 430_000, 440_000];
        assert_idle_stop(&w, &mut clock, rescoped, 5);

        send_note(&w, "c-000001", "go build it");
        assert_eq!(host_passes(&w, &mut clock, &[500_000, 600_000]), 1);
        assert_eq!(prompt_count(&log), 6);
        assert_built_and_settled(&w, "final");
        let rpc = read_acp_log(&log);
        let loads: Vec<&Value> = rpc
            .iter()
            .filter(|e| e["method"] == "session/load")
            .collect();
        assert_eq!(loads.len(), 5);
        assert!(
            loads
                .iter()
                .all(|e| e["params"]["sessionId"] == json!("sess-build"))
        );
        assert_eq!(read_case_cost(&w, "c-000001")["turns"], json!(6));
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn an_idle_build_seat_bound_to_all_cases_resumes_once_for_a_second_case() {
        let turns = json!([
            { "sessionId": "sess-build", "currentModelId": "model-a", "usage": usage() },
            { "currentModelId": "model-a", "promptChunks": ["saw the part"], "usage": usage() }
        ]);
        let (w, log) = builder_world("acp-idle-by-all", (r#"{ by: "all" }"#, SPLIT), &turns);
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000, 3_000]), 1);
        assert_eq!(phase(&w), json!("stuck"));
        lead_answers(&w, "c-000001");
        assert_eq!(host_passes(&w, &mut clock, &[4_000, 5_000, 6_000]), 1);
        simulate_crashed_idle_relaunch(&w, SEAT);
        assert_eq!(host_passes(&w, &mut clock, &[7_000, 200_000]), 0);
        assert_eq!(prompt_count(&log), 2);
        assert_eq!(phase(&w), json!("stuck"));
        assert_eq!(read_turn_json(&w, SEAT)["cases"], json!(["c-000002"]));
        assert_eq!([stuck_notice_count(&w), delivered_notices(&w)], [0, 0]);
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn a_failed_or_limited_read_turn_retries_instead_of_stopping() {
        for read_stop in ["max_tokens", "rate_limited"] {
            let turns = json!([
                { "sessionId": "sess-build", "currentModelId": "model-a", "usage": usage() },
                { "currentModelId": "model-a", "readUnread": true, "stopReason": read_stop, "usage": usage() },
                { "currentModelId": "model-a", "readUnread": true, "answerCase": "c-000001", "usage": usage() }
            ]);
            let (w, log) = by_case(&format!("acp-read-retry-{read_stop}"), &turns);
            let mut clock = ManualClock::new(TimestampMs::new(1_000));
            assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
            send_note(&w, "c-000001", "fresh evidence");
            assert_eq!(host_passes(&w, &mut clock, &[10_000]), 1);
            assert_eq!(phase(&w), json!("wake-failed"), "{read_stop}");
            let later = [3_600_000, 7_200_000, 10_800_000];
            assert_eq!(host_passes(&w, &mut clock, &later), 1, "{read_stop}");
            assert_eq!(prompt_count(&log), 3);
            assert_built_and_settled(&w, read_stop);
        }
    }

    fn next_retry(w: &World) -> Value {
        let path = w.xdg[2].join("telar/acme/runner-errors.json");
        let errs: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        errs[SEAT]["nextRetryAtMs"].clone()
    }

    #[derive(Clone, Copy, Debug)]
    enum BeforeDeadline {
        Nothing,
        FreshNote,
        NewDebt,
    }

    fn failed_read_world(stop: &str, tag: &str, mid_turn: Option<&PathBuf>) -> (World, PathBuf) {
        let mut read = json!({ "currentModelId": "model-a", "readUnreadFirst": true, "stopReason": stop, "usage": usage() });
        if stop == "rate_limited" {
            read["retryAfter"] = json!("1970-01-01T00:10:00Z");
        }
        if let Some(hold) = mid_turn {
            read["holdSocket"] = json!(hold.display().to_string());
        }
        let turns = json!([
            { "sessionId": "sess-build", "currentModelId": "model-a", "usage": usage() },
            read,
            { "currentModelId": "model-a", "readUnread": true, "answerCase": "c-000001", "usage": usage() }
        ]);
        by_case(&format!("acp-read-deadline-{tag}"), &turns)
    }

    fn assert_read_retry_deadline(stop: &str, until: i64, before: BeforeDeadline) {
        let ctx = format!("{stop} {before:?}");
        let (w, log) = failed_read_world(stop, &format!("{stop}-{before:?}"), None);
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        send_note(&w, "c-000001", "fresh evidence");
        assert_eq!(host_passes(&w, &mut clock, &[10_000]), 1);
        assert_eq!(next_retry(&w), json!(until), "{ctx}");
        assert_eq!(host_passes(&w, &mut clock, &[10_001]), 0, "{ctx}");
        assert_eq!(
            host_passes(&w, &mut clock, &[until.saturating_sub(1)]),
            0,
            "{ctx}"
        );
        assert_eq!(next_retry(&w), json!(until), "{ctx}");
        assert_eq!(prompt_count(&log), 2, "{ctx}");
        let resume_at = match before {
            BeforeDeadline::Nothing => until,
            BeforeDeadline::FreshNote => {
                send_note(&w, "c-000001", "fresh evidence");
                until.saturating_sub(1)
            }
            BeforeDeadline::NewDebt => {
                lead_answers(&w, "c-000001");
                until.saturating_sub(1)
            }
        };
        assert_eq!(host_passes(&w, &mut clock, &[resume_at]), 1, "{ctx}");
        assert_eq!(prompt_count(&log), 3, "{ctx}");
        assert_eq!(
            host_passes(&w, &mut clock, &[until.saturating_add(10_000)]),
            0,
            "{ctx}"
        );
        assert_built_and_settled(&w, &ctx);
    }

    #[test]
    fn a_read_before_a_failed_retry_keeps_its_deadline_and_new_work_does_not_wait() {
        for before in [
            BeforeDeadline::Nothing,
            BeforeDeadline::FreshNote,
            BeforeDeadline::NewDebt,
        ] {
            assert_read_retry_deadline("max_tokens", 15_000, before);
        }
    }

    #[test]
    fn a_read_before_a_limited_retry_keeps_its_retry_after() {
        assert_read_retry_deadline("rate_limited", 600_000, BeforeDeadline::Nothing);
    }

    #[test]
    fn a_note_that_arrives_during_a_failed_read_turn_resumes_before_the_deadline() {
        let sockets = socket_dir("hold").unwrap();
        let hold = sockets.join("fail.sock");
        let (w, log) = failed_read_world("max_tokens", "mid-turn", Some(&hold));
        let listener = UnixListener::bind(&hold).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        send_note(&w, "c-000001", "fresh evidence");
        held_turn_with_arrival(&w, &mut clock, &listener, note_mid_turn);
        assert_eq!(next_retry(&w), json!(15_500));
        assert_eq!(host_passes(&w, &mut clock, &[11_000]), 1);
        assert_eq!(prompt_count(&log), 3);
        assert_built_and_settled(&w, "mid-turn");
    }

    #[test]
    fn new_debt_that_arrives_during_a_failed_turn_retries_as_a_fresh_failure() {
        let sockets = socket_dir("hold").unwrap();
        let hold = sockets.join("debt.sock");
        let failing = |read: &str| json!({ "currentModelId": "model-a", read: true, "stopReason": "max_tokens", "usage": usage() });
        let mut paused = failing("readUnreadFirst");
        paused["holdSocket"] = json!(hold.display().to_string());
        let turns = json!([
            { "sessionId": "sess-build", "currentModelId": "model-a", "usage": usage() },
            paused,
            failing("readUnread")
        ]);
        let (w, log) = by_case("acp-read-deadline-mid-turn-debt", &turns);
        let listener = UnixListener::bind(&hold).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        send_note(&w, "c-000001", "fresh evidence");
        held_turn_with_arrival(&w, &mut clock, &listener, |w| lead_answers(w, "c-000001"));
        assert_eq!(next_retry(&w), json!(15_500));
        assert_eq!(host_passes(&w, &mut clock, &[11_000]), 1);
        assert_eq!(prompt_count(&log), 3);
        assert_eq!(phase(&w), json!("wake-failed"));
        w.telar().arg("replay").assert().code(0);
    }

    fn fake_profile(w: &World, name: &str, turns: &Value) -> Value {
        let log = w.dir.join(format!("acp-{name}.jsonl"));
        let (exe, cfg) = write_fake_acp(
            w,
            &json!({
                "log": log.display().to_string(),
                "counterFile": w.dir.join(format!("counter-{name}.txt")).display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("lead-ans.json").display().to_string(),
                "turns": turns,
            }),
        );
        let own = w.dir.join(format!("acp-{name}.json"));
        fs::rename(cfg, &own).unwrap();
        json!({
            "runtime": "telar.std/runtime/acp/1",
            "account": format!("acct-{name}"),
            "cfg": { "executable": exe, "args": [own], "env": world_xdg_env_json(w), "pricing": { "model-a": { "input": 2, "output": 10 } } }
        })
    }

    #[test]
    fn a_limited_read_turn_fails_over_to_the_next_profile() {
        let w = World::new("acp-limited-failover");
        let a = fake_profile(
            &w,
            "a",
            &json!([
                { "sessionId": "sess-a", "currentModelId": "model-a", "usage": usage() },
                { "currentModelId": "model-a", "readUnread": true, "stopReason": "rate_limited", "retryAfter": "2030-01-01T00:00:00Z", "usage": usage() }
            ]),
        );
        let b = fake_profile(
            &w,
            "b",
            &json!([{ "sessionId": "sess-b", "currentModelId": "model-a", "answerCase": "c-000001", "usage": usage() }]),
        );
        install_builder(&w, (r#"{ by: "case" }"#, RESCOPE), &format!("{a}, {b}"));
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        send_note(&w, "c-000001", "fresh evidence");
        assert_eq!(host_passes(&w, &mut clock, &[11_000, 11_500]), 2);
        let prompts = ["a", "b"].map(|p| prompt_count(&w.dir.join(format!("acp-{p}.jsonl"))));
        assert_eq!(prompts, [2, 1]);
        assert_built_and_settled(&w, "failover");
        let ids: Vec<Value> = w
            .payloads("work-recorded")
            .iter()
            .map(|p| p["work_id"].clone())
            .collect();
        assert_eq!(
            ids,
            [
                json!("sess-a:turn-1"),
                json!("sess-a:turn-2"),
                json!("sess-b:turn-3")
            ]
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn a_failed_retry_turn_wakes_again_as_the_same_retry() {
        let failing =
            json!({ "currentModelId": "model-a", "stopReason": "max_tokens", "usage": usage() });
        let (w, log) = by_case(
            "acp-idle-retry-failed",
            &json!([idle_turn(), failing, idle_turn()]),
        );
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        let at_ms = 2_000 + IDLE_RETRY_DELAY_MS;
        assert_eq!(host_passes(&w, &mut clock, &[at_ms]), 1);
        assert_eq!(phase(&w), json!("wake-failed"));
        assert_eq!(
            read_turn_json(&w, SEAT)["idleRetry"],
            json!({ "kind": "sent" })
        );
        let later = [3_600_000, 3_600_001, 7_200_000, 7_200_001];
        assert_eq!(host_passes(&w, &mut clock, &later), 1);
        assert_eq!((prompt_count(&log), retry_prompts(&log)), (3, 2));
        assert_eq!(phase(&w), json!("stuck"));
        assert_eq!([stuck_notice_count(&w), delivered_notices(&w)], [1; 2]);
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn a_rate_limited_retry_fails_over_as_the_same_retry() {
        let w = World::new("acp-idle-retry-failover");
        let limited = json!({ "currentModelId": "model-a", "stopReason": "rate_limited", "retryAfter": "2030-01-01T00:00:00Z", "usage": usage() });
        let a = fake_profile(&w, "a", &json!([idle_turn(), limited]));
        let idle_b = json!({ "sessionId": "sess-b", "currentModelId": "model-a", "promptChunks": ["still nothing"], "usage": usage() });
        let b = fake_profile(&w, "b", &json!([idle_b]));
        install_builder(&w, (r#"{ by: "case" }"#, RESCOPE), &format!("{a}, {b}"));
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        let at_ms = 2_000 + IDLE_RETRY_DELAY_MS;
        assert_eq!(host_passes(&w, &mut clock, &[at_ms, at_ms + 1]), 2);
        let logs = ["a", "b"].map(|p| w.dir.join(format!("acp-{p}.jsonl")));
        assert_eq!(logs.each_ref().map(|l| prompt_count(l)), [2, 1]);
        assert_eq!(logs.each_ref().map(|l| retry_prompts(l)), [1, 1]);
        let later = [3_600_000, 3_600_001, 7_200_000];
        assert_eq!(host_passes(&w, &mut clock, &later), 0);
        assert_eq!(phase(&w), json!("stuck"));
        assert_eq!([stuck_notice_count(&w), delivered_notices(&w)], [1; 2]);
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn an_interrupted_retry_relaunches_changed_work_as_a_normal_turn() {
        let (w, log) = by_case(
            "acp-idle-retry-relaunch-changed",
            &json!([idle_turn(), reading_turn()]),
        );
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        let at_ms = 2_000 + IDLE_RETRY_DELAY_MS;
        record_retry_launch(&w, at_ms);
        send_note(&w, "c-000001", "fresh evidence");
        assert_eq!(host_passes(&w, &mut clock, &[at_ms, at_ms + 1]), 1);
        assert_eq!((prompt_count(&log), retry_prompts(&log)), (2, 0));
        let fresh = at_ms + 1 + IDLE_RETRY_DELAY_MS;
        let pending = json!({ "kind": "pending", "atMs": fresh });
        assert_eq!(read_turn_json(&w, SEAT)["idleRetry"], pending);
        assert_eq!(host_passes(&w, &mut clock, &[fresh - 1]), 0);
        assert_eq!(stuck_notice_count(&w), 0);
        w.telar().arg("replay").assert().code(0);
    }

    fn read_unread_as_seat(w: &World) {
        let seat = format!("acme/{SEAT}");
        let show = w
            .telar()
            .args(["show", "--json", "--seat", &seat])
            .output()
            .unwrap();
        let shown: Value = serde_json::from_slice(&show.stdout).unwrap();
        let unread = shown["unread"].as_array().unwrap();
        assert_eq!(unread.len(), 1, "{shown}");
        let msg = unread[0]["message"].as_str().unwrap();
        w.telar()
            .env("TELAR_SEAT", &seat)
            .args(["read", msg])
            .assert()
            .code(0);
    }

    #[test]
    fn a_drained_read_keeps_the_pending_retry() {
        let (w, log) = by_case("acp-idle-retry-drained", &json!([idle_turn()]));
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000]), 1);
        send_note(&w, "c-000001", "unread evidence");
        assert_eq!(host_passes(&w, &mut clock, &[10_000, 11_000]), 1);
        let at_ms = 11_000 + IDLE_RETRY_DELAY_MS;
        let pending = json!({ "kind": "pending", "atMs": at_ms });
        assert_eq!(read_turn_json(&w, SEAT)["idleRetry"], pending);
        read_unread_as_seat(&w);
        assert_eq!(host_passes(&w, &mut clock, &[100_000, at_ms - 1]), 0);
        assert_eq!(read_turn_json(&w, SEAT)["idleRetry"], pending);
        assert_eq!(stuck_notice_count(&w), 0);
        assert_eq!(host_passes(&w, &mut clock, &[at_ms]), 1);
        let texts = prompt_texts(&log);
        assert!(
            texts
                .last()
                .unwrap()
                .lines()
                .next()
                .unwrap()
                .ends_with(IDLE_RETRY_LINE)
        );
        assert_eq!(host_passes(&w, &mut clock, &[at_ms + 1, 10 * at_ms]), 0);
        assert_one_retry_then_notice(&w, &log, 3);
    }
}
