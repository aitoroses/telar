#[cfg(test)]
mod settle {
    use super::super::super::super::super::draft::{TrailMode, open_home_trail};
    use super::super::super::super::super::home::{InstallationHome, RunnerErrorRecord};
    use super::super::super::super::super::host::load_host_state;
    use super::super::super::super::super::host_lease::{self, Admission, Request};
    use super::super::super::super::super::host_runner_test::unresolved_launch_crash::{
        add_machine, run_pass,
    };
    use super::super::super::super::super::recovery_r2_test::recovery_r2::fixture::{
        PROFILE_A, SEAT, SEAT_2, T0, Team, adapter_logs, close, edit_config, ended, opened, passes,
        read_json, seat_prompts, session, stage, staged_text, state_file, team,
    };
    use super::super::super::super::super::recovery_r2_test::recovery_r2::seam::{go_on, stop_at};
    use super::super::super::super::super::seat_hold::with_trail;
    use super::super::super::super::super::turn_completion::{
        Charge, Effects, Failure, Launch, Ready, Staged, StagedNotice,
    };
    use super::super::super::super::{
        PendingStuckNotice, flush_pending_stuck_notices, trail_head_seq,
    };
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use telar_core::protocol::{CaseId, DataMap, ExactJson, ProtocolName};
    use telar_core::seat::SeatId;
    use telar_core::trail::{Fact, FactId, TrailStore as _, Work, WorkOutcome};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_std::host::{
        RunnerOp, StuckNotice, StuckReason, StuckTarget, TurnPhase, TurnRecord, format_utc_iso,
        runner_failure_episode,
    };

    const SESSION: &str = "sess-a-s-000001";
    const TB: i64 = T0 + 60_000;
    const UNTIL: i64 = T0 + 900_000;

    fn charges(t: &Team) -> Vec<Work> {
        let opened = open_home_trail(&t.home, TrailMode::ReadOnly).unwrap();
        let entries = opened.engine.store().read_all().unwrap();
        let checked = entries.into_iter().filter_map(|raw| raw.check().ok());
        checked
            .filter_map(|e| {
                let Fact::WorkRecorded { seat_id, work } = e.fact() else {
                    return None;
                };
                (seat_id.as_str() == SEAT).then(|| work.clone())
            })
            .collect()
    }

    fn notices(t: &Team) -> usize {
        let opened = open_home_trail(&t.home, TrailMode::ReadOnly).unwrap();
        let entries = opened.engine.store().read_all().unwrap();
        let checked = entries.into_iter().filter_map(|raw| raw.check().ok());
        checked
            .filter(|e| {
                matches!(e.fact(), Fact::MessageRecorded { message_kind, .. } if message_kind.as_str() == "stuck-notice")
            })
            .count()
    }

    fn try_passes(t: &Team, at_ms: &[i64]) -> String {
        let (mut session, mut err) = (session(t), Vec::new());
        for at in at_ms {
            let clock = ManualClock::new(TimestampMs::new(*at));
            if let Err(e) = session.run_loaded_pass_with_clock(&clock, &mut err) {
                err.extend(format!("PASS_FAILED: {e}\n").into_bytes());
            }
        }
        close(t, session, &mut err)
    }

    fn charge(n: u64, input: u64) -> Charge {
        let evidence =
            json!({ "readings": { "tokens.input": input, "usd": input }, "readingsScope": "turn" });
        Charge {
            id: format!("{SESSION}:turn-{n}"),
            started_at: format_utc_iso(TB),
            ended_at: format_utc_iso(TB + 10_000),
            evidence: Some(evidence.to_string()),
            cases: Vec::new(),
            outcome: String::from(WorkOutcome::Done.as_str()),
            profile: String::from(PROFILE_A),
            session: Some(String::from(SESSION)),
        }
    }

    struct Launched {
        t: Team,
        ready: Ready,
    }

    fn launched(tag: &str) -> Launched {
        let t = team(tag, (&[ended("end_turn", 100)], None), ("turn", 1));
        let err = try_passes(&t, &[T0]);
        assert!(!err.contains("FAILED"), "{err}");
        launch_turn_two(t, None)
    }

