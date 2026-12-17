use crate::attach::tests::{assert_replay_ok, combined_out, mkfifo, wait_for_attach};
use crate::conversation_kit::key_path;
use crate::conversation_submit_cases::cases::{
    RefusalSchedule, check_busy_refusal_schedule, check_busy_revoked_refusal,
    check_interrupted_refusal_status, check_interrupted_wake, check_long_session_sibling,
    check_partial_tail, check_ready_marker_failure_and_absent_worker, check_same_inode_rewrite,
    check_stale_working_after_failed_refusal_publish, check_stale_working_clear,
};
use crate::conversation_submit_support::support::{
    CHAT, Mode, PREFIX, PROFILE_A, PROFILE_B, SEAT, SESSION, SubmitRig, TERMINAL, assert_usd_close,
    attach_fails_with, binding, binding_for, copy_trail_files, make_idle_seat, profile_cfg,
    prompt_text, restore_trail_files, run_once_cli, unit_usage, wait_for_prompt_ready, work_ids,
    work_outcomes, write_config_profiles, write_submit_acp,
};
use crate::support::{TemporaryMode, telar_process};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use std::thread;
use telar_cli::cli::{ConversationRequests, Reason, Receipt};
use telar_core::trail::WorkOutcome;

fn assert_attach_gates(rig: &SubmitRig) {
    attach_fails_with(
        rig,
        &["attach", SEAT, "--surface", TERMINAL],
        "ATTACH_BLOCKED",
    );
    attach_fails_with(
        rig,
        &["attach", SEAT, "--surface", TERMINAL, "--now"],
        "ATTACH_BLOCKED",
    );
    attach_fails_with(
        rig,
        &["attach", SEAT, "--surface", CHAT],
        "ATTACH_UNSUPPORTED",
    );
}

fn check_order_submit_first(mode: Mode) {
    let mut rig = make_idle_seat(
        "submit-order-first",
        mode,
        vec![json!({ "sessionId": SESSION, "usage": unit_usage() })],
    );
    let (ready, rel) = (rig.w.dir.join("ready.flag"), rig.w.dir.join("rel.fifo"));
    mkfifo(&rel);
    let _acp = write_submit_acp(
        &rig.w,
        "a",
        &rig.acp_log,
        &json!([
            { "sessionId": SESSION, "usage": unit_usage() },
            { "sessionId": SESSION, "usage": unit_usage(), "readyFile": ready, "releaseFifo": rel }
        ]),
    );
    assert_eq!(rig.submit("r1", "run check now"), Ok(Receipt::Pending));
    assert_attach_gates(&rig);
    rig.open_async();
    drop(rig.pass());
    wait_for_prompt_ready(&mut rig, &ready);
    attach_fails_with(
        &rig,
        &["attach", SEAT, "--surface", TERMINAL, "--now"],
        "ATTACH_BLOCKED",
    );
    fs::write(&rel, "go\n").unwrap();
    assert!(rig.host().wait_for_finished_turn());
    drop(rig.pass());
    assert_eq!(rig.method_count("session/cancel"), 0);
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(
        work_ids(&rig),
        vec![format!("{SESSION}:turn-1"), format!("{SESSION}:turn-2")]
    );
    assert_usd_close(rig.total_usd(), 4.0);
    let st = rig.status("r1").unwrap();
    assert_eq!(
        st.receipt,
        Receipt::Settled {
            work: format!("{SESSION}:turn-2")
        }
    );
    assert_eq!(st.outcome, Some(WorkOutcome::Done));
    assert_replay_ok(&rig.w);
}

#[test]
fn order_submit_first_blocks_attach_now() {
    for mode in Mode::ALL {
        check_order_submit_first(mode);
    }
}

#[test]
fn order_terminal_first_holds_submit() {
    for mode in Mode::ALL {
        let mut rig = make_idle_seat(
            "submit-order-term",
            mode,
            vec![json!({ "sessionId": SESSION, "usage": unit_usage() })],
        );
        rig.host = None;
        let (enter, release) = rig.fifos.clone();
        let dir = rig.w.dir.clone();
        let bin = rig.w.bin.clone();
        let xdg = rig.w.xdg.clone();
        let attach = thread::spawn(move || {
            let mut cmd = telar_process();
            cmd.args(["attach", SEAT, "--surface", TERMINAL])
                .current_dir(&dir)
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .env("XDG_CONFIG_HOME", &xdg[0])
                .env("XDG_DATA_HOME", &xdg[1])
                .env("XDG_STATE_HOME", &xdg[2]);
            cmd.output().unwrap()
        });
        let hold_guard = wait_for_attach(&enter, &release);
        rig.open_joined();
        drop(rig.pass());
        assert_eq!(
            rig.submit("r1", "held while attached"),
            Ok(Receipt::Refused(Reason::Held))
        );
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 1);
        assert_eq!(rig.works().len(), 1);
        assert_usd_close(rig.total_usd(), 2.0);
        drop(hold_guard);
        let out = attach.join().unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
        let st = rig.status("r1").unwrap();
        assert_eq!(st.receipt, Receipt::Refused(Reason::Held));
        assert!(st.notice.is_some());
        assert_replay_ok(&rig.w);
    }
}

