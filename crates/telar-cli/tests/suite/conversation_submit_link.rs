use crate::acp_runtime::tests::read_acp_log;
use crate::attach::tests::mkfifo;
use crate::conversation_submit_support::support::{
    Mode, SEAT, SESSION, SubmitRig, assert_usd_close, binding, make_idle_seat, unit_usage,
    wait_for_prompt_ready, write_submit_acp,
};
use crate::support::TemporaryMode;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use telar_cli::cli::{Reason, Receipt};

fn gated_rig(tag: &str, mode: Mode) -> (SubmitRig, PathBuf, PathBuf) {
    let rig = make_idle_seat(tag, mode, vec![]);
    let (ready, rel) = (
        rig.w.dir.join("load-ready.flag"),
        rig.w.dir.join("load-rel.fifo"),
    );
    mkfifo(&rel);
    let _acp = write_submit_acp(
        &rig.w,
        "a",
        &rig.acp_log,
        &json!([
            { "sessionId": SESSION, "usage": unit_usage() },
            { "sessionId": SESSION, "usage": unit_usage(), "loadReadyFile": ready, "loadReleaseFifo": rel },
            { "sessionId": SESSION, "usage": unit_usage() },
        ]),
    );
    (rig, ready, rel)
}

fn kill_orphan_group(pass_notice: &str) {
    let pgid = pass_notice
        .split("pgid ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap();
    #[expect(
        clippy::disallowed_methods,
        reason = "test kills the orphaned adapter group the way nextest termination does"
    )]
    let killed = Command::new("python3")
        .args([
            "-c",
            "import os,signal,sys; os.killpg(int(sys.argv[1]), signal.SIGKILL)",
            pgid,
        ])
        .status();
    assert!(killed.unwrap().success());
}

fn check_dispatch_persistence_failure(mode: Mode) {
    let (mut rig, ready, rel) = gated_rig("submit-link-dispatch", mode);
    assert_eq!(
        rig.submit("r-link", "link before prompt"),
        Ok(Receipt::Pending)
    );
    rig.open_async();
    drop(rig.pass());
    wait_for_prompt_ready(&mut rig, &ready);
    assert_eq!(rig.journal_receipt("r-link"), Some(Receipt::Pending));
    let guard = TemporaryMode::set(&rig.state().join("requests"), 0o500).unwrap();
    fs::write(&rel, "go\n").unwrap();
    assert!(rig.host().wait_for_finished_turn());
    drop(guard);
    drop(rig.pass());
    assert_eq!(rig.prompt_events().len(), 1);
    assert_eq!(rig.works().len(), 1);
    assert_eq!(
        rig.journal_receipt("r-link"),
        Some(Receipt::Refused(Reason::LaunchFailed))
    );
}

#[test]
fn link_before_prompt_persistence_failure_sends_nothing() {
    for mode in Mode::ALL {
        check_dispatch_persistence_failure(mode);
    }
}

fn check_restart_unsent_launches_once(mode: Mode) {
    let (mut rig, ready, _rel) = gated_rig("submit-link-restart", mode);
    assert_eq!(
        rig.submit("r-restart", "launch me once"),
        Ok(Receipt::Pending)
    );
    rig.open_async();
    drop(rig.pass());
    wait_for_prompt_ready(&mut rig, &ready);
    assert_eq!(rig.prompt_events().len(), 1);
    rig.host = None;
    assert_eq!(rig.journal_receipt("r-restart"), Some(Receipt::Pending));
    rig.open_joined();
    kill_orphan_group(&rig.pass());
    for _ in 0..4 {
        drop(rig.pass_by(1000));
    }
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(rig.works().len(), 2);
    assert_eq!(
        rig.journal_receipt("r-restart"),
        Some(Receipt::Settled {
            work: format!("{SESSION}:turn-2")
        })
    );
}

#[test]
fn restart_unsent_launches_once() {
    for mode in Mode::ALL {
        check_restart_unsent_launches_once(mode);
    }
}

fn check_orphaned_send_conflicts(mode: Mode) {
    let rig = make_idle_seat("submit-link-orphan", mode, vec![]);
    let (ready, rel) = (
        rig.w.dir.join("prompt-ready.flag"),
        rig.w.dir.join("prompt-rel.fifo"),
    );
    mkfifo(&rel);
    let mut rig = rig;
    let _acp = write_submit_acp(
        &rig.w,
        "a",
        &rig.acp_log,
        &json!([
            { "sessionId": SESSION, "usage": unit_usage() },
            { "sessionId": SESSION, "usage": unit_usage(), "readyFile": ready, "releaseFifo": rel, "watchCancel": true },
            { "sessionId": SESSION, "usage": unit_usage() },
        ]),
    );
    assert_eq!(rig.submit("r-orphan", "maybe sent"), Ok(Receipt::Pending));
    rig.open_async();
    drop(rig.pass());
    wait_for_prompt_ready(&mut rig, &ready);
    assert_eq!(rig.journal_receipt("r-orphan"), Some(Receipt::Executing));
    rig.host = None;
    rig.open_joined();
    kill_orphan_group(&rig.pass());
    let mut notices = String::new();
    for _ in 0..4 {
        notices.push_str(&rig.pass_by(1000));
    }
    assert!(notices.contains("COMPLETION_CONFLICT"), "{notices}");
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(rig.works().len(), 1);
    assert_eq!(
        rig.journal_receipt("r-orphan"),
        Some(Receipt::Indeterminate)
    );
}

