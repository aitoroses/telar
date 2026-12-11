use super::host_runner::{ActiveSeatInfo, can_skip_idle_poll};
use telar_core::protocol::ExactJson;
use telar_core::seat::SeatKey;
use telar_core::world::TimestampMs;
use telar_std::host::{RunnerState, SeatRunnerState, SeatWork, StuckReason, TurnPhase, TurnRecord};

fn seat_info(debts: Vec<ExactJson>) -> ActiveSeatInfo {
    ActiveSeatInfo {
        id: String::from("s-000001"),
        role: String::from("worker"),
        binding: SeatKey::All,
        work: SeatWork {
            seat: String::from("s-000001"),
            debts,
            unread: Vec::new(),
            standing_only: false,
            standing_debts: Vec::new(),
        },
        cases: Vec::new(),
        debt_lines: Vec::new(),
        unread_lines: Vec::new(),
        wake_debts: Vec::new(),
    }
}

fn turn_record(seat: &ActiveSeatInfo, phase: TurnPhase, reason: Option<StuckReason>) -> TurnRecord {
    TurnRecord {
        seat: seat.id.clone(),
        thread: String::from("thread-1"),
        digest: seat.work.digest().unwrap(),
        told_turn: String::from("turn:1:w-1"),
        phase,
        cases: Vec::new(),
        debt_digests: seat.work.debt_digests().unwrap(),
        standing_only: false,
        standing_digests: Vec::new(),
        reason,
        notified_episode: None,
        started_at_ms: None,
    }
}

#[test]
fn can_skip_idle_poll_matches_turn_and_runner_state_contract() {
    let empty = seat_info(Vec::new());
    let busy = seat_info(vec![ExactJson::String(String::from("debt-1"))]);
    let ctx = ("thread-1", "acme", TimestampMs::new(10_000));
    let idle = SeatRunnerState {
        last_state: RunnerState::Idle,
        completed_turns: 1,
        ..SeatRunnerState::default()
    };
    let clear = turn_record(&empty, TurnPhase::Clear, None);
    let woken = turn_record(&empty, TurnPhase::Woken, None);
    let wake_fail = Some(StuckReason::WakeFailed(String::from("boom")));
    let wake_failed = turn_record(&busy, TurnPhase::WakeFailed, wake_fail.clone());
    let stuck_wf = turn_record(&busy, TurnPhase::Stuck, wake_fail);
    let stuck_idle = turn_record(
        &busy,
        TurnPhase::Stuck,
        Some(StuckReason::EndedIdleWithoutActing),
    );
    assert!(can_skip_idle_poll(&idle, Some(&clear), &empty, ctx).unwrap());
    for (turn, seat) in [
        (None, &empty),
        (Some(&clear), &busy),
        (Some(&woken), &empty),
        (Some(&wake_failed), &busy),
        (Some(&stuck_wf), &busy),
        (Some(&stuck_idle), &busy),
        (Some(&stuck_idle), &empty),
    ] {
        assert!(!can_skip_idle_poll(&idle, turn, seat, ctx).unwrap());
    }
    for state in [RunnerState::Working, RunnerState::Ended] {
        let runner = SeatRunnerState {
            last_state: state,
            ..idle.clone()
        };
        assert!(!can_skip_idle_poll(&runner, Some(&clear), &empty, ctx).unwrap());
    }
}
