#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        Steps, read_acp_log, run_session_pass, world_watch_env, write_fake_acp,
    };
    use crate::attach::tests::{
        attach_cfg, combined_out, files_at, hold_file_path, install, latest_seat_held,
        two_answering_turns, wait_for_trail_hold, write_fake_resume,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::PathBuf;
    use std::process::Output;
    use std::thread;
    use telar_cli::cli::HostSession;
    use telar_core::world::{ManualClock, TimestampMs};

    fn answered_world(name: &str) -> (World, PathBuf) {
        let w = World::new(name);
        let resume_log = w.dir.join("resume.jsonl");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-r3-1"));
        let res = write_fake_resume(&w, &json!({ "log": resume_log.display().to_string() }));
        install(&w, Steps::Two, &attach_cfg(&acp, &res, None));
        w.host_once();
        (w, resume_log)
    }

    fn seat_files(w: &World) -> [String; 3] {
        [
            "seats/s-000001.json",
            "turns/s-000001.json",
            "stuck-notices.json",
        ]
        .map(|f| fs::read_to_string(w.xdg[2].join("telar/acme").join(f)).unwrap_or_default())
    }

    fn edit_seat_file(w: &World, change: impl FnOnce(&mut Value)) {
        let path = w.xdg[2].join("telar/acme/seats/s-000001.json");
        let mut seat: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        change(&mut seat);
        fs::write(&path, seat.to_string()).unwrap();
    }

    fn assert_refused_untouched(w: &World, (out, want): (&Output, &str), before: &[String; 3]) {
        let text = combined_out(out);
        let refused = text.contains("ATTACH_BLOCKED") && text.contains(want);
        assert!(!out.status.success() && refused, "{text}");
        assert!(!w.dir.join("resume.jsonl").exists());
        let [seat, kept @ ..] = seat_files(w);
        assert_eq!(kept, before[1..]);
        let saved = serde_json::from_str::<Value>(&seat).unwrap()["completionConflict"].clone();
        assert!(
            seat == before[0] || saved.as_str().unwrap().contains(want),
            "{seat}"
        );
        assert_eq!(w.payloads("work-recorded").len(), 1);
        assert_eq!(latest_seat_held(w), None);
        assert!(!hold_file_path(w).exists());
    }

    #[test]
    fn online_attach_refuses_a_saved_conflict_while_the_host_runs() {
        let (w, _) = answered_world("attach-online-conflict");
        let turn_file = w.xdg[2].join("telar/acme/turns/s-000001.json");
        let mut turn: Value =
            serde_json::from_str(&fs::read_to_string(&turn_file).unwrap()).unwrap();
        turn["seat"] = json!("s-000002");
        fs::write(&turn_file, turn.to_string()).unwrap();
        let before = seat_files(&w);
        let mut session = HostSession::open(world_watch_env(&w)).unwrap().join_turns();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        run_session_pass(&mut session, &mut clock, 1_500);
        let saved = seat_files(&w)[0].clone();
        assert!(
            saved.contains("its turn record names seat s-000002"),
            "{saved}"
        );
        let out = thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            wait_for_trail_hold(&w);
            run_session_pass(&mut session, &mut clock, 2_000);
            attach.join().unwrap()
        });
        let named = "its turn record names seat s-000002";
        assert_refused_untouched(&w, (&out, named), &before);
        assert_ne!(seat_files(&w)[0], before[0]);
        session.stop(&clock, &mut Vec::new()).unwrap();
    }

    #[test]
    fn attach_defers_on_a_busy_seat_lock_and_proceeds_after_it() {
        let (w, resume_log) = answered_world("attach-busy-seat");
        let before = seat_files(&w);
        let state = files_at(&w.xdg[2].join("telar/acme"));
        let lock = state.try_lock("seats/s-000001.lock").unwrap();
        assert!(lock.is_some());
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert_refused_untouched(&w, (&out, "SEAT_BUSY"), &before);
        assert_eq!(seat_files(&w)[0], before[0]);
        drop(lock);
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
        assert_eq!(read_acp_log(&resume_log).len(), 1);
        assert_eq!(w.payloads("work-recorded").len(), 2);
    }

    #[test]
    fn attach_refuses_a_missing_counter_after_a_committed_turn() {
        let (w, _) = answered_world("attach-missing-counter");
        edit_seat_file(&w, |s| {
            drop(s.as_object_mut().unwrap().remove("completedTurns"));
        });
        let before = seat_files(&w);
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        let counted = "turn 1 is committed as sess-r3-1:turn-1 but the seat counts 0";
        assert_refused_untouched(&w, (&out, counted), &before);
        assert_ne!(seat_files(&w)[0], before[0]);
    }
}