fn check_busy_order(mode: Mode) {
    let mut rig = make_idle_seat("submit-order-busy", mode, vec![]);
    let (ready, rel) = (
        rig.w.dir.join("busy-ready.flag"),
        rig.w.dir.join("busy-rel.fifo"),
    );
    mkfifo(&rel);
    let _acp = write_submit_acp(
        &rig.w,
        "a",
        &rig.acp_log,
        &json!([
            { "sessionId": SESSION, "usage": unit_usage() },
            { "sessionId": SESSION, "usage": unit_usage(), "readyFile": ready, "releaseFifo": rel },
            { "sessionId": SESSION, "usage": unit_usage() },
            { "sessionId": SESSION, "usage": unit_usage() },
        ]),
    );
    rig.send_message_to_reviewer("first background message");
    rig.open_async();
    drop(rig.pass());
    wait_for_prompt_ready(&mut rig, &ready);
    assert_eq!(
        rig.submit("r1", "composer takes priority"),
        Ok(Receipt::Pending)
    );
    rig.reopen_case_as_owner();
    drop(rig.pass());
    assert_eq!(rig.method_count("session/cancel"), 0);
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(rig.journal_receipt("r1"), Some(Receipt::Pending));
    fs::write(&rel, "go\n").unwrap();
    assert!(rig.host().wait_for_finished_turn());
    drop(rig.pass());
    assert_eq!(rig.works().len(), 2);
    rig.open_joined();
    drop(rig.pass());
    let submit_prompt = prompt_text(&rig.prompt_events()[2]);
    assert!(submit_prompt.contains(PREFIX) && submit_prompt.contains("composer takes priority"));
    assert_eq!(
        rig.status("r1").unwrap().receipt,
        Receipt::Settled {
            work: format!("{SESSION}:turn-3")
        }
    );
    drop(rig.pass());
    assert!(!prompt_text(&rig.prompt_events()[3]).contains("composer takes priority"));
    assert_eq!(work_ids(&rig).len(), 4);
    assert_usd_close(rig.total_usd(), 8.0);
    assert_replay_ok(&rig.w);
}

#[test]
fn order_busy_waits_then_runs_before_background() {
    for mode in Mode::ALL {
        check_busy_order(mode);
    }
}

fn check_one_shot_handoff(tag: &str, mode: Mode, args: &[&str]) {
    let mut rig = make_idle_seat(
        tag,
        mode,
        vec![json!({ "sessionId": SESSION, "usage": unit_usage() })],
    );
    if args.contains(&"--all") {
        rig.w.telar().args(["resume", "acme"]).assert().code(0);
    }
    assert_eq!(
        rig.submit("r-handoff", "handoff body"),
        Ok(Receipt::Pending)
    );
    rig.open_joined_disabled();
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 1);
    assert_eq!(rig.journal_receipt("r-handoff"), Some(Receipt::Pending));
    rig.host = None;
    run_once_cli(&rig, args, Some(&rig.keys.host));
    assert_eq!(rig.prompt_events().len(), 1);
    assert_eq!(rig.journal_receipt("r-handoff"), Some(Receipt::Pending));
    let guard = TemporaryMode::set(&key_path(&rig.keys.host, "surface", CHAT), 0o000).unwrap();
    rig.open_joined();
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 1);
    assert_eq!(rig.journal_receipt("r-handoff"), Some(Receipt::Pending));
    drop(guard);
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(rig.works().len(), 2);
    assert_usd_close(rig.total_usd(), 4.0);
    assert_eq!(
        rig.status("r-handoff").unwrap().receipt,
        Receipt::Settled {
            work: format!("{SESSION}:turn-2")
        }
    );
}