    fn launch_turn_two(t: Team, grant: Option<&Value>) -> Launched {
        let turn_file = state_file(&t, "turns", SEAT);
        let prior: TurnRecord = serde_json::from_value(read_json(&turn_file)).unwrap();
        let woken = TurnRecord {
            phase: TurnPhase::Woken,
            told_turn: String::from("turn:1"),
            reason: None,
            notified_episode: None,
            started_at_ms: Some(TB),
            ..prior.clone()
        };
        fs::write(&turn_file, serde_json::to_string(&woken).unwrap()).unwrap();
        let seat_file = state_file(&t, "seats", SEAT);
        let mut state = read_json(&seat_file);
        state["lastState"] = json!("working");
        if let Some(lease) = &grant {
            state["lease"] = (*lease).clone();
        }
        fs::write(&seat_file, state.to_string()).unwrap();
        let held = t.home.read_seat_state(SEAT).unwrap();
        let settled = TurnRecord {
            thread: String::from(SESSION),
            started_at_ms: Some(TB + 10_000),
            ..woken.clone()
        };
        let launch = Launch {
            instance: String::from("acme"),
            seat: String::from(SEAT),
            ordinal: 2,
            start_seq: 1,
            profile: String::from(PROFILE_A),
            session: Some(String::from(SESSION)),
            grant: held.lease.clone(),
            prior: Some(prior),
            woken,
        };
        let ready = Ready {
            launch,
            work: charge(2, 700),
            served: Vec::new(),
            observed_ms: TB + 10_000,
            holder: held_holder(),
            runtime: held.runtime_state,
            reply: Some(String::from("turn two")),
            effects: Effects::Settled {
                record: Box::new(settled),
            },
        };
        Launched { t, ready }
    }

    fn held_holder() -> BTreeMap<String, String> {
        let pairs = [
            ("runtime", "telar.std/runtime/acp/1"),
            ("account", "acct-a"),
            ("model", "model-a"),
        ];
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect()
    }

    #[derive(Clone, Debug, PartialEq)]
    struct Outcome {
        counted: usize,
        charges: Vec<Work>,
        seat: Value,
        turn: Value,
        failure: Option<Value>,
        notices: usize,
        stuck: Value,
        staged: Option<String>,
        prompts: usize,
    }

    fn outcome(t: &Team) -> Outcome {
        let path = t.home.state_dir.join("runner-errors.json");
        let errors = if path.exists() {
            read_json(&path)
        } else {
            Value::Null
        };
        let prompts = adapter_logs(t).matches("session/prompt").count();
        let stuck = t.home.state_dir.join("stuck-notices.json");
        let stuck = if stuck.exists() {
            read_json(&stuck)
        } else {
            Value::Null
        };
        let mut charges = charges(t);
        let later = charges.split_off(1);
        Outcome {
            counted: charges.len().saturating_add(later.len()),
            charges: later,
            seat: read_json(&state_file(t, "seats", SEAT)),
            turn: read_json(&state_file(t, "turns", SEAT)),
            failure: errors.get(SEAT).cloned(),
            notices: notices(t),
            stuck,
            staged: staged_text(t, SEAT),
            prompts,
        }
    }

    fn settled_after(case: &Launched, stop: Option<&str>) -> Outcome {
        stage(&case.t, SEAT, &Staged::Ready(Box::new(case.ready.clone())));
        if let Some(step) = stop {
            stop_at(SEAT, step);
            let err = try_passes(&case.t, &[T0 + 120_000]);
            go_on();
            let crashed = step == "uncertain" || err.contains("CRASH_SEAM");
            assert!(crashed, "{step}: {err}");
        }
        let err = try_passes(&case.t, &[T0 + 130_000]);
        assert!(
            !err.contains("PASS_FAILED") && !err.contains("CONFLICT"),
            "{err}"
        );
        let err = try_passes(&case.t, &[T0 + 140_000]);
        assert!(
            !err.contains("PASS_FAILED") && !err.contains("CONFLICT"),
            "{err}"
        );
        outcome(&case.t)
    }

    fn assert_once(base: &Outcome, ready: &Ready) {
        let staged = ready.work.to_work().unwrap();
        assert_eq!(base.charges.iter().filter(|w| **w == staged).count(), 1);
        assert_eq!((base.counted, base.charges.len()), (2, 1));
        assert_eq!(base.staged, None);
        assert_eq!(base.seat["completedTurns"], 2);
        assert_eq!(base.seat["lastState"], "idle");
        assert_eq!(base.prompts, 1);
    }

    const STEPS: [&str; 7] = [
        "append",
        "commit",
        "uncertain",
        "state",
        "turn",
        "lease",
        "remove",
    ];

    #[test]
    fn a_done_turn_settles_once_after_a_stop_at_every_step() {
        let base_case = launched("r2-settle-base");
        let base = settled_after(&base_case, None);
        assert_once(&base, &base_case.ready);
        assert_eq!(base.turn["thread"], SESSION);
        for step in STEPS {
            let case = launched(&format!("r2-settle-{step}"));
            assert_eq!(settled_after(&case, Some(step)), base, "{step}");
        }
    }

