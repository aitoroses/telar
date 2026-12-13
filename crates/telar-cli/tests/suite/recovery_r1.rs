#[cfg(test)]
mod tests {
    use crate::recovery_fixture::tests::{
        Group, PROFILE_A, SEAT, T0, TA, TB, Team, a_then_b, assert_blocked, calls, close_seat,
        committed_a3, conflict_line, edit_file, edit_json, edit_seat, ended, files, ids,
        launch_record, pass, passes, prompts, read_json, record, restarts, seat_prompts,
        seed_working, session, spawn_group, state_file, state_files, team, told, works,
    };
    use serde_json::{Value, json};
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use telar_core::trail::WorkOutcome;
    use telar_core::world::{ManualClock, TimestampMs};

    fn assert_repaired_a3(t: &Team, state: &Value) {
        let [repaired, turn] = files(t);
        assert_eq!(repaired["lastState"], "idle", "{repaired}");
        assert_eq!(repaired["completedTurns"], 3);
        assert_eq!(repaired["profileSessions"][PROFILE_A], "sess-a");
        assert_eq!(
            repaired["profileRetryAfterMs"],
            state["profileRetryAfterMs"]
        );
        let cooling: Vec<Value> = repaired["profileRetryAfterMs"]
            .as_object()
            .unwrap()
            .values()
            .cloned()
            .collect();
        assert_eq!(cooling, [json!(TA), json!(TB)]);
        assert_eq!(
            told(t),
            (String::from("wake-failed"), String::from("turn:2"))
        );
        assert_eq!(
            (&turn["thread"], &turn["startedAtMs"]),
            (&json!("sess-a"), &json!(T0 + 60_000))
        );
        assert_eq!(prompts(t), [2, 1]);
    }

    fn assert_retried_once_on_a(t: &Team, unrelated: &[&str]) {
        passes(t, &[TA, TA + 10_000]);
        let rows: Vec<(String, String, String)> = works(t)
            .iter()
            .filter(|p| p["outcome"].is_string())
            .map(|w| {
                let field = |v: &Value| v.as_str().unwrap().to_owned();
                let usd = w["evidence"]["readings"]["usd"].to_string();
                (field(&w["work_id"]), field(&w["outcome"]), usd)
            })
            .collect();
        let row = |id: &str, outcome: &str, usd: &str| {
            (id.to_owned(), outcome.to_owned(), usd.to_owned())
        };
        let expected = [
            row("sess-a:turn-1", "limited", "0.0003"),
            row("sess-b:turn-2", "limited", "0.002"),
            row("sess-a:turn-3", "limited", "0.0006"),
            row("sess-a:turn-4", "done", "0.0009"),
        ];
        assert_eq!(rows, expected);
        let mut all = vec!["sess-a:turn-1", "sess-b:turn-2", "sess-a:turn-3"];
        all.extend(unrelated);
        all.push("sess-a:turn-4");
        assert_eq!(ids(t), all);
        assert_eq!(prompts(t), [3, 1]);
        assert_eq!(files(t)[0]["completedTurns"], 4);
    }

    #[test]
    fn legacy_working_adopts_unique_fact() {
        let (t, state, launch) = committed_a3("r1-legacy-working");
        record(&t, SEAT, "other:turn-4", None);
        seed_working(&t, 2, &launch, 1);
        for err in restarts(&t, &[T0 + 100_000, T0 + 110_000]) {
            assert!(!err.contains("CONFLICT"), "{err}");
            assert_repaired_a3(&t, &state);
        }
        let repaired = files(&t);
        seed_working(&t, 2, &repaired[1], 1);
        restarts(&t, &[T0 + 120_000, T0 + 130_000]);
        assert_eq!(files(&t), repaired);
        assert_eq!(ids(&t).len(), 4);
        assert_retried_once_on_a(&t, &["other:turn-4"]);
    }