#[test]
fn once_idle_seat() {
    for mode in Mode::ALL {
        let mut rig = make_idle_seat(
            "submit-once-idle",
            mode,
            vec![json!({ "sessionId": SESSION, "usage": unit_usage() })],
        );
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 1);
        let turn_path = rig.state().join(format!("turns/{SEAT}.json"));
        drop(fs::remove_file(&turn_path));
        assert_eq!(
            rig.submit("r1", "inspect failing check"),
            Ok(Receipt::Pending)
        );
        drop(rig.pass());
        let prompts = rig.prompt_events();
        assert_eq!(prompts.len(), 2);
        let text = prompt_text(&prompts[1]);
        assert_eq!(
            text.matches(&format!("{PREFIX}:debts=0")).count(),
            1,
            "{text}"
        );
        assert_eq!(text.matches("inspect failing check").count(), 1, "{text}");
        if mode == Mode::Turn {
            assert_eq!(prompts[1]["debtsEnv"], json!("0"));
        }
        assert!(!turn_path.exists());
        assert_eq!(
            work_ids(&rig),
            vec![format!("{SESSION}:turn-1"), format!("{SESSION}:turn-2")]
        );
        assert_usd_close(rig.total_usd(), 4.0);
        let st1 = rig.status("r1").unwrap();
        let st2 = rig.status("r1").unwrap();
        assert_eq!(st1, st2);
        assert_eq!(st1.outcome, Some(WorkOutcome::Done));
        assert_eq!(st1.notice, None);
        assert_eq!(rig.works().len(), 2);
        let raw = fs::read_to_string(rig.state().join(format!("requests/{SEAT}.json"))).unwrap();
        assert!(!raw.contains("inspect failing check"), "{raw}");
        assert_replay_ok(&rig.w);
        check_one_shot_handoff("submit-handoff-once", mode, &["host", "--once"]);
        check_one_shot_handoff("submit-handoff-all", mode, &["host", "--all", "--once"]);
    }
}

#[test]
fn once_duplicate_submit_reconnect() {
    for mode in Mode::ALL {
        let mut rig = make_idle_seat(
            "submit-once-dup",
            mode,
            vec![json!({ "sessionId": SESSION, "usage": unit_usage() })],
        );
        let ready = rig.w.dir.join("dup-ready.flag");
        let rel = rig.w.dir.join("dup-rel.fifo");
        mkfifo(&rel);
        let _acp = write_submit_acp(
            &rig.w,
            "a",
            &rig.acp_log,
            &json!([
                { "sessionId": SESSION, "answerCase": "c-000001", "usage": unit_usage() },
                {
                    "sessionId": SESSION,
                    "usage": unit_usage(),
                    "readyFile": ready.display().to_string(),
                    "releaseFifo": rel.display().to_string(),
                }
            ]),
        );
        assert_eq!(rig.submit("r1", "one body"), Ok(Receipt::Pending));
        assert_eq!(rig.submit("r1", "one body"), Ok(Receipt::Pending));
        rig.open_async();
        drop(rig.pass());
        wait_for_prompt_ready(&mut rig, &ready);
        assert_eq!(rig.submit("r1", "one body"), Ok(Receipt::Executing));
        assert_eq!(
            rig.submit("r2", "second body"),
            Ok(Receipt::Refused(Reason::SecondPending))
        );
        fs::write(&rel, "go\n").unwrap();
        assert!(rig.host().wait_for_finished_turn());
        drop(rig.pass());
        rig.open_joined();
        drop(rig.pass());
        let expected = Receipt::Settled {
            work: format!("{SESSION}:turn-2"),
        };
        assert_eq!(rig.submit("r1", "one body"), Ok(expected.clone()));
        assert_eq!(rig.status("r1").unwrap().receipt, expected);
        assert_eq!(rig.prompt_events().len(), 2);
        assert_eq!(rig.works().len(), 2);
        assert_usd_close(rig.total_usd(), 4.0);
        assert_replay_ok(&rig.w);
    }
}

fn check_claim_boundary(mode: Mode) {
    let mut rig = make_idle_seat(
        "submit-inj-claim",
        mode,
        vec![json!({ "sessionId": SESSION, "usage": unit_usage() })],
    );
    assert_eq!(rig.submit("r-claim", "claim test"), Ok(Receipt::Pending));
    let guard = TemporaryMode::set(&rig.state().join("requests"), 0o500).unwrap();
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 1);
    assert_eq!(rig.works().len(), 1);
    drop(guard);
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(rig.works().len(), 2);
    assert_usd_close(rig.total_usd(), 4.0);
    assert_eq!(
        rig.status("r-claim").unwrap().receipt,
        Receipt::Settled {
            work: format!("{SESSION}:turn-2")
        }
    );
}