    fn failed(case: &mut Launched, consecutive: u32) {
        let ep = runner_failure_episode(SEAT, "fingerprint");
        let error = RunnerErrorRecord {
            role: String::from("reviewer"),
            operation: RunnerOp::Wake,
            code: String::from("ACP_FAILED"),
            message: String::from("boom"),
            fingerprint: String::from("fingerprint"),
            consecutive_failures: consecutive,
            first_failed_at_ms: TB,
            first_failed_seq: Some(1),
            last_failed_at_ms: TB + 10_000,
            next_retry_at_ms: T0 + 10_000_000,
            notified_episode: None,
            work_digest: Some(case.ready.launch.woken.digest.clone()),
        };
        let reason = StuckReason::WakeFailed(String::from("ACP_FAILED: boom"));
        let record = TurnRecord {
            phase: TurnPhase::WakeFailed,
            reason: Some(reason.clone()),
            ..case.ready.launch.woken.clone()
        };
        let case_ids = opened(&case.t)
            .engine
            .seat_cases(&SeatId::new(SEAT).unwrap());
        let notice = StagedNotice {
            storage_key: String::from(SEAT),
            episode: ep.clone(),
            seat: String::from(SEAT),
            role: String::from("reviewer"),
            cases: case_ids.iter().map(|c| c.as_str().to_owned()).collect(),
            reason,
            last_reply: None,
            runner_episode: Some(ep),
        };
        let failure = Failure {
            record,
            prior: None,
            error,
            clears: false,
            notices: vec![notice],
            logged: Some(String::from("ACP_FAILED: boom")),
        };
        case.ready.work.outcome = String::from(WorkOutcome::Failed.as_str());
        case.ready.effects = Effects::Failed(Box::new(failure));
    }

    #[test]
    fn a_failed_turn_counts_and_notifies_once_after_a_stop_at_every_step() {
        let mut base_case = launched("r2-failed-base");
        failed(&mut base_case, 3);
        let base = settled_after(&base_case, None);
        assert_once(&base, &base_case.ready);
        assert_eq!(base.failure.as_ref().unwrap()["consecutiveFailures"], 3);
        assert_eq!(base.turn["phase"], "wake-failed");
        for step in [
            "append", "state", "turn", "failure", "notice", "lease", "remove",
        ] {
            let mut case = launched(&format!("r2-failed-{step}"));
            failed(&mut case, 3);
            assert_eq!(settled_after(&case, Some(step)), base, "{step}");
        }
    }

    fn clearing(case: &mut Launched) {
        failed(case, 1);
        if let Effects::Failed(failure) = &mut case.ready.effects {
            (failure.clears, failure.notices) = (true, Vec::new());
        }
        let old = StuckNotice {
            episode: String::from("old"),
            seat: SEAT.to_owned(),
            role: String::from("reviewer"),
            cases: Vec::new(),
            reason: StuckReason::WakeFailed(String::from("ACP_FAILED: earlier")),
            last_reply: None,
            target: StuckTarget::Role {
                role: String::from("user"),
            },
        };
        for key in [SEAT.to_owned(), format!("runner:{SEAT}")] {
            case.t.home.record_stuck_notice_at(&key, &old).unwrap();
        }
    }

    #[test]
    fn a_clearing_failure_clears_earlier_notices_after_a_stop_at_every_step() {
        let mut base_case = launched("r2-clears-base");
        clearing(&mut base_case);
        let base = settled_after(&base_case, None);
        assert_once(&base, &base_case.ready);
        assert_eq!(base.stuck.get(SEAT), None);
        assert_eq!(base.stuck.get(format!("runner:{SEAT}")), None);
        for step in [
            "append", "state", "turn", "failure", "cleared", "lease", "remove",
        ] {
            let mut case = launched(&format!("r2-clears-{step}"));
            clearing(&mut case);
            assert_eq!(settled_after(&case, Some(step)), base, "{step}");
        }
    }

