#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use telar_core::case::{CaseProgress, MissingNeed};
    use telar_core::protocol::{CaseId, CheckId, RoleName, parse_exact_json};
    use telar_core::world::TimestampMs;
    use telar_std::host::{
        CaseSeatStatus, CaseStatus, LAST_REPLY_MAX_CHARS, MAX_RUNNER_BACKOFF_MS, RunnerOp,
        RunnerReport, RunnerState, SeatRunnerState, SeatWork, StuckNotice, StuckReason,
        StuckTarget, ThreadSnapshot, ThreadStatus, Turn, TurnOutcome, TurnPhase, TurnRecord,
        WakeFailure, WakeKind, cap_last_reply, classify_case_status, decide_runtime_turn,
        decide_turn, initial_turn_record, normalize_runner_failure, parse_runner_report,
        record_turn_wake_failure, resolve_stuck_role, runner_backoff_ms, stuck_notice_rendered,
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

    fn t(ms: i64) -> TimestampMs {
        TimestampMs::new(ms)
    }

    #[test]
    fn turn_first_wake_then_same_turn_noop_then_new_turn_marks_stuck() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let TurnOutcome::Wake {
            kind: WakeKind::Work,
            record: woken,
            ..
        } = decide_turn(None, &work, cases.clone(), &idle("t0"), t(1_000)).unwrap()
        else {
            panic!("expected initial Wake");
        };
        assert_eq!(woken.phase, TurnPhase::Woken);
        assert_eq!(woken.started_at_ms, Some(1_000));
        assert_eq!(
            decide_turn(Some(&woken), &work, cases.clone(), &idle("t0"), t(2_000)).unwrap(),
            TurnOutcome::NoOp
        );
        let TurnOutcome::MarkStuck { record, notice } =
            decide_turn(Some(&woken), &work, cases, &idle("t1"), t(3_000)).unwrap()
        else {
            panic!("expected immediate MarkStuck on turn end without acting");
        };
        assert_eq!(record.phase, TurnPhase::Stuck);
        assert_eq!(record.reason, Some(StuckReason::EndedIdleWithoutActing));
        assert!(notice.is_some());
    }

    #[test]
    fn a_runtime_turn_that_only_read_its_inbox_stops_but_polled_seats_and_new_work_wake() {
        let cases = vec![String::from("c-000001")];
        let mut launched = work_with_debt("d1");
        launched.unread = vec![parse_exact_json(r#"{"message":"m-1"}"#).unwrap()];
        let TurnOutcome::Wake { record: woken, .. } =
            decide_runtime_turn(None, &launched, cases.clone(), &idle("t0"), t(1_000)).unwrap()
        else {
            panic!("expected Wake on unread evidence");
        };
        let read = work_with_debt("d1");
        let TurnOutcome::MarkStuck { record, .. } =
            decide_runtime_turn(Some(&woken), &read, cases.clone(), &idle("t1"), t(3_000)).unwrap()
        else {
            panic!("expected the idle stop after a read-only runtime turn");
        };
        assert_eq!(record.reason, Some(StuckReason::EndedIdleWithoutActing));
        assert_eq!(
            decide_runtime_turn(Some(&record), &read, cases.clone(), &idle("t1"), t(4_000))
                .unwrap(),
            TurnOutcome::NoOp
        );
        let polled = decide_turn(Some(&woken), &read, cases.clone(), &idle("t1"), t(3_000));
        assert!(matches!(polled.unwrap(), TurnOutcome::Wake { .. }));
        let failed = record_turn_wake_failure(
            Some(&woken),
            &launched,
            cases.clone(),
            (String::from("thread-1"), String::from("t0")),
            "ACP stopReason: max_tokens",
        )
        .unwrap()
        .record;
        let retried =
            decide_runtime_turn(Some(&failed), &read, cases.clone(), &idle("t1"), t(5_000));
        assert!(matches!(retried.unwrap(), TurnOutcome::Wake { .. }));
        let mut fresh = work_with_debt("d1");
        fresh.unread = vec![parse_exact_json(r#"{"message":"m-2"}"#).unwrap()];
        for next in [fresh, work_with_debt("d2")] {
            let outcome =
                decide_runtime_turn(Some(&woken), &next, cases.clone(), &idle("t1"), t(6_000));
            assert!(matches!(outcome.unwrap(), TurnOutcome::Wake { .. }));
        }
    }

    #[test]
    fn turn_standing_only_wakes_once_and_never_marks_stuck() {
        let work = standing_work();
        let cases = vec![String::from("c-000001")];
        let TurnOutcome::Wake {
            kind: WakeKind::Standby,
            record: first,
            ..
        } = decide_turn(None, &work, cases.clone(), &idle("t0"), t(1_000)).unwrap()
        else {
            panic!("expected Standby Wake");
        };
        assert_eq!(first.started_at_ms, Some(1_000));
        let TurnOutcome::RecordOnly { record: second } =
            decide_turn(Some(&first), &work, cases, &idle("t1"), t(2_000)).unwrap()
        else {
            panic!("expected RecordOnly for standing seat");
        };
        assert_eq!(second.phase, TurnPhase::Woken);
        assert_eq!(second.started_at_ms, Some(1_000));
    }

    fn fail_wake(prev: Option<&TurnRecord>, work: &SeatWork, err: &str) -> WakeFailure {
        record_turn_wake_failure(
            prev,
            work,
            vec![String::from("c-000001")],
            (String::from("thread-1"), String::from("turn:0")),
            err,
        )
        .unwrap()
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
        let work = work_with_debt("d1");
        let failed_once = fail_wake(None, &work, "boom");
        assert_eq!(failed_once.record.phase, TurnPhase::WakeFailed);
        assert!(failed_once.notice.is_none());
        let seat_once = CaseSeatStatus {
            role: worker.clone(),
            seat: "s-000001",
            runner_state: RunnerState::Idle,
            turn: Some(&failed_once.record),
            last_reply: Some("blocked on tool"),
        };
        assert!(matches!(
            classify_case_status(&act_worker, |_| false, &[seat_once]),
            CaseStatus::Running(_)
        ));
        let stuck = fail_wake(Some(&failed_once.record), &work, "boom");
        let seat_stuck = CaseSeatStatus {
            role: worker,
            seat: "s-000001",
            runner_state: RunnerState::Idle,
            turn: Some(&stuck.record),
            last_reply: Some("blocked on tool"),
        };
        let CaseStatus::Stuck {
            seat,
            reason,
            last_reply,
            ..
        } = classify_case_status(&act_worker, |_| false, &[seat_stuck])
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
            decide_turn(None, &work, cases.clone(), &idle("t0"), t(1_000)).unwrap()
        else {
            panic!("expected Wake");
        };
        let TurnOutcome::RecordOnly { record: cleared } = decide_turn(
            Some(&first),
            &empty_work(),
            Vec::new(),
            &idle("t1"),
            t(2_000),
        )
        .unwrap() else {
            panic!("expected Clear");
        };
        assert_eq!(cleared.phase, TurnPhase::Clear);
        assert_eq!(cleared.started_at_ms, None);
        let TurnOutcome::Wake {
            kind: WakeKind::Work,
            record: again,
            ..
        } = decide_turn(Some(&cleared), &work, cases, &idle("t1"), t(3_000)).unwrap()
        else {
            panic!("expected Wake after Clear");
        };
        assert_eq!(again.started_at_ms, Some(3_000));
    }

    #[test]
    fn stuck_idle_and_actionable_marks_stuck_immediately_with_one_notice() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let digest = work.digest().unwrap();
        let initial = initial_turn_record(
            &work,
            cases.clone(),
            (String::from("thread-1"), String::from("turn:0")),
            digest,
            t(5_000),
        )
        .unwrap();
        assert_eq!(initial.started_at_ms, Some(5_000));
        let TurnOutcome::MarkStuck { record, notice } =
            decide_turn(Some(&initial), &work, cases, &idle("turn:1"), t(6_000)).unwrap()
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
    fn wake_failure_retries_once_and_sticks_on_identical_repeat() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let first = fail_wake(None, &work, "runner unavailable");
        assert_eq!(first.record.phase, TurnPhase::WakeFailed);
        assert_eq!(
            first.record.reason,
            Some(StuckReason::WakeFailed(String::from("runner unavailable")))
        );
        assert!(first.record.notified_episode.is_none());
        assert!(first.notice.is_none());

        let TurnOutcome::Wake {
            kind: WakeKind::Work,
            record: retried,
            ..
        } = decide_turn(Some(&first.record), &work, cases, &idle("turn:0"), t(4_000)).unwrap()
        else {
            panic!("expected retry Wake after WakeFailed");
        };
        assert_eq!(retried.phase, TurnPhase::Woken);
        assert_eq!(retried.started_at_ms, Some(4_000));
        assert!(retried.reason.is_none());

        let stuck = fail_wake(Some(&first.record), &work, "runner unavailable");
        assert_eq!(stuck.record.phase, TurnPhase::Stuck);
        assert!(stuck.record.notified_episode.is_some());
        assert!(stuck.notice.is_some());
    }

    #[test]
    fn wake_failure_different_error_or_digest_stays_wake_failed() {
        let work = work_with_debt("d1");
        let first = fail_wake(None, &work, "timeout 1");
        let diff_err = fail_wake(Some(&first.record), &work, "timeout 2");
        assert_eq!(diff_err.record.phase, TurnPhase::WakeFailed);
        assert_eq!(
            diff_err.record.reason,
            Some(StuckReason::WakeFailed(String::from("timeout 2")))
        );
        assert!(diff_err.notice.is_none());

        let diff_digest = fail_wake(Some(&diff_err.record), &work_with_debt("d2"), "timeout 2");
        assert_eq!(diff_digest.record.phase, TurnPhase::WakeFailed);
        assert!(diff_digest.notice.is_none());

        let stuck = fail_wake(Some(&diff_err.record), &work, "timeout 2");
        assert_eq!(stuck.record.phase, TurnPhase::Stuck);
        assert!(stuck.notice.is_some());
    }

    #[test]
    fn wake_failure_busy_pass_resets_consecutive_failure_streak() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let first = fail_wake(None, &work, "timeout");
        assert_eq!(first.record.phase, TurnPhase::WakeFailed);
        assert!(first.notice.is_none());

        let TurnOutcome::RecordOnly { record: reset } = decide_turn(
            Some(&first.record),
            &work,
            cases.clone(),
            &busy("turn:0"),
            t(1_000),
        )
        .unwrap() else {
            panic!("expected RecordOnly Clear on busy pass after WakeFailed");
        };
        assert_eq!(reset.phase, TurnPhase::Clear);
        assert!(reset.reason.is_none());
        assert_eq!(
            decide_turn(Some(&reset), &work, cases, &busy("turn:0"), t(2_000)).unwrap(),
            TurnOutcome::SkipBusy
        );

        let after_busy = fail_wake(Some(&reset), &work, "timeout");
        assert_eq!(after_busy.record.phase, TurnPhase::WakeFailed);
        assert!(after_busy.notice.is_none());

        let stuck = fail_wake(Some(&after_busy.record), &work, "timeout");
        assert_eq!(stuck.record.phase, TurnPhase::Stuck);
        assert!(stuck.notice.is_some());
    }

    #[test]
    fn stuck_second_pass_same_episode_raises_no_second_notice() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let failed_once = fail_wake(None, &work, "boom");
        assert!(failed_once.notice.is_none());
        let stuck = fail_wake(Some(&failed_once.record), &work, "boom");
        assert!(stuck.notice.is_some());
        assert!(matches!(
            decide_turn(
                Some(&stuck.record),
                &work,
                cases.clone(),
                &idle("turn:0"),
                t(1_000)
            )
            .unwrap(),
            TurnOutcome::Wake {
                kind: WakeKind::Work,
                ..
            }
        ));
        assert!(matches!(
            decide_turn(Some(&stuck.record), &work, cases, &busy("turn:0"), t(1_500)).unwrap(),
            TurnOutcome::RecordOnly { record } if record.phase == TurnPhase::Clear
        ));
        let still_stuck = fail_wake(Some(&stuck.record), &work, "boom");
        assert_eq!(still_stuck.record.phase, TurnPhase::Stuck);
        assert!(still_stuck.notice.is_none());

        let changed = fail_wake(Some(&still_stuck.record), &work, "different failure");
        assert_eq!(changed.record.phase, TurnPhase::WakeFailed);
        assert!(changed.notice.is_none());
        assert!(changed.record.notified_episode.is_none());
        let changed_twice = fail_wake(Some(&changed.record), &work, "different failure");
        assert_eq!(changed_twice.record.phase, TurnPhase::Stuck);
        assert!(changed_twice.notice.is_some());
        assert_ne!(
            changed_twice.record.notified_episode,
            stuck.record.notified_episode
        );
    }

    #[test]
    fn ended_idle_without_acting_stays_stopped_on_idle_and_busy() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let woken = initial_turn_record(
            &work,
            cases.clone(),
            (String::from("thread-1"), String::from("turn:0")),
            work.digest().unwrap(),
            t(2_000),
        )
        .unwrap();
        let TurnOutcome::MarkStuck {
            record: idle_stuck, ..
        } = decide_turn(
            Some(&woken),
            &work,
            cases.clone(),
            &idle("turn:1"),
            t(3_000),
        )
        .unwrap()
        else {
            panic!("expected EndedIdleWithoutActing");
        };
        assert_eq!(
            decide_turn(
                Some(&idle_stuck),
                &work,
                cases.clone(),
                &idle("turn:1"),
                t(4_000)
            )
            .unwrap(),
            TurnOutcome::NoOp
        );
        assert_eq!(
            decide_turn(Some(&idle_stuck), &work, cases, &busy("turn:1"), t(5_000)).unwrap(),
            TurnOutcome::SkipBusy
        );
    }

    #[test]
    fn stuck_recovery_clears_state_and_new_episode_raises_one_new_notice() {
        let work = work_with_debt("d1");
        let cases = vec![String::from("c-000001")];
        let TurnOutcome::Wake { record: first, .. } =
            decide_turn(None, &work, cases.clone(), &idle("t0"), t(1_000)).unwrap()
        else {
            panic!("expected Wake");
        };
        let TurnOutcome::MarkStuck {
            record: stuck1,
            notice: n1,
        } = decide_turn(Some(&first), &work, cases.clone(), &idle("t1"), t(2_000)).unwrap()
        else {
            panic!("expected MarkStuck");
        };
        assert!(n1.is_some());
        let TurnOutcome::RecordOnly { record: cleared } = decide_turn(
            Some(&stuck1),
            &empty_work(),
            Vec::new(),
            &idle("t2"),
            t(3_000),
        )
        .unwrap() else {
            panic!("expected Clear");
        };
        assert_eq!(cleared.phase, TurnPhase::Clear);
        assert!(cleared.notified_episode.is_none());
        assert!(cleared.reason.is_none());

        let TurnOutcome::Wake {
            record: second_wake,
            ..
        } = decide_turn(Some(&cleared), &work, cases.clone(), &idle("t2"), t(4_000)).unwrap()
        else {
            panic!("expected new Wake after recovery");
        };
        let TurnOutcome::MarkStuck {
            record: stuck2,
            notice: n2,
        } = decide_turn(Some(&second_wake), &work, cases, &idle("t3"), t(5_000)).unwrap()
        else {
            panic!("expected new MarkStuck episode");
        };
        assert!(n2.is_some());
        assert_ne!(stuck1.notified_episode, stuck2.notified_episode);
    }

    #[test]
    fn stuck_busy_with_cleared_work_clears_stuck_phase() {
        let work = work_with_debt("d1");
        let WakeFailure {
            record: failed_once,
            ..
        } = record_turn_wake_failure(
            None,
            &work,
            vec![String::from("c-000001")],
            (String::from("thread-1"), String::from("t0")),
            "err",
        )
        .unwrap();
        let WakeFailure { record: stuck, .. } = record_turn_wake_failure(
            Some(&failed_once),
            &work,
            vec![String::from("c-000001")],
            (String::from("thread-1"), String::from("t0")),
            "err",
        )
        .unwrap();
        assert_eq!(stuck.phase, TurnPhase::Stuck);
        let TurnOutcome::RecordOnly { record } = decide_turn(
            Some(&stuck),
            &empty_work(),
            Vec::new(),
            &busy("t1"),
            t(1_000),
        )
        .unwrap() else {
            panic!("expected Clear while busy");
        };
        assert_eq!(record.phase, TurnPhase::Clear);
    }

    fn seat_status<'a>(role: &RoleName, seat: &'a str, turn: &'a TurnRecord) -> CaseSeatStatus<'a> {
        CaseSeatStatus {
            role: role.clone(),
            seat,
            runner_state: RunnerState::Working,
            turn: Some(turn),
            last_reply: None,
        }
    }

    #[test]
    fn running_status_uses_earliest_woken_start_and_falls_back_for_legacy_records() {
        let worker = RoleName::new("worker").unwrap();
        let act = actionable("worker");
        let legacy: TurnRecord = serde_json::from_str(
            r#"{"seat":"s-000001","thread":"t-1","digest":"d1","toldTurn":"turn:0","phase":"woken"}"#,
        )
        .unwrap();
        assert_eq!(legacy.started_at_ms, None);
        assert_eq!(
            classify_case_status(
                &act,
                |_| false,
                &[seat_status(&worker, "s-000001", &legacy)]
            )
            .since_ms(),
            TimestampMs::new(100)
        );
        let mut s1 = legacy.clone();
        s1.started_at_ms = Some(5_000);
        let mut s2 = legacy;
        s2.started_at_ms = Some(3_000);
        let seats = [
            seat_status(&worker, "s-000001", &s1),
            seat_status(&worker, "s-000002", &s2),
        ];
        assert_eq!(
            classify_case_status(&act, |_| false, &seats).since_ms(),
            TimestampMs::new(3_000)
        );
        assert_eq!(
            classify_case_status(
                &CaseProgress::Idle {
                    since_ms: TimestampMs::new(777)
                },
                |_| false,
                &[],
            ),
            CaseStatus::Idle {
                since_ms: TimestampMs::new(777)
            }
        );
    }

    #[test]
    fn resolve_stuck_role_prefers_configured_role_when_distinct() {
        assert_eq!(
            resolve_stuck_role(
                Some("lead"),
                "worker",
                &[String::from("user"), String::from("chief")]
            ),
            Some(String::from("lead"))
        );
    }

    #[test]
    fn resolve_stuck_role_falls_back_when_unset_or_equal_to_stuck_role() {
        assert_eq!(
            resolve_stuck_role(
                None,
                "worker",
                &[String::from("user"), String::from("lead")]
            ),
            Some(String::from("user"))
        );
        assert_eq!(
            resolve_stuck_role(
                Some("worker"),
                "worker",
                &[String::from("worker"), String::from("user")]
            ),
            Some(String::from("user"))
        );
        assert_eq!(
            resolve_stuck_role(Some("worker"), "worker", &[String::from("worker")]),
            None
        );
        assert_eq!(resolve_stuck_role(None, "worker", &[]), None);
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

    #[test]
    fn wake_failure_normalizes_volatile_timing_suffixes_and_runner_failed_renders() {
        let work = work_with_debt("d1");
        let first = fail_wake(
            None,
            &work,
            "RUNNER_ERROR: runner:wake: process timed out after 10000ms; ran: bb show 0.3s, bb turns 9.7s (running at deadline)",
        );
        assert_eq!(first.record.phase, TurnPhase::WakeFailed);
        assert!(first.notice.is_none());

        let second = fail_wake(
            Some(&first.record),
            &work,
            "RUNNER_ERROR: runner:wake: process timed out after 10000ms; ran: bb show 1.2s, bb turns 8.8s (running at deadline)",
        );
        assert_eq!(second.record.phase, TurnPhase::Stuck);
        assert!(second.notice.is_some());

        let notice = StuckNotice {
            episode: String::from("runner:s-000001:abcdef012345"),
            seat: String::from("s-000001"),
            role: String::from("worker"),
            cases: vec![String::from("c-000001")],
            reason: StuckReason::RunnerFailed {
                operation: String::from("poll"),
                detail: String::from("connection refused"),
            },
            last_reply: None,
            target: StuckTarget::Role {
                role: String::from("lead"),
            },
        };
        assert_eq!(
            notice.reason.summary(),
            "runner failed (poll): connection refused"
        );
        assert_eq!(
            stuck_notice_rendered(&notice),
            "telar stuck notice: case c-000001 (worker on s-000001) is stuck: runner failed (poll): connection refused."
        );
    }

    #[test]
    fn runner_backoff_doubles_and_caps_at_five_minutes() {
        assert_eq!(runner_backoff_ms(0, 5_000), 0);
        assert_eq!(runner_backoff_ms(1, 0), 0);
        assert_eq!(runner_backoff_ms(1, 5_000), 5_000);
        assert_eq!(runner_backoff_ms(2, 5_000), 10_000);
        assert_eq!(runner_backoff_ms(3, 5_000), 20_000);
        assert_eq!(runner_backoff_ms(4, 5_000), 40_000);
        assert_eq!(runner_backoff_ms(5, 5_000), 80_000);
        assert_eq!(runner_backoff_ms(6, 5_000), 160_000);
        assert_eq!(runner_backoff_ms(7, 5_000), MAX_RUNNER_BACKOFF_MS);
        assert_eq!(runner_backoff_ms(6, 10_000), MAX_RUNNER_BACKOFF_MS);
        assert_eq!(runner_backoff_ms(100, 60_000), MAX_RUNNER_BACKOFF_MS);
        assert_eq!(runner_backoff_ms(u32::MAX, 5_000), MAX_RUNNER_BACKOFF_MS);
        assert_eq!(runner_backoff_ms(1, u64::MAX), MAX_RUNNER_BACKOFF_MS);
    }

    #[test]
    fn normalize_runner_failure_strips_ran_suffix_durations_and_whitespace() {
        let a = normalize_runner_failure(
            RunnerOp::Poll,
            "RUNNER_ERROR: runner:poll: process_error: process timed out after 10000ms; ran: bb thread show 0.3s, bb thread turns 9.7s (running at deadline)",
        );
        let b = normalize_runner_failure(
            RunnerOp::Poll,
            "RUNNER_ERROR: runner:poll: process_error:   process timed out\n after 10042ms; ran: bb thread show 1.1s",
        );
        assert_eq!(a.code, "RUNNER_ERROR");
        assert_eq!(a.message, "process_error: process timed out after 10000ms");
        assert_eq!(a.fingerprint, b.fingerprint);

        let c = normalize_runner_failure(RunnerOp::Wake, "timeout 1");
        let d = normalize_runner_failure(RunnerOp::Wake, "timeout 2");
        assert_ne!(c.fingerprint, d.fingerprint);

        let refusal = normalize_runner_failure(
            RunnerOp::Wake,
            r#"{"code":"RUNNER_NOT_FOUND","message":"runner executable \"foo\" was not found","fix":"install it"}"#,
        );
        assert_eq!(refusal.code, "RUNNER_NOT_FOUND");
        assert_eq!(refusal.message, r#"runner executable "foo" was not found"#);

        let poll_refusal = normalize_runner_failure(
            RunnerOp::Poll,
            r#"{"code":"RUNNER_NOT_FOUND","message":"runner executable \"foo\" was not found","fix":"install it"}"#,
        );
        assert_ne!(refusal.fingerprint, poll_refusal.fingerprint);
    }

    #[test]
    fn persisted_empty_thread_wake_failed_stuck_record_retries_unlike_ended_idle() {
        let work = work_with_debt("d1");
        let digest = work.digest().unwrap();
        let cases = vec![String::from("c-000001")];
        let wake_stuck: TurnRecord = serde_json::from_str(&format!(
            r#"{{"seat":"s-000001","thread":"","digest":"{digest}","toldTurn":"turn:0","phase":"stuck","cases":["c-000001"],"reason":{{"kind":"wake-failed","error":"RUNNER_ERROR: HTTP 503"}},"notifiedEpisode":"legacy-ep"}}"#
        ))
        .unwrap();
        assert!(wake_stuck.is_wake_failure());
        assert!(matches!(
            decide_turn(
                Some(&wake_stuck),
                &work,
                cases.clone(),
                &idle("turn:0"),
                t(10_000)
            )
            .unwrap(),
            TurnOutcome::Wake {
                kind: WakeKind::Work,
                ..
            }
        ));

        let idle_stuck: TurnRecord = serde_json::from_str(&format!(
            r#"{{"seat":"s-000001","thread":"thread-1","digest":"{digest}","toldTurn":"turn:1","phase":"stuck","cases":["c-000001"],"reason":{{"kind":"ended-idle-without-acting"}},"notifiedEpisode":"ep-idle"}}"#
        ))
        .unwrap();
        assert!(!idle_stuck.is_wake_failure());
        assert_eq!(
            decide_turn(Some(&idle_stuck), &work, cases, &idle("turn:1"), t(10_000)).unwrap(),
            TurnOutcome::NoOp
        );
    }

    #[test]
    fn asked_turn_pauses_on_same_digest_and_wakes_when_work_changes() {
        let work = work_with_debt("d1");
        let digest = work.digest().unwrap();
        let cases = vec![String::from("c-000001")];
        let asked: TurnRecord = serde_json::from_str(&format!(
            r#"{{"seat":"s-000001","thread":"sess-1","digest":"{digest}","toldTurn":"turn:1","phase":"asked","cases":["c-000001"]}}"#
        ))
        .unwrap();
        assert_eq!(asked.phase, TurnPhase::Asked);
        assert_eq!(
            decide_turn(
                Some(&asked),
                &work,
                cases.clone(),
                &idle("turn:1"),
                t(10_000)
            )
            .unwrap(),
            TurnOutcome::NoOp
        );

        let changed = work_with_debt("d2");
        assert!(matches!(
            decide_turn(Some(&asked), &changed, cases, &idle("turn:1"), t(20_000)).unwrap(),
            TurnOutcome::Wake {
                kind: WakeKind::Work,
                record,
                ..
            } if record.phase == TurnPhase::Woken
        ));
    }
}
