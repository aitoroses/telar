#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use telar_core::case::{CaseProgress, MissingNeed};
    use telar_core::protocol::{CaseId, CheckId, RoleName, parse_exact_json};
    use telar_core::world::TimestampMs;
    use telar_std::host::{
        CaseSeatStatus, CaseStatus, EscalationSeatState, LAST_REPLY_MAX_CHARS, RunnerReport,
        RunnerState, SeatRunnerState, SeatWork, StuckReason, StuckTarget, ThreadSnapshot,
        ThreadStatus, Turn, TurnOutcome, TurnPhase, WakeFailure, WakeKind, cap_last_reply,
        classify_case_status, decide_turn, initial_turn_record, parse_runner_report,
        record_turn_wake_failure, resolve_stuck_target,
    };

    fn idle(turn: &str) -> ThreadSnapshot {
        ThreadSnapshot {
            id: String::from("thread-1"),
            title: String::from("telar acme s-000001 · worker"),
            status: ThreadStatus::Idle,
            turn_marker: turn.to_owned(),
        }
    }

    fn busy(turn: &str) -> ThreadSnapshot {
        ThreadSnapshot {
            status: ThreadStatus::Busy,
            ..idle(turn)
        }
    }

    fn work_with_debt(tag: &str) -> SeatWork {
        SeatWork {
            seat: String::from("s-000001"),
            debts: vec![
                parse_exact_json(&format!(r#"{{"case":"c-000001","tag":"{tag}"}}"#)).unwrap(),
            ],
            unread: Vec::new(),
            standing_only: false,
            standing_debts: Vec::new(),
        }
    }

    fn standing_work() -> SeatWork {
        let debt = parse_exact_json(r#"{"case":"c-000001","tag":"stand"}"#).unwrap();
        SeatWork {
            seat: String::from("s-000001"),
            debts: vec![debt.clone()],
            unread: Vec::new(),
            standing_only: true,
            standing_debts: vec![debt],
        }
    }

    fn empty_work() -> SeatWork {
        SeatWork {
            seat: String::from("s-000001"),
            debts: Vec::new(),
            unread: Vec::new(),
            standing_only: false,
            standing_debts: Vec::new(),
        }
    }

    fn actionable(role: &str) -> CaseProgress {
        CaseProgress::Actionable {
            roles: BTreeSet::from([RoleName::new(role).unwrap()]),
            debts: Vec::new(),
            unread_messages: Vec::new(),
            since_ms: TimestampMs::new(100),
        }
    }

    fn waiting() -> CaseProgress {
        CaseProgress::Waiting {
            missing: MissingNeed::Check {
                check: CheckId::new("ci.green").unwrap(),
                expect: true,
                failed: false,
            },
            since_ms: TimestampMs::new(200),
        }
    }

    #[test]
    fn turn_from_actionable_rejects_waiting_progress() {
        let cid = CaseId::new("c-000001").unwrap();
        let role = RoleName::new("worker").unwrap();
        let wait = waiting();
        assert!(
            Turn::from_actionable(
                String::from("s-000001"),
                &role,
                &[(&cid, &wait)],
                String::from("digest-1"),
            )
            .is_none()
        );
    }

    #[test]
    fn turn_from_actionable_builds_turn_only_for_matching_actionable_role() {
        let c1 = CaseId::new("c-000001").unwrap();
        let c2 = CaseId::new("c-000002").unwrap();
        let worker = RoleName::new("worker").unwrap();
        let lead = RoleName::new("lead").unwrap();
        let act = actionable("worker");
        let wait = waiting();
        assert!(
            Turn::from_actionable(
                String::from("s-000001"),
                &lead,
                &[(&c1, &act), (&c2, &wait)],
                String::from("digest-1"),
            )
            .is_none()
        );
        let turn = Turn::from_actionable(
            String::from("s-000001"),
            &worker,
            &[(&c1, &act), (&c2, &wait)],
            String::from("digest-1"),
        )
        .unwrap();
        assert_eq!(turn.seat(), "s-000001");
        assert_eq!(turn.cases(), &[c1]);
        assert_eq!(turn.digest(), "digest-1");
    }

    #[test]
    fn turn_first_wake_then_same_turn_noop_then_new_turn_marks_stuck() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let TurnOutcome::Wake {
            kind: WakeKind::Work,
            record: woken,
            ..
        } = decide_turn(None, &work, cases.clone(), &idle("t0")).unwrap()
        else {
            panic!("expected initial Wake");
        };
        assert_eq!(woken.phase, TurnPhase::Woken);
        assert_eq!(
            decide_turn(Some(&woken), &work, cases.clone(), &idle("t0")).unwrap(),
            TurnOutcome::NoOp
        );
        let TurnOutcome::MarkStuck { record, notice } =
            decide_turn(Some(&woken), &work, cases, &idle("t1")).unwrap()
        else {
            panic!("expected immediate MarkStuck on turn end without acting");
        };
        assert_eq!(record.phase, TurnPhase::Stuck);
        assert_eq!(record.reason, Some(StuckReason::EndedIdleWithoutActing));
        assert!(notice.is_some());
    }

    #[test]
    fn turn_standing_only_wakes_once_and_never_marks_stuck() {
        let work = standing_work();
        let cases = vec![String::from("c-000001")];
        let TurnOutcome::Wake {
            kind: WakeKind::Standby,
            record: first,
            ..
        } = decide_turn(None, &work, cases.clone(), &idle("t0")).unwrap()
        else {
            panic!("expected Standby Wake");
        };
        let TurnOutcome::RecordOnly { record: second } =
            decide_turn(Some(&first), &work, cases, &idle("t1")).unwrap()
        else {
            panic!("expected RecordOnly for standing seat");
        };
        assert_eq!(second.phase, TurnPhase::Woken);
    }

    #[test]
    fn turn_classify_case_status_covers_all_four_states() {
        let worker = RoleName::new("worker").unwrap();
        let lead = RoleName::new("lead").unwrap();
        assert!(matches!(
            classify_case_status(&waiting(), |_| false, &[]),
            CaseStatus::Waiting { .. }
        ));
        assert!(matches!(
            classify_case_status(&actionable("lead"), |r| r == &lead, &[]),
            CaseStatus::YourTurn(_)
        ));
        let act_worker = actionable("worker");
        assert!(matches!(
            classify_case_status(&act_worker, |_| false, &[]),
            CaseStatus::Running(_)
        ));
        let WakeFailure {
            record: stuck_rec, ..
        } = record_turn_wake_failure(
            None,
            &work_with_debt("d1"),
            vec![String::from("c-000001")],
            (String::from("thread-1"), String::from("t0")),
            "boom",
        )
        .unwrap();
        let seat_info = CaseSeatStatus {
            role: worker,
            seat: "s-000001",
            runner_state: RunnerState::Idle,
            turn: Some(&stuck_rec),
            last_reply: Some("blocked on tool"),
        };
        let CaseStatus::Stuck {
            seat,
            reason,
            last_reply,
            ..
        } = classify_case_status(&act_worker, |_| false, &[seat_info])
        else {
            panic!("expected Stuck");
        };
        assert_eq!(seat, "s-000001");
        assert_eq!(reason, StuckReason::WakeFailed(String::from("boom")));
        assert_eq!(last_reply.as_deref(), Some("blocked on tool"));
    }

    #[test]
    fn turn_clear_then_recurrence_wakes_again() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let TurnOutcome::Wake { record: first, .. } =
            decide_turn(None, &work, cases.clone(), &idle("t0")).unwrap()
        else {
            panic!("expected Wake");
        };
        let TurnOutcome::RecordOnly { record: cleared } =
            decide_turn(Some(&first), &empty_work(), Vec::new(), &idle("t1")).unwrap()
        else {
            panic!("expected Clear");
        };
        assert_eq!(cleared.phase, TurnPhase::Clear);
        assert!(matches!(
            decide_turn(Some(&cleared), &work, cases, &idle("t1")).unwrap(),
            TurnOutcome::Wake {
                kind: WakeKind::Work,
                ..
            }
        ));
    }

    #[test]
    fn stuck_idle_and_actionable_marks_stuck_immediately_with_one_notice() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let digest = work.digest().unwrap();
        let initial = initial_turn_record(
            &work,
            cases.clone(),
            String::from("thread-1"),
            digest,
            String::from("turn:0"),
        )
        .unwrap();
        let TurnOutcome::MarkStuck { record, notice } =
            decide_turn(Some(&initial), &work, cases, &idle("turn:1")).unwrap()
        else {
            panic!("expected immediate MarkStuck");
        };
        assert_eq!(record.phase, TurnPhase::Stuck);
        assert_eq!(record.reason, Some(StuckReason::EndedIdleWithoutActing));
        let token = notice.expect("first stuck transition mints notice token");
        assert_eq!(token.cases(), &[String::from("c-000001")]);
        assert!(record.notified_episode.is_some());
    }

    #[test]
    fn stuck_wake_error_marks_stuck_immediately_with_one_notice() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let WakeFailure { record, notice } = record_turn_wake_failure(
            None,
            &work,
            cases,
            (String::new(), String::from("turn:0")),
            "runner unavailable",
        )
        .unwrap();
        assert_eq!(record.phase, TurnPhase::Stuck);
        assert_eq!(
            record.reason,
            Some(StuckReason::WakeFailed(String::from("runner unavailable")))
        );
        assert!(notice.is_some());
    }

    #[test]
    fn stuck_second_pass_same_episode_raises_no_second_notice() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let WakeFailure {
            record: stuck,
            notice: first_notice,
        } = record_turn_wake_failure(
            None,
            &work,
            cases.clone(),
            (String::from("thread-1"), String::from("turn:0")),
            "boom",
        )
        .unwrap();
        assert!(first_notice.is_some());
        assert_eq!(
            decide_turn(Some(&stuck), &work, cases.clone(), &idle("turn:0")).unwrap(),
            TurnOutcome::NoOp
        );
        let WakeFailure {
            notice: second_notice,
            ..
        } = record_turn_wake_failure(
            Some(&stuck),
            &work,
            cases,
            (String::from("thread-1"), String::from("turn:0")),
            "boom",
        )
        .unwrap();
        assert!(second_notice.is_none());
    }

    #[test]
    fn stuck_recovery_clears_state_and_new_episode_raises_one_new_notice() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let TurnOutcome::Wake { record: first, .. } =
            decide_turn(None, &work, cases.clone(), &idle("t0")).unwrap()
        else {
            panic!("expected Wake");
        };
        let TurnOutcome::MarkStuck {
            record: stuck1,
            notice: n1,
        } = decide_turn(Some(&first), &work, cases.clone(), &idle("t1")).unwrap()
        else {
            panic!("expected MarkStuck");
        };
        assert!(n1.is_some());
        let TurnOutcome::RecordOnly { record: cleared } =
            decide_turn(Some(&stuck1), &empty_work(), Vec::new(), &idle("t2")).unwrap()
        else {
            panic!("expected Clear");
        };
        assert_eq!(cleared.phase, TurnPhase::Clear);
        assert!(cleared.notified_episode.is_none());
        assert!(cleared.reason.is_none());

        let TurnOutcome::Wake {
            record: second_wake,
            ..
        } = decide_turn(Some(&cleared), &work, cases.clone(), &idle("t2")).unwrap()
        else {
            panic!("expected new Wake after recovery");
        };
        let TurnOutcome::MarkStuck {
            record: stuck2,
            notice: n2,
        } = decide_turn(Some(&second_wake), &work, cases, &idle("t3")).unwrap()
        else {
            panic!("expected new MarkStuck episode");
        };
        assert!(n2.is_some());
        assert_ne!(stuck1.notified_episode, stuck2.notified_episode);
    }

    #[test]
    fn stuck_busy_with_cleared_work_clears_stuck_phase() {
        let work = work_with_debt("d1");
        let WakeFailure { record: stuck, .. } = record_turn_wake_failure(
            None,
            &work,
            vec![String::from("c-000001")],
            (String::from("thread-1"), String::from("t0")),
            "err",
        )
        .unwrap();
        let TurnOutcome::RecordOnly { record } =
            decide_turn(Some(&stuck), &empty_work(), Vec::new(), &busy("t1")).unwrap()
        else {
            panic!("expected Clear while busy");
        };
        assert_eq!(record.phase, TurnPhase::Clear);
    }

    #[test]
    fn on_stuck_role_routes_to_configured_automated_seated_role() {
        assert_eq!(
            resolve_stuck_target(Some("lead"), "worker", EscalationSeatState::AutomatedSeated),
            StuckTarget::Role {
                role: String::from("lead")
            }
        );
    }

    #[test]
    fn on_stuck_role_promotes_to_user_when_unset() {
        assert_eq!(
            resolve_stuck_target(None, "worker", EscalationSeatState::AutomatedSeated),
            StuckTarget::User
        );
    }

    #[test]
    fn on_stuck_role_promotes_to_user_when_equal_to_stuck_role() {
        assert_eq!(
            resolve_stuck_target(
                Some("worker"),
                "worker",
                EscalationSeatState::AutomatedSeated
            ),
            StuckTarget::User
        );
    }

    #[test]
    fn on_stuck_role_promotes_to_user_when_manual_or_unseated() {
        assert_eq!(
            resolve_stuck_target(Some("lead"), "worker", EscalationSeatState::Manual),
            StuckTarget::User
        );
        assert_eq!(
            resolve_stuck_target(Some("lead"), "worker", EscalationSeatState::Unseated),
            StuckTarget::User
        );
    }

    #[test]
    fn last_reply_2000_chars_is_kept_whole() {
        let exact = "a".repeat(LAST_REPLY_MAX_CHARS);
        let parsed = parse_runner_report(&format!(
            r#"{{"ref":"t-1","state":"idle","lastReply":"{exact}"}}"#
        ))
        .unwrap();
        assert_eq!(parsed.last_reply.as_deref(), Some(exact.as_str()));
        assert_eq!(parsed.last_reply.as_ref().unwrap().chars().count(), 2_000);
    }

    #[test]
    fn last_reply_2001_chars_is_cut_to_2000() {
        let over = "b".repeat(LAST_REPLY_MAX_CHARS + 1);
        let parsed = parse_runner_report(&format!(
            r#"{{"ref":"t-1","state":"idle","lastReply":"{over}"}}"#
        ))
        .unwrap();
        assert_eq!(parsed.last_reply.as_ref().unwrap().chars().count(), 2_000);
        assert_eq!(
            cap_last_reply(Some(over)).as_ref().unwrap().chars().count(),
            2_000
        );
    }

    #[test]
    fn last_reply_empty_is_kept_as_none() {
        let parsed = parse_runner_report(r#"{"ref":"t-1","state":"idle","lastReply":""}"#).unwrap();
        assert_eq!(parsed.last_reply, None);
        assert_eq!(cap_last_reply(Some(String::new())), None);
        let mut state = SeatRunnerState::default();
        state.apply_wake(&RunnerReport {
            runner_ref: String::from("t-1"),
            state: RunnerState::Idle,
            holder: BTreeMap::new(),
            identity: None,
            work: Vec::new(),
            answers: Vec::new(),
            last_reply: Some(String::from("done")),
        });
        assert_eq!(state.last_reply.as_deref(), Some("done"));
        assert_eq!(state.completed_turns, 1);
    }

    #[test]
    fn last_reply_idle_wake_without_reply_clears_prior_reply_and_advances_turn() {
        let mut state = SeatRunnerState::default();
        let report = |state: RunnerState, last_reply: Option<&str>| RunnerReport {
            runner_ref: String::from("t-1"),
            state,
            holder: BTreeMap::new(),
            identity: None,
            work: Vec::new(),
            answers: Vec::new(),
            last_reply: last_reply.map(ToOwned::to_owned),
        };
        state.apply_wake(&report(RunnerState::Idle, Some("turn 1 reply")));
        assert_eq!(state.completed_turns, 1);
        assert_eq!(state.last_reply.as_deref(), Some("turn 1 reply"));

        assert!(!state.apply_poll(&report(RunnerState::Idle, None)));
        assert_eq!(state.last_reply.as_deref(), Some("turn 1 reply"));

        state.apply_wake(&report(RunnerState::Idle, None));
        assert_eq!(state.completed_turns, 2);
        assert_eq!(state.last_reply, None);

        state.apply_wake(&report(RunnerState::Idle, Some("turn 3 reply")));
        assert_eq!(state.completed_turns, 3);
        assert_eq!(state.last_reply.as_deref(), Some("turn 3 reply"));

        state.apply_wake(&report(RunnerState::Idle, Some("")));
        assert_eq!(state.completed_turns, 4);
        assert_eq!(state.last_reply, None);
    }
}
