#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use telar_core::protocol::{NonEmptyString, parse_exact_json};
    use telar_core::trail::Work;
    use telar_std::host::{
        BackoffClock, InitialWakeOutcome, NudgePhase, PassOutcome, RunnerReport, RunnerState,
        SeatAddress, SeatCli, SeatRunnerState, SeatWork, StuckBackoff, StuckSeatNotice, TellKind,
        ThreadSnapshot, ThreadStatus, ToldRecord, decide_initial_wake, decide_pass, nudge_prompt,
        parse_runner_report, record_wake_failure, stuck_notice_prompt,
    };

    fn idle(turn: &str) -> ThreadSnapshot {
        ThreadSnapshot {
            id: String::from("thread-1"),
            title: String::from("telar acme s-000001 · lead"),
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
            debts: vec![parse_exact_json(&format!(r#"{{"case":"c-1","shape":"{tag}"}}"#)).unwrap()],
            unread: Vec::new(),
            standing_only: false,
            standing_debts: Vec::new(),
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

    fn clock_at(now_ms: i64) -> BackoffClock<'static> {
        BackoffClock {
            origin: "origin-1",
            now_ms,
        }
    }

    fn pass_at(
        prev: Option<&ToldRecord>,
        work: &SeatWork,
        thread: &ThreadSnapshot,
        now_ms: i64,
    ) -> PassOutcome {
        decide_pass(
            prev,
            work,
            thread,
            clock_at(now_ms),
            &StuckBackoff::default(),
        )
        .unwrap()
    }

    fn fail_at(
        prev: Option<&ToldRecord>,
        work: &SeatWork,
        loc: (String, String),
        (kind, err): (TellKind, &str),
        now_ms: i64,
    ) -> ToldRecord {
        record_wake_failure(
            prev,
            work,
            loc,
            (kind, err),
            (clock_at(now_ms), &StuckBackoff::default()),
        )
        .unwrap()
    }

    fn drive_to_stuck(work: &SeatWork) -> ToldRecord {
        let PassOutcome::Tell { record: first, .. } = pass_at(None, work, &idle("0"), 1_000) else {
            panic!("expected initial wake");
        };
        let PassOutcome::Tell { record: second, .. } =
            pass_at(Some(&first), work, &idle("1"), 2_000)
        else {
            panic!("expected rewake");
        };
        let PassOutcome::MarkStuck { record } = pass_at(Some(&second), work, &idle("2"), 3_000)
        else {
            panic!("expected stuck");
        };
        record
    }

    fn complete_stuck_rewake(
        prev: &ToldRecord,
        work: &SeatWork,
        (turn, next_turn): (&str, &str),
        (fire_ms, finish_ms): (i64, i64),
        expected_rewakes: u32,
    ) -> ToldRecord {
        let PassOutcome::Tell {
            kind: TellKind::StuckRewake,
            record: in_flight,
            ..
        } = pass_at(Some(prev), work, &idle(turn), fire_ms)
        else {
            panic!("expected stuck rewake at {fire_ms}");
        };
        assert_eq!(in_flight.phase, NudgePhase::Stuck);
        assert_eq!(in_flight.stuck_rewakes, expected_rewakes);
        assert!(in_flight.stuck_in_flight);
        assert_eq!(in_flight.next_wake_at_ms, None);
        assert_eq!(
            pass_at(
                Some(&in_flight),
                work,
                &busy(turn),
                fire_ms.saturating_add(1)
            ),
            PassOutcome::SkipBusy
        );
        assert_eq!(
            pass_at(
                Some(&in_flight),
                work,
                &idle(turn),
                fire_ms.saturating_add(2)
            ),
            PassOutcome::NoOp
        );
        let PassOutcome::RecordOnly { record } =
            pass_at(Some(&in_flight), work, &idle(next_turn), finish_ms)
        else {
            panic!("expected RecordOnly after stuck rewake turn finished");
        };
        assert!(!record.stuck_in_flight);
        record
    }

    #[test]
    fn stuck_backoff_grows_10_20_40_capped_and_gates_on_busy_and_in_flight() {
        let work = work_with_debt("go");
        let mut record = drive_to_stuck(&work);
        assert_eq!(record.phase, NudgePhase::Stuck);
        assert_eq!(record.stuck_rewakes, 0);
        assert_eq!(record.next_wake_at_ms, Some(603_000));
        assert!(!record.stuck_in_flight && !record.notified);
        record.notified = true;
        assert_eq!(
            pass_at(Some(&record), &work, &idle("2"), 602_999),
            PassOutcome::NoOp
        );
        assert_eq!(
            pass_at(Some(&record), &work, &busy("2"), 603_000),
            PassOutcome::SkipBusy
        );

        let wait2 = complete_stuck_rewake(&record, &work, ("2", "3"), (603_000, 650_000), 1);
        assert!(wait2.notified);
        assert_eq!(wait2.next_wake_at_ms, Some(650_000 + 1_200_000));
        assert_eq!(
            pass_at(Some(&wait2), &work, &idle("3"), 1_849_999),
            PassOutcome::NoOp
        );

        let wait3 = complete_stuck_rewake(&wait2, &work, ("3", "4"), (1_850_000, 1_900_000), 2);
        assert_eq!(wait3.next_wake_at_ms, Some(1_900_000 + 2_400_000));

        let wait4 = complete_stuck_rewake(&wait3, &work, ("4", "5"), (4_300_000, 4_400_000), 3);
        assert_eq!(wait4.next_wake_at_ms, Some(4_400_000 + 2_400_000));
    }

    #[test]
    fn stuck_backoff_wake_failure_and_retry_recovery() {
        let work = work_with_debt("go");
        let loc = || (String::from("thread-1"), String::from("0"));
        let f1 = fail_at(None, &work, loc(), (TellKind::Rewake, "down"), 100);
        let f2 = fail_at(Some(&f1), &work, loc(), (TellKind::Rewake, "down"), 200);
        let mut stuck = fail_at(Some(&f2), &work, loc(), (TellKind::Rewake, "down"), 300);
        stuck.notified = true;
        assert_eq!(stuck.next_wake_at_ms, Some(600_300));
        assert_eq!(stuck.retry_kind, Some(TellKind::Rewake));

        let failed_retry = fail_at(
            Some(&stuck),
            &work,
            loc(),
            (TellKind::Rewake, "still"),
            600_300,
        );
        assert_eq!(failed_retry.phase, NudgePhase::Stuck);
        assert_eq!(failed_retry.stuck_rewakes, 1);
        assert_eq!(failed_retry.next_wake_at_ms, Some(600_300 + 1_200_000));
        assert!(failed_retry.notified);
        assert_eq!(failed_retry.error.as_deref(), Some("still"));

        let PassOutcome::Tell {
            kind: TellKind::Rewake,
            record: recovered,
            ..
        } = pass_at(Some(&failed_retry), &work, &idle("0"), 1_800_300)
        else {
            panic!("expected wake-failure retry Tell");
        };
        assert_eq!(recovered.phase, NudgePhase::Rewoken);
        assert_eq!(recovered.error, None);
        assert_eq!(recovered.stuck_rewakes, 0);
        assert_eq!(recovered.next_wake_at_ms, None);
        assert!(!recovered.notified);
    }

    #[test]
    fn legacy_stuck_told_record_schedules_first_backoff_on_first_idle_pass() {
        let work = work_with_debt("go");
        let raw = serde_json::json!({
            "seat": "s-000001",
            "thread": "thread-1",
            "digest": work.digest().unwrap(),
            "toldTurn": "2",
            "phase": "stuck"
        })
        .to_string();
        let legacy: ToldRecord = serde_json::from_str(&raw).unwrap();
        assert_eq!(legacy.next_wake_at_ms, None);
        assert!(!legacy.stuck_in_flight && !legacy.notified);

        let PassOutcome::RecordOnly { record: scheduled } =
            pass_at(Some(&legacy), &work, &idle("2"), 50_000)
        else {
            panic!("expected RecordOnly scheduling legacy stuck backoff");
        };
        assert_eq!(scheduled.phase, NudgePhase::Stuck);
        assert_eq!(scheduled.next_wake_at_ms, Some(650_000));
        assert!(!scheduled.notified);

        let PassOutcome::Tell {
            kind: TellKind::StuckRewake,
            ..
        } = pass_at(Some(&scheduled), &work, &idle("2"), 650_000)
        else {
            panic!("expected TellKind::StuckRewake once legacy deadline arrives");
        };
    }

    #[test]
    fn busy_changed_digest_clears_stuck_on_next_pass() {
        let work_a = work_with_debt("a");
        let work_b = work_with_debt("b");
        let PassOutcome::Tell { record: first, .. } = pass_at(None, &work_a, &idle("0"), 1_000)
        else {
            panic!("expected wake");
        };
        let PassOutcome::Tell { record: second, .. } =
            pass_at(Some(&first), &work_a, &idle("1"), 2_000)
        else {
            panic!("expected rewake");
        };
        let PassOutcome::MarkStuck { record: mut stuck } =
            pass_at(Some(&second), &work_a, &idle("2"), 3_000)
        else {
            panic!("expected stuck");
        };
        stuck.notified = true;
        stuck.stuck_rewakes = 1;
        stuck.notify_failures = 2;

        let PassOutcome::RecordOnly { record: cleared } =
            pass_at(Some(&stuck), &work_b, &busy("2"), 4_000)
        else {
            panic!("expected busy pass with changed digest to clear Stuck");
        };
        assert_eq!(cleared.phase, NudgePhase::Clear);
        assert_eq!(cleared.next_wake_at_ms, None);
        assert_eq!(cleared.stuck_rewakes, 0);
        assert!(!cleared.stuck_in_flight);
        assert!(!cleared.notified);
        assert_eq!(cleared.notify_failures, 0);
        assert_eq!(cleared.error, None);

        assert_eq!(
            pass_at(Some(&cleared), &work_b, &busy("2"), 5_000),
            PassOutcome::SkipBusy
        );

        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: woken,
            ..
        } = pass_at(Some(&cleared), &work_b, &idle("3"), 6_000)
        else {
            panic!("expected TellKind::Work once busy seat finishes with new work");
        };
        assert_eq!(woken.phase, NudgePhase::WokenOnce);
        assert_eq!(woken.digest, work_b.digest().unwrap());
    }

    #[test]
    fn stuck_backoff_rejects_empty_non_positive_and_descending_schedules() {
        assert!(StuckBackoff::new(vec![]).is_none());
        assert!(StuckBackoff::new(vec![0]).is_none());
        assert!(StuckBackoff::new(vec![-5]).is_none());
        assert!(StuckBackoff::new(vec![600_000, 1_000]).is_none());
        assert!(StuckBackoff::new(vec![100, 200, 150]).is_none());
        assert!(StuckBackoff::new(vec![600_000]).is_some());
        assert!(StuckBackoff::new(vec![600_000, 600_000]).is_some());
        assert!(StuckBackoff::new(vec![600_000, 1_200_000, 2_400_000]).is_some());
    }

    #[test]
    fn cross_origin_stuck_record_rearms_instead_of_firing() {
        let work = work_with_debt("go");
        let backoff = StuckBackoff::default();
        let PassOutcome::Tell { record: first, .. } = pass_at(None, &work, &idle("0"), 0) else {
            panic!("expected wake");
        };
        let PassOutcome::Tell { record: second, .. } = pass_at(Some(&first), &work, &idle("1"), 10)
        else {
            panic!("expected rewake");
        };
        let PassOutcome::MarkStuck { record: stuck } =
            pass_at(Some(&second), &work, &idle("2"), 20)
        else {
            panic!("expected stuck");
        };
        assert_eq!(stuck.wake_clock_origin.as_deref(), Some("origin-1"));
        assert_eq!(stuck.next_wake_at_ms, Some(600_020));

        let other_clock = BackoffClock {
            origin: "origin-2",
            now_ms: 9_999_999,
        };
        let PassOutcome::RecordOnly { record: rearmed } =
            decide_pass(Some(&stuck), &work, &idle("2"), other_clock, &backoff).unwrap()
        else {
            panic!("expected RecordOnly re-arm on different clock origin");
        };
        assert_eq!(rearmed.wake_clock_origin.as_deref(), Some("origin-2"));
        assert_eq!(rearmed.next_wake_at_ms, Some(9_999_999 + 600_000));
        assert_eq!(rearmed.stuck_rewakes, 0);

        let InitialWakeOutcome::RecordOnly {
            record: initial_rearmed,
        } = decide_initial_wake(Some(&stuck), &work, other_clock, &backoff).unwrap()
        else {
            panic!("expected initial RecordOnly re-arm on different clock origin");
        };
        assert_eq!(
            initial_rearmed.wake_clock_origin.as_deref(),
            Some("origin-2")
        );
        assert_eq!(initial_rearmed.next_wake_at_ms, Some(9_999_999 + 600_000));
    }

    #[test]
    fn initial_wake_backoff_schedules_legacy_and_retries_when_due() {
        let work = work_with_debt("go");
        let backoff = StuckBackoff::new(vec![1_000, 2_000]).unwrap();
        let fail = |prev: Option<&ToldRecord>, ms: i64| {
            let loc = (String::new(), String::from("turn:0"));
            record_wake_failure(
                prev,
                &work,
                loc,
                (TellKind::Work, "e"),
                (clock_at(ms), &backoff),
            )
            .unwrap()
        };
        let f1 = fail(None, 10);
        let f2 = fail(Some(&f1), 20);
        let stuck = fail(Some(&f2), 30);
        assert_eq!(stuck.next_wake_at_ms, Some(1_030));
        assert_eq!(
            decide_initial_wake(Some(&stuck), &work, clock_at(1_029), &backoff).unwrap(),
            InitialWakeOutcome::NoOp
        );
        assert!(matches!(
            decide_initial_wake(Some(&stuck), &work, clock_at(1_030), &backoff).unwrap(),
            InitialWakeOutcome::Wake {
                kind: TellKind::Work,
                ..
            }
        ));

        let legacy = ToldRecord {
            next_wake_at_ms: None,
            wake_clock_origin: None,
            ..stuck
        };
        let InitialWakeOutcome::RecordOnly { record: scheduled } =
            decide_initial_wake(Some(&legacy), &work, clock_at(500), &backoff).unwrap()
        else {
            panic!("expected RecordOnly scheduling legacy initial stuck backoff");
        };
        assert_eq!(scheduled.next_wake_at_ms, Some(1_500));
        assert_eq!(scheduled.wake_clock_origin.as_deref(), Some("origin-1"));
        assert_eq!(
            decide_initial_wake(Some(&scheduled), &empty_work(), clock_at(500), &backoff).unwrap(),
            InitialWakeOutcome::Clear
        );
    }

    #[test]
    fn stuck_rewake_prompt_renders_stuck_heading() {
        let addr = SeatAddress {
            installation: String::from("acme"),
            seat: String::from("s-000001"),
        };
        let rewake = nudge_prompt(
            SeatCli {
                addr: &addr,
                telar_bin: "/opt/telar/bin/telar",
            },
            TellKind::StuckRewake,
            "abcdef0123456789",
            &[String::from("- worker owes `done` on case c-000001")],
            &[],
        );
        assert!(rewake.starts_with("telar abcdef012345: you are marked stuck"));
    }

    #[test]
    fn stuck_notice_prompt_renders_context_reply_and_backoff() {
        let sup_addr = SeatAddress {
            installation: String::from("acme"),
            seat: String::from("s-000099"),
        };
        let notice = stuck_notice_prompt(
            SeatCli {
                addr: &sup_addr,
                telar_bin: "/opt/telar/bin/telar",
            },
            &[
                StuckSeatNotice {
                    seat: String::from("s-000001"),
                    role: String::from("worker"),
                    thread: Some(String::from("thread-1")),
                    error: None,
                    debt_lines: vec![String::from("- worker owes `done` on case c-000001")],
                    unread_lines: vec![String::from("- unread note f-000002 on case c-000001")],
                    last_reply: Some(String::from("Waiting on background build.")),
                    next_backoff_ms: Some(600_000),
                },
                StuckSeatNotice {
                    seat: String::from("s-000002"),
                    role: String::from("worker"),
                    thread: None,
                    error: Some(String::from("RUNNER_ERROR: offline")),
                    debt_lines: vec![String::from("- worker owes `done` on case c-000002")],
                    unread_lines: Vec::new(),
                    last_reply: None,
                    next_backoff_ms: Some(5_000),
                },
            ],
        );
        assert!(notice.contains("seat s-000001 (role worker, thread thread-1)"));
        assert!(notice.contains("next re-wake: in 10m"));
        assert!(notice.contains("last reply: Waiting on background build."));
        assert!(notice.contains("seat s-000002 (role worker, thread -)"));
        assert!(notice.contains("wake failed (RUNNER_ERROR: offline)"));
        assert!(notice.contains("next re-wake: in 5s"));
    }

    #[test]
    fn runner_last_reply_trims_caps_persists_across_polls_and_clears_on_lost() {
        let blank =
            parse_runner_report(r#"{"ref":"t-1","state":"idle","lastReply":"   \n\t "}"#).unwrap();
        assert_eq!(blank.last_reply, None);

        let long_text = "a".repeat(2_500);
        let raw = serde_json::json!({
            "ref": "t-1",
            "state": "idle",
            "lastReply": format!("  {long_text}  ")
        })
        .to_string();
        let reply = parse_runner_report(&raw).unwrap().last_reply.unwrap();
        assert_eq!(reply.chars().count(), 2_000);
        assert!(reply.ends_with('…'));

        let mut state = SeatRunnerState::default();
        let text = |v: &str| NonEmptyString::new(v).unwrap();
        let w = Work {
            id: text("w-1"),
            started_at: text("2026-11-30T10:00:00Z"),
            ended_at: text("2026-11-30T10:00:05Z"),
            evidence: None,
        };
        assert!(!state.apply_poll(&RunnerReport {
            runner_ref: String::from("thread-1"),
            state: RunnerState::Idle,
            holder: BTreeMap::new(),
            identity: None,
            work: vec![w.clone()],
            answers: Vec::new(),
            last_reply: Some(String::from("Waiting on build.")),
        }));
        assert!(!state.apply_poll(&RunnerReport {
            runner_ref: String::from("thread-1"),
            state: RunnerState::Idle,
            holder: BTreeMap::new(),
            identity: None,
            work: vec![w],
            answers: Vec::new(),
            last_reply: None,
        }));
        assert_eq!(state.last_reply.as_deref(), Some("Waiting on build."));
        state.mark_lost("thread-1");
        assert_eq!(state.last_reply, None);
    }
}