    #[test]
    fn legacy_idle_at_n_repair_adopts_fact() {
        let (t, state, launch) = committed_a3("r1-legacy-idle");
        fs::write(state_file(&t, "turns", SEAT), launch.to_string()).unwrap();
        restarts(&t, &[T0 + 100_000]);
        assert_repaired_a3(&t, &state);
        let repaired = files(&t);
        restarts(&t, &[T0 + 110_000, T0 + 120_000]);
        assert_eq!(files(&t), repaired);
        assert_eq!(ids(&t).len(), 3);
        assert_retried_once_on_a(&t, &[]);
    }

    fn stale_counter(tag: &str) -> Team {
        let t = team(
            tag,
            &[ended("max_tokens", 100), ended("end_turn", 200)],
            None,
            1,
        );
        passes(&t, &[T0]);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
        edit_seat(&t, |s| {
            drop(s.as_object_mut().unwrap().remove("completedTurns"));
        });
        t
    }

    fn assert_refused(t: &Team, at_ms: &[i64], detail: &str) {
        let before = files(t);
        for err in restarts(t, at_ms) {
            assert_blocked(t, &before, &err, detail);
        }
    }

    fn assert_no_launch(t: &Team, turns: u64, prompted: [usize; 2]) {
        let [state, _] = files(t);
        let counted = state
            .get("completedTurns")
            .cloned()
            .unwrap_or_else(|| json!(0));
        assert_eq!(counted, json!(turns), "{state}");
        assert!(state.get("lease").is_none(), "{state}");
        assert_eq!(state.get("activeProfileIndex"), None, "{state}");
        assert_eq!(prompts(t), prompted);
    }

    #[test]
    fn ambiguous_or_missing_fact_blocks() {
        let t = team("r1-ambiguous", &[ended("max_tokens", 100)], None, 2);
        passes(&t, &[T0]);
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-a:turn-1"]);
        let other = (
            "telar.std/runtime/acp/1@acct-b",
            "sess-b",
            WorkOutcome::Done,
        );
        record(&t, SEAT, "sess-b:turn-1", Some(other));
        let err = passes(&t, &[T0 + 5_000, T0 + 10_000]);
        let both = "sess-a:turn-1 and sess-b:turn-1 both claim turn 1";
        assert!(err.contains(&conflict_line(SEAT, both)), "{err}");
        assert_eq!(seat_prompts(&t, SEAT), 1);
        assert!(seat_prompts(&t, "s-000002") >= 2);

        let t = stale_counter("r1-regressed");
        let behind = "turn 1 is committed as sess-a:turn-1 but the seat counts 0";
        assert_refused(&t, &[T0 + 5_000, T0 + 10_000], behind);
        edit_seat(&t, |s| s["completedTurns"] = json!(u64::MAX));
        assert_refused(&t, &[T0 + 15_000], "the turn counter cannot advance");
        assert_eq!((ids(&t).len(), prompts(&t)), (1, [1, 0]));

        let (t, _, launch) = committed_a3("r1-uncooled");
        fs::write(state_file(&t, "turns", SEAT), launch.to_string()).unwrap();
        edit_seat(&t, |s| {
            s["profileRetryAfterMs"][PROFILE_A] = json!(T0 + 60_000);
        });
        let unsaved = "sess-a:turn-3 was limited and its cooldown was not saved";
        assert_refused(&t, &[TA, TA + 10_000], unsaved);
        assert_eq!((ids(&t).len(), prompts(&t)), (3, [2, 1]));
    }