#[test]
fn unprovable_attempt_conflicts_without_replay() {
    for mode in Mode::ALL {
        check_orphaned_send_conflicts(mode);
    }
}

fn gated_prompt_rig(tag: &str, mode: Mode) -> (SubmitRig, PathBuf, PathBuf) {
    let rig = make_idle_seat(tag, mode, vec![]);
    let (ready, rel) = (
        rig.w.dir.join("int-ready.flag"),
        rig.w.dir.join("int-rel.fifo"),
    );
    mkfifo(&rel);
    let _acp = write_submit_acp(
        &rig.w,
        "a",
        &rig.acp_log,
        &json!([
            { "sessionId": SESSION, "usage": unit_usage() },
            { "sessionId": SESSION, "usage": unit_usage(), "readyFile": ready, "releaseFifo": rel, "watchCancel": true },
            { "sessionId": SESSION, "usage": unit_usage() },
        ]),
    );
    (rig, ready, rel)
}

fn wait_for_cancel(rig: &mut SubmitRig) {
    let log = rig.acp_log.clone();
    let seen = move || {
        read_acp_log(&log)
            .iter()
            .any(|e| e["method"] == "session/cancel")
    };
    assert!(rig.host().wait_for_turn_until(seen) || rig.method_count("session/cancel") == 1);
}

fn interrupt(rig: &mut SubmitRig, id: &str, attempt: &str) -> Result<Receipt, String> {
    let keys = rig.keys.host.clone();
    rig.host()
        .interrupt_request(&keys, (&binding(), id), attempt)
}

fn check_interrupt_observed_attempt(mode: Mode) {
    let (mut rig, ready, rel) = gated_prompt_rig("submit-int-observed", mode);
    assert_eq!(rig.submit("r-int", "interrupt me"), Ok(Receipt::Pending));
    rig.open_async();
    drop(rig.pass());
    wait_for_prompt_ready(&mut rig, &ready);
    let attempt = rig.host().running_attempt(SEAT).unwrap();
    assert_eq!(attempt.len(), 64);
    assert_eq!(interrupt(&mut rig, "i-1", &attempt), Ok(Receipt::Executing));
    wait_for_cancel(&mut rig);
    assert_eq!(interrupt(&mut rig, "i-1", &attempt), Ok(Receipt::Executing));
    assert_eq!(
        interrupt(&mut rig, "i-2", &attempt),
        Ok(Receipt::Refused(Reason::Stale))
    );
    fs::write(&rel, "go\n").unwrap();
    assert!(rig.host().wait_for_finished_turn());
    drop(rig.pass());
    drop(rig.pass());
    assert_eq!(rig.method_count("session/cancel"), 1);
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(rig.works().len(), 2);
    let work = format!("{SESSION}:turn-2");
    assert_eq!(
        rig.journal_receipt("r-int"),
        Some(Receipt::Settled { work: work.clone() })
    );
    assert_eq!(rig.journal_receipt("i-1"), Some(Receipt::Settled { work }));
    assert_usd_close(rig.total_usd(), 4.0);
}

#[test]
fn interrupt_observed_attempt_cancels_once() {
    for mode in Mode::ALL {
        check_interrupt_observed_attempt(mode);
    }
}

fn check_interrupt_stale(mode: Mode) {
    let (mut rig, ready, rel) = gated_prompt_rig("submit-int-stale", mode);
    assert_eq!(rig.submit("r-stale", "finish first"), Ok(Receipt::Pending));
    rig.open_async();
    drop(rig.pass());
    wait_for_prompt_ready(&mut rig, &ready);
    let attempt = rig.host().running_attempt(SEAT).unwrap();
    assert_eq!(
        interrupt(&mut rig, "i-bad", "f".repeat(64).as_str()),
        Ok(Receipt::Refused(Reason::Stale))
    );
    fs::write(&rel, "go\n").unwrap();
    assert!(rig.host().wait_for_finished_turn());
    drop(rig.pass());
    assert_eq!(rig.host().running_attempt(SEAT), None);
    assert_eq!(
        interrupt(&mut rig, "i-late", &attempt),
        Ok(Receipt::Refused(Reason::Stale))
    );
    assert_eq!(
        interrupt(&mut rig, "i-late", &attempt),
        Ok(Receipt::Refused(Reason::Stale))
    );
    assert!(interrupt(&mut rig, "i-late", "e".repeat(64).as_str()).is_err());
    assert_eq!(rig.method_count("session/cancel"), 0);
    assert_eq!(rig.works().len(), 2);
    assert_eq!(
        rig.journal_receipt("r-stale"),
        Some(Receipt::Settled {
            work: format!("{SESSION}:turn-2")
        })
    );
    assert_usd_close(rig.total_usd(), 4.0);
}

