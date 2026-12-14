#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        Steps, assert_work_meta, install_acp_reviewer_profiles, prompt_count, read_acp_log,
        read_seat_state_json, run_session_pass, telar_bin_str, world_watch_env, world_xdg_env_json,
        write_named_fake_acp,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use telar_cli::cli::HostSession;
    use telar_core::world::{ManualClock, TimestampMs};

    const WEEKLY: &str = "You've hit your weekly limit · resets 12pm (Europe/Madrid)";
    const SPEND: &str = "You've hit your individual spend limit · run /usage-credits to raise it, or visit https://claude.ai/admin-settings/usage · your 5-hour limit resets 5:30am (Europe/Madrid)";
    const BANNERS: [(&str, &str); 2] = [("weekly", WEEKLY), ("spend", SPEND)];
    const P1: &str = "telar.std/runtime/acp/1@acct-1";
    const P2: &str = "telar.std/runtime/acp/1@acct-2";

    fn limit_turn(banner: &str, session: &str, code: i64, data: Option<Value>) -> Value {
        let message = if code == -32603 {
            format!("Internal error: {banner}")
        } else {
            banner.to_owned()
        };
        let mut turn = json!({ "sessionId": session, "currentModelId": "model-a", "failChunks": [banner], "failCode": code, "failReason": message });
        if let Some(d) = data {
            turn["failData"] = d;
        }
        turn
    }

    fn profile_cfg(w: &World, name: &str, turns: &Value) -> Value {
        json!({
            "log": w.dir.join(format!("acp-{name}.jsonl")).display().to_string(),
            "counterFile": w.dir.join(format!("{name}.count")).display().to_string(),
            "telarBin": telar_bin_str(),
            "answerFile": w.dir.join("ans.json").display().to_string(),
            "turns": turns,
        })
    }

    fn install(w: &World, turns1: &Value, turns2: &Value) {
        let profiles: Vec<Value> = [("acct-1", "p1", turns1), ("acct-2", "p2", turns2)]
            .into_iter()
            .map(|(account, name, turns)| {
                let (exe, cfg) = write_named_fake_acp(w, name, &profile_cfg(w, name, turns));
                json!({
                    "runtime": "telar.std/runtime/acp/1",
                    "account": account,
                    "cfg": { "executable": exe, "args": [cfg], "env": world_xdg_env_json(w), "pricing": { "model-a": { "input": 2, "output": 10 } } }
                })
            })
            .collect();
        install_acp_reviewer_profiles(w, Steps::One, &json!(profiles).to_string());
        w.telar().arg("check").assert().code(0);
    }

    fn answer_turn(session: Option<&str>) -> Value {
        let mut turn = json!({ "currentModelId": "model-a", "promptChunks": ["approved"], "answerCase": "c-000001", "usage": { "inputTokens": 1000, "outputTokens": 200 } });
        if let Some(s) = session {
            turn["sessionId"] = json!(s);
        }
        turn
    }

    fn logs(w: &World) -> (PathBuf, PathBuf) {
        (w.dir.join("acp-p1.jsonl"), w.dir.join("acp-p2.jsonl"))
    }

    fn assert_readings(work: &Value, tokens: Option<(i64, i64, f64)>) {
        let r = &work["evidence"]["readings"];
        match tokens {
            Some((input, output, usd)) => {
                assert_eq!(
                    (&r["tokens.input"], &r["tokens.output"]),
                    (&json!(input), &json!(output))
                );
                assert!(
                    (r["usd"].as_f64().unwrap() - usd).abs() < 1e-9,
                    "work={work}"
                );
            }
            None => assert!(
                r.get("tokens.input").is_none() && r.get("usd").is_none(),
                "work={work}"
            ),
        }
    }

    fn case_done(w: &World) -> bool {
        w.payloads("case-closed")
            .iter()
            .any(|c| c["state"] == json!("done"))
    }

    #[test]
    fn quota_envelopes_fail_over_to_the_next_profile_on_the_same_wake() {
        let priced = json!({ "usage": { "inputTokens": 500, "outputTokens": 100 } });
        for ((name, banner), (code, data, a_readings)) in BANNERS.into_iter().flat_map(|b| {
            [
                (-32003, None, None),
                (-32603, Some(priced.clone()), Some((500, 100, 0.002))),
            ]
            .map(|c| (b, c))
        }) {
            let w = World::new(&format!("acp-{name}-failover{code}"));
            install(
                &w,
                &json!([limit_turn(banner, "sess-a", code, data)]),
                &json!([answer_turn(Some("sess-b"))]),
            );
            w.host_once();

            let works = w.payloads("work-recorded");
            assert_eq!(works.len(), 2, "code={code} works={works:?}");
            assert_work_meta(&works[0], "limited", P1, "sess-a");
            assert_work_meta(&works[1], "done", P2, "sess-b");
            for wk in &works {
                assert_eq!(wk["cases"], json!(["c-000001"]));
            }
            assert_readings(&works[0], a_readings);
            assert_readings(&works[1], Some((1000, 200, 0.004)));
            assert!(case_done(&w), "code={code}");
            let (log1, log2) = logs(&w);
            assert_eq!((prompt_count(&log1), prompt_count(&log2)), (1, 1));

            w.host_once();
            assert_eq!((prompt_count(&log1), prompt_count(&log2)), (1, 1));
            assert_eq!(w.payloads("work-recorded").len(), 2);
            w.telar().arg("replay").assert().code(0);
        }
    }

    #[test]
    fn a_generic_error_beside_the_quota_text_stays_failed_without_failover() {
        for (name, banner) in BANNERS {
            let w = World::new(&format!("acp-{name}-generic"));
            let generic = json!({ "sessionId": "sess-a", "failChunks": [banner], "failCode": -32603, "failReason": "Internal error" });
            install(&w, &json!([generic]), &json!([answer_turn(Some("sess-b"))]));
            drop(w.host_once_stderr());

            let works = w.payloads("work-recorded");
            assert_eq!(works.len(), 1, "works={works:?}");
            assert_work_meta(&works[0], "failed", P1, "sess-a");
            let (log1, log2) = logs(&w);
            assert_eq!((prompt_count(&log1), prompt_count(&log2)), (1, 0));
            assert!(!case_done(&w));
        }
    }

    #[test]
    fn exhausted_quota_profiles_cool_down_without_spinning_and_recover_when_due() {
        for (name, banner) in BANNERS {
            exhausted_profiles_cool_down_and_recover(name, banner);
        }
    }

    fn assert_no_spawns(session: &mut HostSession, clock: &mut ManualClock, ats: &[i64]) {
        for &at in ats {
            let (stats, _) = run_session_pass(session, clock, at);
            assert_eq!(stats.runner_spawns, 0, "at={at}");
        }
    }

    fn exhausted_profiles_cool_down_and_recover(name: &str, banner: &str) {
        let w = World::new(&format!("acp-{name}-exhausted"));
        let deadline = json!({ "retryAfter": "1970-01-01T00:01:00Z" });
        install(
            &w,
            &json!([
                limit_turn(banner, "sess-a", -32003, None),
                limit_turn(banner, "sess-a", -32603, None),
                answer_turn(None)
            ]),
            &json!([limit_turn(banner, "sess-b", -32603, Some(deadline))]),
        );
        let mut session = HostSession::open(world_watch_env(&w)).unwrap().join_turns();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        let (log1, log2) = logs(&w);

        drop(run_session_pass(&mut session, &mut clock, 1_000));
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 2, "works={works:?}");
        assert_work_meta(&works[0], "limited", P1, "sess-a");
        assert_work_meta(&works[1], "limited", P2, "sess-b");
        assert_eq!((prompt_count(&log1), prompt_count(&log2)), (1, 1));
        let st = read_seat_state_json(&w, "s-000001");
        assert_eq!(st["profileRetryAfterMs"], json!({ P1: 6_000, P2: 60_000 }));
        assert_eq!(st["profileSessions"], json!({ P1: "sess-a", P2: "sess-b" }));

        assert_no_spawns(&mut session, &mut clock, &[2_000, 5_999]);
        assert_eq!((prompt_count(&log1), prompt_count(&log2)), (1, 1));
        assert_eq!(w.payloads("work-recorded").len(), 2);

        drop(run_session_pass(&mut session, &mut clock, 6_000));
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 3, "works={works:?}");
        assert_work_meta(&works[2], "limited", P1, "sess-a");
        assert_eq!((prompt_count(&log1), prompt_count(&log2)), (2, 1));
        let st = read_seat_state_json(&w, "s-000001");
        assert_eq!(st["profileRetryAfterMs"], json!({ P1: 11_000, P2: 60_000 }));
        assert!(!case_done(&w));

        assert_no_spawns(&mut session, &mut clock, &[10_999]);
        drop(run_session_pass(&mut session, &mut clock, 11_000));
        session.close(&mut Vec::new()).unwrap();
        drop(session);
        assert_eq!((prompt_count(&log1), prompt_count(&log2)), (3, 1));
        let loads: Vec<Value> = read_acp_log(&log1)
            .into_iter()
            .filter(|e| e["method"] == "session/load")
            .map(|e| e["params"]["sessionId"].clone())
            .collect();
        assert_eq!(loads, vec![json!("sess-a"), json!("sess-a")]);
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 4);
        assert_work_meta(&works[3], "done", P1, "sess-a");
        assert!(case_done(&w));
        w.telar().arg("replay").assert().code(0);
    }
}