    #[test]
    fn a_notice_committed_before_its_local_mark_is_delivered_once() {
        let mut base_case = launched("r2-notice-base");
        failed(&mut base_case, 3);
        let base = settled_after(&base_case, None);
        assert_eq!(base.notices, 1);
        let mut case = launched("r2-notice-mark");
        failed(&mut case, 3);
        let t = &case.t;
        stage(t, SEAT, &Staged::Ready(Box::new(case.ready.clone())));
        stop_at(SEAT, "lease");
        let err = try_passes(t, &[T0 + 120_000]);
        go_on();
        assert!(err.contains("CRASH_SEAM"), "{err}");
        let stuck_file = t.home.state_dir.join("stuck-notices.json");
        let mut stuck = read_json(&stuck_file);
        stuck.as_object_mut().unwrap().remove(SEAT).unwrap();
        fs::write(&stuck_file, stuck.to_string()).unwrap();
        let errors_file = t.home.state_dir.join("runner-errors.json");
        let mut errors = read_json(&errors_file);
        let failure = errors[SEAT].as_object_mut().unwrap();
        failure.remove("notifiedEpisode").unwrap();
        fs::write(&errors_file, errors.to_string()).unwrap();
        for at in [T0 + 130_000, T0 + 140_000] {
            let err = try_passes(t, &[at]);
            assert!(
                !err.contains("PASS_FAILED") && !err.contains("CONFLICT"),
                "{err}"
            );
        }
        assert_eq!(outcome(t), base);
    }

    #[test]
    fn a_saved_conflict_is_cleared_before_ready_is_removed() {
        let case = launched("r2-conflict-cleared");
        let t = &case.t;
        let seat_file = state_file(t, "seats", SEAT);
        let mut state = read_json(&seat_file);
        let earlier = format!("COMPLETION_CONFLICT: seat {SEAT}: earlier; the seat stays blocked");
        state["completionConflict"] = json!(earlier);
        fs::write(&seat_file, state.to_string()).unwrap();
        stage(t, SEAT, &Staged::Ready(Box::new(case.ready.clone())));
        stop_at(SEAT, "remove");
        let err = try_passes(t, &[T0 + 120_000]);
        go_on();
        assert!(err.contains("CRASH_SEAM"), "{err}");
        assert!(staged_text(t, SEAT).is_some());
        let held = t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(held.completion_conflict, None);
        let err = try_passes(t, &[T0 + 130_000]);
        assert!(
            !err.contains("CONFLICT") && !err.contains("PASS_FAILED"),
            "{err}"
        );
        assert_eq!(staged_text(t, SEAT), None);
        assert_once(&outcome(t), &case.ready);
    }

    fn stuck_message(t: &Team) -> (CaseId, FactId) {
        let opened = open_home_trail(&t.home, TrailMode::ReadOnly).unwrap();
        let entries = opened.engine.store().read_all().unwrap();
        let checked = entries.into_iter().filter_map(|raw| raw.check().ok());
        let mut found = checked.filter_map(|e| {
            let Fact::MessageRecorded {
                case_id,
                message_kind,
                ..
            } = e.fact()
            else {
                return None;
            };
            (message_kind.as_str() == "stuck-notice").then(|| (case_id.clone(), e.id().clone()))
        });
        found.next_back().unwrap()
    }

