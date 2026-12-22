#![cfg(test)]
use super::tests::{
    group_has, json_i64, run_json, run_stdout, seat_for_case_role, setup_parity_home, status_json,
};
use crate::support::Home;
use serde_json::Value;
use std::fs;
use telar_core::world::TimestampMs;
use telar_view::build::iso;

fn set_live_turn(home: &Home, seat: &str, case: &str, state: &str) {
    let dir = home.state_dir();
    let turn = serde_json::json!({
        "cases": [case],
        "debtDigests": [],
        "digest": "0".repeat(64),
        "phase": "woken",
        "seat": seat,
        "startedAtMs": 1_797_980_933_436_i64,
        "thread": format!("thread-{seat}"),
        "toldTurn": "turn:0",
    });
    fs::create_dir_all(dir.join("turns")).unwrap();
    fs::write(
        dir.join("turns").join(format!("{seat}.json")),
        turn.to_string(),
    )
    .unwrap();
    let path = dir.join("seats").join(format!("{seat}.json"));
    let mut st: Value = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    st["lastState"] = serde_json::json!(state);
    st["inFlightCases"] = serde_json::json!([case]);
    fs::create_dir_all(dir.join("seats")).unwrap();
    fs::write(path, st.to_string()).unwrap();
}

fn view_triple(home: &Home, case: &str) -> (Value, Value, String) {
    let status = status_json(home);
    let row = ["running", "idle"]
        .iter()
        .flat_map(|g| status[g].as_array().unwrap().iter())
        .find(|r| r["case"] == case)
        .unwrap()
        .clone();
    let one = run_json(home.telar().args(["case", case, "--json"]));
    (row, one, run_stdout(home.telar().args(["case", case])))
}

fn assert_consumed_message_turn_runs_in_every_view(home: &Home, lead: &str) {
    let (_, idle, _) = view_triple(home, "c-000001");
    assert_eq!(idle["status"]["kind"], "idle");
    set_live_turn(home, lead, "c-000001", "working");
    let before = status_json(home);
    let (row, one, text) = view_triple(home, "c-000001");
    let after = status_json(home);
    let started = json_i64(&row["sinceMs"]);
    assert!(group_has(&before, "running", "c-000001"));
    assert!(group_has(&after, "running", "c-000001"));
    assert_eq!(row["roles"], serde_json::json!(["lead"]));
    assert_eq!(one["status"]["kind"], "running");
    assert_eq!(one["status"]["roles"], serde_json::json!(["lead"]));
    assert_eq!(one["waitingOn"], serde_json::json!([]));
    assert_eq!(one["stateSince"], iso(TimestampMs::new(started)));
    assert!(
        text.lines()
            .any(|l| l.starts_with("status       running lead")),
        "{text}"
    );
    assert!(!group_has(&after, "running", "c-000002"));
    let other = run_json(home.telar().args(["case", "c-000002", "--json"]));
    assert_ne!(other["status"]["kind"], "running");
    set_live_turn(home, lead, "c-000001", "idle");
    let (_, parked, _) = view_triple(home, "c-000001");
    assert_eq!(parked["status"]["kind"], "idle");
    assert!(!group_has(&status_json(home), "running", "c-000001"));
}

#[test]
fn case_detail_shows_running_for_a_live_turn_after_the_last_message_is_read() {
    let home = setup_parity_home(
        "case-detail-running",
        "{ kind: \"open\", protocol: \"chat\", data: {} }, { kind: \"open\", protocol: \"chat\", data: {} }",
    );
    let lead = seat_for_case_role(&home, "c-000001", "lead");
    fs::write(home.config.join("note.json"), r#"{"text":"done"}"#).unwrap();
    home.seat(&lead)
        .args(["answer", "c-000001", "note.json"])
        .assert()
        .success();
    assert_consumed_message_turn_runs_in_every_view(&home, &lead);
}
