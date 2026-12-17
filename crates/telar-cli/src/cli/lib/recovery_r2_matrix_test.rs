#[cfg(test)]
mod matrix {
    use super::super::super::super::super::host::load_host_state;
    use super::super::super::super::super::recovery_r2_test::recovery_r2::fixture::{
        PROFILE_A, SEAT, T0, Team, edit_config, ended, opened, read_json, recorded, seat_prompts,
        staged_text, state_file, team, try_passes,
    };
    use super::super::super::super::super::recovery_r2_test::recovery_r2::seam::{go_on, stop_at};
    use super::super::super::super::super::seat_hold::with_trail;
    use serde_json::{Value, json};
    use std::fs;
    use telar_core::protocol::NonEmptyString;
    use telar_core::seat::SeatId;
    use telar_core::trail::{Work, WorkOutcome};
    use telar_std::host::format_utc_iso;

    const PROFILE_B: &str = "telar.std/runtime/acp/1@acct-b";
    const UNTIL: i64 = T0 + 900_000;

    type Scripts<'a> = (&'a [Value], Option<&'a [Value]>);

    fn limited(input: u64) -> Value {
        json!({ "stopReason": "rate_limited", "retryAfter": format_utc_iso(UNTIL), "usage": { "inputTokens": input, "outputTokens": input / 10 } })
    }

    fn crashed(t: &Team, step: &str, at: i64) {
        stop_at(SEAT, step);
        let err = try_passes(t, &[at]);
        go_on();
        assert!(
            step == "uncertain" || err.contains("CRASH_SEAM"),
            "{step}: {err}"
        );
    }

    fn priced(charges: Vec<Work>) -> Vec<Value> {
        let rows = charges.into_iter().map(|w| {
            let evidence = w.evidence.map(|e| e.to_exact_json().to_json_string());
            let cases: Vec<String> = w.cases.iter().map(|c| c.as_str().to_owned()).collect();
            let text = |s: Option<NonEmptyString>| s.map(|s| s.as_str().to_owned());
            let outcome = w.outcome.map(WorkOutcome::as_str);
            json!([
                w.id.as_str(),
                outcome,
                evidence,
                cases,
                text(w.profile),
                text(w.session)
            ])
        });
        rows.collect()
    }

    fn assert_pinned(held: &Value, ctx: &str) {
        let rows = held["charges"].as_array().unwrap();
        let usd: Vec<Value> = rows
            .iter()
            .map(|r| serde_json::from_str::<Value>(r[2].as_str().unwrap()).unwrap())
            .map(|e| e["readings"]["usd"].clone())
            .collect();
        assert_eq!(usd, [json!(0.0038), json!(0.0054)], "{ctx}: {held}");
        let sessions: Vec<&Value> = rows.iter().map(|r| &r[5]).collect();
        assert_eq!(
            sessions,
            [&json!("sess-a-s-000001"), &json!("sess-b-s-000001")],
            "{ctx}"
        );
    }

    fn settled(t: &Team) -> Value {
        let facts = recorded(t);
        let errors = t.home.state_dir.join("runner-errors.json");
        let failure = errors.exists().then(|| read_json(&errors)[SEAT].clone());
        json!({
            "charges": priced(facts.charges),
            "seat": read_json(&state_file(t, "seats", SEAT)),
            "turn": read_json(&state_file(t, "turns", SEAT)),
            "failure": failure,
            "notices": facts.notices,
            "staged": staged_text(t, SEAT),
            "prompts": seat_prompts(t, SEAT),
        })
    }

    fn blocked(t: &Team, detail: &str, prompts: usize) {
        let before = (priced(recorded(t).charges), staged_text(t, SEAT));
        for at in [T0 + 60_000, T0 + 600_000, T0 + 3_600_000] {
            let err = try_passes(t, &[at]);
            let line = format!("seat {SEAT}: COMPLETION_CONFLICT: seat {SEAT}: {detail}");
            assert!(err.contains(&line), "{err}");
            assert_eq!((priced(recorded(t).charges), staged_text(t, SEAT)), before);
            assert_eq!(seat_prompts(t, SEAT), prompts);
        }
        let seat = read_json(&state_file(t, "seats", SEAT));
        let saved = seat["completionConflict"].as_str().unwrap_or_default();
        assert!(saved.contains(detail), "{seat}");
    }

