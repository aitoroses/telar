#[cfg(test)]
mod tests {
    use crate::recovery_fixture::tests::{
        SEAT, T0, Team, assert_blocked, close_seat, committed_a3, ended, files, ids, passes,
        prompts, read_json, restarts, seat_prompts, seed_working, state_file, state_files, team,
        told, works,
    };
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::Write as _;
    use std::path::PathBuf;
    use std::thread;
    use telar_powers::files::HeldLock;

    const SEAT_2: &str = "s-000002";

    fn root_sentinel(t: &Team, seat: &str) -> PathBuf {
        t.w.xdg[2].join(format!("telar/acme/seat-roots/{seat}/work/sentinel.txt"))
    }

    fn mkfifo(path: &PathBuf) {
        assert_cmd::Command::new("mkfifo")
            .arg(path)
            .assert()
            .success();
    }

    fn seat_lock(t: &Team) -> Option<HeldLock> {
        state_files(t)
            .try_lock(&format!("seats/{SEAT}.lock"))
            .unwrap()
    }

    #[test]
    fn a_writer_arriving_during_the_sweep_read_finds_the_seat_held() {
        let t = team("r3-sweep-read", &[ended("end_turn", 100)], None, 1);
        passes(&t, &[T0]);
        fs::write(root_sentinel(&t, SEAT), SEAT).unwrap();
        close_seat(&t, SEAT);
        let seat_file = state_file(&t, "seats", SEAT);
        let saved = fs::read_to_string(&seat_file).unwrap();
        let mut launched = read_json(&seat_file);
        launched["launchUnresolved"] = json!(true);
        fs::remove_file(&seat_file).unwrap();
        mkfifo(&seat_file);
        let wrote = thread::scope(|s| {
            let host = s.spawn(|| passes(&t, &[T0 + 10_000]));
            let mut reading = OpenOptions::new().write(true).open(&seat_file).unwrap();
            let staged = seat_file.with_extension("staged");
            let busy = seat_lock(&t);
            let wrote = busy.is_some();
            let content = if wrote {
                launched.to_string()
            } else {
                saved.clone()
            };
            fs::write(&staged, content).unwrap();
            fs::rename(&staged, &seat_file).unwrap();
            drop(busy);
            reading.write_all(saved.as_bytes()).unwrap();
            drop(reading);
            assert!(!host.join().unwrap().contains("CONFLICT"));
            wrote
        });
        assert!(
            !wrote,
            "a writer took the seat lock while the sweep read its state"
        );
        assert!(!root_sentinel(&t, SEAT).exists());
        assert!(!seat_file.exists());
    }

    #[test]
    fn a_busy_seat_lock_defers_recovery_before_any_effect() {
        let (t, _, launch) = committed_a3("r3-busy-recovery");
        seed_working(&t, 2, &launch, 1);
        let before = files(&t);
        let lock = seat_lock(&t);
        assert!(lock.is_some());
        for err in restarts(&t, &[T0 + 100_000, T0 + 110_000]) {
            assert!(err.contains(&format!("seat {SEAT}: SEAT_BUSY")), "{err}");
            assert_eq!(files(&t), before);
            assert_eq!((ids(&t).len(), prompts(&t)), (3, [2, 1]));
        }
        drop(lock);
        let err = passes(&t, &[T0 + 120_000]);
        assert!(
            !err.contains("SEAT_BUSY") && !err.contains("CONFLICT"),
            "{err}"
        );
        assert_eq!(
            told(&t),
            (String::from("wake-failed"), String::from("turn:2"))
        );
        assert_eq!(files(&t)[0]["completedTurns"], 3);
    }

    #[test]
    fn a_missing_counter_after_a_committed_turn_keeps_a_closed_seat() {
        let t = team("r3-missing-counter", &[ended("end_turn", 100)], None, 1);
        passes(&t, &[T0]);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
        let seat_file = state_file(&t, "seats", SEAT);
        let mut state = read_json(&seat_file);
        drop(state.as_object_mut().unwrap().remove("completedTurns"));
        fs::write(&seat_file, state.to_string()).unwrap();
        fs::write(root_sentinel(&t, SEAT), SEAT).unwrap();
        close_seat(&t, SEAT);
        let before = files(&t);
        let detail = "turn 1 is committed as sess-a:turn-1 but the seat counts 0";
        for err in restarts(&t, &[T0 + 10_000, T0 + 20_000]) {
            assert_blocked(&t, &before, &err, detail);
            assert_eq!(fs::read_to_string(root_sentinel(&t, SEAT)).unwrap(), SEAT);
        }
        let mine = works(&t)
            .into_iter()
            .filter(|w| w["seat_id"] == SEAT)
            .count();
        assert_eq!((mine, seat_prompts(&t, SEAT)), (1, 1));
    }

    fn unsupported(t: &Team) -> (PathBuf, String) {
        let seat_file = state_file(t, "seats", SEAT);
        let mut state: Value = if seat_file.exists() {
            read_json(&seat_file)
        } else {
            json!({})
        };
        state["futureField"] = json!(1);
        let text = state.to_string();
        fs::create_dir_all(seat_file.parent().unwrap()).unwrap();
        fs::write(&seat_file, &text).unwrap();
        (seat_file, text)
    }

    fn assert_local(t: &Team, at_ms: &[i64], (seat_file, text): (&PathBuf, &str)) {
        let invalid = format!("seat {SEAT}: STATE_ERROR: invalid seat state seats/{SEAT}.json");
        for err in restarts(t, at_ms) {
            assert!(err.contains(&invalid), "{err}");
            assert_eq!(fs::read_to_string(seat_file).unwrap(), text);
        }
    }

    #[test]
    fn unsupported_seat_state_blocks_only_its_seat_across_restarts() {
        let t = team("r3-unsupported", &[ended("end_turn", 100)], None, 2);
        let (seat_file, text) = unsupported(&t);
        assert_local(&t, &[T0, T0 + 10_000], (&seat_file, &text));
        assert_eq!((seat_prompts(&t, SEAT), seat_prompts(&t, SEAT_2)), (0, 1));
        fs::write(&seat_file, "{}").unwrap();
        let err = passes(&t, &[T0 + 20_000]);
        assert!(!err.contains("STATE_ERROR"), "{err}");
        assert_eq!((seat_prompts(&t, SEAT), seat_prompts(&t, SEAT_2)), (1, 1));
        let (seat_file, text) = unsupported(&t);
        close_seat(&t, SEAT);
        close_seat(&t, SEAT_2);
        assert_local(&t, &[T0 + 30_000, T0 + 40_000], (&seat_file, &text));
        assert!(!state_file(&t, "seats", SEAT_2).exists());
        assert!(!root_sentinel(&t, SEAT_2).parent().unwrap().exists());
        assert!(root_sentinel(&t, SEAT).parent().unwrap().exists());
        let repaired = text.replace(",\"futureField\":1", "");
        assert_ne!(repaired, text);
        fs::write(&seat_file, repaired).unwrap();
        let err = passes(&t, &[T0 + 50_000]);
        assert!(!err.contains("STATE_ERROR"), "{err}");
        assert!(!seat_file.exists());
    }
}
