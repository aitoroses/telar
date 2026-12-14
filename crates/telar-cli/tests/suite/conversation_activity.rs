#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::write_fake_acp;
    use crate::attach::tests::{
        FifoGuard, acp_turns, attach_cfg, combined_out, hold_file_path, mkfifo, read_fifo_signal,
        write_fake_resume,
    };
    use crate::attach_conversation::tests::{CHAT, TERMINAL, methods};
    use crate::conversation_history::tests::{
        Client, SESSION, append, item, physical_work, registered, said_at, transcript, user_row,
    };
    use crate::conversation_kit::{Keys, Rig, SEAT, UI_KEY, Ui, authority, history};
    use crate::conversation_lifecycle::host::term;
    use crate::conversation_progress::tests::Chat;
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::thread;
    use telar_cli::cli::{Authority, ConversationDriver};
    use telar_scratch::socket_dir;

    const TWO_STEP_INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineSurface, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
        "import { acpRuntime, terminalSurface } from \"telar/std\";\n",
        "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
        "const gate = role(\"gate\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [reviewer, gate] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"waiting\", \"mid\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"first\", { from: \"open\", to: \"waiting\", needs: [answer(reviewer, empty)] }), step(\"advance\", { from: \"waiting\", to: \"mid\", needs: [answer(gate, empty)] }), step(\"finish\", { from: \"mid\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
        "const chat = defineSurface({ id: \"acme/surface/chat/1\", mode: \"conversation\", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({ mode: \"conversation\" }) });\n",
        "export const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], surfaces: [chat], spec: () => installation({ name: \"acme\", roles: [reviewer, gate], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" }, gate: { by: \"case\" } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn showing(activity: &Value) -> Authority {
        Authority {
            activity: [(SEAT.to_owned(), activity.clone())].into(),
            ..authority("gen-1")
        }
    }

    fn states(ui: &mut Ui, rig: &mut Rig) -> Vec<Value> {
        let frames = ui.frames(rig).into_iter();
        let activity = frames.filter(|f| f["kind"] == "activity");
        let shown = |f: Value| -> Value {
            let fields = f.as_object().unwrap().clone().into_iter();
            let kept = fields.filter(|(k, _)| k == "state" || k == "attemptId");
            Value::Object(kept.collect())
        };
        activity.map(shown).collect()
    }

    #[test]
    fn conversation_activity_reaches_a_registered_client_on_every_change_and_only_then() {
        let mut rig = Rig::new("act-flow", Some(history(2)));
        let mut ui = rig.registered();
        let mut idle = rig.ui();
        idle.handshake(&mut rig, "surface", UI_KEY);
        assert_eq!(states(&mut ui, &mut rig), [json!({ "state": "idle" })]);
        let held = json!({ "state": "held" });
        let running = json!({ "state": "running", "attemptId": "a-1" });
        let next = json!({ "state": "running", "attemptId": "a-2" });
        for shown in [&held, &held, &running, &running, &next, &held] {
            rig.ep.set_authority(showing(shown));
            rig.settle();
        }
        assert_eq!(
            states(&mut ui, &mut rig),
            [held.clone(), running, next, held]
        );
        assert_eq!(states(&mut idle, &mut rig), Vec::<Value>::new());
        assert!(ui.open(&mut rig));
    }

    #[test]
    fn conversation_activity_reaches_a_client_before_it_acknowledges_its_catch_up() {
        let mut rig = Rig::new("act-first", Some(history(2)));
        rig.ep.set_authority(showing(&json!({ "state": "held" })));
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let frames = ui.frames(&mut rig);
        let kinds: Vec<&Value> = frames.iter().map(|f| &f["kind"]).collect();
        assert_eq!(kinds, [&json!("snapshot"), &json!("activity")]);
        assert_eq!(frames[1]["state"], "held");
    }

    struct ModeRig {
        chat: Chat,
        enter: PathBuf,
        release: PathBuf,
        _sockets: telar_scratch::Scratch,
    }

    fn mode_rig(tag: &str, mode: &str) -> ModeRig {
        let mut w = World::new(tag);
        let sockets = socket_dir(tag).unwrap();
        w.xdg[2] = sockets.join("state");
        let hold = sockets.join("hold.sock");
        let enter = sockets.join("enter.fifo");
        let release = sockets.join("release.fifo");
        mkfifo(&enter);
        mkfifo(&release);
        let turn = json!({ "sessionId": SESSION, "currentModelId": "model-a", "holdSocket": hold.display().to_string(), "answerCase": "c-000001", "usage": { "inputTokens": 5, "outputTokens": 1 } });
        let acp = write_fake_acp(&w, &acp_turns(&w, &json!([turn, turn])));
        let log = w.dir.join("resume.jsonl").display().to_string();
        let res = write_fake_resume(
            &w,
            &json!({ "log": log, "enterFifo": enter.display().to_string(), "releaseFifo": release.display().to_string() }),
        );
        let mut cfg = attach_cfg(&acp, &res, None);
        cfg["env"] = json!({ "CLAUDE_CONFIG_DIR": w.dir.join("claude").display().to_string() });
        cfg["transcriptLayout"] = json!("claude-project");
        fs::write(w.dir.join("installation.ts"), TWO_STEP_INST).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 250, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Chat\" }} }}], seating: {{ roles: {{ gate: {{ manual: true }}, reviewer: {{ mode: \"{mode}\", surface: \"{CHAT}\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        w.telar().arg("check").assert().code(0);
        let chat = Chat {
            keys: Keys::new(tag),
            hold: UnixListener::bind(&hold).unwrap(),
            _sockets: socket_dir(&format!("{tag}-s")).unwrap(),
            w,
        };
        ModeRig {
            chat,
            enter,
            release,
            _sockets: sockets,
        }
    }

    fn expect_upsert(ui: &mut Client, want: &Value) {
        let got = ui.recv();
        assert_eq!((&got["kind"], &got["item"]), (&json!("upsert"), want));
    }

    fn verify_mode(tag: &str, mode: &str) {
        let rig = mode_rig(tag, mode);
        let mut host = rig.chat.spawn(&["host"], Some(&rig.chat.keys.host));
        let (t1_hold, _) = rig.chat.hold.accept().unwrap();
        rig.chat.wait_socket();
        let cwd = physical_work(&rig.chat);
        let path = transcript(&rig.chat, &cwd);
        fs::write(
            &path,
            format!(
                "{}\n{}\n",
                user_row(&cwd, "u-1", "host-ask"),
                said_at(&cwd, ("a-1", "msg-1", 0), "host-reply")
            ),
        )
        .unwrap();
        let (mut ui, snap) = registered(&rig.chat, None);
        assert_eq!(snap["kind"], json!("snapshot"), "{snap}");
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        );
        let run1 = ui.next_activity("running");
        let id1 = run1["attemptId"].as_str().unwrap().to_owned();
        assert_eq!(id1.len(), 64);
        drop(t1_hold);
        rig.chat.wait_works(1);
        assert_eq!(ui.next_activity("idle")["state"], json!("idle"));
        drop(ui);
        let (prompts, loads, works, entries) = (
            methods(&rig.chat.w, "session/prompt"),
            methods(&rig.chat.w, "session/load"),
            rig.chat.works(),
            fs::read_dir(&cwd).unwrap().count(),
        );
        let (mut ui, resumed) = registered(&rig.chat, Some(&snap["cursor"]));
        assert_eq!(resumed["cursor"], snap["cursor"]);
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": resumed["cursor"] }),
        );
        assert_eq!(ui.next_activity("idle")["state"], json!("idle"));
        assert_eq!(methods(&rig.chat.w, "session/prompt"), prompts);
        assert_eq!(methods(&rig.chat.w, "session/load"), loads);
        assert_eq!(rig.chat.works(), works);
        assert_eq!(fs::read_dir(&cwd).unwrap().count(), entries);
        assert!(!hold_file_path(&rig.chat.w).exists());
        exercise_cli(&rig, &mut ui, &cwd, &path);
        exercise_second_turn(&rig, &mut ui, (&cwd, &path, &id1));
        term(&mut host);
    }

    fn exercise_cli(rig: &ModeRig, ui: &mut Client, cwd: &str, path: &Path) {
        thread::scope(|s| {
            let cli = s.spawn(|| {
                let out = rig
                    .chat
                    .w
                    .telar()
                    .args(["attach", "s-000001", "--surface", TERMINAL])
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{}", combined_out(&out));
            });
            let guard = FifoGuard(rig.release.clone());
            read_fifo_signal(&rig.enter);
            let held = ui.next_activity("held");
            assert!(held.get("attemptId").is_none(), "{held}");
            append(
                path,
                &format!(
                    "{}\n{}\n",
                    user_row(cwd, "u-cli", "cli-prompt"),
                    said_at(cwd, ("a-cli", "msg-cli", 0), "cli-reply")
                ),
            );
            expect_upsert(ui, &item("user:u:u-cli:0", (2, 2), "user", "cli-prompt"));
            expect_upsert(
                ui,
                &item("assistant:m:msg-cli:0", (3, 3), "assistant", "cli-reply"),
            );
            drop(guard);
            cli.join().unwrap();
        });
        assert_eq!(ui.next_activity("idle")["state"], json!("idle"));
    }

    fn exercise_second_turn(rig: &ModeRig, ui: &mut Client, (cwd, path, id1): (&str, &Path, &str)) {
        let ans = rig.chat.w.dir.join("advance.json");
        fs::write(&ans, "{}").unwrap();
        let zseat = rig
            .chat
            .w
            .payloads("seat-bound")
            .into_iter()
            .find(|p| p["role"] == "gate")
            .and_then(|p| p["seat_id"].as_str().map(ToOwned::to_owned))
            .unwrap();
        rig.chat
            .w
            .telar()
            .env("TELAR_SEAT", format!("acme/{zseat}"))
            .args(["answer", "c-000001", ans.to_str().unwrap()])
            .assert()
            .code(0);
        let (t2_hold, _) = rig.chat.hold.accept().unwrap();
        let run2 = ui.next_activity("running");
        let id2 = run2["attemptId"].as_str().unwrap();
        assert_eq!(id2.len(), 64);
        assert_ne!(id2, id1);
        append(
            path,
            &format!(
                "{}\n",
                said_at(cwd, ("a-off", "msg-off", 0), "offline-turn")
            ),
        );
        expect_upsert(
            ui,
            &item("assistant:m:msg-off:0", (4, 4), "assistant", "offline-turn"),
        );
        drop(t2_hold);
        rig.chat.wait_works(3);
    }

    #[test]
    fn conversation_activity_projects_running_held_and_idle_with_cli_and_offline_turns_in_turn_mode()
     {
        verify_mode("act-turn", "turn");
    }

    #[test]
    fn conversation_activity_projects_running_held_and_idle_with_cli_and_offline_turns_in_live_mode()
     {
        verify_mode("act-live", "live");
    }
}