#[test]
fn interrupt_stale_and_duplicate_touch_nothing() {
    for mode in Mode::ALL {
        check_interrupt_stale(mode);
    }
}

fn check_interrupt_wake_with_queued_submit(mode: Mode) {
    let mut rig = make_idle_seat("submit-int-wake", mode, vec![]);
    let (ready, rel) = (
        rig.w.dir.join("wake-ready.flag"),
        rig.w.dir.join("wake-rel.fifo"),
    );
    mkfifo(&rel);
    let _acp = write_submit_acp(
        &rig.w,
        "a",
        &rig.acp_log,
        &json!([
            { "sessionId": SESSION, "usage": unit_usage() },
            { "sessionId": SESSION, "usage": unit_usage(), "readyFile": ready, "releaseFifo": rel, "watchCancel": true },
            { "sessionId": SESSION, "usage": unit_usage() },
        ]),
    );
    rig.send_message_to_reviewer("background message");
    rig.open_async();
    drop(rig.pass());
    wait_for_prompt_ready(&mut rig, &ready);
    assert_eq!(
        rig.submit("r-queued", "queued behind"),
        Ok(Receipt::Pending)
    );
    let attempt = rig.host().running_attempt(SEAT).unwrap();
    assert_eq!(
        interrupt(&mut rig, "i-wake", &attempt),
        Ok(Receipt::Executing)
    );
    wait_for_cancel(&mut rig);
    assert_eq!(rig.journal_receipt("r-queued"), Some(Receipt::Pending));
    fs::write(&rel, "go\n").unwrap();
    assert!(rig.host().wait_for_finished_turn());
    drop(rig.pass());
    assert_eq!(rig.method_count("session/cancel"), 1);
    assert_eq!(rig.works().len(), 2);
    assert!(matches!(
        rig.journal_receipt("i-wake"),
        Some(Receipt::Settled { .. })
    ));
    rig.open_joined();
    drop(rig.pass());
    assert!(matches!(
        rig.journal_receipt("r-queued"),
        Some(Receipt::Settled { .. })
    ));
    assert_eq!(rig.method_count("session/cancel"), 1);
}

#[test]
fn interrupt_wake_keeps_queued_submit() {
    for mode in Mode::ALL {
        check_interrupt_wake_with_queued_submit(mode);
    }
}

fn gated_wake_rig(tag: &str, mode: Mode) -> (SubmitRig, PathBuf, PathBuf) {
    let (mut rig, ready, rel) = gated_prompt_rig(tag, mode);
    rig.send_message_to_reviewer("background message");
    rig.open_async();
    drop(rig.pass());
    wait_for_prompt_ready(&mut rig, &ready);
    (rig, ready, rel)
}

fn check_wake_interrupt_restart_never_resends(mode: Mode) {
    let (mut rig, _ready, _rel) = gated_wake_rig("submit-int-wake-restart", mode);
    let attempt = rig.host().running_attempt(SEAT).unwrap();
    assert_eq!(
        interrupt(&mut rig, "i-wake", &attempt),
        Ok(Receipt::Executing)
    );
    wait_for_cancel(&mut rig);
    assert_eq!(rig.prompt_events().len(), 2);
    rig.host = None;
    rig.open_joined();
    kill_orphan_group(&rig.pass());
    let mut notices = String::new();
    for _ in 0..4 {
        notices.push_str(&rig.pass_by(1000));
    }
    assert!(notices.contains("COMPLETION_CONFLICT"), "{notices}");
    assert_eq!(rig.prompt_events().len(), 2);
    assert_eq!(rig.works().len(), 1);
    assert_eq!(rig.journal_receipt("i-wake"), Some(Receipt::Executing));
}

#[test]
fn interrupted_wake_restart_conflicts_without_a_second_prompt() {
    for mode in Mode::ALL {
        check_wake_interrupt_restart_never_resends(mode);
    }
}

fn check_reconcile_only_session_refuses_interrupt(mode: Mode) {
    let (mut rig, _ready, _rel) = gated_wake_rig("submit-int-reconcile-only", mode);
    let attempt = rig.host().running_attempt(SEAT).unwrap();
    let keys = rig.keys.host.clone();
    rig.host().set_conversation_reconcile_only(Some(&keys));
    assert!(interrupt(&mut rig, "i-ro", &attempt).is_err());
    assert_eq!(rig.method_count("session/cancel"), 0);
    assert_eq!(rig.journal_receipt("i-ro"), None);
}

#[test]
fn reconcile_only_session_refuses_interrupt() {
    for mode in Mode::ALL {
        check_reconcile_only_session_refuses_interrupt(mode);
    }
}