    #[test]
    fn a_recurring_episode_read_before_the_turn_gets_a_new_notice() {
        let mut case = launched("r2-notice-again");
        failed(&mut case, 3);
        let t = &case.t;
        let Effects::Failed(failure) = &case.ready.effects else {
            panic!("a failed turn");
        };
        let notice = &failure.notices[0];
        let earlier = PendingStuckNotice {
            storage_key: notice.storage_key.clone(),
            episode: notice.episode.clone(),
            seat: notice.seat.clone(),
            seat_role: notice.role.clone(),
            cases: notice.cases.clone(),
            reason: notice.reason.clone(),
            last_reply: None,
            runner_episode: None,
        };
        let loaded = load_host_state(&t.dir).unwrap();
        let mut trail = opened(t);
        let io = (&mut trail, &mut Vec::new());
        flush_pending_stuck_notices(&loaded.config, &t.home, io, &[earlier]).unwrap();
        let (case_id, message) = stuck_message(t);
        let sid = SeatId::new(SEAT).unwrap();
        with_trail(&mut trail, loaded.config.spec.cases(), |tr| {
            tr.engine
                .record_read(&case_id, &sid, &message)
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .unwrap();
        t.home.clear_stuck_notice(SEAT).unwrap();
        case.ready.launch.start_seq = trail_head_seq(&trail.engine).unwrap();
        drop(trail);
        assert_eq!(notices(t), 1);
        stage(t, SEAT, &Staged::Ready(Box::new(case.ready.clone())));
        let err = try_passes(t, &[T0 + 120_000]);
        assert!(
            !err.contains("CONFLICT") && !err.contains("PASS_FAILED"),
            "{err}"
        );
        assert_eq!(staged_text(t, SEAT), None);
        assert_eq!(notices(t), 2);
        assert_ne!(stuck_message(t).1, message);
    }

    fn limited(case: &mut Launched) {
        case.ready.work.outcome = String::from(WorkOutcome::Limited.as_str());
        case.ready.effects = Effects::Limited {
            until: UNTIL,
            next_index: 0,
        };
    }

    fn scheduled(mut held: Outcome) -> Outcome {
        let failure = held.failure.as_mut().unwrap();
        assert_eq!(failure["code"], "ACP_RATE_LIMITED");
        assert_eq!(failure["nextRetryAtMs"], UNTIL);
        let failure = failure.as_object_mut().unwrap();
        failure.remove("firstFailedAtMs");
        failure.remove("lastFailedAtMs");
        held
    }

    #[test]
    fn a_limited_turn_keeps_its_deadline_after_a_stop_at_every_step() {
        let mut base_case = launched("r2-limited-base");
        limited(&mut base_case);
        let base = settled_after(&base_case, None);
        assert_once(&base, &base_case.ready);
        assert_eq!(base.seat["profileRetryAfterMs"][PROFILE_A], UNTIL);
        for step in STEPS {
            let mut case = launched(&format!("r2-limited-{step}"));
            limited(&mut case);
            let held = settled_after(&case, Some(step));
            assert_eq!(scheduled(held), scheduled(base.clone()), "{step}");
        }
    }

    fn record(t: &Team, work: Work) {
        let loaded = load_host_state(&t.dir).unwrap();
        let sid = SeatId::new(SEAT).unwrap();
        with_trail(&mut opened(t), loaded.config.spec.cases(), |tr| {
            tr.engine
                .record_work(&sid, work)
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .unwrap();
    }

    fn assert_conflict_keeps_ready(case: &Launched, detail: &str) {
        stage(&case.t, SEAT, &Staged::Ready(Box::new(case.ready.clone())));
        let before = (charges(&case.t), staged_text(&case.t, SEAT));
        for at in [T0 + 120_000, T0 + 130_000] {
            let err = try_passes(&case.t, &[at]);
            let line = format!("seat {SEAT}: COMPLETION_CONFLICT: seat {SEAT}: {detail}");
            assert!(err.contains(&line), "{err}");
            assert_eq!((charges(&case.t), staged_text(&case.t, SEAT)), before);
        }
        let saved = case
            .t
            .home
            .read_seat_state(SEAT)
            .unwrap()
            .completion_conflict;
        assert!(saved.is_some_and(|c| c.contains(detail)));
    }

    #[test]
    fn another_charge_for_turn_n_keeps_ready() {
        let case = launched("r2-other-n");
        record(&case.t, charge(2, 999).to_work().unwrap());
        let detail = format!("turn 2 is committed as {SESSION}:turn-2");
        assert_conflict_keeps_ready(&case, &detail);
    }

    #[test]
    fn a_later_ordinal_keeps_ready() {
        let case = launched("r2-later");
        record(&case.t, charge(3, 300).to_work().unwrap());
        assert_conflict_keeps_ready(&case, "turn 3 is committed as");
    }

    #[test]
    fn a_later_turn_keeps_ready_when_turn_n_is_already_committed() {
        let case = launched("r2-later-n");
        record(&case.t, case.ready.work.to_work().unwrap());
        record(&case.t, charge(3, 300).to_work().unwrap());
        assert_conflict_keeps_ready(&case, "turn 3 is committed as");
        let held = case.t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(held.completed_turns, 1);
    }

    #[test]
    fn a_turn_record_from_neither_its_launch_nor_its_result_keeps_ready() {
        let case = launched("r2-turn-other");
        let turn_file = state_file(&case.t, "turns", SEAT);
        let other = TurnRecord {
            told_turn: String::from("turn:7"),
            ..case.ready.launch.woken.clone()
        };
        fs::write(&turn_file, serde_json::to_string(&other).unwrap()).unwrap();
        let detail = "its turn record is neither its launch nor its staged result";
        assert_conflict_keeps_ready(&case, detail);
        assert_eq!(read_json(&turn_file), serde_json::to_value(&other).unwrap());
    }

    #[test]
    fn a_count_mismatch_keeps_ready() {
        let case = launched("r2-count");
        let seat_file = state_file(&case.t, "seats", SEAT);
        let mut state = read_json(&seat_file);
        state["completedTurns"] = json!(3);
        fs::write(&seat_file, state.to_string()).unwrap();
        assert_conflict_keeps_ready(&case, "the seat counts 3 but its staged turn is 2");
    }

    #[test]
    fn another_session_saved_for_the_profile_keeps_ready() {
        let case = launched("r2-session");
        let seat_file = state_file(&case.t, "seats", SEAT);
        let mut state = read_json(&seat_file);
        state["profileSessions"][PROFILE_A] = json!("sess-other");
        fs::write(&seat_file, state.to_string()).unwrap();
        let detail = format!("another session is saved for {PROFILE_A}");
        assert_conflict_keeps_ready(&case, &detail);
    }

    struct Leased {
        case: Launched,
        machine: InstallationHome,
        at: i64,
    }

    fn leased(tag: &str) -> Leased {
        let t = team(tag, (&[ended("end_turn", 100)], None), ("turn", 1));
        let (machine, at) = add_machine(t.dir.parent().unwrap(), &t.env, &t.dir);
        edit_config(
            &t,
            "reviewer: { mode:",
            "reviewer: { machine: \"machine\", mode:",
        );
        edit_config(&t, "acct-a", "acct-u");
        let err = try_passes(&t, &[at]);
        assert!(!err.contains("FAILED"), "{err}");
        run_pass(
            &t.dir.parent().unwrap().join("machine"),
            &machine,
            at.saturating_add(6_000),
        );
        let loaded = load_host_state(&t.dir).unwrap();
        let profiles = loaded.config.seating.effective_profiles("reviewer");
        let req = Request {
            home: &t.home,
            machine: "machine",
            seat: SEAT,
            now: at.saturating_add(6_000),
            profiles: profiles.iter().enumerate().collect(),
        };
        let mut state = t.home.read_seat_state(SEAT).unwrap();
        assert!(matches!(
            host_lease::acquire(&req, &mut state),
            Ok(Admission::Granted(0))
        ));
        let grant = serde_json::to_value(state.lease).unwrap();
        let mut case = launch_turn_two(t, Some(&grant));
        let profile = "telar.std/runtime/acp/1@acct-u";
        let session = case.t.home.read_seat_state(SEAT).unwrap().profile_sessions[profile].clone();
        case.ready.launch.profile = profile.to_owned();
        case.ready.launch.session = Some(session.clone());
        case.ready.work.profile = profile.to_owned();
        case.ready.work.session = Some(session.clone());
        case.ready.work.id = format!("{session}:turn-2");
        case.ready
            .holder
            .insert(String::from("account"), String::from("acct-u"));
        Leased { case, machine, at }
    }

    fn lease_phase(machine: &InstallationHome, case: &str) -> String {
        let opened = open_home_trail(machine, TrailMode::ReadOnly).unwrap();
        let mut leases = opened.engine.case_snapshots();
        let lease = leases.find(|s| s.id().as_str() == case).unwrap();
        lease.state().as_str().to_owned()
    }

    fn returns(machine: &InstallationHome, case: &str) -> usize {
        let opened = open_home_trail(machine, TrailMode::ReadOnly).unwrap();
        let entries = opened.engine.store().read_all().unwrap();
        let checked = entries.into_iter().filter_map(|raw| raw.check().ok());
        let kind = ExactJson::String(String::from("return"));
        checked
            .filter(|e| {
                let Fact::AnswerRecorded {
                    case_id, payload, ..
                } = e.fact()
                else {
                    return false;
                };
                case_id.as_str() == case && payload.get("kind") == Some(&kind)
            })
            .count()
    }

    #[test]
    fn the_original_grant_returns_once_after_a_stop_at_every_step() {
        for step in [None, Some("lease"), Some("remove")] {
            let tag = format!("r2-grant-{}", step.unwrap_or("base"));
            let leased = leased(&tag);
            let case = leased.case.ready.launch.grant.clone().unwrap().case;
            assert_eq!(lease_phase(&leased.machine, &case), "granted");
            stage(
                &leased.case.t,
                SEAT,
                &Staged::Ready(Box::new(leased.case.ready.clone())),
            );
            if let Some(step) = step {
                stop_at(SEAT, step);
                let err = try_passes(&leased.case.t, &[leased.at.saturating_add(7_000)]);
                go_on();
                assert!(err.contains("CRASH_SEAM"), "{err}");
            }
            for at in [
                leased.at.saturating_add(8_000),
                leased.at.saturating_add(9_000),
            ] {
                let err = try_passes(&leased.case.t, &[at]);
                assert!(
                    !err.contains("CONFLICT") && !err.contains("PASS_FAILED"),
                    "{err}"
                );
            }
            assert_ne!(lease_phase(&leased.machine, &case), "granted");
            assert_eq!(returns(&leased.machine, &case), 1, "{step:?}");
            assert!(
                leased
                    .case
                    .t
                    .home
                    .read_seat_state(SEAT)
                    .unwrap()
                    .lease
                    .is_none()
            );
            assert_eq!(staged_text(&leased.case.t, SEAT), None);
        }
    }

    #[test]
    fn a_return_closed_for_the_same_owner_clears_locally_and_keeps_the_deadline() {
        let mut leased = leased("r2-grant-closed");
        limited(&mut leased.case);
        let t = &leased.case.t;
        let mut state = t.home.read_seat_state(SEAT).unwrap();
        let seat_file = state_file(t, "seats", SEAT);
        let kept = fs::read_to_string(&seat_file).unwrap();
        state.lease.as_mut().unwrap().limited_until = Some(UNTIL);
        state.active_pgid = None;
        host_lease::release(&t.home, SEAT, &mut state).unwrap();
        fs::write(&seat_file, kept).unwrap();
        stage(t, SEAT, &Staged::Ready(Box::new(leased.case.ready.clone())));
        stop_at(SEAT, "remove");
        let err = try_passes(t, &[leased.at.saturating_add(8_000)]);
        go_on();
        assert!(
            err.contains("CRASH_SEAM") && !err.contains("CONFLICT"),
            "{err}"
        );
        let held = t.home.read_seat_state(SEAT).unwrap();
        assert!(held.lease.is_none());
        let profile = &leased.case.ready.launch.profile;
        assert_eq!(held.profile_retry_after_ms.get(profile), Some(&UNTIL));
        let err = try_passes(t, &[leased.at.saturating_add(9_000)]);
        assert!(
            !err.contains("CONFLICT") && !err.contains("PASS_FAILED"),
            "{err}"
        );
        assert_eq!(staged_text(t, SEAT), None);
        let case = leased
            .case
            .ready
            .launch
            .grant
            .as_ref()
            .unwrap()
            .case
            .clone();
        assert_eq!(returns(&leased.machine, &case), 1);
    }

    fn open_review(t: &Team) {
        let loaded = load_host_state(&t.dir).unwrap();
        let review = ProtocolName::new("review").unwrap();
        let mut data = DataMap::new();
        let title = ExactJson::String(String::from("Peer"));
        data.insert(String::from("title"), title);
        with_trail(&mut opened(t), loaded.config.spec.cases(), |tr| {
            tr.engine
                .open_case(&review, data)
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .unwrap();
    }

    fn kept(t: &Team) -> (Vec<Work>, Value, Value) {
        let mut seat = read_json(&state_file(t, "seats", SEAT));
        seat.as_object_mut().unwrap().remove("completionConflict");
        (charges(t), seat, read_json(&state_file(t, "turns", SEAT)))
    }

    #[test]
    fn a_foreign_or_missing_lease_keeps_ready_and_the_lease() {
        let leased = leased("r2-grant-foreign");
        let t = &leased.case.t;
        let mut state = t.home.read_seat_state(SEAT).unwrap();
        let mut gone = state.lease.clone().unwrap();
        state.active_pgid = None;
        host_lease::release(&t.home, SEAT, &mut state).unwrap();
        gone.case = String::from("c-999999");
        let seat_file = state_file(t, "seats", SEAT);
        let mut state = read_json(&seat_file);
        state["lease"] = serde_json::to_value(&gone).unwrap();
        fs::write(&seat_file, state.to_string()).unwrap();
        let mut ready = leased.case.ready.clone();
        ready.launch.grant = Some(gone);
        stage(t, SEAT, &Staged::Ready(Box::new(ready)));
        open_review(t);
        let before = kept(t);
        let detail = "its lease c-999999 is missing or owned by another";
        let err = try_passes(t, &[leased.at.saturating_add(8_000)]);
        assert!(err.contains(detail), "{err}");
        assert!(staged_text(t, SEAT).is_some());
        assert_eq!(kept(t), before);
        let saved = t.home.read_seat_state(SEAT).unwrap().completion_conflict;
        assert!(saved.is_some_and(|c| c.contains(detail)));
        assert_eq!((seat_prompts(t, SEAT), seat_prompts(t, SEAT_2)), (1, 1));
        let mut moved = leased.case.ready.clone();
        moved.launch.grant.as_mut().unwrap().turn = String::from("turn:9:9");
        stage(t, SEAT, &Staged::Ready(Box::new(moved)));
        let err = try_passes(t, &[leased.at.saturating_add(9_000)]);
        assert!(
            err.contains("its lease is not the grant its turn was staged with"),
            "{err}"
        );
    }

    #[test]
    fn a_non_staged_missing_lease_keeps_the_lease_and_a_peer_progresses() {
        let t = team(
            "r2-missing-lease",
            (&[ended("end_turn", 100)], None),
            ("turn", 2),
        );
        let _machine = add_machine(t.dir.parent().unwrap(), &t.env, &t.dir);
        let lease = json!({"machine": "machine", "case": "c-999999", "turn": "turn:1:1",
            "renewAt": T0, "heartbeatMs": 1000, "expiresAfterMs": 2000, "limitedUntil": null});
        let seat_file = state_file(&t, "seats", SEAT);
        fs::create_dir_all(seat_file.parent().unwrap()).unwrap();
        fs::write(&seat_file, json!({"lease": lease}).to_string()).unwrap();
        let err = passes(&t, &[T0]);
        let line = format!(
            "seat {SEAT}: COMPLETION_CONFLICT: seat {SEAT}: its lease c-999999 is missing or owned by another; the seat stays blocked"
        );
        assert!(err.contains(&line), "{err}");
        assert_eq!((seat_prompts(&t, SEAT), seat_prompts(&t, SEAT_2)), (0, 1));
        let kept = t.home.read_seat_state(SEAT).unwrap().lease.unwrap();
        assert_eq!(kept.case, "c-999999");
        assert_eq!(staged_text(&t, SEAT), None);
    }

    #[test]
    fn an_absent_local_lease_settles_only_once_its_grant_is_returned() {
        let leased = leased("r2-grant-absent");
        let t = &leased.case.t;
        let case = leased.case.ready.launch.grant.clone().unwrap().case;
        let seat_file = state_file(t, "seats", SEAT);
        let mut state = read_json(&seat_file);
        let held = state.as_object_mut().unwrap().remove("lease").unwrap();
        fs::write(&seat_file, state.to_string()).unwrap();
        stage(t, SEAT, &Staged::Ready(Box::new(leased.case.ready.clone())));
        let before = charges(t);
        let err = try_passes(t, &[leased.at.saturating_add(8_000)]);
        let detail = "its lease is not the grant its turn was staged with";
        assert!(err.contains(detail), "{err}");
        assert_eq!(charges(t), before);
        assert!(staged_text(t, SEAT).is_some());
        assert_eq!(lease_phase(&leased.machine, &case), "granted");
        let mut state = t.home.read_seat_state(SEAT).unwrap();
        (state.lease, state.active_pgid) = (serde_json::from_value(held).unwrap(), None);
        host_lease::release(&t.home, SEAT, &mut state).unwrap();
        let err = try_passes(t, &[leased.at.saturating_add(9_000)]);
        assert!(
            !err.contains("CONFLICT") && !err.contains("PASS_FAILED"),
            "{err}"
        );
        assert_eq!(staged_text(t, SEAT), None);
        assert_eq!(returns(&leased.machine, &case), 1);
        assert_eq!(charges(t).len(), before.len().saturating_add(1));
    }

    #[test]
    fn a_changed_runner_failure_keeps_ready_before_any_write() {
        let mut case = launched("r2-failure-changed");
        failed(&mut case, 3);
        let t = &case.t;
        let Effects::Failed(failure) = &case.ready.effects else {
            panic!("a failed turn");
        };
        let other = RunnerErrorRecord {
            fingerprint: String::from("other"),
            consecutive_failures: 9,
            ..failure.error.clone()
        };
        let errors_file = t.home.state_dir.join("runner-errors.json");
        fs::write(&errors_file, json!({ SEAT: other }).to_string()).unwrap();
        stage(t, SEAT, &Staged::Ready(Box::new(case.ready.clone())));
        open_review(t);
        let before = (kept(t), read_json(&errors_file), notices(t));
        let err = try_passes(t, &[T0 + 120_000]);
        let detail = "its runner failure changed after its result was staged";
        assert!(err.contains(detail), "{err}");
        assert_eq!((kept(t), read_json(&errors_file), notices(t)), before);
        assert!(staged_text(t, SEAT).is_some());
        let saved = t.home.read_seat_state(SEAT).unwrap().completion_conflict;
        assert!(saved.is_some_and(|c| c.contains(detail)));
        assert_eq!(seat_prompts(t, SEAT_2), 1);
    }
}
