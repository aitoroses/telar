#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use telar_core::case::CaseProgress;
    use telar_core::protocol::{ExactJson, RoleName, parse_exact_json};
    use telar_core::world::TimestampMs;
    use telar_std::host::{
        CaseSeatStatus, CaseStatus, IDLE_RETRY_DELAY_MS, IDLE_RETRY_LINE, IdleRetry, RunnerState,
        SeatWork, StuckReason, ThreadSnapshot, ThreadStatus, TurnOutcome, TurnPhase, TurnRecord,
        WakeKind, classify_case_status, decide_turn, fresh_session_kind, idle_retry, relaunch_wake,
    };

    fn exact(raw: &str) -> ExactJson {
        parse_exact_json(raw).unwrap()
    }

    fn work(debts: &[&str], standing: &[&str], unread: &[&str]) -> SeatWork {
        let all: Vec<_> = debts.iter().chain(standing).map(|d| exact(d)).collect();
        SeatWork {
            seat: String::from("s-000001"),
            standing_only: debts.is_empty() && unread.is_empty() && !standing.is_empty(),
            debts: all,
            unread: unread.iter().map(|u| exact(u)).collect(),
            standing_debts: standing.iter().map(|d| exact(d)).collect(),
        }
    }

    fn owing() -> SeatWork {
        work(&[r#"{"case":"c-000001","tag":"build"}"#], &[], &[])
    }

    fn decided(prev: Option<&TurnRecord>, work: &SeatWork, turn: u64, now: i64) -> TurnOutcome {
        let thread = ThreadSnapshot {
            id: String::from("sess-1"),
            title: String::from("telar acme s-000001 · builder"),
            status: ThreadStatus::Idle,
            turn_marker: format!("turn:{turn}"),
        };
        let cases = vec![String::from("c-000001")];
        decide_turn(prev, work, cases, &thread, TimestampMs::new(now)).unwrap()
    }

    fn pass(prev: Option<&TurnRecord>, work: &SeatWork, turn: u64, now: i64) -> TurnOutcome {
        let outcome = decided(prev, work, turn, now);
        idle_retry(outcome, prev, work, TimestampMs::new(now))
    }

    fn woken(work: &SeatWork) -> TurnRecord {
        let TurnOutcome::Wake { record, .. } = pass(None, work, 0, 1_000) else {
            panic!("expected the first wake");
        };
        record
    }

    fn pending(work: &SeatWork) -> TurnRecord {
        let TurnOutcome::RecordOnly { record } = pass(Some(&woken(work)), work, 1, 2_000) else {
            panic!("expected a pending retry");
        };
        record
    }

    #[test]
    fn an_idle_turn_that_owes_a_debt_waits_the_backoff_then_retries_once_then_notifies() {
        let work = owing();
        let stuck = pending(&work);
        assert_eq!(stuck.phase, TurnPhase::Stuck);
        assert_eq!(stuck.reason, Some(StuckReason::EndedIdleWithoutActing));
        assert_eq!(stuck.notified_episode, None);
        let at_ms = 2_000 + IDLE_RETRY_DELAY_MS;
        assert_eq!(stuck.idle_retry, Some(IdleRetry::Pending { at_ms }));
        assert_eq!(pass(Some(&stuck), &work, 1, at_ms - 1), TurnOutcome::NoOp);
        let TurnOutcome::Wake {
            kind,
            digest,
            record: sent,
        } = pass(Some(&stuck), &work, 1, at_ms)
        else {
            panic!("expected the retry wake");
        };
        assert_eq!(kind, WakeKind::IdleRetry);
        assert_eq!(digest, work.digest().unwrap());
        assert_eq!(sent.phase, TurnPhase::Woken);
        assert_eq!(sent.idle_retry, Some(IdleRetry::Sent));
        assert_eq!(sent.started_at_ms, Some(at_ms));
        let TurnOutcome::MarkStuck { record, notice } = pass(Some(&sent), &work, 2, at_ms + 1)
        else {
            panic!("expected the stuck notice after the retry");
        };
        let notice = notice.unwrap();
        assert_eq!(notice.reason(), &StuckReason::EndedIdleWithoutActing);
        assert_eq!(notice.cases(), ["c-000001"]);
        assert_eq!(record.phase, TurnPhase::Stuck);
        for later in [at_ms + 2, 10 * at_ms] {
            assert_eq!(pass(Some(&record), &work, 2, later), TurnOutcome::NoOp);
        }
    }

    #[test]
    fn a_pending_retry_shows_as_stuck_with_its_retry_time() {
        let stuck = pending(&owing());
        let builder = RoleName::new("builder").unwrap();
        let progress = CaseProgress::Actionable {
            roles: BTreeSet::from([builder.clone()]),
            debts: Vec::new(),
            unread_messages: Vec::new(),
            since_ms: TimestampMs::new(100),
        };
        let seat = CaseSeatStatus {
            role: builder,
            seat: "s-000001",
            runner_state: RunnerState::Idle,
            turn: Some(&stuck),
            last_reply: None,
        };
        let CaseStatus::Stuck {
            reason,
            retry_at_ms,
            ..
        } = classify_case_status(&progress, |_| false, &[seat])
        else {
            panic!("expected Stuck");
        };
        assert_eq!(
            reason.status_text(retry_at_ms),
            "ended idle without acting; host retries at 1970-01-01T00:05:02.000Z"
        );
        assert_eq!(reason.status_text(None), "ended idle without acting");
    }

    #[test]
    fn a_seat_with_no_non_standing_debt_keeps_the_idle_decision() {
        let unread = r#"{"message":"m-1"}"#;
        let standing = r#"{"case":"c-000001","tag":"stand"}"#;
        for seat_work in [
            work(&[], &[standing], &[]),
            work(&[], &[], &[unread]),
            work(&[], &[standing], &[unread]),
        ] {
            let first = woken(&seat_work);
            let decided = decided(Some(&first), &seat_work, 1, 2_000);
            assert_eq!(pass(Some(&first), &seat_work, 1, 2_000), decided);
            if let TurnOutcome::MarkStuck { record, .. } = &decided {
                let late = 2_000 + 2 * IDLE_RETRY_DELAY_MS;
                assert_eq!(pass(Some(record), &seat_work, 1, late), TurnOutcome::NoOp);
            }
        }
    }

    #[test]
    fn a_work_change_clears_a_pending_or_spent_retry() {
        let owed = owing();
        let stuck = pending(&owed);
        let at_ms = 2_000 + IDLE_RETRY_DELAY_MS;
        let TurnOutcome::Wake { record: sent, .. } = pass(Some(&stuck), &owed, 1, at_ms) else {
            panic!("expected the retry wake");
        };
        let changed = work(&[r#"{"case":"c-000001","tag":"rebuild"}"#], &[], &[]);
        for prior in [&stuck, &sent] {
            let TurnOutcome::Wake { kind, record, .. } = pass(Some(prior), &changed, 2, 3_000)
            else {
                panic!("expected a normal wake");
            };
            assert_eq!(kind, WakeKind::Work);
            assert_eq!(record.idle_retry, None);
            let TurnOutcome::RecordOnly { record } = pass(Some(&record), &changed, 3, 4_000) else {
                panic!("expected a fresh pending retry");
            };
            let fresh = Some(IdleRetry::Pending {
                at_ms: 4_000 + IDLE_RETRY_DELAY_MS,
            });
            assert_eq!(record.idle_retry, fresh);
        }
    }

    #[test]
    fn an_interrupted_retry_relaunches_as_the_same_retry() {
        let work = owing();
        let stuck = pending(&work);
        let TurnOutcome::Wake { record: sent, .. } =
            pass(Some(&stuck), &work, 1, 2_000 + IDLE_RETRY_DELAY_MS)
        else {
            panic!("expected the retry wake");
        };
        assert_eq!(
            relaunch_wake(Some(&sent), &work),
            (WakeKind::IdleRetry, Some(sent.clone()))
        );
        let unproven = TurnRecord {
            phase: TurnPhase::Stuck,
            reason: Some(StuckReason::TurnExitUnproven { pgid: None }),
            idle_retry: None,
            prior: Some(Box::new(sent.clone())),
            ..sent.clone()
        };
        assert_eq!(
            relaunch_wake(Some(&unproven), &work),
            (WakeKind::IdleRetry, Some(sent))
        );
        let first = woken(&work);
        assert_eq!(relaunch_wake(Some(&first), &work), (WakeKind::Work, None));
        assert_eq!(relaunch_wake(None, &work), (WakeKind::Work, None));
    }

    #[test]
    fn a_fresh_session_keeps_the_retry_kind_and_otherwise_starts_from_the_work() {
        let standing = work(&[], &[r#"{"case":"c-000001","tag":"stand"}"#], &[]);
        let kinds = [WakeKind::Work, WakeKind::Standby, WakeKind::IdleRetry];
        let fresh = kinds.map(|k| fresh_session_kind(k, &standing));
        let want = [WakeKind::Standby, WakeKind::Standby, WakeKind::IdleRetry];
        assert_eq!(fresh, want);
        assert_eq!(
            fresh_session_kind(WakeKind::Standby, &owing()),
            WakeKind::Work
        );
        assert!(IDLE_RETRY_LINE.contains("telar answer") && IDLE_RETRY_LINE.contains("telar wait"));
    }
}
