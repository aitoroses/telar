#[cfg(test)]
mod barrier {
    use super::super::super::super::Streams;
    use super::super::super::super::args::Format;
    use super::super::super::super::recovery_r2_test::recovery_r2::fixture::{
        SEAT, SEAT_2, T0, Team, close, close_seat, edit_config, ended, envelope, launch, opened,
        pass, passes, read_json, ready, seat_prompts, session, stage, stage_text, staged_text,
        state_file, team,
    };
    use super::super::super::super::retire::cmd_retire;
    use super::super::super::super::seat_hold::{SeatHoldFile, claim_seat_hold};
    use super::super::super::super::turn_completion::Staged;
    use super::super::super::super::turn_pool::TurnPool;
    use super::super::{attach_ok, sweep_ended_seats, withholds_hold_ready};
    use crate::cli::lib::host::{HostSession, load_host_state};
    use serde_json::json;
    use std::fs;
    use std::process;
    use telar_core::seat::SeatId;
    use telar_core::world::{AllowedCommand, GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::process::{ExitCode, GrantedStdioProcess, ProcessPower, is_pgid_gone};
    use telar_std::host::{StuckNotice, StuckReason, StuckTarget, seat_held_surface};

    fn conflict(seat: &str, detail: &str) -> String {
        format!("seat {seat}: COMPLETION_CONFLICT: seat {seat}: {detail}")
    }

    fn blocks_only_its_seat(tag: &str, slot: impl FnOnce(&Team), detail: &str) {
        let t = team(tag, (&[ended("end_turn", 100)], None), ("turn", 2));
        slot(&t);
        let kept = fs::metadata(state_file(&t, "completions", SEAT)).unwrap();
        for at in [T0, T0 + 10_000] {
            let err = passes(&t, &[at]);
            assert!(err.contains(&conflict(SEAT, detail)), "{err}");
        }
        assert_eq!((seat_prompts(&t, SEAT), seat_prompts(&t, SEAT_2)), (0, 1));
        let after = fs::metadata(state_file(&t, "completions", SEAT)).unwrap();
        assert_eq!(
            (kept.len(), kept.modified().ok()),
            (after.len(), after.modified().ok())
        );
        let saved = t.home.read_seat_state(SEAT).unwrap().completion_conflict;
        assert!(saved.is_some_and(|c| c.contains(detail)));
    }

    #[test]
    fn resolving_alone_blocks_only_its_seat() {
        let resolving = |t: &Team| stage(t, SEAT, &Staged::Resolving(Box::new(launch(SEAT, 1))));
        blocks_only_its_seat(
            "r2-resolving",
            resolving,
            "its paid result is still resolving",
        );
    }

    #[test]
    fn a_bad_checksum_blocks_only_its_seat() {
        let tampered = |t: &Team| {
            let mut doc = envelope(&ready(SEAT, 1));
            doc["body"]["ready"]["work"]["endedAt"] = json!("2026-12-13T00:00:00Z");
            stage_text(t, SEAT, &doc.to_string());
        };
        blocks_only_its_seat(
            "r2-checksum",
            tampered,
            "its completion record fails its checksum",
        );
    }

    #[test]
    fn an_unknown_format_blocks_only_its_seat() {
        let future = |t: &Team| {
            let mut doc = envelope(&ready(SEAT, 1));
            doc["format"] = json!("telar.completion/2");
            stage_text(t, SEAT, &doc.to_string());
        };
        let detail = "its completion record has format \"telar.completion/2\"";
        blocks_only_its_seat("r2-format", future, detail);
    }

    #[test]
    fn an_unreadable_slot_blocks_only_its_seat() {
        let unreadable = |t: &Team| fs::create_dir_all(state_file(t, "completions", SEAT)).unwrap();
        blocks_only_its_seat(
            "r2-unreadable",
            unreadable,
            "its completion record is unreadable",
        );
    }

    #[test]
    fn a_foreign_slot_blocks_only_its_seat() {
        let foreign = |t: &Team| stage(t, SEAT, &ready(SEAT_2, 1));
        let detail = format!("its completion record names seat {SEAT_2}");
        blocks_only_its_seat("r2-foreign", foreign, &detail);
    }

    fn served(tag: &str) -> Team {
        let t = team(tag, (&[ended("end_turn", 100)], None), ("turn", 1));
        passes(&t, &[T0]);
        stage(&t, SEAT, &ready(SEAT, 2));
        t
    }

    fn assert_kept(t: &Team, staged: Option<&String>) {
        assert_eq!(staged_text(t, SEAT).as_ref(), staged);
        assert!(state_file(t, "seats", SEAT).exists());
        assert!(t.home.state_dir.join(format!("seat-roots/{SEAT}")).exists());
    }

    #[test]
    fn a_ready_defers_both_sweeps_of_an_ended_seat() {
        let t = served("r2-sweeps");
        let staged = staged_text(&t, SEAT);
        close_seat(&t, SEAT);
        for all in [false, true] {
            let opened = opened(&t);
            let mut err = Vec::new();
            sweep_ended_seats(
                &opened.engine,
                &t.home,
                (&TurnPool::default(), all, &mut err),
            )
            .unwrap();
            assert_kept(&t, staged.as_ref());
        }
    }

    #[test]
    fn a_ready_defers_retire() {
        let t = served("r2-retire");
        let staged = staged_text(&t, SEAT);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        let code = cmd_retire("acme", &t.env, &mut streams).unwrap();
        assert_ne!(code, ExitCode::SUCCESS);
        let said = String::from_utf8_lossy(&out);
        assert!(
            said.contains(SEAT) && !said.contains(&format!("CLOSED {SEAT}")),
            "{said}"
        );
        assert_kept(&t, staged.as_ref());
    }

    #[test]
    fn a_ready_refuses_attach_and_withholds_hold_ready() {
        let t = served("r2-attach");
        let sid = SeatId::new(SEAT).unwrap();
        let refused = attach_ok(&opened(&t).engine, &t.home, &sid).unwrap_err();
        assert!(refused.starts_with("ATTACH_BLOCKED"), "{refused}");
        assert!(refused.contains("staged result"), "{refused}");
        assert!(withholds_hold_ready(&t.home, SEAT).unwrap());
        stage(&t, SEAT, &Staged::Resolving(Box::new(launch(SEAT, 2))));
        assert!(!withholds_hold_ready(&t.home, SEAT).unwrap());
    }

    fn hold(t: &Team, seat: &str) {
        hold_by(t, seat, process::id());
    }

    fn hold_by(t: &Team, seat: &str, pid: u32) {
        let loaded = load_host_state(&t.dir).unwrap();
        let sid = SeatId::new(seat).unwrap();
        let file = SeatHoldFile {
            pid,
            force: false,
            requested_at_ms: T0,
            attached_at_ms: None,
            child_pid: None,
        };
        let key = (loaded.config.spec.cases(), &t.home, &sid);
        claim_seat_hold(&mut opened(t), key, (&file, "tty")).unwrap();
    }

    #[test]
    fn a_ready_defers_dispatch_live_reopen_and_retry() {
        let t = team("r2-live", (&[ended("end_turn", 100)], None), ("live", 1));
        stage(&t, SEAT, &ready(SEAT, 3));
        let staged = staged_text(&t, SEAT);
        let err = passes(&t, &[T0, T0 + 10_000, T0 + 600_000]);
        let detail = "the seat counts 0 but its staged turn is 3";
        assert!(err.contains(&conflict(SEAT, detail)), "{err}");
        let log = fs::read_to_string(t.dir.join("acp-a.jsonl")).unwrap_or_default();
        assert!(!log.contains(SEAT), "{log}");
        assert_eq!(staged_text(&t, SEAT), staged);
    }

    #[test]
    fn the_barrier_holds_when_the_profile_left_the_config() {
        let b = [ended("end_turn", 200)];
        let t = team(
            "r2-unrouted",
            (&[ended("end_turn", 100)], Some(&b)),
            ("turn", 1),
        );
        passes(&t, &[T0]);
        stage(&t, SEAT, &Staged::Resolving(Box::new(launch(SEAT, 2))));
        let config = fs::read_to_string(t.dir.join("telar.config.ts")).unwrap();
        let listed = config.split("profiles: [").nth(1).unwrap();
        let a = listed.split("}, {").next().unwrap();
        edit_config(&t, &format!("{a}}}, "), "");
        for at in [T0 + 10_000, T0 + 600_000] {
            let err = passes(&t, &[at]);
            let detail = "its paid result is still resolving";
            assert!(err.contains(&conflict(SEAT, detail)), "{err}");
        }
        assert_eq!(seat_prompts(&t, SEAT), 1);
        assert!(staged_text(&t, SEAT).is_some());
        assert!(state_file(&t, "seats", SEAT).exists());
    }

    #[test]
    fn one_malformed_held_seat_never_stops_a_healthy_peer() {
        let t = team("r2-f22", (&[ended("end_turn", 100)], None), ("live", 2));
        let (mut warm, mut err) = (session(&t), Vec::new());
        pass(&t, (&mut warm, T0), &mut err);
        let seat_file = state_file(&t, "seats", SEAT);
        let mut state = read_json(&seat_file);
        state["futureField"] = json!(1);
        fs::write(&seat_file, state.to_string()).unwrap();
        hold(&t, SEAT);
        hold(&t, SEAT_2);
        pass(&t, (&mut warm, T0 + 10_000), &mut err);
        pass(&t, (&mut warm, T0 + 20_000), &mut err);
        let ready = t.home.read_hold_ready(SEAT_2).unwrap();
        assert_eq!(
            ready,
            Some(process::id()),
            "{}",
            String::from_utf8_lossy(&err)
        );
        close(&t, warm, &mut err);
    }

    fn live_group() -> (GrantedStdioProcess, u32) {
        let args = vec![
            String::from("-c"),
            String::from("echo ready; read _; exit 0"),
        ];
        let allowed = AllowedCommand::new("/bin/sh", args.clone()).unwrap();
        let kind = PowerKind::Process {
            allowed_execs: vec![allowed],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let mut proc = ProcessPower::from_grant(grant)
            .unwrap()
            .spawn_stdio("/bin/sh", &args)
            .unwrap();
        assert_eq!(proc.read_line().unwrap().as_deref(), Some("ready"));
        let pgid = proc.pgid().unwrap();
        (proc, pgid)
    }

    #[test]
    fn a_stuck_wrapper_naming_a_live_group_withholds_hold_ready() {
        let t = team("r2-wrapper", (&[ended("end_turn", 100)], None), ("turn", 1));
        passes(&t, &[T0]);
        let turn_file = state_file(&t, "turns", SEAT);
        let prior = read_json(&turn_file);
        let (proc, pgid) = live_group();
        let wrapper = json!({
            "seat": SEAT, "thread": prior["thread"], "digest": prior["digest"],
            "toldTurn": prior["toldTurn"], "phase": "stuck",
            "reason": { "kind": "turn-exit-unproven", "error": { "pgid": pgid } },
            "prior": prior,
        });
        fs::write(&turn_file, wrapper.to_string()).unwrap();
        assert!(withholds_hold_ready(&t.home, SEAT).unwrap());
        let shutdown = proc.close_stdin_and_wait().unwrap();
        assert!(shutdown.group_gone() && is_pgid_gone(pgid));
        assert!(!withholds_hold_ready(&t.home, SEAT).unwrap());
    }

    fn ended_group() -> u32 {
        let (proc, pgid) = live_group();
        let shutdown = proc.close_stdin_and_wait().unwrap();
        assert!(shutdown.group_gone() && is_pgid_gone(pgid));
        pgid
    }

    #[test]
    fn a_staged_record_keeps_a_wrapper_over_an_exited_group_untouched() {
        let t = team("r2-wrapped", (&[ended("end_turn", 100)], None), ("turn", 1));
        passes(&t, &[T0]);
        let turn_file = state_file(&t, "turns", SEAT);
        let prior = read_json(&turn_file);
        let wrapper = json!({
            "seat": SEAT, "thread": prior["thread"], "digest": prior["digest"],
            "toldTurn": prior["toldTurn"], "phase": "stuck",
            "reason": { "kind": "turn-exit-unproven", "error": { "pgid": ended_group() } },
            "prior": prior,
        });
        fs::write(&turn_file, wrapper.to_string()).unwrap();
        let notice = StuckNotice {
            episode: String::from("wrapped"),
            seat: SEAT.to_owned(),
            role: String::from("reviewer"),
            cases: Vec::new(),
            reason: StuckReason::RunnerFailed {
                operation: String::from("wake"),
                detail: String::from("exit unproven"),
            },
            last_reply: None,
            target: StuckTarget::Role {
                role: String::from("reviewer"),
            },
        };
        t.home.record_stuck_notice(&notice).unwrap();
        stage(&t, SEAT, &Staged::Resolving(Box::new(launch(SEAT, 2))));
        let notices = || fs::read_to_string(t.home.state_dir.join("stuck-notices.json"));
        let before = (fs::read_to_string(&turn_file).unwrap(), notices().unwrap());
        passes(&t, &[T0 + 10_000, T0 + 600_000]);
        let after = (fs::read_to_string(&turn_file).unwrap(), notices().unwrap());
        assert_eq!(after, before);
        assert_eq!(seat_prompts(&t, SEAT), 1);
    }

    #[test]
    fn a_dead_holder_keeps_its_hold_while_a_completion_is_staged() {
        let t = team(
            "r2-dead-hold",
            (&[ended("end_turn", 100)], None),
            ("live", 2),
        );
        passes(&t, &[T0]);
        hold_by(&t, SEAT, ended_group());
        stage(&t, SEAT, &Staged::Resolving(Box::new(launch(SEAT, 2))));
        passes(&t, &[T0 + 10_000, T0 + 20_000]);
        let sid = SeatId::new(SEAT).unwrap();
        let held = opened(&t)
            .engine
            .seats()
            .get(&sid)
            .and_then(|r| seat_held_surface(r).map(str::to_owned));
        assert_eq!(held.as_deref(), Some("tty"));
        assert!(t.home.read_seat_hold(SEAT).unwrap().is_some());
        assert_eq!(t.home.read_hold_ready(SEAT).unwrap(), None);
        assert_eq!(seat_prompts(&t, SEAT_2), 1);
    }

    #[test]
    fn removing_the_last_route_keeps_a_staged_seat_and_reaches_its_peer() {
        let t = team(
            "r2-no-runner",
            (&[ended("end_turn", 100)], None),
            ("turn", 2),
        );
        passes(&t, &[T0]);
        stage(&t, SEAT, &Staged::Resolving(Box::new(launch(SEAT, 2))));
        let path = t.dir.join("telar.config.ts");
        let live = fs::read_to_string(&path).unwrap();
        let mut routeless = live.clone();
        let routes = routeless.find(", profiles: [").unwrap()..routeless.rfind("] }").unwrap() + 1;
        routeless.replace_range(routes, "");
        fs::write(&path, routeless).unwrap();
        let refused = load_host_state(&t.dir).err().unwrap();
        assert!(refused.contains("UNKNOWN_RUNNER"), "{refused}");
        fs::write(&path, live).unwrap();
        let mut loaded = load_host_state(&t.dir).unwrap();
        let role = loaded.config.seating.roles.get_mut("reviewer").unwrap();
        (role.profiles, role.runner) = (Vec::new(), None);
        let mut session =
            HostSession::from_loaded(t.dir.clone(), loaded, t.home.clone(), None).join_turns();
        let (clock, mut err) = (ManualClock::new(TimestampMs::new(T0 + 10_000)), Vec::new());
        let refused = session
            .run_loaded_pass_with_clock(&clock, &mut err)
            .err()
            .unwrap();
        let err = close(&t, session, &mut err);
        let detail = "its paid result is still resolving";
        assert!(err.contains(&conflict(SEAT, detail)), "{err}");
        assert!(refused.contains("UNKNOWN_RUNNER"), "{refused}");
        assert!(staged_text(&t, SEAT).is_some());
        let active = |seat: &str| {
            let sid = SeatId::new(seat).unwrap();
            opened(&t)
                .engine
                .seats()
                .get(&sid)
                .is_some_and(|r| r.as_active().is_some())
        };
        assert_eq!((active(SEAT), active(SEAT_2)), (true, false));
    }
}