    #[test]
    fn occupied_work_id_refused_before_prompt() {
        let t = stale_counter("r1-renamed");
        edit_file(&t, "telar.config.ts", ("acct-a", "acct-z"));
        let behind = "turn 1 is committed as sess-a:turn-1 but the seat counts 0";
        assert_refused(&t, &[T0 + 60_000, T0 + 70_000], behind);
        assert_eq!(calls(&t, "a", "session/new").len(), 1);
        assert_no_launch(&t, 0, [1, 0]);

        let t = team(
            "r1-used-id",
            &[ended("max_tokens", 100), ended("end_turn", 200)],
            None,
            1,
        );
        passes(&t, &[T0]);
        edit_file(&t, "telar.config.ts", ("acct-a", "acct-z"));
        let path = t.w.dir.join("a.json");
        let cfg = fs::read_to_string(&path)
            .unwrap()
            .replace("\"sess-a\"", "\"sess-new\"");
        fs::write(&path, cfg).unwrap();
        record(&t, SEAT, "sess-new:turn-2", None);
        let err = passes(&t, &[T0 + 5_000]);
        let used = "work sess-new:turn-2 is already on the trail";
        assert!(err.contains(&conflict_line(SEAT, used)), "{err}");
        let renamed = &files(&t)[0]["profileSessions"]["telar.std/runtime/acp/1@acct-z"];
        assert_eq!(renamed, "sess-new");
        passes(&t, &[T0 + 10_000, T0 + 20_000]);
        assert_eq!(calls(&t, "a", "session/new").len(), 2);
        assert_no_launch(&t, 1, [1, 0]);
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-new:turn-2"]);
    }

    fn wrapper_over(t: &Team, prior: &Value, group: &Group) {
        let turn = read_json(&state_file(t, "turns", SEAT));
        assert_eq!(turn["reason"]["kind"], "turn-exit-unproven", "{turn}");
        assert_eq!(turn["reason"]["error"]["pgid"], group.pgid);
        assert_eq!(&turn["prior"], prior);
        group.assert_alive();
    }

    #[test]
    fn unproven_exit_keeps_wrapper_through_restarts() {
        let t = a_then_b("r1-unproven-exit");
        passes(&t, &[T0]);
        let asked = (PROFILE_A, "sess-a", WorkOutcome::Asked);
        record(&t, SEAT, "sess-a:turn-3", Some(asked));
        seed_working(&t, 2, &launch_record(&t, 2), 0);
        edit_file(&t, "telar.config.ts", ("mode: \"turn\"", "mode: \"live\""));
        let group = spawn_group();
        edit_seat(&t, |s| s["activePgid"] = json!(group.pgid));
        let before = files(&t);
        restarts(&t, &[T0 + 70_000, T0 + 80_000]);
        assert_eq!(files(&t)[0], before[0]);
        wrapper_over(&t, &before[1], &group);
        edit_seat(&t, |s| {
            drop(s.as_object_mut().unwrap().remove("activePgid"));
        });
        restarts(&t, &[T0 + 90_000]);
        wrapper_over(&t, &before[1], &group);
        group.end();
        restarts(&t, &[TB + 10_000, TB + 20_000]);
        assert_eq!(told(&t), (String::from("asked"), String::from("turn:3")));
        assert_eq!(files(&t)[0]["completedTurns"], 3);
        assert_eq!((ids(&t).len(), prompts(&t)), (3, [1, 1]));
    }

