use super::conversation_auth::{Binding, generation};
use super::conversation_echo::{EchoInterval, EchoWitness, check_interval, check_witness};
use super::conversation_requests::{
    ConversationRequests, Invalidation, Reason, Receipt, Target, blocked, fault,
};
use super::home::InstallationHome;
use super::turn_completion::{
    Charge, Effects, Launch, Ready, Staged, SubmitEffects, SubmitLocator, create, load, promote,
    remove,
};
use serde_json::json;
use std::collections::BTreeMap;
use telar_scratch::{Scratch, scratch};
use telar_std::host::{TurnPhase, TurnRecord};

const HEX64: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn sample_turn() -> TurnRecord {
    TurnRecord {
        seat: String::from("s-000001"),
        thread: String::from("sess-1"),
        digest: String::from("d1"),
        told_turn: String::from("turn:1"),
        phase: TurnPhase::Woken,
        cases: vec![String::from("c-000001")],
        debt_digests: Vec::new(),
        standing_only: false,
        standing_digests: Vec::new(),
        reason: None,
        notified_episode: None,
        started_at_ms: Some(1_000),
        prior: None,
        idle_retry: None,
    }
}

fn sample_submit_launch() -> Launch {
    let profile = "telar.std/runtime/acp/1@acct-a";
    let session = "sess-1";
    Launch {
        instance: String::from("acme"),
        seat: String::from("s-000001"),
        ordinal: 2,
        start_seq: 1,
        profile: String::from(profile),
        session: Some(String::from(session)),
        grant: None,
        prior: None,
        woken: None,
        submit: Some(SubmitLocator {
            surface: String::from("acme/surface/chat/1"),
            generation: generation(profile, session),
            request_id: String::from("req-1"),
            launch: String::from("submit-2-abc"),
            session: String::from(session),
        }),
        interrupt: None,
    }
}

fn sample_charge() -> Charge {
    Charge {
        id: String::from("sess-1:turn-2"),
        started_at: String::from("2026-12-14T10:00:00Z"),
        ended_at: String::from("2026-12-14T10:00:01Z"),
        evidence: None,
        cases: Vec::new(),
        outcome: String::from("done"),
        profile: String::from("telar.std/runtime/acp/1@acct-a"),
        session: Some(String::from("sess-1")),
    }
}

fn sample_ready(launch: Launch, effects: Effects) -> Ready {
    Ready {
        launch,
        work: sample_charge(),
        reply: None,
        holder: BTreeMap::new(),
        runtime: BTreeMap::new(),
        observed_ms: 1_000,
        served: Vec::new(),
        effects,
        deferred: false,
    }
}

fn temp_home(tag: &str) -> (Scratch, InstallationHome) {
    let dir = scratch(tag).unwrap();
    let home = InstallationHome {
        name: String::from("acme"),
        config_dir: dir.join("cfg"),
        share_dir: dir.join("data"),
        state_dir: dir.join("state"),
    };
    home.ensure_data_and_state_dirs().unwrap();
    (dir, home)
}

#[test]
fn legacy_completion_launch_without_submit_field_decodes_cleanly() {
    let legacy = json!({
        "instance": "acme",
        "seat": "s-000001",
        "ordinal": 2,
        "startSeq": 1,
        "profile": "telar.std/runtime/acp/1@acct-a",
        "session": "sess-1",
        "grant": null,
        "prior": null,
        "woken": sample_turn(),
    });
    let decoded: Launch = serde_json::from_value(legacy).unwrap();
    assert!(decoded.woken.is_some());
    assert!(decoded.submit.is_none());
    assert!(decoded.origin().is_ok());
}