fn stage_with_receipt_failure(rig: &mut SubmitRig, id: &str) -> (PathBuf, String) {
    let ready = rig.w.dir.join(format!("{id}-ready.flag"));
    let rel = rig.w.dir.join(format!("{id}-rel.fifo"));
    mkfifo(&rel);
    let _acp = write_submit_acp(
        &rig.w,
        "a",
        &rig.acp_log,
        &json!([
            { "sessionId": SESSION, "answerCase": "c-000001", "usage": unit_usage() },
            {
                "sessionId": SESSION,
                "usage": unit_usage(),
                "readyFile": ready.display().to_string(),
                "releaseFifo": rel.display().to_string(),
            }
        ]),
    );
    assert_eq!(rig.submit(id, "stage test"), Ok(Receipt::Pending));
    rig.open_async();
    drop(rig.pass());
    wait_for_prompt_ready(rig, &ready);
    let pre_trail = rig.w.dir.join(format!("pre-trail-{id}"));
    copy_trail_files(&rig.state(), &pre_trail);
    let pre_state = fs::read_to_string(rig.state().join(format!("seats/{SEAT}.json"))).unwrap();
    fs::write(&rel, "go\n").unwrap();
    assert!(rig.host().wait_for_finished_turn());
    let req_guard = TemporaryMode::set(&rig.state().join("requests"), 0o500).unwrap();
    drop(rig.pass());
    drop(req_guard);
    assert!(
        rig.state()
            .join(format!("completions/{SEAT}.json"))
            .exists()
    );
    assert_eq!(rig.journal_receipt(id), Some(Receipt::Executing));
    (pre_trail, pre_state)
}

fn check_ready_and_commit_boundaries(mode: Mode) {
    let mut rig = make_idle_seat("submit-inj-ready", mode, vec![]);
    let (pre_trail, pre_state) = stage_with_receipt_failure(&mut rig, "r-ready");
    rig.host = None;
    restore_trail_files(&pre_trail, &rig.state());
    fs::write(rig.state().join(format!("seats/{SEAT}.json")), &pre_state).unwrap();
    rig.open_joined();
    drop(rig.pass());
    drop(rig.pass());
    assert!(
        !rig.state()
            .join(format!("completions/{SEAT}.json"))
            .exists()
    );
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(rig.works().len(), 2);
    assert_usd_close(rig.total_usd(), 4.0);
    assert_eq!(
        rig.status("r-ready").unwrap().receipt,
        Receipt::Settled {
            work: format!("{SESSION}:turn-2")
        }
    );

    let mut rig2 = make_idle_seat("submit-inj-commit", mode, vec![]);
    let (_pre_trail2, pre_state2) = stage_with_receipt_failure(&mut rig2, "r-commit");
    rig2.host = None;
    fs::write(rig2.state().join(format!("seats/{SEAT}.json")), &pre_state2).unwrap();
    rig2.open_joined();
    drop(rig2.pass());
    drop(rig2.pass());
    assert!(
        !rig2
            .state()
            .join(format!("completions/{SEAT}.json"))
            .exists()
    );
    assert_eq!(rig2.prompt_events().len(), 2);
    assert_eq!(rig2.works().len(), 2);
    assert_usd_close(rig2.total_usd(), 4.0);
    assert_eq!(
        rig2.status("r-commit").unwrap().receipt,
        Receipt::Settled {
            work: format!("{SESSION}:turn-2")
        }
    );
}

fn check_receipt_and_removal_boundaries(mode: Mode) {
    let mut rig = make_idle_seat("submit-inj-rec-rem", mode, vec![]);
    drop(stage_with_receipt_failure(&mut rig, "r-rec"));
    let comp_guard = TemporaryMode::set(&rig.state().join("completions"), 0o500).unwrap();
    assert!(rig.pass_raw().is_err());
    assert_eq!(
        rig.journal_receipt("r-rec"),
        Some(Receipt::Settled {
            work: format!("{SESSION}:turn-2")
        })
    );
    assert!(
        rig.state()
            .join(format!("completions/{SEAT}.json"))
            .exists()
    );
    drop(comp_guard);
    drop(rig.pass());
    drop(rig.pass());
    assert!(
        !rig.state()
            .join(format!("completions/{SEAT}.json"))
            .exists()
    );
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(rig.works().len(), 2);
    assert_usd_close(rig.total_usd(), 4.0);
    assert_replay_ok(&rig.w);
}

#[test]
fn once_inject_at_claim_ready_commit_receipt_removal() {
    for mode in Mode::ALL {
        check_claim_boundary(mode);
        check_ready_and_commit_boundaries(mode);
        check_receipt_and_removal_boundaries(mode);
    }
}

