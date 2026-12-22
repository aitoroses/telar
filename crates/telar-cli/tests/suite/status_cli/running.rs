#![cfg(test)]
use super::tests::{
    group_has, json_i64, run_json, run_stdout, seat_for_case_role, setup_parity_home,
};
use crate::support::Home;
use serde_json::{Value, json};
use std::fs;
use telar_core::world::TimestampMs;
use telar_view::build::iso;

const STARTED: i64 = 1_797_980_933_436;

struct Live<'a> {
    phase: &'a str,
    standing_only: bool,
    turn_cases: &'a [&'a str],
    runner: &'a str,
    in_flight: &'a [&'a str],
}

const ACTIVE: Live<'static> = Live {
    phase: "woken",
    standing_only: false,
    turn_cases: &["c-000001"],
    runner: "working",
    in_flight: &["c-000001"],
};

fn seed(home: &Home, seat: &str, live: &Live<'_>) {
    let dir = home.state_dir();
    let mut turn = json!({
        "cases": live.turn_cases,
        "debtDigests": [],
        "digest": "0".repeat(64),
        "phase": live.phase,
        "seat": seat,
        "startedAtMs": STARTED,
        "thread": format!("thread-{seat}"),
        "toldTurn": "turn:0",
    });
    if live.standing_only {
        turn["standingOnly"] = json!(true);
    }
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
        .unwrap_or_else(|| json!({}));
    st["lastState"] = json!(live.runner);
    st["inFlightCases"] = json!(live.in_flight);
    fs::create_dir_all(dir.join("seats")).unwrap();
    fs::write(path, st.to_string()).unwrap();
}

fn all_json(home: &Home) -> Value {
    run_json(home.telar().args(["status", "--all", "--json"]))
}

fn case_json(home: &Home, seat: Option<&str>, case: &str) -> Value {
    let mut cmd = seat.map_or_else(|| home.telar(), |s| home.seat(s));
    run_json(cmd.args(["case", case, "--json"]))
}

fn assert_running_everywhere(home: &Home) {
    let before = all_json(home);
    let one = case_json(home, None, "c-000001");
    let text = run_stdout(home.telar().args(["case", "c-000001"]));
    let after = all_json(home);
    for status in [&before, &after] {
        let row = status["running"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["case"] == "c-000001")
            .unwrap();
        assert_eq!(row["roles"], json!(["lead"]));
        assert_eq!(json_i64(&row["sinceMs"]), STARTED);
    }
    assert_eq!(one["status"]["kind"], "running");
    assert_eq!(one["status"]["roles"], json!(["lead"]));
    assert_eq!(one["waitingOn"], json!([]));
    assert_eq!(one["stateSince"], iso(TimestampMs::new(STARTED)));
    assert!(
        text.lines()
            .any(|l| l.starts_with("status       running lead")),
        "{text}"
    );
    assert!(!group_has(&after, "running", "c-000002"));
    assert_ne!(
        case_json(home, None, "c-000002")["status"]["kind"],
        "running"
    );
}

fn assert_idle_everywhere(home: &Home, label: &str) {
    let status = all_json(home);
    let one = case_json(home, None, "c-000001");
    assert!(!group_has(&status, "running", "c-000001"), "{label}");
    assert_ne!(one["status"]["kind"], "running", "{label}: {one}");
}

fn home_after_last_message_read() -> (Home, String, String) {
    let home = setup_parity_home(
        "case-detail-running",
        "{ kind: \"open\", protocol: \"chat\", data: {} }, { kind: \"open\", protocol: \"chat\", data: {} }",
    );
    let lead = seat_for_case_role(&home, "c-000001", "lead");
    let worker = seat_for_case_role(&home, "c-000001", "worker");
    fs::write(
        home.config.join("ask.json"),
        r#"{"to":"lead","kind":"ask","payload":{"text":"ping"}}"#,
    )
    .unwrap();
    home.telar()
        .args(["send", "c-000001", "ask.json", "--as", "worker"])
        .assert()
        .success();
    let unread = run_json(home.seat(&lead).args(["show", "--json"]));
    let ask = unread["unread"][0]["message"].as_str().unwrap().to_owned();
    seed(&home, &lead, &ACTIVE);
    assert!(!group_has(&all_json(&home), "running", "c-000001"));
    home.seat(&lead).args(["read", &ask]).assert().success();
    (home, lead, worker)
}

const CONTROLS: [(&str, Live<'static>); 7] = [
    (
        "ended turn",
        Live {
            phase: "clear",
            ..ACTIVE
        },
    ),
    (
        "standing only",
        Live {
            standing_only: true,
            ..ACTIVE
        },
    ),
    (
        "other turn case",
        Live {
            turn_cases: &["c-000002"],
            ..ACTIVE
        },
    ),
    (
        "no turn case",
        Live {
            turn_cases: &[],
            ..ACTIVE
        },
    ),
    (
        "not in flight",
        Live {
            in_flight: &[],
            ..ACTIVE
        },
    ),
    (
        "other in flight",
        Live {
            in_flight: &["c-000002"],
            ..ACTIVE
        },
    ),
    (
        "runner idle",
        Live {
            runner: "idle",
            ..ACTIVE
        },
    ),
];

fn assert_controls_stay_off_running(home: &Home, lead: &str) {
    for (label, live) in &CONTROLS {
        seed(home, lead, live);
        assert_idle_everywhere(home, label);
    }
}

#[test]
fn case_detail_shows_running_after_the_last_message_is_read() {
    let (home, lead, worker) = home_after_last_message_read();
    assert_running_everywhere(&home);
    assert_running_everywhere(&home);
    assert_controls_stay_off_running(&home, &lead);
    seed(&home, &lead, &ACTIVE);
    let foreign = case_json(&home, Some(&worker), "c-000001");
    assert_ne!(foreign["status"]["kind"], "running", "{foreign}");
}