#[test]
fn submit_completion_rejects_mixed_missing_and_mismatched_origins() {
    let (_dir, home) = temp_home("submit-completion");
    let mut mixed = sample_submit_launch();
    mixed.woken = Some(sample_turn());
    assert!(mixed.origin().is_err());

    let mut missing = sample_submit_launch();
    missing.submit = None;
    assert!(missing.origin().is_err());

    let launch = sample_submit_launch();
    let own = create(&home, "s-000001", &launch).unwrap();
    let mismatched_submit = sample_ready(
        launch.clone(),
        Effects::Settled {
            record: Box::new(sample_turn()),
        },
    );
    assert!(promote(&home, "s-000001", &own, &mismatched_submit).is_err());

    let valid = sample_ready(
        launch,
        Effects::Submit(Box::new(SubmitEffects {
            record: None,
            limited_until: None,
            echo: None,
        })),
    );
    promote(&home, "s-000001", &own, &valid).unwrap();
    let loaded = load(&home, "s-000001").unwrap();
    assert_eq!(loaded, Some(Staged::Ready(Box::new(valid))));
    remove(&home, "s-000001").unwrap();

    let mut wake_launch = sample_submit_launch();
    wake_launch.submit = None;
    wake_launch.woken = Some(sample_turn());
    let own_wake = create(&home, "s-000001", &wake_launch).unwrap();
    let mismatched_wake = sample_ready(
        wake_launch,
        Effects::Submit(Box::new(SubmitEffects {
            record: None,
            limited_until: None,
            echo: None,
        })),
    );
    assert!(promote(&home, "s-000001", &own_wake, &mismatched_wake).is_err());
}

#[test]
fn echo_witness_and_interval_reject_malformed_bounds() {
    let ok_witness = EchoWitness {
        source: Some(String::from(HEX64)),
        start: 10,
        min_item_start: Some(25),
        prefix: String::from(HEX64),
    };
    assert!(check_witness(&ok_witness).is_ok());

    let bad_min = EchoWitness {
        min_item_start: Some(5),
        ..ok_witness
    };
    assert!(check_witness(&bad_min).is_err());

    let bad_witness = EchoWitness {
        source: Some(String::from("not-hex")),
        start: 0,
        min_item_start: None,
        prefix: String::from(HEX64),
    };
    assert!(check_witness(&bad_witness).is_err());

    let ok_interval = EchoInterval {
        source: String::from(HEX64),
        start: 10,
        min_item_start: Some(20),
        end: 40,
        prefix: String::from(HEX64),
        end_digest: Some(String::from(HEX64)),
        item_digest: Some(String::from(HEX64)),
        ambiguous: false,
    };
    assert!(check_interval(&ok_interval).is_ok());

    let bad_end_digest = EchoInterval {
        end_digest: Some(String::from("bad")),
        ..ok_interval.clone()
    };
    assert!(check_interval(&bad_end_digest).is_err());

    let inverted = EchoInterval {
        start: 50,
        end: 10,
        ..ok_interval.clone()
    };
    assert!(check_interval(&inverted).is_err());

    let both_ambig_and_digest = EchoInterval {
        ambiguous: true,
        ..ok_interval
    };
    assert!(check_interval(&both_ambig_and_digest).is_err());
}

#[test]
fn inspect_row_finishes_refusing_after_ack_fault_and_frees_reservation() {
    let (_dir, home) = temp_home("inspect-ack-fault");
    let journal = ConversationRequests::for_home(&home);
    let binding = Binding {
        instance: String::from("acme"),
        surface: String::from("acme/surface/chat/1"),
        seat: String::from("s-000001"),
        generation: generation("telar.std/runtime/acp/1@acct-a", "sess-1"),
    };
    let target = Target::new("telar.std/runtime/acp/1@acct-a", "sess-1", "auth-1");
    assert_eq!(
        journal.record((&binding, "r1"), &target, "body", None),
        Ok(Receipt::Pending)
    );
    let arm = fault::FaultGuard::arm(move |step, _, seat, _| {
        if step == fault::Step::Ack && seat == "s-000001" {
            return Err(blocked(seat, "interrupted before ack"));
        }
        Ok(())
    });
    assert!(
        journal
            .refuse_pending_with("s-000001", Invalidation::Revoked, None)
            .is_err()
    );
    drop(arm);
    assert!(journal.reserved("s-000001").unwrap());
    let info = journal.inspect_row(&binding, "r1").unwrap().unwrap();
    assert_eq!(info.receipt, Receipt::Refused(Reason::Revoked));
    assert!(!journal.reserved("s-000001").unwrap());
}