fn check_repeat_passes(mode: Mode) {
    let mut rig = make_idle_seat(
        "submit-once-repeat",
        mode,
        vec![
            json!({ "sessionId": SESSION, "usage": unit_usage() }),
            json!({ "sessionId": SESSION, "askQuestion": "need input?", "usage": unit_usage() }),
            json!({ "sessionId": SESSION, "usage": unit_usage() }),
            json!({ "sessionId": SESSION, "usage": unit_usage() }),
        ],
    );
    assert_eq!(rig.submit("r0", "reuse check"), Ok(Receipt::Pending));
    drop(rig.pass());
    match mode {
        Mode::Live => {
            assert_eq!(rig.method_count("initialize"), 1);
            assert_eq!(rig.method_count("session/load"), 0);
            assert_eq!(rig.method_count("session/new"), 1);
        }
        Mode::Turn => {
            assert_eq!(rig.method_count("session/new"), 1);
            assert_eq!(rig.method_count("session/load"), 1);
        }
    }
    rig.send_message_to_reviewer("unread msg stays unread");
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 3);
    let turn_path = rig.state().join(format!("turns/{SEAT}.json"));
    let before: Value = serde_json::from_str(&fs::read_to_string(&turn_path).unwrap()).unwrap();
    assert_eq!(before["phase"], json!("asked"), "{before}");
    assert_eq!(
        rig.submit("r1", "follow up while asked"),
        Ok(Receipt::Pending)
    );
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 4);
    let after: Value = serde_json::from_str(&fs::read_to_string(&turn_path).unwrap()).unwrap();
    assert_eq!(after["phase"], json!("asked"), "{after}");
    assert_eq!(after["digest"], before["digest"]);
    for _ in 0..3 {
        drop(rig.pass());
    }
    assert_eq!(rig.prompt_events().len(), 4);
    assert_eq!(rig.works().len(), 4);
    assert_usd_close(rig.total_usd(), 8.0);
    assert_eq!(rig.method_count("session/new"), 1);
    rig.send_message_to_reviewer("new work after submit");
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 5);
    assert_eq!(rig.works().len(), 5);
    assert_replay_ok(&rig.w);
}

#[test]
fn once_repeat_passes() {
    for mode in Mode::ALL {
        check_repeat_passes(mode);
    }
}

#[test]
fn refuse_failure() {
    for mode in Mode::ALL {
        let mut rig = make_idle_seat(
            "submit-ref-fail",
            mode,
            vec![json!({
                "sessionId": SESSION,
                "stopReason": "max_tokens",
                "usage": unit_usage(),
            })],
        );
        let err_path = rig.state().join("runner-errors.json");
        let err_before = fs::read_to_string(&err_path).ok();
        assert_eq!(rig.submit("r1", "secret prompt body"), Ok(Receipt::Pending));
        drop(rig.pass());
        let st = rig.status("r1").unwrap();
        assert_eq!(
            st.receipt,
            Receipt::Settled {
                work: format!("{SESSION}:turn-2")
            }
        );
        assert_eq!(st.outcome, Some(WorkOutcome::Failed));
        let notice = st.notice.unwrap();
        assert!(notice.contains("fresh message"), "{notice}");
        assert!(!notice.contains("secret prompt body"), "{notice}");
        assert_eq!(work_outcomes(&rig), vec!["done", "failed"]);
        assert_usd_close(rig.total_usd(), 4.0);
        for _ in 0..3 {
            drop(rig.pass());
        }
        assert_eq!(rig.prompt_events().len(), 2);
        assert_eq!(rig.works().len(), 2);
        assert_eq!(fs::read_to_string(&err_path).ok(), err_before);
        let raw = fs::read_to_string(rig.state().join(format!("requests/{SEAT}.json"))).unwrap();
        assert!(!raw.contains("secret prompt body"), "{raw}");
        assert_replay_ok(&rig.w);
    }
}