    #[test]
    fn a_stop_after_resolving_blocks_every_later_pass_without_a_second_prompt() {
        let t = team(
            "r2m-resolving",
            (&[ended("end_turn", 100)], None),
            ("turn", 1),
        );
        crashed(&t, "resolving", T0);
        let staged: Value = serde_json::from_str(&staged_text(&t, SEAT).unwrap()).unwrap();
        let resolving = staged["body"]["resolving"].as_object().unwrap();
        assert!(!resolving.contains_key("phase"), "{staged}");
        blocked(&t, "its paid result is still resolving", 1);
        assert_eq!(priced(recorded(&t).charges).len(), 0);
    }

    #[test]
    fn a_runtime_outcome_error_after_a_paid_prompt_keeps_resolving() {
        let t = team(
            "r2m-outcome",
            (&[ended("end_turn", 100)], None),
            ("turn", 1),
        );
        let runtime = "runtime: \"telar.std/runtime/acp/1\", account: \"acct-a\"";
        edit_config(
            &t,
            runtime,
            "runtime: \"acme/runtime/faulty/1\", account: \"acct-a\"",
        );
        let err = try_passes(&t, &[T0]);
        assert!(err.contains("outcome failed"), "{err}");
        blocked(&t, "its paid result is still resolving", 1);
        assert!(staged_text(&t, SEAT).unwrap().contains("\"resolving\""));
        assert_eq!(priced(recorded(&t).charges).len(), 0);
    }

    #[test]
    fn a_staging_error_blocks_the_seat_without_a_second_prompt() {
        let slot = "completions/s-000001.json";
        let jam = |t: &Team| t.home.state_dir.join(slot).display().to_string();
        let t = team("r2m-jam", (&[ended("end_turn", 100)], None), ("turn", 1));
        let script = t.dir.join("a.json");
        let mut cfg = read_json(&script);
        cfg["turns"][0]["jam"] = json!(jam(&t));
        fs::write(&script, cfg.to_string()).unwrap();
        let err = try_passes(&t, &[T0]);
        assert!(err.contains("another completion record is staged"), "{err}");
        blocked(&t, "its completion record is unreadable", 1);
        assert_eq!(priced(recorded(&t).charges).len(), 0);
    }

    fn base(tag: &str, a: &[Value], b: Option<&[Value]>) -> Value {
        let t = team(tag, (a, b), ("turn", 1));
        let err = try_passes(&t, &[T0, T0 + 1_000]);
        assert!(
            !err.contains("CONFLICT") && !err.contains("PASS_FAILED"),
            "{err}"
        );
        settled(&t)
    }

    fn converged(tag: &str, (a, b): Scripts<'_>, step: &str) -> Value {
        let t = team(tag, (a, b), ("turn", 1));
        crashed(&t, step, T0);
        let err = try_passes(&t, &[T0 + 1_000]);
        assert!(
            !err.contains("CONFLICT") && !err.contains("PASS_FAILED"),
            "{step}: {err}"
        );
        settled(&t)
    }

    const STEPS: [&str; 7] = [
        "ready",
        "append",
        "commit",
        "uncertain",
        "state",
        "turn",
        "remove",
    ];

    #[test]
    fn an_interrupted_done_turn_converges_to_one_charge() {
        let a = [ended("end_turn", 100)];
        let held = base("r2m-done", &a, None);
        assert_eq!(held["charges"].as_array().unwrap().len(), 1);
        assert_eq!(
            (&held["prompts"], &held["staged"]),
            (&json!(1), &Value::Null)
        );
        for step in STEPS {
            let tag = format!("r2m-done-{step}");
            assert_eq!(converged(&tag, (&a, None), step), held, "{step}");
        }
    }

    #[test]
    fn an_interrupted_failed_turn_counts_its_failure_once() {
        let a = [ended("max_tokens", 100)];
        let held = base("r2m-failed", &a, None);
        assert_eq!(held["failure"]["consecutiveFailures"], 1);
        assert_eq!(held["charges"][0][1], "failed");
        let steps = STEPS.iter().chain(&["failure", "notice"]);
        for step in steps {
            let tag = format!("r2m-failed-{step}");
            assert_eq!(converged(&tag, (&a, None), step), held, "{step}");
        }
    }

