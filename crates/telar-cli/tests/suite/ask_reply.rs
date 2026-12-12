#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        install_acp_with_withdraw, prompt_count, read_acp_log, send_owner_note, status_json,
        status_text, telar_bin_str, write_fake_acp,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};

    const SEAT: &str = "acme/s-000001";

    struct Agent {
        log: PathBuf,
        counter: PathBuf,
    }

    impl Agent {
        fn script(&self, w: &World, turns: &Value) {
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
                install_acp_with_withdraw(w, &cfg.to_string());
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

    fn two_questions_and_a_done_turn(w: &World, agent: &Agent) -> Vec<(String, String)> {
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
        w.host_once();
        assert_eq!(agent.turns(), 4, "reading the notes is new evidence");
        assert_eq!(rows(&inbox(w)), asked);
        w.host_once();
        assert_eq!(agent.turns(), 4);
        assert_eq!(rows(&inbox(w)), asked, "a restart clears no question");
        asked
    }

    fn reply_to_first(w: &World, asked: &[(String, String)]) -> (String, String) {
        let ((q1, _), (q2, text2)) = (asked[0].clone(), asked[1].clone());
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
        (id, q1)
    }

    fn reply_wakes_and_is_read_once(w: &World, agent: &Agent, (id, q1): (&str, &str)) {
        let telar = telar_bin_str();
        let read = turn(&json!({ "runChecks": [[telar, "read", id]], "promptChunks": ["read"] }));
        let filler = turn(&json!({ "promptChunks": ["idle"] }));
        agent.script(w, &json!([{}, {}, {}, {}, read, filler]));
        let prompts = prompt_count(&agent.log);
        w.host_once();
        assert_eq!(
            agent.turns(),
            5,
            "a fresh reply wakes a seat that owes work"
        );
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
        w.host_once();
        w.host_once();
        assert_eq!(agent.turns(), 6, "reading the reply is new evidence once");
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
        let asked = two_questions_and_a_done_turn(&w, &agent);
        let (id, q1) = reply_to_first(&w, &asked);
        reply_wakes_and_is_read_once(&w, &agent, (&id, &q1));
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
}