fn check_refuse_limit(mode: Mode) {
    let turns_a = json!([
        { "sessionId": SESSION, "usage": unit_usage() },
        { "sessionId": SESSION, "stopReason": "rate_limited", "retryAfter": "2023-11-14T22:15:00Z", "usage": unit_usage() },
        { "sessionId": SESSION, "usage": unit_usage() },
    ]);
    let turns_b = json!([{ "sessionId": "sess-b", "usage": unit_usage() }]);
    let mut rig = SubmitRig::with_profiles("submit-ref-limit", mode, &turns_a, Some(&turns_b), "");
    drop(rig.pass());
    rig.answer_as_reviewer();
    drop(rig.pass());
    assert_eq!(rig.submit("r1", "first try"), Ok(Receipt::Pending));
    drop(rig.pass());
    let st = rig.status("r1").unwrap();
    assert_eq!(
        st.receipt,
        Receipt::Settled {
            work: format!("{SESSION}:turn-2")
        }
    );
    assert_eq!(st.outcome, Some(WorkOutcome::Limited));
    assert!(st.notice.unwrap().contains("usage limit"));
    assert!(!rig.w.dir.join("acp-b.jsonl").exists());
    let raw: Value = serde_json::from_str(
        &fs::read_to_string(rig.state().join(format!("seats/{SEAT}.json"))).unwrap(),
    )
    .unwrap();
    assert!(raw.get("activeProfileIndex").is_none_or(|v| *v == json!(0)));
    drop(rig.pass());
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(
        rig.submit("r2", "fresh after cooldown"),
        Ok(Receipt::Pending)
    );
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(rig.journal_receipt("r2"), Some(Receipt::Pending));
    drop(rig.pass_by(120_000));
    assert_eq!(rig.prompt_events().len(), 3);
    assert_eq!(
        rig.status("r2").unwrap().receipt,
        Receipt::Settled {
            work: format!("{SESSION}:turn-3")
        }
    );
    assert!(!rig.w.dir.join("acp-b.jsonl").exists());
    assert_replay_ok(&rig.w);
}

#[test]
fn refuse_limit() {
    for mode in Mode::ALL {
        check_refuse_limit(mode);
    }
}

#[test]
fn refuse_stale_profile() {
    for mode in Mode::ALL {
        let mut rig = make_idle_seat(
            "submit-ref-stale",
            mode,
            vec![json!({ "sessionId": SESSION, "usage": unit_usage() })],
        );
        assert_eq!(rig.submit("r1", "stale profile msg"), Ok(Receipt::Pending));
        let log_b = rig.w.dir.join("acp-b.jsonl");
        let acp_b = write_submit_acp(
            &rig.w,
            "b",
            &log_b,
            &json!([{ "sessionId": "sess-b", "usage": unit_usage() }]),
        );
        let resume = (
            rig.w.bin.join("fake-resume").display().to_string(),
            rig.w.dir.join("fake-resume-cfg.json").display().to_string(),
        );
        write_config_profiles(
            &rig.w,
            mode,
            &[("acct-b", profile_cfg(&rig.w, &acp_b, &resume))],
            "",
        );
        drop(rig.pass());
        let st = rig.status("r1").unwrap();
        assert_eq!(st.receipt, Receipt::Refused(Reason::SessionChanged));
        assert!(st.notice.is_some());
        assert_eq!(rig.prompt_events().len(), 1);
        assert!(!log_b.exists());
        assert_eq!(rig.works().len(), 1);
        assert_usd_close(rig.total_usd(), 2.0);
        assert_eq!(
            rig.host()
                .request_status(&binding_for(PROFILE_B, "sess-b"), "r1")
                .unwrap(),
            None
        );
        assert_replay_ok(&rig.w);
    }
}

#[test]
fn refuse_wrong_session() {
    for mode in Mode::ALL {
        let mut rig = make_idle_seat(
            "submit-ref-wrong",
            mode,
            vec![json!({
                "sessionId": SESSION,
                "loadSessionId": "sess-wrong-999",
                "usage": unit_usage(),
            })],
        );
        if mode == Mode::Live {
            rig.open_joined();
            drop(rig.pass());
        }
        assert_eq!(
            rig.submit("r1", "must not reach wrong"),
            Ok(Receipt::Pending)
        );
        drop(rig.pass());
        let st = rig.status("r1").unwrap();
        assert_eq!(st.receipt, Receipt::Refused(Reason::SessionChanged));
        assert!(st.notice.is_some());
        assert_eq!(rig.prompt_events().len(), 1);
        assert_eq!(rig.method_count("session/new"), 1);
        assert_eq!(rig.works().len(), 1);
        assert_usd_close(rig.total_usd(), 2.0);
        assert_replay_ok(&rig.w);
    }
}

