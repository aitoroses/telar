#[cfg(test)]
pub(in crate::cli::lib) mod deferred_exit_tests {
    use crate::cli::lib::crash_seam_test::crash_seam::{GateAt, GroupGoneGate, set_gate_for};
    use crate::cli::lib::home::InstallationHome;
    use crate::cli::lib::host::{HostSession, ensure_trail_initialized, load_host_state};
    use crate::cli::lib::recovery_r2_test::recovery_r2::fixture::{
        SEAT, T0, Team, close, ended, pass, passes, read_json, recorded, seat_prompts, staged_text,
        state_file, team,
    };
    use crate::cli::lib::recovery_r2_test::recovery_r2::seam::{go_on, stop_at};
    use crate::cli::lib::seat_state::guard_seat;
    use crate::cli::lib::turn_completion::{Staged, load};
    use serde_json::json;
    use std::fs;
    use std::sync::mpsc::{self, Sender};
    use std::thread::{self, JoinHandle};
    use telar_core::trail::WorkOutcome;
    use telar_core::world::{AllowedCommand, GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::process::{GrantedStdioProcess, ProcessPower, StdioRequest};
    use telar_std::host::{RunnerState, StuckReason, TurnPhase};

    pub(in crate::cli::lib) struct SeatLockHold {
        release: Option<Sender<()>>,
        handle: Option<JoinHandle<()>>,
    }

    impl SeatLockHold {
        pub(in crate::cli::lib) fn acquire(home: &InstallationHome, seat: &str) -> Self {
            let (locked_tx, locked_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let home = home.clone();
            let seat = seat.to_owned();
            let handle = thread::spawn(move || {
                let _guard = guard_seat(&home, &seat).unwrap();
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap_or_default();
            });
            locked_rx.recv().unwrap();
            Self {
                release: Some(release_tx),
                handle: Some(handle),
            }
        }

        pub(in crate::cli::lib) fn release(mut self) {
            drop(self.release.take());
            if let Some(handle) = self.handle.take() {
                handle.join().unwrap();
            }
        }
    }

    impl Drop for SeatLockHold {
        fn drop(&mut self) {
            drop(self.release.take());
            if let Some(handle) = self.handle.take() {
                drop(handle.join());
            }
        }
    }

    pub(in crate::cli::lib) struct SeamReset;

    impl Drop for SeamReset {
        fn drop(&mut self) {
            go_on();
        }
    }

    pub(in crate::cli::lib) fn async_session(t: &Team) -> HostSession {
        let loaded = load_host_state(&t.dir).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &t.home).unwrap();
        HostSession::from_loaded(t.dir.clone(), loaded, t.home.clone(), None)
    }

    fn start_deferred_turn(tag: &str) -> (Team, HostSession, SeatLockHold, u32) {
        let t = team(
            tag,
            (&[ended("end_turn", 2000), ended("end_turn", 500)], None),
            ("turn", 1),
        );
        let exe = t.dir.join("fake-acp").display().to_string();
        let (reached_tx, reached_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        set_gate_for(
            exe,
            GroupGoneGate {
                at: GateAt::GroupGone,
                reached: reached_tx,
                release: release_rx,
            },
        );
        let mut session = async_session(&t);
        let worker_done = session.watch_worker_finish();
        let mut err = Vec::new();
        pass(&t, (&mut session, T0), &mut err);
        reached_rx.recv().unwrap();
        let pgid = t.home.read_seat_state(SEAT).unwrap().active_pgid.unwrap();
        let lock = SeatLockHold::acquire(&t.home, SEAT);
        release_tx.send(()).unwrap();
        worker_done.recv().unwrap();
        assert!(session.wait_for_finished_turn());
        (t, session, lock, pgid)
    }

    fn spawn_live_group() -> GrantedStdioProcess {
        let args = vec![
            String::from("-c"),
            String::from("import sys; sys.stdin.read()"),
        ];
        let allowed = AllowedCommand::new("python3", args.clone()).unwrap();
        let kind = PowerKind::Process {
            allowed_execs: vec![allowed],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        power
            .spawn_stdio_with(&StdioRequest {
                executable: String::from("python3"),
                args,
                env: Vec::new(),
                cwd: None,
            })
            .unwrap()
    }

    fn assert_single_done_turn_with_2000_tokens(t: &Team) {
        assert_eq!(seat_prompts(t, SEAT), 1);
        assert!(staged_text(t, SEAT).is_none());
        let state = t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(state.last_state, RunnerState::Idle);
        assert_eq!(state.active_pgid, None);
        assert_eq!(state.completed_turns, 1);
        assert!(state.completion_conflict.is_none());
        let rec = recorded(t);
        assert_eq!(rec.notices, 0);
        assert_eq!(rec.charges.len(), 1);
        let work = &rec.charges[0];
        assert_eq!(work.id.as_str(), "sess-a-s-000001:turn-1");
        assert_eq!(work.outcome, Some(WorkOutcome::Done));
        let ev = work.evidence.as_ref().unwrap().to_exact_json().to_value();
        assert_eq!(ev["readings"]["tokens.input"], json!(2000));
    }

    #[test]
    fn renewed_contention_and_restart_at_ready_settle_once() {
        let (t, mut session, lock, pgid) = start_deferred_turn("deferred-renewed");
        let mut err = Vec::new();
        pass(&t, (&mut session, T0 + 1_000), &mut err);
        assert!(matches!(
            load(&t.home, SEAT).unwrap(),
            Some(Staged::Ready(_))
        ));
        let mid = t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(mid.active_pgid, Some(pgid));
        assert_eq!(mid.last_state, RunnerState::Working);
        assert_eq!(recorded(&t).charges.len(), 0);
        assert_eq!(recorded(&t).notices, 0);
        drop(close(&t, session, &mut err));
        lock.release();
        let after = passes(&t, &[T0 + 10_000, T0 + 20_000, T0 + 30_000]);
        assert!(
            !after.contains("CONFLICT") && !after.contains("FAILED"),
            "{after}"
        );
        assert_single_done_turn_with_2000_tokens(&t);
    }

    #[test]
    fn deferred_exit_interrupted_settlement_recovers_once() {
        let _reset = SeamReset;
        for step in ["append", "state", "remove"] {
            let (t, mut session, lock, _pgid) =
                start_deferred_turn(&format!("deferred-interrupt-{step}"));
            lock.release();
            stop_at(SEAT, step);
            let mut err = Vec::new();
            let clock = ManualClock::new(TimestampMs::new(T0 + 1_000));
            let res = session.run_loaded_pass_with_clock(&clock, &mut err);
            go_on();
            assert!(res.is_err(), "expected crash seam stop at {step}");
            drop(close(&t, session, &mut err));
            assert!(matches!(
                load(&t.home, SEAT).unwrap(),
                Some(Staged::Ready(_))
            ));
            let after = passes(&t, &[T0 + 10_000, T0 + 20_000, T0 + 30_000]);
            assert!(
                !after.contains("CONFLICT") && !after.contains("FAILED"),
                "{after}"
            );
            assert_single_done_turn_with_2000_tokens(&t);
        }
    }

    #[test]
    fn deferred_exit_keeps_live_foreign_group_unproven_until_exit() {
        let (t, mut session, lock, _pgid) = start_deferred_turn("deferred-live-group");
        lock.release();
        let live = spawn_live_group();
        let live_pgid = live.group_handle().pgid();
        let seat_path = state_file(&t, "seats", SEAT);
        let mut st = read_json(&seat_path);
        st["activePgid"] = json!(live_pgid);
        fs::write(&seat_path, st.to_string()).unwrap();
        let mut err = Vec::new();
        pass(&t, (&mut session, T0 + 1_000), &mut err);
        assert!(matches!(
            load(&t.home, SEAT).unwrap(),
            Some(Staged::Ready(_))
        ));
        assert_eq!(
            t.home.read_seat_state(SEAT).unwrap().active_pgid,
            Some(live_pgid)
        );
        let turn = t.home.read_turn(SEAT).unwrap().unwrap();
        assert_eq!(turn.phase, TurnPhase::Stuck);
        assert_eq!(
            turn.reason,
            Some(StuckReason::TurnExitUnproven {
                pgid: Some(live_pgid)
            })
        );
        assert_eq!(recorded(&t).charges.len(), 0);
        drop(close(&t, session, &mut err));
        drop(live.close_stdin_and_wait());
        let after = passes(&t, &[T0 + 10_000, T0 + 20_000]);
        assert!(!after.contains("CONFLICT"), "{after}");
        assert_eq!(seat_prompts(&t, SEAT), 1);
        assert!(staged_text(&t, SEAT).is_none());
        assert_eq!(t.home.read_seat_state(SEAT).unwrap().active_pgid, None);
        assert_eq!(recorded(&t).charges.len(), 1);
    }

    #[test]
    fn deferred_exit_keeps_unresolved_launch_unproven() {
        let (t, mut session, lock, pgid) = start_deferred_turn("deferred-unresolved");
        lock.release();
        let seat_path = state_file(&t, "seats", SEAT);
        let mut st = read_json(&seat_path);
        st["launchUnresolved"] = json!(true);
        fs::write(&seat_path, st.to_string()).unwrap();
        let mut err = Vec::new();
        pass(&t, (&mut session, T0 + 1_000), &mut err);
        let after_state = t.home.read_seat_state(SEAT).unwrap();
        assert!(after_state.launch_unresolved);
        assert_eq!(after_state.active_pgid, Some(pgid));
        assert!(matches!(
            load(&t.home, SEAT).unwrap(),
            Some(Staged::Ready(_))
        ));
        let turn = t.home.read_turn(SEAT).unwrap().unwrap();
        assert_eq!(
            turn.reason,
            Some(StuckReason::TurnExitUnproven { pgid: None })
        );
        assert_eq!(recorded(&t).charges.len(), 0);
        drop(close(&t, session, &mut err));
    }

    #[test]
    fn deferred_exit_blocks_durable_mismatch_with_conflict() {
        let (t, mut session, lock, pgid) = start_deferred_turn("deferred-mismatch");
        lock.release();
        let seat_path = state_file(&t, "seats", SEAT);
        let mut st = read_json(&seat_path);
        st["lastState"] = json!("idle");
        fs::write(&seat_path, st.to_string()).unwrap();
        let mut err = Vec::new();
        pass(&t, (&mut session, T0 + 1_000), &mut err);
        let diag = close(&t, session, &mut err);
        assert!(diag.contains("COMPLETION_CONFLICT"), "{diag}");
        let blocked = t.home.read_seat_state(SEAT).unwrap();
        assert!(blocked.completion_conflict.is_some());
        assert_eq!(blocked.active_pgid, Some(pgid));
        assert!(matches!(
            load(&t.home, SEAT).unwrap(),
            Some(Staged::Ready(_))
        ));
        assert_eq!(recorded(&t).charges.len(), 0);
        assert_eq!(seat_prompts(&t, SEAT), 1);
        let lease = blocked.lease.clone();
        let conflict = blocked.completion_conflict;
        let after = passes(&t, &[T0 + 10_000, T0 + 20_000]);
        assert!(after.contains("COMPLETION_CONFLICT"), "{after}");
        let kept = t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(kept.completion_conflict, conflict);
        assert_eq!(kept.lease, lease);
        assert!(matches!(
            load(&t.home, SEAT).unwrap(),
            Some(Staged::Ready(_))
        ));
        assert_eq!(recorded(&t).charges.len(), 0);
        assert_eq!(seat_prompts(&t, SEAT), 1);
    }

    fn set_last_state(t: &Team, value: &str) {
        let seat_path = state_file(t, "seats", SEAT);
        let mut st = read_json(&seat_path);
        st["lastState"] = json!(value);
        fs::write(&seat_path, st.to_string()).unwrap();
    }

    #[test]
    fn busy_collection_with_mismatch_stays_staged_across_restart_until_repaired() {
        let (t, mut session, lock, _pgid) = start_deferred_turn("deferred-busy-mismatch");
        set_last_state(&t, "idle");
        let lease = t.home.read_seat_state(SEAT).unwrap().lease;
        let mut err = Vec::new();
        pass(&t, (&mut session, T0 + 1_000), &mut err);
        drop(close(&t, session, &mut err));
        lock.release();
        let after = passes(&t, &[T0 + 10_000, T0 + 20_000]);
        assert!(after.contains("COMPLETION_CONFLICT"), "{after}");
        let kept = t.home.read_seat_state(SEAT).unwrap();
        assert!(kept.completion_conflict.is_some());
        assert_eq!(kept.lease, lease);
        assert!(matches!(
            load(&t.home, SEAT).unwrap(),
            Some(Staged::Ready(_))
        ));
        assert_eq!(recorded(&t).charges.len(), 0);
        assert_eq!(seat_prompts(&t, SEAT), 1);
        set_last_state(&t, "working");
        let repaired = passes(&t, &[T0 + 30_000, T0 + 40_000]);
        assert!(!repaired.contains("FAILED"), "{repaired}");
        assert_single_done_turn_with_2000_tokens(&t);
        assert!(
            t.home
                .read_seat_state(SEAT)
                .unwrap()
                .completion_conflict
                .is_none()
        );
    }

    #[test]
    fn repaired_mismatch_interrupted_at_each_step_settles_once() {
        let _reset = SeamReset;
        for step in ["append", "commit", "state", "turn", "lease", "remove"] {
            let (t, mut session, lock, _pgid) =
                start_deferred_turn(&format!("deferred-repair-{step}"));
            lock.release();
            set_last_state(&t, "idle");
            let mut err = Vec::new();
            pass(&t, (&mut session, T0 + 1_000), &mut err);
            assert_eq!(recorded(&t).charges.len(), 0);
            set_last_state(&t, "working");
            stop_at(SEAT, step);
            let clock = ManualClock::new(TimestampMs::new(T0 + 2_000));
            let res = session.run_loaded_pass_with_clock(&clock, &mut err);
            go_on();
            assert!(res.is_err(), "expected crash seam stop at {step}");
            drop(close(&t, session, &mut err));
            let after = passes(&t, &[T0 + 10_000, T0 + 20_000, T0 + 30_000]);
            assert!(!after.contains("FAILED"), "{step}: {after}");
            assert_single_done_turn_with_2000_tokens(&t);
            let state = t.home.read_seat_state(SEAT).unwrap();
            assert!(state.completion_conflict.is_none(), "{step}");
            assert!(state.lease.is_none(), "{step}");
        }
    }
}
