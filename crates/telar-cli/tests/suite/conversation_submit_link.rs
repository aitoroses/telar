use crate::attach::tests::mkfifo;
use crate::conversation_submit_support::support::{
    Mode, SESSION, SubmitRig, make_idle_seat, unit_usage, wait_for_prompt_ready, write_submit_acp,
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