#[test]
fn refuse_uncertain_read() {
    for mode in Mode::ALL {
        let mut rig = make_idle_seat(
            "submit-ref-uncert",
            mode,
            vec![json!({ "sessionId": SESSION, "usage": unit_usage() })],
        );
        assert_eq!(
            rig.submit("r1", "preserve while blocked"),
            Ok(Receipt::Pending)
        );
        let guard = TemporaryMode::set(&key_path(&rig.keys.host, "surface", CHAT), 0o000).unwrap();
        let err = rig.pass();
        assert!(err.contains("REQUESTS_BLOCKED"), "{err}");
        assert_eq!(rig.journal_receipt("r1"), Some(Receipt::Pending));
        assert_eq!(rig.prompt_events().len(), 1);
        assert_eq!(rig.works().len(), 1);
        drop(guard);
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 2);
        assert_eq!(rig.works().len(), 2);
        assert_usd_close(rig.total_usd(), 4.0);
        assert_eq!(
            rig.status("r1").unwrap().receipt,
            Receipt::Settled {
                work: format!("{SESSION}:turn-2")
            }
        );
        let j = ConversationRequests::open(&rig.state(), "acme");
        assert_eq!(
            rig.submit("r-ambig", "ambiguous body"),
            Ok(Receipt::Pending)
        );
        let cand = j.candidate(SEAT).unwrap().unwrap();
        drop(j.begin(&cand, "launch-ambig").unwrap());
        drop(
            j.resolve(&binding(), "r-ambig", "launch-ambig", None)
                .unwrap(),
        );
        rig.send_message_to_reviewer("blocked by indeterminate barrier");
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 2);
        assert_eq!(
            rig.status("r-ambig").unwrap().receipt,
            Receipt::Indeterminate
        );
        assert_replay_ok(&rig.w);
    }
}

#[test]
fn echo_receipt_first() {
    for mode in Mode::ALL {
        let mut rig = make_idle_seat(
            "submit-echo-rcpt",
            mode,
            vec![json!({
                "sessionId": SESSION,
                "usage": unit_usage(),
                "appendRows": [{ "uuid": "u-rcpt-1", "text": "hello native echo" }],
            })],
        );
        assert_eq!(rig.submit("r1", "hello native echo"), Ok(Receipt::Pending));
        drop(rig.pass());
        let st1 = rig.status("r1").unwrap();
        let st2 = rig.status("r1").unwrap();
        assert_eq!(st1, st2);
        assert_eq!(st1.native_item_id.as_deref(), Some("user:u:u-rcpt-1:0"));
        assert_eq!(rig.works().len(), 2);
        assert_usd_close(rig.total_usd(), 4.0);
        assert_replay_ok(&rig.w);
    }
}

#[test]
fn echo_projection_first() {
    for mode in Mode::ALL {
        let mut rig = make_idle_seat("submit-echo-proj", mode, vec![]);
        let ready = rig.w.dir.join("proj-ready.flag");
        let rel = rig.w.dir.join("proj-rel.fifo");
        mkfifo(&rel);
        let _acp = write_submit_acp(
            &rig.w,
            "a",
            &rig.acp_log,
            &json!([
                { "sessionId": SESSION, "answerCase": "c-000001", "usage": unit_usage() },
                {
                    "sessionId": SESSION,
                    "usage": unit_usage(),
                    "appendRows": [{ "uuid": "u-proj-1", "text": "different normalized text" }],
                    "readyFile": ready.display().to_string(),
                    "releaseFifo": rel.display().to_string(),
                }
            ]),
        );
        assert_eq!(
            rig.submit("r1", "original composer text"),
            Ok(Receipt::Pending)
        );
        rig.open_async();
        drop(rig.pass());
        wait_for_prompt_ready(&mut rig, &ready);
        let raw_transcript = fs::read_to_string(rig.transcript_path()).unwrap();
        assert!(raw_transcript.contains("u-proj-1"), "{raw_transcript}");
        assert_eq!(rig.status("r1").unwrap().receipt, Receipt::Executing);
        assert_eq!(rig.status("r1").unwrap().native_item_id, None);
        fs::write(&rel, "go\n").unwrap();
        assert!(rig.host().wait_for_finished_turn());
        drop(rig.pass());
        let st = rig.status("r1").unwrap();
        assert_eq!(
            st.receipt,
            Receipt::Settled {
                work: format!("{SESSION}:turn-2")
            }
        );
        assert_eq!(st.native_item_id.as_deref(), Some("user:u:u-proj-1:0"));
        assert_eq!(rig.works().len(), 2);
        assert_replay_ok(&rig.w);
    }
}