    fn slot_refused(t: &Team, (slot, at): (&Value, i64), detail: &str) {
        let turns = state_file(t, "turns", SEAT);
        fs::write(&turns, slot.to_string()).unwrap();
        let foreign = state_file(t, "turns", "s-000002");
        let read = || (fs::read_to_string(&turns).unwrap(), fs::read(&foreign).ok());
        let seat = || {
            let mut s = files(t)[0].clone();
            s.as_object_mut().unwrap().remove("completionConflict");
            s
        };
        let (bytes, seat_before) = (read(), seat());
        for err in restarts(t, &[at, at.saturating_add(10_000)]) {
            assert!(err.contains(&conflict_line(SEAT, detail)), "{err}");
            assert_eq!((read(), seat()), (bytes.clone(), seat_before.clone()));
            let marked = files(t)[0]["completionConflict"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(marked.contains(detail), "{marked}");
        }
    }

    fn wrapped(prior: &Value, pgid: u32) -> Value {
        let mut outer = prior.clone();
        outer["phase"] = json!("stuck");
        outer["reason"] = json!({ "kind": "turn-exit-unproven", "error": { "pgid": pgid } });
        outer["prior"] = prior.clone();
        outer
    }

    #[test]
    fn foreign_destination_never_written() {
        let (t, _, launch) = committed_a3("r1-foreign");
        seed_working(&t, 2, &launch, 1);
        edit_file(&t, "telar.config.ts", ("mode: \"turn\"", "mode: \"live\""));
        let group = spawn_group();
        edit_seat(&t, |s| s["activePgid"] = json!(group.pgid));
        let mut foreign = launch.clone();
        foreign["seat"] = json!("s-000002");
        let named = "its turn record names seat s-000002";
        slot_refused(&t, (&foreign, TA), named);
        assert!(!state_file(&t, "turns", "s-000002").exists());
        fs::write(state_file(&t, "turns", "s-000002"), "{\"kept\":true}").unwrap();
        slot_refused(&t, (&wrapped(&foreign, group.pgid), TA + 20_000), named);
        let nested = wrapped(&wrapped(&launch, group.pgid), group.pgid);
        slot_refused(
            &t,
            (&nested, TA + 40_000),
            "its turn record carries a malformed prior",
        );
        group.end();
        slot_refused(&t, (&wrapped(&foreign, 1), TA + 60_000), named);
        slot_refused(&t, (&foreign, TA + 80_000), named);
        assert_eq!(
            fs::read_to_string(state_file(&t, "turns", "s-000002")).unwrap(),
            "{\"kept\":true}"
        );
        assert_eq!((ids(&t).len(), prompts(&t)), (3, [2, 1]));
    }

    fn ended_pgid() -> u32 {
        let group = spawn_group();
        let pgid = group.pgid;
        group.end();
        pgid
    }

    #[test]
    fn exit_claim_outside_stuck_is_refused_and_restore_retries() {
        let (t, _, launch) = committed_a3("r1-not-stuck");
        seed_working(&t, 2, &launch, 1);
        edit_file(&t, "telar.config.ts", ("mode: \"turn\"", "mode: \"live\""));
        let pgid = ended_pgid();
        let mut woken = wrapped(&launch, pgid);
        woken["phase"] = json!("woken");
        let detail = "its unproven-exit record is not stuck";
        slot_refused(&t, (&woken, TA), detail);
        drop(woken.as_object_mut().unwrap().remove("prior"));
        slot_refused(&t, (&woken, TA + 20_000), detail);
        let turns = state_file(&t, "turns", SEAT);
        let wrapper = wrapped(&launch, pgid).to_string();
        fs::write(&turns, &wrapper).unwrap();
        let dir = turns.parent().unwrap();
        fs::set_permissions(dir, Permissions::from_mode(0o555)).unwrap();
        let mut failing = session(&t);
        let clock = ManualClock::new(TimestampMs::new(TA + 40_000));
        let failed = failing.run_pass_with_clock(&clock, &mut Vec::new());
        drop(failing);
        fs::set_permissions(dir, Permissions::from_mode(0o755)).unwrap();
        assert!(failed.is_err_and(|e| e.contains("STATE_ERROR")));
        assert_eq!(fs::read_to_string(&turns).unwrap(), wrapper);
        let err = passes(&t, &[TA + 50_000]);
        assert!(!err.contains("CONFLICT"), "{err}");
        let restored = read_json(&turns);
        assert!(restored.get("prior").is_none() && restored.get("reason").is_none());
        let all = [
            "sess-a:turn-1",
            "sess-b:turn-2",
            "sess-a:turn-3",
            "sess-a:turn-4",
        ];
        assert_eq!(
            (ids(&t), prompts(&t)),
            (all.map(String::from).to_vec(), [3, 1])
        );
        assert_eq!(files(&t)[0]["completedTurns"], 4);
    }

    #[test]
    fn priorless_wrapper_over_a_committed_turn_is_kept() {
        let turns = [ended("max_tokens", 100), ended("end_turn", 200)];
        let t = team("r1-priorless", &turns, None, 1);
        passes(&t, &[T0]);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
        let mut lone = wrapped(&launch_record(&t, 0), ended_pgid());
        drop(lone.as_object_mut().unwrap().remove("prior"));
        edit_seat(&t, |s| {
            s["completedTurns"] = json!(0);
            s["lastState"] = json!("working");
        });
        let detail = "its unproven-exit record keeps no prior turn";
        slot_refused(&t, (&lone, T0 + 10_000), detail);
        assert_eq!((ids(&t).len(), prompts(&t)), (1, [1, 0]));
    }

    #[test]
    fn conflict_keeps_legacy_runner_ref_until_migrated() {
        let turns = [ended("max_tokens", 100), ended("end_turn", 200)];
        let t = team("r1-legacy-ref", &turns, None, 1);
        let cfg = t.w.dir.join("a.json");
        edit_json(&cfg, |c| c["noSession"] = json!(true));
        passes(&t, &[T0]);
        assert_eq!(ids(&t), ["s-000001:turn-1"]);
        edit_seat(&t, |s| s["runnerRef"] = json!("sess-legacy"));
        let owned = read_json(&state_file(&t, "turns", SEAT));
        let mut foreign = owned.clone();
        foreign["seat"] = json!("s-000002");
        slot_refused(
            &t,
            (&foreign, T0 + 10_000),
            "its turn record names seat s-000002",
        );
        assert_eq!(files(&t)[0]["runnerRef"], "sess-legacy");
        fs::write(state_file(&t, "turns", SEAT), owned.to_string()).unwrap();
        edit_json(&cfg, |c| {
            drop(c.as_object_mut().unwrap().remove("noSession"));
        });
        let err = passes(&t, &[T0 + 600_000]);
        assert!(!err.contains("CONFLICT"), "{err}");
        let loads = calls(&t, "a", "session/load");
        assert_eq!(loads.last().unwrap()["session"], "sess-legacy", "{loads:?}");
        assert!(files(&t)[0].get("runnerRef").is_none());
    }

    #[test]
    fn busy_lock_defers_every_sweep_until_released() {
        let t = team("r1-busy-sweep", &[ended("end_turn", 100)], None, 1);
        passes(&t, &[T0]);
        fs::write(root_sentinel(&t, SEAT), SEAT).unwrap();
        close_seat(&t, SEAT);
        let lock = state_files(&t)
            .try_lock(&format!("seats/{SEAT}.lock"))
            .unwrap();
        assert!(lock.is_some());
        let kept = files(&t);
        passes(&t, &[T0 + 10_000]);
        assert_eq!(files(&t), kept);
        assert!(root_sentinel(&t, SEAT).exists());
        for dir in ["seats", "turns"] {
            fs::remove_file(state_file(&t, dir, SEAT)).unwrap();
        }
        passes(&t, &[T0 + 20_000]);
        assert!(root_sentinel(&t, SEAT).exists());
        drop(lock);
        passes(&t, &[T0 + 30_000]);
        let roots = t.w.xdg[2].join("telar/acme/seat-roots");
        assert!(!roots.join(SEAT).exists());
        assert!(
            !t.w.xdg[2]
                .join(format!("telar/acme/seats/{SEAT}.lock"))
                .exists()
        );
    }

    fn root_sentinel(t: &Team, seat: &str) -> PathBuf {
        t.w.xdg[2].join(format!("telar/acme/seat-roots/{seat}/work/sentinel.txt"))
    }

    #[test]
    fn blocked_root_preserved_other_seats_progress() {
        let t = team("r1-blocked-root", &[ended("end_turn", 100)], None, 2);
        passes(&t, &[T0]);
        for seat in [SEAT, "s-000002"] {
            fs::write(root_sentinel(&t, seat), seat).unwrap();
            close_seat(&t, seat);
        }
        let turns = state_file(&t, "turns", SEAT);
        let owned = fs::read_to_string(&turns).unwrap();
        fs::write(&turns, owned.replace(SEAT, "s-000002")).unwrap();
        let foreign = fs::read_to_string(&turns).unwrap();
        let named = conflict_line(SEAT, "its turn record names seat s-000002");
        for err in restarts(&t, &[T0 + 10_000, T0 + 20_000]) {
            assert!(err.contains(&named), "{err}");
            assert_eq!(fs::read_to_string(root_sentinel(&t, SEAT)).unwrap(), SEAT);
            assert_eq!(fs::read_to_string(&turns).unwrap(), foreign);
            assert!(!state_file(&t, "seats", "s-000002").exists());
            assert!(!root_sentinel(&t, "s-000002").exists());
        }
        fs::create_dir_all(root_sentinel(&t, "s-000002").parent().unwrap()).unwrap();
        fs::write(root_sentinel(&t, "s-000002"), "left").unwrap();
        fs::write(&turns, &owned).unwrap();
        let lock = state_files(&t)
            .try_lock(&format!("seats/{SEAT}.lock"))
            .unwrap();
        assert!(lock.is_some());
        let busy = passes(&t, &[T0 + 30_000]);
        drop(lock);
        assert!(!busy.contains("CONFLICT"), "{busy}");
        assert!(root_sentinel(&t, SEAT).exists());
        assert!(!root_sentinel(&t, "s-000002").exists());
        let err = passes(&t, &[T0 + 40_000]);
        assert!(!err.contains("CONFLICT"), "{err}");
        assert!(!root_sentinel(&t, SEAT).exists());
        assert!(!turns.exists() && !state_file(&t, "seats", SEAT).exists());
        assert_eq!(
            (seat_prompts(&t, SEAT), seat_prompts(&t, "s-000002")),
            (1, 1)
        );
    }

    fn corrupt_old_work(t: &Team) {
        let db = rusqlite::Connection::open(t.w.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
        let q = "SELECT name, sql FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'facts'";
        let mut stmt = db.prepare(q).unwrap();
        let triggers: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        drop(stmt);
        for (name, _) in &triggers {
            db.execute(&format!("DROP TRIGGER {name}"), []).unwrap();
        }
        let broke = "UPDATE facts SET payload = json_set(payload, '$.work_id', '') WHERE kind = 'work-recorded'";
        assert_eq!(db.execute(broke, []).unwrap(), 1);
        for (_, sql) in &triggers {
            db.execute(sql, []).unwrap();
        }
    }

    #[test]
    fn warm_idle_pass_reads_no_history() {
        let t = team("r1-warm-idle", &[ended("end_turn", 100)], None, 1);
        passes(&t, &[T0, T0 + 1_000]);
        let mut warm = session(&t);
        let mut err = Vec::new();
        pass(&t, (&mut warm, T0 + 2_000), &mut err);
        corrupt_old_work(&t);
        for step in 1..=5 {
            pass(&t, (&mut warm, T0 + 2_000 + step * 10_000), &mut err);
        }
        assert_eq!(prompts(&t), [1, 0]);
        assert!(
            String::from_utf8_lossy(&err).is_empty(),
            "{}",
            String::from_utf8_lossy(&err)
        );
        edit_seat(&t, |s| s["lastState"] = json!("working"));
        let clock = ManualClock::new(TimestampMs::new(T0 + 70_000));
        let forced = warm
            .run_pass_with_clock(&clock, &mut err)
            .err()
            .unwrap_or_default();
        let stderr = String::from_utf8_lossy(&err).into_owned();
        assert!(
            format!("{forced}{stderr}").contains("invalid work-recorded fact"),
            "{forced}\n{stderr}"
        );
        drop(warm);
    }
}
