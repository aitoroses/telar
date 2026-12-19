#[cfg(test)]
mod pool {
    use crate::cli::lib::Streams;
    use crate::cli::lib::args::Format;
    use crate::cli::lib::config_update::cmd_update;
    use crate::cli::lib::crash_seam_test::crash_seam::GateAt;
    use crate::cli::lib::draft::{TrailMode, open_home_trail};
    use crate::cli::lib::home::InstallationHome;
    use crate::cli::lib::host::{
        HostMode, HostSession, cmd_host, ensure_trail_initialized, hold_host_lock, load_host_state,
    };
    use crate::cli::lib::host_runner_test::unresolved_launch_crash::{
        add_machine, gated_team, hold_after_group_gone, hold_turn_at, run_pass, session_pass,
        submit_empty_answer, test_cli_env, work_recorded,
    };
    use crate::cli::lib::seat_hold::{SeatHoldFile, claim_seat_hold};
    use crate::cli::lib::turn_pool::{CancelReason, DETACH_WAIT, NewTurns};
    use crate::cli::lib::turn_pool_test::write_gate::{SeatWrite, hold_write};
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use core::time::Duration;
    use serde_json::json;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, mpsc};
    use std::thread;
    use telar_core::seat::SeatId;
    use telar_core::trail::{Fact, TrailStore as _, WorkOutcome};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::process::{ExitCode, Monotonic, current_pid, is_pgid_gone};
    use telar_scratch::{Scratch, scratch};
    use telar_std::host::{RunnerState, StuckReason, TurnPhase, TurnRecord};

    fn pass(session: &mut HostSession, now_ms: i64) {
        let clock = ManualClock::new(TimestampMs::new(now_ms));
        session
            .run_pass_with_clock(&clock, &mut Vec::new())
            .unwrap();
    }

    fn open_session(team: &Path, home: &InstallationHome) -> HostSession {
        let loaded = load_host_state(team).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, home).unwrap();
        HostSession::from_loaded(team.to_path_buf(), loaded, home.clone(), None)
    }

    #[test]
    fn a_config_saved_after_the_reload_check_starts_no_seat_under_the_old_settings() {
        let root = scratch("host-stale-launch").unwrap();
        let env = test_cli_env(&root);
        let (team, home, _cnt) = gated_team(&root, &env);
        let mut session = open_session(&team, &home);
        session.hold_turns(NewTurns::Hold);
        pass(&mut session, 1_797_069_595_000);
        assert!(!session.has_turns());
        session.hold_turns(NewTurns::Start);
        let saved = root.join("saved");
        fs::create_dir_all(&saved).unwrap();
        for entry in fs::read_dir(&team).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                fs::copy(&path, saved.join(path.file_name().unwrap())).unwrap();
            }
        }
        let cfg = fs::read_to_string(saved.join("telar.config.ts")).unwrap();
        let (head, _) = cfg.split_once("worker: {").unwrap();
        let manual = format!("{head}worker: {{ manual: true }} }} }} }} as never);\n");
        fs::write(saved.join("telar.config.ts"), manual).unwrap();
        session.loaded.config.checkout_dir = saved;

        pass(&mut session, 1_797_069_600_000);
        assert!(!session.has_turns());
        session.loaded.config.checkout_dir = team;
        pass(&mut session, 1_797_069_605_000);
        assert!(session.has_turns());
        session
            .stop(
                &ManualClock::new(TimestampMs::new(1_797_069_610_000)),
                &mut Vec::new(),
            )
            .unwrap();
    }

    fn three_seat_team_saving_on_the_second_start(root: &Path) -> (PathBuf, InstallationHome) {
        let env = test_cli_env(root);
        let (team, home, _cnt) = gated_team(root, &env);
        let inst = fs::read_to_string(team.join("installation.ts")).unwrap();
        let save = "start(input, powers) { if (input.seat.seat === \"s-000002\") powers.files.write(\"logs\", \"telar.config.ts\", \"saved mid-pass\\n\"); return {";
        fs::write(
            team.join("installation.ts"),
            inst.replacen("start(input) { return {", save, 1),
        )
        .unwrap();
        let cfg = fs::read_to_string(team.join("telar.config.ts")).unwrap();
        let one = "{ kind: \"open\", protocol: \"review\", data: { title: \"Unresolved crash\" } }";
        let three = ["A", "B", "C"]
            .map(|t| one.replace("Unresolved crash", t))
            .join(", ");
        fs::write(team.join("telar.config.ts"), cfg.replacen(one, &three, 1)).unwrap();
        let mut streams = Streams {
            out: &mut Vec::new(),
            err: &mut Vec::new(),
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        (team, home)
    }

    #[test]
    fn a_config_saved_inside_a_seat_start_launches_neither_that_seat_nor_a_later_one() {
        let root = scratch("host-save-between-seats").unwrap();
        let (team, home) = three_seat_team_saving_on_the_second_start(&root);
        let mut session = open_session(&team, &home);
        session.hold_turns(NewTurns::Hold);
        pass(&mut session, 1_797_069_595_000);
        session.hold_turns(NewTurns::Start);
        let logs = root.join("state/telar/acme/roots/logs");
        fs::create_dir_all(&logs).unwrap();
        for entry in fs::read_dir(&team).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                fs::copy(&path, logs.join(path.file_name().unwrap())).unwrap();
            }
        }
        session.loaded.config.checkout_dir = logs;

        pass(&mut session, 1_797_069_600_000);
        assert!(session.turns.contains("s-000001"));
        assert!(home.read_turn("s-000001").unwrap().is_some());
        for seat in ["s-000002", "s-000003"] {
            assert!(!session.turns.contains(seat));
            assert!(home.read_turn(seat).unwrap().is_none());
            assert!(home.read_seat_runner(seat).unwrap().is_none());
            let state = home.read_seat_state(seat).unwrap();
            assert_eq!(state.in_flight_cases, Vec::<String>::new());
        }
        session
            .stop(
                &ManualClock::new(TimestampMs::new(1_797_069_605_000)),
                &mut Vec::new(),
            )
            .unwrap();
    }

    #[test]
    fn a_fatal_error_joins_a_cancelled_turn_even_when_the_trail_cannot_sync() {
        let root = scratch("host-fatal-join").unwrap();
        let env = test_cli_env(&root);
        let (team, home, cnt) = gated_team(&root, &env);
        let acp = json!({ "counter": cnt.display().to_string(), "blockUntilCancel": true });
        fs::write(team.join("acp.json"), acp.to_string()).unwrap();
        let mut session = open_session(&team, &home);
        session_pass(&mut session, 1_797_069_600_000);
        session.close(&mut Vec::new()).unwrap();
        let trail = home.share_dir.join("trail.sqlite");
        fs::rename(&trail, root.join("trail.moved")).unwrap();
        fs::create_dir(&trail).unwrap();

        let clock = ManualClock::new(TimestampMs::new(1_797_069_605_000));
        let mut err = Vec::new();
        session.stop(&clock, &mut err).unwrap();
        assert!(!session.has_turns());
        assert!(String::from_utf8(err).unwrap().contains("ERROR"));
        assert_eq!(fs::read_to_string(&cnt).unwrap().trim(), "1");
        assert!(
            home.read_seat_state("s-000001")
                .unwrap()
                .active_pgid
                .is_none()
        );
    }

    #[derive(Debug)]
    struct HeldTime {
        now_ms: AtomicU64,
        step_ms: AtomicU64,
        reads: mpsc::Sender<()>,
    }

    impl HeldTime {
        fn install(session: &mut HostSession, step_ms: u64) -> (Arc<Self>, mpsc::Receiver<()>) {
            let (reads, read) = mpsc::channel();
            let time = Arc::new(Self {
                now_ms: AtomicU64::new(0),
                step_ms: AtomicU64::new(step_ms),
                reads,
            });
            let shared: Arc<dyn Monotonic> = Arc::<Self>::clone(&time);
            session.turns.set_time(shared);
            (time, read)
        }
    }

    impl Monotonic for HeldTime {
        fn elapsed(&self) -> Duration {
            self.reads.send(()).unwrap_or_default();
            let step = self.step_ms.load(Ordering::SeqCst);
            Duration::from_millis(self.now_ms.fetch_add(step, Ordering::SeqCst))
        }
    }

    const READS_PAST_GRACE_AND_DETACH: usize = 320;

    fn detach_step_ms() -> u64 {
        u64::try_from(DETACH_WAIT.as_millis()).unwrap()
    }

    #[test]
    fn a_fatal_error_detaches_a_worker_held_in_reap_and_keeps_its_marker() {
        let root = scratch("host-fatal-held-in-reap").unwrap();
        let env = test_cli_env(&root);
        let (team, home, cnt) = gated_team(&root, &env);
        let acp = json!({ "counter": cnt.display().to_string(), "blockUntilCancel": true, "ignoreCancel": true });
        fs::write(team.join("acp.json"), acp.to_string()).unwrap();
        let (held, release) = hold_turn_at(GateAt::Reap);
        let mut session = open_session(&team, &home);
        session_pass(&mut session, 1_797_069_600_000);
        held.recv().unwrap();
        let pgid = home.read_seat_state("s-000001").unwrap().active_pgid;
        assert!(pgid.is_some());
        let (time, reads) = HeldTime::install(&mut session, 0);
        let advanced = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&advanced);
        let still = thread::spawn(move || {
            for _ in 0..READS_PAST_GRACE_AND_DETACH {
                reads.recv().unwrap();
            }
            flag.store(true, Ordering::SeqCst);
            time.step_ms.store(detach_step_ms(), Ordering::SeqCst);
        });

        let utc = ManualClock::new(TimestampMs::new(1_797_069_600_000));
        session.stop(&utc, &mut Vec::new()).unwrap();
        assert!(
            advanced.load(Ordering::SeqCst),
            "the host detached before its monotonic time advanced"
        );
        still.join().unwrap();
        assert!(hold_host_lock(&home).is_ok());
        assert_eq!(home.read_seat_state("s-000001").unwrap().active_pgid, pgid);
        assert!(pgid.is_some_and(|pgid| !is_pgid_gone(pgid)));

        release.send(()).unwrap();
        held.recv().unwrap();
        assert!(pgid.is_some_and(is_pgid_gone));
        assert_eq!(home.read_seat_state("s-000001").unwrap().active_pgid, pgid);
    }

    #[test]
    fn a_fatal_error_detaches_a_worker_stalled_in_its_spawn_write() {
        assert_stalled_write_detaches("host-fatal-stall-spawn", SeatWrite::Spawn);
    }

    #[test]
    fn a_fatal_error_detaches_a_worker_stalled_in_its_session_write() {
        assert_stalled_write_detaches("host-fatal-stall-session", SeatWrite::Session);
    }

    #[test]
    fn a_fatal_error_detaches_a_worker_stalled_in_its_write_after_it_reaped_its_group() {
        let stalled =
            assert_stalled_write_detaches("host-fatal-stall-group-gone", SeatWrite::GroupGone);
        assert!(stalled.passed.contains("seat s-000001: SEAT_BUSY"));
        let state = stalled.home.read_seat_state("s-000001").unwrap();
        let session = state.profile_sessions.values().next().unwrap();
        assert_eq!(&stalled.turn.thread, session);

        let acp = json!({ "counter": stalled.cnt.display().to_string() });
        fs::write(stalled.team.join("acp.json"), acp.to_string()).unwrap();
        let mut next = stalled.next.join_turns();
        session_pass(&mut next, 1_797_069_615_000);
        assert_eq!(work_recorded(&stalled.home), 1);
        let state = stalled.home.read_seat_state("s-000001").unwrap();
        assert!(state.active_pgid.is_none() && !state.launch_unresolved);
    }

    #[test]
    fn an_interrupted_launch_deferred_for_capacity_relaunches_once_capacity_returns() {
        let stalled =
            assert_stalled_write_detaches("host-interrupted-capacity", SeatWrite::GroupGone);
        let Stalled {
            _root: root,
            team,
            cnt,
            home,
            turn,
            next,
            ..
        } = stalled;
        drop(next);
        let launch = TurnRecord {
            thread: String::new(),
            phase: TurnPhase::Woken,
            reason: None,
            notified_episode: None,
            started_at_ms: Some(1_797_069_600_000),
            prior: None,
            ..turn
        };
        assert_eq!(launch.told_turn, "turn:0");
        home.write_turn(&launch).unwrap();
        let acp = json!({ "counter": cnt.display().to_string() });
        fs::write(team.join("acp.json"), acp.to_string()).unwrap();
        let env = test_cli_env(&root);
        let (machine, fresh_at) = add_machine(&root, &env, &team);
        let prompts = || fs::read_to_string(&cnt).unwrap().trim().to_owned();
        let state = home.read_seat_state("s-000001").unwrap();
        assert_eq!(
            (state.last_state, state.completed_turns),
            (RunnerState::Working, 0)
        );
        assert_eq!(prompts(), "1");

        let stale_at = fresh_at.saturating_add(120_000);
        run_pass(&team, &home, stale_at);
        assert_eq!(home.read_turn("s-000001").unwrap(), Some(launch));
        assert_eq!((prompts().as_str(), work_recorded(&home)), ("1", 0));

        run_pass(&root.join("machine"), &machine, stale_at);
        run_pass(&team, &home, stale_at.saturating_add(5_000));
        assert_eq!((prompts().as_str(), work_recorded(&home)), ("2", 1));
        run_pass(&team, &home, stale_at.saturating_add(10_000));
        run_pass(&team, &home, stale_at.saturating_add(15_000));
        assert_eq!((prompts().as_str(), work_recorded(&home)), ("2", 1));
    }

    struct Stalled {
        _root: Scratch,
        team: PathBuf,
        cnt: PathBuf,
        home: InstallationHome,
        turn: TurnRecord,
        next: HostSession,
        passed: String,
    }

    fn owned_session(team: &Path, home: &InstallationHome) -> HostSession {
        let loaded = load_host_state(team).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, home).unwrap();
        let lock = Some(hold_host_lock(home).unwrap());
        HostSession::from_loaded(team.to_path_buf(), loaded, home.clone(), lock)
    }

    fn assert_exit_unproven(turn: &TurnRecord) {
        assert_eq!(turn.phase, TurnPhase::Stuck);
        assert!(matches!(
            turn.reason,
            Some(StuckReason::TurnExitUnproven { .. })
        ));
    }

    fn stuck_pgid(turn: &TurnRecord) -> u32 {
        assert_exit_unproven(turn);
        let Some(StuckReason::TurnExitUnproven { pgid: Some(pgid) }) = turn.reason else {
            panic!(
                "the seat is not stuck on its unproven exit: {:?}",
                turn.reason
            );
        };
        pgid
    }

    fn advance_stalled_write(session: &mut HostSession) {
        let (time, _reads) = HeldTime::install(session, 0);
        let at = |ms| time.now_ms.store(ms, Ordering::SeqCst);
        let pool = &mut session.turns;
        at(10_000);
        pool.cancel_all(CancelReason::FatalDrain);
        assert_eq!(pool.next_due(), Some(Duration::from_secs(2)));
        at(11_999);
        pool.cancel_all(CancelReason::FatalDrain);
        assert_eq!(pool.next_due(), Some(Duration::from_millis(1)));
        assert!(pool.take_finished().is_empty());
        at(12_000);
        assert!(pool.take_finished().is_empty());
        at(12_999);
        assert!(pool.take_finished().is_empty());
        at(13_000);
    }

    fn assert_stalled_write_detaches(label: &str, at: SeatWrite) -> Stalled {
        let root = scratch(label).unwrap();
        let env = test_cli_env(&root);
        let (team, home, cnt) = gated_team(&root, &env);
        let acp = json!({ "counter": cnt.display().to_string(), "blockUntilCancel": true, "ignoreCancel": true });
        fs::write(team.join("acp.json"), acp.to_string()).unwrap();
        let (held, release) = hold_write(&home, at);
        let mut session = owned_session(&team, &home);
        session_pass(&mut session, 1_797_069_600_000);
        let after_teardown = matches!(at, SeatWrite::GroupGone);
        if !after_teardown {
            held.recv().unwrap();
            if matches!(at, SeatWrite::Session) {
                advance_stalled_write(&mut session);
            } else {
                drop(HeldTime::install(&mut session, detach_step_ms()));
            }
        }
        assert!(hold_host_lock(&home).is_err());

        let utc = ManualClock::new(TimestampMs::new(1_797_069_605_000));
        session.stop(&utc, &mut Vec::new()).unwrap();
        if after_teardown {
            held.recv().unwrap();
        }
        assert!(!session.has_turns());
        drop(session);
        let turn = home.read_turn("s-000001").unwrap().unwrap();
        let pgid = stuck_pgid(&turn);
        let seat_file = home.state_dir.join("seats/s-000001.json");
        let before = fs::read_to_string(&seat_file).unwrap();
        let mut next = owned_session(&team, &home);
        let mut out = Vec::new();
        let utc = ManualClock::new(TimestampMs::new(1_797_069_610_000));
        next.run_loaded_pass_with_clock(&utc, &mut out).unwrap();
        assert!(!next.has_turns());
        assert_eq!(fs::read_to_string(&seat_file).unwrap(), before);

        release.send(()).unwrap();
        assert!(held.recv().is_err());
        assert_exit_unproven(&home.read_turn("s-000001").unwrap().unwrap());
        assert!(is_pgid_gone(pgid));
        let passed = String::from_utf8(out).unwrap();
        Stalled {
            _root: root,
            team,
            cnt,
            home,
            turn,
            next,
            passed,
        }
    }

    #[test]
    fn a_failing_pass_cancels_a_blocked_turn_and_joins_it_before_the_host_exits() {
        assert_fatal_pass_ends_turn("host-pass-error-blocked-turn", "blockUntilCancel");
    }

    #[test]
    fn a_failing_pass_tears_down_an_agent_that_ignores_cancel_after_the_grace() {
        assert_fatal_pass_ends_turn("host-pass-error-ignore-cancel", "ignoreCancel");
    }

    #[test]
    fn a_failing_pass_tears_down_an_agent_stalled_in_initialize_after_the_grace() {
        assert_fatal_pass_ends_turn("host-pass-error-stall-init", "stallInit");
    }

    #[test]
    fn acp_fatal_pass_error_tears_down_stalled_turn_before_lock_release() {
        assert_fatal_pass_ends_turn("host-pass-error-stdout-closed", "closeStdout");
    }

    fn assert_fatal_pass_ends_turn(label: &str, behaviour: &str) {
        let root = scratch(label).unwrap();
        let env = test_cli_env(&root);
        let (team, home, cnt) = gated_team(&root, &env);
        let mut acp = json!({ "counter": cnt.display().to_string(), "blockUntilCancel": true });
        acp[behaviour] = json!(true);
        fs::write(team.join("acp.json"), acp.to_string()).unwrap();
        fs::create_dir_all(root.join("state/telar/acme/last-pass.json/blocked")).unwrap();
        let mut out = Vec::new();
        let mut streams = Streams {
            out: &mut out,
            err: &mut Vec::new(),
            format: Format::Text,
        };
        let code = cmd_host(HostMode::Loop, &team, &env, &mut streams).unwrap();
        assert_eq!(code, ExitCode::from(1));
        assert!(String::from_utf8(out).unwrap().contains("STATE_ERROR"));
        assert_eq!(fs::read_to_string(&cnt).unwrap().trim(), "1");
        let state = home.read_seat_state("s-000001").unwrap();
        assert!(state.active_pgid.is_none() && !state.launch_unresolved);
        assert_eq!(work_recorded(&home), 1);
        assert!(hold_host_lock(&home).is_ok());
    }

    fn work_outcomes(home: &InstallationHome) -> Vec<Option<WorkOutcome>> {
        let opened = open_home_trail(home, TrailMode::ReadOnly).unwrap();
        let entries = opened.engine.store().read_all().unwrap();
        entries
            .into_iter()
            .filter_map(|raw| {
                let entry = raw.check().ok()?;
                let Fact::WorkRecorded { work, .. } = entry.fact() else {
                    return None;
                };
                Some(work.outcome)
            })
            .collect()
    }

    #[test]
    fn a_force_hold_after_the_final_response_keeps_the_turn_outcome() {
        let root = scratch("host-force-after-final").unwrap();
        let env = test_cli_env(&root);
        let (team, home, _cnt) = gated_team(&root, &env);
        let (gone, release) = hold_after_group_gone();
        let mut session = open_session(&team, &home);
        session_pass(&mut session, 1_797_069_600_000);
        gone.recv().unwrap();
        let mut trail = open_home_trail(&home, TrailMode::ReadWriteLazy).unwrap();
        let sid = SeatId::new("s-000001").unwrap();
        let hold = SeatHoldFile {
            pid: current_pid(),
            force: true,
            requested_at_ms: 1,
            attached_at_ms: None,
            child_pid: None,
        };
        let key = (session.loaded.config.spec.cases(), &home, &sid);
        claim_seat_hold(&mut trail, key, (&hold, "telar.std/surface/terminal/1")).unwrap();
        pass(&mut session, 1_797_069_605_000);
        release.send(()).unwrap();
        let mut session = session.join_turns();
        pass(&mut session, 1_797_069_610_000);
        let outcomes = work_outcomes(&home);
        assert_eq!(outcomes.len(), 1);
        assert_ne!(outcomes[0], Some(WorkOutcome::Cancelled));
        let ready = home.read_hold_ready("s-000001").unwrap();
        assert_eq!(ready, Some(current_pid()));
    }

    fn cancelled_turn_outcomes(
        name: &str,
        first: CancelReason,
        answers: usize,
    ) -> Vec<Option<WorkOutcome>> {
        let root = scratch(name).unwrap();
        let env = test_cli_env(&root);
        let (team, home, cnt) = gated_team(&root, &env);
        let acp = json!({ "counter": cnt.display().to_string(), "blockUntilCancel": true });
        fs::write(team.join("acp.json"), acp.to_string()).unwrap();
        let (sent, release) = hold_turn_at(GateAt::CancelSent);
        let mut session = open_session(&team, &home);
        pass(&mut session, 1_797_069_600_000);
        assert!(session.turns.cancel("s-000001", first));
        sent.recv().unwrap();
        for _ in 0..answers {
            submit_empty_answer(&root, &env);
        }
        pass(&mut session, 1_797_069_605_000);
        assert!(session.has_turns());
        release.send(()).unwrap();
        let mut session = session.join_turns();
        pass(&mut session, 1_797_069_610_000);
        work_outcomes(&home)
    }

    #[test]
    fn a_deadline_cancel_overtaken_by_the_seat_answering_and_ending_still_records_failed() {
        let outcomes =
            cancelled_turn_outcomes("host-deadline-then-ended", CancelReason::Deadline, 2);
        assert_eq!(outcomes, vec![Some(WorkOutcome::Failed)]);
    }

    #[test]
    fn a_seat_ended_cancel_without_the_seats_own_answer_keeps_the_real_outcome() {
        let outcomes = cancelled_turn_outcomes("host-ended-unanswered", CancelReason::SeatEnded, 0);
        assert_eq!(outcomes, vec![Some(WorkOutcome::Failed)]);
    }

    #[test]
    fn a_seat_ended_cancel_after_the_seats_own_answer_records_done() {
        let outcomes = cancelled_turn_outcomes("host-ended-answered", CancelReason::SeatEnded, 2);
        assert_eq!(outcomes, vec![Some(WorkOutcome::Done)]);
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Order {
        InterruptFirst,
        CauseFirst,
    }

    fn interrupt_race(name: &str, cause: CancelReason, order: Order) -> (bool, bool, usize) {
        let root = scratch(name).unwrap();
        let env = test_cli_env(&root);
        let (team, home, cnt) = gated_team(&root, &env);
        let acp = json!({ "counter": cnt.display().to_string(), "blockUntilCancel": true });
        fs::write(team.join("acp.json"), acp.to_string()).unwrap();
        let (polled, release) = hold_turn_at(GateAt::BeforeReply);
        let mut session = open_session(&team, &home);
        pass(&mut session, 1_797_069_600_000);
        polled.recv().unwrap();
        let attempts = session.turns.attempts();
        let (running, attempt) = attempts.first().cloned().unwrap();
        let (won, caused) = if order == Order::InterruptFirst {
            let won = session.turns.interrupt_if_current(&running, &attempt);
            (won, session.turns.cancel(&running, cause))
        } else {
            let caused = session.turns.cancel(&running, cause);
            (
                session.turns.interrupt_if_current(&running, &attempt),
                caused,
            )
        };
        release.send(()).unwrap();
        let mut session = session.join_turns();
        pass(&mut session, 1_797_069_610_000);
        (won, caused, work_outcomes(&home).len())
    }

    #[test]
    fn an_earlier_cancel_cause_keeps_the_slot_against_an_interrupt() {
        let causes = [
            CancelReason::Ask,
            CancelReason::Deadline,
            CancelReason::SeatEnded,
            CancelReason::Attach,
            CancelReason::FatalDrain,
        ];
        for (n, cause) in causes.into_iter().enumerate() {
            let (won, via, total) =
                interrupt_race(&format!("host-int-after-{n}"), cause, Order::CauseFirst);
            assert!(!won && via, "{cause:?}");
            assert_eq!(total, 1, "{cause:?}");
        }
    }

    #[test]
    fn an_interrupt_keeps_the_slot_against_a_later_cancel_cause() {
        let causes = [
            CancelReason::Ask,
            CancelReason::Deadline,
            CancelReason::SeatEnded,
            CancelReason::Attach,
            CancelReason::FatalDrain,
        ];
        for (n, cause) in causes.into_iter().enumerate() {
            let (won, via, total) =
                interrupt_race(&format!("host-int-first-{n}"), cause, Order::InterruptFirst);
            assert!(won && via, "{cause:?}");
            assert_eq!(total, 1, "{cause:?}");
        }
    }

    #[test]
    fn a_reply_that_wins_after_the_interrupt_slot_is_set_sends_no_cancel() {
        let root = scratch("host-int-before-reply").unwrap();
        let env = test_cli_env(&root);
        let (team, home, _cnt) = gated_team(&root, &env);
        let (polled, release) = hold_turn_at(GateAt::BeforeReply);
        let mut session = open_session(&team, &home);
        pass(&mut session, 1_797_069_600_000);
        polled.recv().unwrap();
        let (seat, attempt) = session.turns.attempts().first().cloned().unwrap();
        assert!(session.turns.interrupt_if_current(&seat, &attempt));
        release.send(()).unwrap();
        let mut session = session.join_turns();
        pass(&mut session, 1_797_069_610_000);
        let outcomes = work_outcomes(&home);
        assert_eq!(outcomes.len(), 1);
        assert_ne!(outcomes[0], Some(WorkOutcome::Cancelled));
    }
}
