#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        Steps, install_acp_reviewer_profiles, read_acp_log, run_session_pass, world_watch_env,
        write_fake_acp,
    };
    use crate::attach::tests::{
        acp_turns, assert_replay_ok, attach_cfg, blocking_resume_world, combined_out, files_at,
        hold_file_path, install, latest_seat_held, mkfifo, two_answering_turns, wait_for_attach,
        wait_for_trail_hold, write_fake_resume,
    };
    use crate::host_runners::tests::World;
    use crate::recovery_fixture::tests::spawn_group;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::process::Output;
    use std::thread;
    use telar_cli::cli::HostSession;
    use telar_core::world::{Clock as _, GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::clock::ClockPower;
    use telar_powers::process::is_pgid_gone;

    use telar_scratch::socket_dir;

    #[test]
    fn interview_refuses_an_active_seat_without_holding_or_resuming_it() {
        let (w, _, _) = blocking_resume_world("interview-active", "working");
        let question = w.dir.join("question");
        fs::write(&question, "What happened?").unwrap();
        let before = w.payloads("work-recorded");
        let run = || {
            let mut cmd = w.telar();
            cmd.args(["interview", "s-000001", "f-000001"])
                .arg(&question)
                .arg("--json");
            cmd
        };
        let out = run().output().unwrap();
        assert!(!out.status.success());
        assert!(combined_out(&out).contains("require a closed seat"));
        let out = run().env("TELAR_SEAT", "acme/s-000001").output().unwrap();
        assert!(!out.status.success());
        assert!(combined_out(&out).contains("SEAT_VIEW_REFUSED"));
        assert!(combined_out(&out).contains("ask the operator"));
        assert_eq!(w.payloads("work-recorded"), before);
        assert!(!w.dir.join("resume.jsonl").exists());
        assert_eq!(latest_seat_held(&w), None);
    }

    fn failover_profiles(w: &World, hold: &Path) -> (Value, Value) {
        let turns = json!([
            { "sessionId": "limited", "stopReason": "rate_limited", "retryAfter": "2099-01-01T00:00:00Z", "reason": "quota exhausted" },
            { "sessionId": "working", "currentModelId": "model-a", "holdSocket": hold, "waitForCancel": true }
        ]);
        let acp = write_fake_acp(w, &acp_turns(w, &turns));
        let res = write_fake_resume(w, &json!({ "log": w.dir.join("resume.jsonl") }));
        let cfg = attach_cfg(&acp, &res, None);
        let profile = |account: &str| {
            json!({
                "runtime": "telar.std/runtime/acp/1", "account": account, "cfg": cfg
            })
        };
        (profile("a"), profile("b"))
    }

    #[test]
    fn attach_follows_the_interrupted_session_across_profile_changes() {
        let w = World::new("attach-profile-change");
        let sockets = socket_dir("failover").unwrap();
        let hold = sockets.join("acp.sock");
        let listener = UnixListener::bind(&hold).unwrap();
        let log = w.dir.join("resume.jsonl");
        let (a, b) = failover_profiles(&w, &hold);
        let original = json!([a, b]).to_string();
        install_acp_reviewer_profiles(&w, Steps::Two, &original);
        let path = w.dir.join("telar.config.ts");
        let source = fs::read_to_string(&path).unwrap();
        let change = |profiles: Value| {
            fs::write(&path, source.replace(&original, &profiles.to_string())).unwrap();
        };
        let out = thread::scope(|s| {
            let host = s.spawn(|| w.host_once());
            drop(listener.accept().unwrap());
            change(json!([a]));
            let out = w
                .telar()
                .args(["attach", "reviewer", "--now"])
                .output()
                .unwrap();
            host.join().unwrap();
            out
        });
        assert_eq!(w.seat_trail_ref("s-000001"), json!("working"));
        assert!(combined_out(&out).contains("NO_SESSION"), "{out:?}");
        assert!(!out.status.success());
        assert!(!log.exists());
        assert_eq!(latest_seat_held(&w), None);
        let turns = w.payloads("work-recorded");
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1]["outcome"], json!("cancelled"));
        change(json!([b, a]));
        w.telar().args(["attach", "reviewer"]).assert().code(0);
        assert_eq!(read_acp_log(&log)[0]["session"], json!("working"));
        let works = w.payloads("work-recorded");
        assert_eq!(works[2]["profile"], json!("telar.std/runtime/acp/1@b"));
        assert_eq!(works[2]["session"], json!("working"));
        assert_replay_ok(&w);
    }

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

    fn owner_conflict_online(
        name: &str,
        pgid: u32,
    ) -> (World, [String; 3], HostSession, ManualClock) {
        let (w, _) = answered_world(name);
        let turn_file = w.xdg[2].join("telar/acme/turns/s-000001.json");
        let mut turn: Value =
            serde_json::from_str(&fs::read_to_string(&turn_file).unwrap()).unwrap();
        turn["seat"] = json!("s-000002");
        fs::write(&turn_file, turn.to_string()).unwrap();
        edit_seat_file(&w, |s| s["activePgid"] = json!(pgid));
        let before = seat_files(&w);
        let mut session = HostSession::open(world_watch_env(&w)).unwrap().join_turns();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        run_session_pass(&mut session, &mut clock, 1_500);
        let saved = seat_files(&w)[0].clone();
        assert!(
            saved.contains(OWNER) && saved.contains(&pgid.to_string()),
            "{saved}"
        );
        (w, before, session, clock)
    }

    const OWNER: &str = "its turn record names seat s-000002";

    #[test]
    fn online_attach_refuses_a_saved_conflict_while_the_host_runs() {
        assert!(is_pgid_gone(2_000_000_000));
        let (w, before, mut session, mut clock) =
            owner_conflict_online("attach-online-conflict", 2_000_000_000);
        let out = thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            wait_for_trail_hold(&w);
            run_session_pass(&mut session, &mut clock, 2_000);
            attach.join().unwrap()
        });
        assert_refused_untouched(&w, (&out, OWNER), &before);
        session.stop(&clock, &mut Vec::new()).unwrap();
    }

    #[test]
    fn online_attach_waits_while_the_conflicted_seat_group_lives() {
        let group = spawn_group();
        let (w, before, mut session, mut clock) =
            owner_conflict_online("attach-live-conflict", group.pgid);
        let ready = w.xdg[2].join("telar/acme/holds/s-000001.ready");
        let out = thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            wait_for_trail_hold(&w);
            run_session_pass(&mut session, &mut clock, 2_000);
            run_session_pass(&mut session, &mut clock, 3_000);
            assert!(!ready.exists() && hold_file_path(&w).exists());
            group.end();
            run_session_pass(&mut session, &mut clock, 4_000);
            attach.join().unwrap()
        });
        assert_refused_untouched(&w, (&out, OWNER), &before);
        session.stop(&clock, &mut Vec::new()).unwrap();
    }

    #[test]
    fn attach_rechecks_the_seat_before_it_charges_after_the_native_session() {
        let (w, enter, release) = blocking_resume_world("attach-recheck", "sess-recheck-1");
        let before = seat_files(&w);
        let out = thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            let rel = wait_for_attach(&enter, &release);
            let state = files_at(&w.xdg[2].join("telar/acme"));
            let lock = state.try_lock("seats/s-000001.lock").unwrap();
            assert!(lock.is_some());
            edit_seat_file(&w, |s| s["launchUnresolved"] = json!(true));
            drop(lock);
            drop(rel);
            attach.join().unwrap()
        });
        let text = combined_out(&out);
        assert!(
            !out.status.success() && text.contains("ATTACH_BLOCKED"),
            "{text}"
        );
        assert_eq!(seat_files(&w)[1..], before[1..]);
        assert_eq!(w.payloads("work-recorded").len(), 1);
        assert_eq!(latest_seat_held(&w), None);
        assert!(!hold_file_path(&w).exists());
    }

    fn fact_at(w: &World, kind: &str, pick: impl Fn(&Value) -> bool) -> Vec<i64> {
        let db = rusqlite::Connection::open(w.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
        let mut stmt = db
            .prepare("SELECT at_ms, payload FROM facts WHERE kind = ?1 ORDER BY seq")
            .unwrap();
        let rows = stmt.query_map([kind], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        });
        let rows = rows.unwrap().map(Result::unwrap);
        rows.filter(|(_, p)| pick(&serde_json::from_str(p).unwrap()))
            .map(|(at, _)| at)
            .collect()
    }

    fn attach_released_by(w: &World, enter: &Path, release: &Path, f: impl FnOnce()) -> Output {
        thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            let rel = wait_for_attach(enter, release);
            f();
            drop(rel);
            attach.join().unwrap()
        })
    }

    fn wall_now() -> i64 {
        let grant = GrantIssuer::new(vec![PowerKind::Clock]).issue(PowerKind::Clock);
        ClockPower::from_grant(grant.unwrap())
            .unwrap()
            .now_utc_ms()
            .as_i64()
    }

    #[test]
    fn attach_stamps_its_hold_release_and_work_after_the_native_exit() {
        let (w, enter, release) = blocking_resume_world("attach-exit-time", "sess-exit-1");
        let exit = w.dir.join("exit-r.fifo");
        mkfifo(&exit);
        let cfg_path = w.dir.join("fake-resume-cfg.json");
        let mut cfg: Value = serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
        cfg["exitFifo"] = json!(exit.display().to_string());
        fs::write(&cfg_path, cfg.to_string()).unwrap();
        let state = files_at(&w.xdg[2].join("telar/acme"));
        let host = state.try_lock("host.lock").unwrap().unwrap();
        let (out, boundary) = thread::scope(|s| {
            let attach = s.spawn(|| w.telar().args(["attach", "s-000001"]).output().unwrap());
            wait_for_trail_hold(&w);
            let hold: Value =
                serde_json::from_str(&fs::read_to_string(hold_file_path(&w)).unwrap()).unwrap();
            let ready = hold_file_path(&w).with_extension("ready");
            fs::write(ready, hold["pid"].to_string()).unwrap();
            let rel = wait_for_attach(&enter, &release);
            let seat = state.try_lock("seats/s-000001.lock").unwrap().unwrap();
            drop(rel);
            drop(fs::read(&exit).unwrap());
            let boundary = wall_now();
            drop(seat);
            (attach.join().unwrap(), boundary)
        });
        drop(host);
        assert!(out.status.success(), "{}", combined_out(&out));
        let held = |p: &Value| p["holder"]["held"].is_string();
        let claim = *fact_at(&w, "seat-bound", held).last().unwrap();
        let release = *fact_at(&w, "seat-bound", |p| !held(p)).last().unwrap();
        let work = *fact_at(&w, "work-recorded", |_| true).last().unwrap();
        assert!(claim < work && work < release, "{claim} {work} {release}");
        assert!(boundary <= work, "exit boundary {boundary} work {work}");
        assert_eq!(latest_seat_held(&w), None);
    }

    #[test]
    fn a_failed_hold_file_removal_leaves_the_seat_released_on_the_trail() {
        let (w, enter, release) = blocking_resume_world("attach-release-fail", "sess-rel-1");
        let holds = hold_file_path(&w).parent().unwrap().to_owned();
        let mode = |m| fs::set_permissions(&holds, fs::Permissions::from_mode(m)).unwrap();
        let out = attach_released_by(&w, &enter, &release, || mode(0o555));
        mode(0o755);
        let text = combined_out(&out);
        assert!(
            !out.status.success() && text.contains("STATE_ERROR"),
            "{text}"
        );
        assert_eq!(latest_seat_held(&w), None);
        assert!(hold_file_path(&w).exists());
        let before = read_acp_log(&w.dir.join("acp.jsonl")).len();
        w.host_once();
        assert!(read_acp_log(&w.dir.join("acp.jsonl")).len() > before);
    }

    #[test]
    fn attach_prices_one_hour_cache_writes_from_the_transcript() {
        let w = World::new("attach-ttl");
        let tdir = w.dir.join("transcripts");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-ttl-1"));
        let ttl = json!({ "ephemeral_5m_input_tokens": 1000, "ephemeral_1h_input_tokens": 2000 });
        let usage = json!({ "input_tokens": 1000, "output_tokens": 500, "cache_read_input_tokens": 2000, "cache_creation_input_tokens": 3000, "cache_creation": ttl });
        let res = write_fake_resume(
            &w,
            &json!({
                "log": w.dir.join("resume.jsonl").display().to_string(),
                "transcriptDir": tdir.display().to_string(),
                "holdFile": hold_file_path(&w).display().to_string(),
                "transcriptEntry": { "model": "model-a", "usage": usage }
            }),
        );
        let mut cfg = attach_cfg(&acp, &res, Some(&tdir));
        cfg["pricing"]["model-a"] = json!({ "input": 3, "output": 15, "cacheRead": 0.3, "cacheWrite": 3.75, "cacheWrite1h": 6 });
        install(&w, Steps::Two, &cfg);
        w.host_once();
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
        let works = w.payloads("work-recorded");
        let readings = &works.last().unwrap()["evidence"]["readings"];
        assert_eq!(readings["tokens.cacheWrite"], json!(3000));
        assert_eq!(readings["tokens.cacheWrite1h"], json!(2000));
        assert!((readings["usd"].as_f64().unwrap() - 0.02685).abs() < 1e-9);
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

    #[test]
    fn attach_keeps_a_dead_hold_while_a_completion_record_exists() {
        let w = World::new("attach-dead-hold-staged");
        let resume_log = w.dir.join("resume.jsonl");
        let acp = write_fake_acp(&w, &two_answering_turns(&w, "sess-staged-1"));
        let cfg = json!({ "log": resume_log.display().to_string(), "killParent": true });
        install(
            &w,
            Steps::Two,
            &attach_cfg(&acp, &write_fake_resume(&w, &cfg), None),
        );
        w.host_once();
        assert!(
            !w.telar()
                .args(["attach", "s-000001"])
                .output()
                .unwrap()
                .status
                .success()
        );
        let mut hold: Value =
            serde_json::from_str(&fs::read_to_string(hold_file_path(&w)).unwrap()).unwrap();
        hold.as_object_mut().unwrap().remove("childPid");
        fs::write(hold_file_path(&w), hold.to_string()).unwrap();
        let slot = w.xdg[2].join("telar/acme/completions/s-000001.json");
        fs::create_dir_all(slot.parent().unwrap()).unwrap();
        fs::write(
            &slot,
            r#"{"format":"telar.completion/9","checksum":"x","body":{}}"#,
        )
        .unwrap();
        let trail_hold = || {
            (
                latest_seat_held(&w),
                w.payloads("seat-bound").len(),
                fs::read(hold_file_path(&w)).unwrap(),
            )
        };
        let before = trail_hold();
        let out = w.telar().args(["attach", "s-000001"]).output().unwrap();
        let text = combined_out(&out);
        assert!(
            !out.status.success() && text.contains("ATTACH_BLOCKED"),
            "{text}"
        );
        assert!(before.0.is_some());
        assert_eq!(trail_hold(), before);
        assert_eq!(read_acp_log(&resume_log).len(), 1);
    }
}