#[test]
fn echo_identical_text_two_launches() {
    for mode in Mode::ALL {
        let mut rig = make_idle_seat(
            "submit-echo-dup",
            mode,
            vec![
                json!({
                    "sessionId": SESSION,
                    "usage": unit_usage(),
                    "appendRows": [{ "uuid": "u-launch-1", "text": "same text" }],
                }),
                json!({
                    "sessionId": SESSION,
                    "usage": unit_usage(),
                    "appendRows": [{ "uuid": "u-launch-2", "text": "same text" }],
                }),
            ],
        );
        rig.append_user_row("u-external", "same text");
        assert_eq!(rig.submit("r1", "same text"), Ok(Receipt::Pending));
        drop(rig.pass());
        assert_eq!(rig.submit("r2", "same text"), Ok(Receipt::Pending));
        drop(rig.pass());
        let id1 = rig.status("r1").unwrap().native_item_id;
        let id2 = rig.status("r2").unwrap().native_item_id;
        assert_eq!(id1.as_deref(), Some("user:u:u-launch-1:0"));
        assert_eq!(id2.as_deref(), Some("user:u:u-launch-2:0"));
        assert_ne!(id1, id2);
        assert_eq!(rig.works().len(), 3);
        assert_usd_close(rig.total_usd(), 6.0);
        assert_replay_ok(&rig.w);
    }
}

fn check_echo_ambiguous(mode: Mode) {
    let mut rig = make_idle_seat(
        "submit-echo-ambig",
        mode,
        vec![
            json!({ "sessionId": SESSION, "usage": unit_usage(), "appendRows": [{ "uuid": "u-amb-1", "text": "a" }, { "uuid": "u-amb-2", "text": "b" }] }),
            json!({ "sessionId": SESSION, "usage": unit_usage() }),
            json!({ "sessionId": SESSION, "usage": unit_usage(), "appendRows": [{ "uuid": "u-rewritten", "text": "clean" }] }),
        ],
    );
    assert_eq!(rig.submit("r-multi", "multi"), Ok(Receipt::Pending));
    drop(rig.pass());
    let st_multi = rig.status("r-multi").unwrap();
    assert_eq!(
        st_multi.receipt,
        Receipt::Settled {
            work: format!("{SESSION}:turn-2")
        }
    );
    assert_eq!(st_multi.native_item_id, None);
    let tpath = rig.transcript_path();
    fs::remove_file(&tpath).unwrap();
    assert_eq!(rig.submit("r-miss", "missing"), Ok(Receipt::Pending));
    drop(rig.pass());
    assert_eq!(rig.status("r-miss").unwrap().native_item_id, None);
    assert_eq!(rig.submit("r-rew", "rewrite"), Ok(Receipt::Pending));
    drop(rig.pass());
    assert_eq!(
        rig.status("r-rew").unwrap().native_item_id.as_deref(),
        Some("user:u:u-rewritten:0")
    );
    let replacement = rig.w.dir.join("replacement.jsonl");
    fs::write(&replacement, "").unwrap();
    fs::rename(&replacement, &tpath).unwrap();
    assert_eq!(rig.status("r-rew").unwrap().native_item_id, None);
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 4);
    assert_eq!(rig.works().len(), 4);
    assert_usd_close(rig.total_usd(), 8.0);
    assert_eq!(
        rig.host()
            .request_status(&binding_for(PROFILE_A, SESSION), "r-multi")
            .unwrap()
            .map(|s| s.native_item_id),
        Some(None)
    );
    assert_replay_ok(&rig.w);
}

#[test]
fn echo_ambiguous_stays_unmatched() {
    for mode in Mode::ALL {
        check_echo_ambiguous(mode);
    }
}

#[test]
fn order_interrupted_background_wake_runs_submit_then_resumes_work() {
    for mode in Mode::ALL {
        check_interrupted_wake(mode);
    }
}

#[test]
fn order_stale_working_clear_and_refusal_publish_recover() {
    for mode in Mode::ALL {
        check_stale_working_clear(mode);
    }
    check_stale_working_after_failed_refusal_publish();
}

#[test]
fn refuse_long_session_work_id_does_not_stall_sibling() {
    for mode in Mode::ALL {
        check_long_session_sibling(mode);
    }
}

#[test]
fn refuse_status_finishes_interrupted_refusal() {
    for mode in Mode::ALL {
        check_interrupted_refusal_status(mode);
    }
}

#[test]
fn refuse_revoked_during_busy_background_turn() {
    for mode in Mode::ALL {
        check_busy_revoked_refusal(mode);
    }
}

#[test]
fn refuse_revoked_overlap_and_control_matrix() {
    for mode in Mode::ALL {
        for schedule in RefusalSchedule::ALL {
            check_busy_refusal_schedule(mode, schedule);
        }
    }
}

#[test]
fn once_ready_marker_reports_early_worker_exit_and_no_worker() {
    check_ready_marker_failure_and_absent_worker();
}

#[test]
fn echo_partial_prelaunch_tail_excluded() {
    for mode in Mode::ALL {
        check_partial_tail(mode);
    }
}

#[test]
fn echo_same_inode_rewrite_stays_unmatched() {
    for mode in Mode::ALL {
        check_same_inode_rewrite(mode);
    }
}