    #[test]
    fn a_limited_turn_fails_over_to_an_eligible_b_with_its_own_session_and_price() {
        let (a, b) = ([limited(100)], [ended("end_turn", 100)]);
        let held = base("r2m-limited", &a, Some(&b));
        let rows = held["charges"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{held}");
        assert_eq!(rows[0][0], "sess-a-s-000001:turn-1");
        assert_eq!(rows[1][0], "sess-b-s-000001:turn-2");
        assert_eq!(
            (&rows[0][4], &rows[1][4]),
            (&json!(PROFILE_A), &json!(PROFILE_B))
        );
        assert_pinned(&held, "base");
        assert_eq!(held["seat"]["profileRetryAfterMs"][PROFILE_A], UNTIL);
        for step in STEPS {
            let tag = format!("r2m-limited-{step}");
            let held_after = converged(&tag, (&a, Some(&b)), step);
            assert_pinned(&held_after, step);
            assert_eq!(held_after["charges"], held["charges"], "{step}");
            let deadline = &held_after["seat"]["profileRetryAfterMs"][PROFILE_A];
            assert_eq!(deadline, &json!(UNTIL), "{step}");
            assert_eq!(held_after["prompts"], 2, "{step}");
        }
    }

    #[test]
    fn a_reordered_b_takes_the_next_turn_after_a_stop() {
        let (a, b) = ([limited(100)], [ended("end_turn", 100)]);
        for step in STEPS {
            let t = team(
                &format!("r2m-reordered-{step}"),
                (&a, Some(&b)),
                ("turn", 1),
            );
            crashed(&t, step, T0);
            let config = fs::read_to_string(t.dir.join("telar.config.ts")).unwrap();
            let listed = config.split("profiles: [").nth(1).unwrap();
            let first = listed.split("}, {").next().unwrap();
            edit_config(&t, &format!("{first}}}, "), "");
            edit_config(&t, "] } } }", &format!(", {first}}}] }} }} }}"));
            let err = try_passes(&t, &[T0 + 1_000]);
            assert!(
                !err.contains("CONFLICT") && !err.contains("PASS_FAILED"),
                "{step}: {err}"
            );
            let held = settled(&t);
            let rows = held["charges"].as_array().unwrap();
            let ids: Vec<&Value> = rows.iter().map(|r| &r[0]).collect();
            assert_eq!(
                ids,
                [
                    &json!("sess-a-s-000001:turn-1"),
                    &json!("sess-b-s-000001:turn-2")
                ],
                "{step}"
            );
            assert_pinned(&held, step);
            assert_eq!(held["seat"]["profileRetryAfterMs"][PROFILE_A], UNTIL);
            assert_eq!(held["staged"], Value::Null, "{step}");
        }
    }

    fn edit_seat(t: &Team, edit: impl FnOnce(&mut Value)) {
        let path = state_file(t, "seats", SEAT);
        let mut seat = read_json(&path);
        edit(&mut seat);
        fs::write(&path, seat.to_string()).unwrap();
    }

    #[test]
    fn a_moved_cursor_or_another_session_keeps_ready() {
        let a = [ended("end_turn", 100)];
        let t = team("r2m-cursor", (&a, None), ("turn", 1));
        crashed(&t, "ready", T0);
        edit_seat(&t, |s| s["completedTurns"] = json!(5));
        blocked(&t, "the seat counts 5 but its staged turn is 1", 1);
        let t = team("r2m-session", (&a, None), ("turn", 1));
        crashed(&t, "ready", T0);
        edit_seat(&t, |s| {
            s["profileSessions"][PROFILE_A] = json!("sess-other");
        });
        blocked(&t, &format!("another session is saved for {PROFILE_A}"), 1);
        assert_eq!(priced(recorded(&t).charges).len(), 0);
    }

    #[test]
    fn a_late_collision_after_preflight_keeps_ready() {
        let t = team(
            "r2m-collision",
            (&[ended("end_turn", 100)], None),
            ("turn", 1),
        );
        crashed(&t, "ready", T0);
        let staged: Value = serde_json::from_str(&staged_text(&t, SEAT).unwrap()).unwrap();
        let ready = &staged["body"]["ready"]["work"];
        let foreign = Work {
            id: NonEmptyString::new(ready["id"].as_str().unwrap()).unwrap(),
            started_at: NonEmptyString::new(format_utc_iso(T0)).unwrap(),
            ended_at: NonEmptyString::new(format_utc_iso(T0)).unwrap(),
            evidence: None,
            cases: Vec::new(),
            outcome: None,
            profile: None,
            session: None,
        };
        let loaded = load_host_state(&t.dir).unwrap();
        let sid = SeatId::new(SEAT).unwrap();
        with_trail(&mut opened(&t), loaded.config.spec.cases(), |tr| {
            tr.engine
                .record_work(&sid, foreign)
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .unwrap();
        let detail = "turn 1 is counted or used but not committed";
        blocked(&t, detail, 1);
        assert_eq!(priced(recorded(&t).charges).len(), 1);
    }
}
