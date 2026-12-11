#[cfg(test)]
mod tests {
    use crate::host_runners::tests::{TWO_CASES, World, init, write_agent};
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    fn hosted(tag: &str) -> World {
        let w = World::new(tag);
        write_agent(&w);
        init(&w, TWO_CASES, " as never");
        resume(&w);
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        w
    }

    fn resume(w: &World) {
        let out = w.telar().args(["resume", "acme"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }

    fn retire(w: &World, instance: &str) -> (i32, String, String) {
        let out = w.telar().args(["retire", instance]).output().unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (
            out.status.code().unwrap(),
            text(&out.stdout),
            text(&out.stderr),
        )
    }

    fn config_root(w: &World) -> PathBuf {
        w.xdg[0].join("telar")
    }

    fn host_json(w: &World) -> Option<Value> {
        let raw = fs::read_to_string(config_root(w).join("acme/host.json")).ok()?;
        Some(serde_json::from_str(&raw).unwrap())
    }

    fn archived(w: &World) -> Vec<String> {
        let Ok(dirs) = fs::read_dir(config_root(w).join("_archive")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = dirs
            .map(|d| d.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn ends(w: &World) -> Vec<String> {
        w.log_text()
            .lines()
            .filter(|l| l.starts_with("END "))
            .map(ToOwned::to_owned)
            .collect()
    }

    fn listed(w: &World) -> Value {
        let out = w
            .telar()
            .args(["check", "--all", "--json"])
            .output()
            .unwrap();
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        report["instances"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["instance"].clone())
            .collect()
    }

    #[test]
    fn retire_ends_every_seat_archives_the_config_and_keeps_a_replayable_trail() {
        let w = hosted("retire-happy");
        assert_eq!(listed(&w), json!(["acme"]));
        let (code, out, err) = retire(&w, "acme");
        assert_eq!(code, 0, "{out}{err}");
        assert!(out.starts_with("PAUSED acme\nCLOSED s-000001\nCLOSED s-000002\nRETIRED acme "));
        assert_eq!(
            ends(&w),
            [
                "END ref=thread-1 seat=s-000001",
                "END ref=thread-2 seat=s-000002"
            ]
        );
        let archive = archived(&w);
        assert_eq!(archive.len(), 1);
        assert!(archive[0].starts_with("acme-20"), "{archive:?}");
        assert!(
            out.trim_end()
                .ends_with(&format!("_archive/{}", archive[0]))
        );
        assert!(
            config_root(&w)
                .join("_archive")
                .join(&archive[0])
                .join("host.json")
                .exists()
        );
        assert!(host_json(&w).is_none());
        assert_eq!(listed(&w), json!([]));
        assert!(w.xdg[1].join("telar/acme/trail.sqlite").exists());
        let replay = w.telar().args(["-i", "acme", "replay"]).output().unwrap();
        let replay = String::from_utf8_lossy(&replay.stdout).into_owned();
        assert!(replay.starts_with("REPLAY_OK acme"), "{replay}");

        let (code, out, err) = retire(&w, "acme");
        assert_eq!(
            (code, out.as_str()),
            (0, "RETIRED acme (already)\n"),
            "{err}"
        );
        assert_eq!(archived(&w), archive);
        assert_eq!(ends(&w).len(), 2);
    }

    #[test]
    fn a_failing_runner_end_stops_retire_before_it_unregisters_and_a_rerun_completes() {
        let w = hosted("retire-failend");
        fs::write(&w.fail, "end:thread-1\n").unwrap();
        let (code, out, err) = retire(&w, "acme");
        assert_eq!(code, 1, "{out}{err}");
        assert!(
            out.starts_with("PAUSED acme\nCLOSED s-000002\nerror: "),
            "{out}"
        );
        assert!(err.contains("seat s-000001"), "{err}");
        assert!(
            out.contains("RETIRE_SEATS_OPEN") && out.contains("seats s-000001 of acme"),
            "{out}"
        );
        assert_eq!(host_json(&w).unwrap()["paused"], json!(true));
        assert_eq!(archived(&w), Vec::<String>::new());

        fs::remove_file(&w.fail).unwrap();
        let (code, out, err) = retire(&w, "acme");
        assert_eq!(code, 0, "{out}{err}");
        assert!(
            out.starts_with("PAUSED acme\nCLOSED s-000001\nRETIRED acme "),
            "{out}"
        );
        assert!(host_json(&w).is_none());
        assert_eq!(archived(&w).len(), 1);
    }

    #[test]
    fn retire_settles_seats_whose_runner_reports_already_ended_or_succeeds_idempotently() {
        let w = hosted("retire-already-ended");
        fs::write(&w.fail, "poll:thread-1\nend-gone:thread-1\npoll:thread-2\n").unwrap();
        let (code, out, err) = retire(&w, "acme");
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        assert!(
            out.starts_with("PAUSED acme\nCLOSED s-000001\nCLOSED s-000002\nRETIRED acme "),
            "{out}"
        );
        assert!(w.log_text().contains("END_GONE ref=thread-1 seat=s-000001"));
        assert!(w.log_text().contains("END ref=thread-2 seat=s-000002"));
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
        assert_eq!(w.seat_trail_ref("s-000002"), Value::Null);
        assert_eq!(w.payloads("seat-closed").len(), 2);
        assert!(!w.xdg[2].join("telar/acme/turns/s-000001.json").exists());
        assert!(!w.xdg[2].join("telar/acme/turns/s-000002.json").exists());
        assert!(host_json(&w).is_none());
        assert_eq!(archived(&w).len(), 1);
        let replay = w.telar().args(["-i", "acme", "replay"]).output().unwrap();
        let replay = String::from_utf8_lossy(&replay.stdout).into_owned();
        assert!(replay.starts_with("REPLAY_OK acme"), "{replay}");
    }

    #[test]
    fn host_seat_end_settles_seats_whose_runner_reports_already_ended_or_succeeds_idempotently() {
        let w = hosted("host-already-ended");
        w.finish("s-000001", "c-000001");
        w.finish("s-000002", "c-000002");
        fs::write(&w.fail, "end-gone:thread-1\n").unwrap();
        let stderr = w.host_once_stderr();
        assert_eq!(stderr, "");
        assert!(w.log_text().contains("END_GONE ref=thread-1 seat=s-000001"));
        assert!(w.log_text().contains("END ref=thread-2 seat=s-000002"));
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
        assert_eq!(w.seat_trail_ref("s-000002"), Value::Null);
        assert_eq!(w.payloads("seat-closed").len(), 2);
        assert!(!w.xdg[2].join("telar/acme/turns/s-000001.json").exists());
        assert!(!w.xdg[2].join("telar/acme/turns/s-000002.json").exists());
        assert_eq!(w.host_once_stderr(), "");
        let replay = w.telar().args(["replay"]).output().unwrap();
        let replay = String::from_utf8_lossy(&replay.stdout).into_owned();
        assert!(replay.starts_with("REPLAY_OK acme"), "{replay}");
    }

    #[test]
    fn retire_still_refuses_with_retire_seats_open_when_runner_end_returns_runner_error() {
        let w = hosted("retire-runner-error");
        fs::write(&w.fail, "end-err:thread-1\nend-gone:thread-2\n").unwrap();
        let (code, out, err) = retire(&w, "acme");
        assert_eq!(code, 1, "{out}{err}");
        assert!(
            out.starts_with("PAUSED acme\nCLOSED s-000002\nerror: "),
            "{out}"
        );
        assert!(
            err.contains("seat s-000001") && err.contains("RUNNER_ERROR"),
            "{err}"
        );
        assert!(
            out.contains("RETIRE_SEATS_OPEN") && out.contains("seats s-000001 of acme"),
            "{out}"
        );
        assert_eq!(w.seat_trail_ref("s-000001"), json!("thread-1"));
        assert_eq!(w.seat_trail_ref("s-000002"), Value::Null);
        assert_eq!(host_json(&w).unwrap()["paused"], json!(true));
        assert_eq!(archived(&w), Vec::<String>::new());
    }

    #[test]
    fn runner_already_ended_is_not_swallowed_on_wake() {
        let w = World::new("wake-already-ended");
        write_agent(&w);
        init(&w, TWO_CASES, " as never");
        fs::write(&w.fail, "wake-new-gone:s-000001\n").unwrap();
        let stderr = w.host_once_stderr();
        assert!(
            stderr.contains("seat s-000001") && stderr.contains("RUNNER_ALREADY_ENDED"),
            "{stderr}"
        );
        assert_eq!(w.seat_trail_ref("s-000001"), Value::Null);
        assert_eq!(w.seat_trail_ref("s-000002"), json!("thread-2"));
    }

    fn host_from(w: &World) {
        write_agent(w);
        init(w, TWO_CASES, " as never");
        resume(w);
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
    }

    fn refused_and_untouched(w: &World) {
        let trail = w.xdg[1].join("telar/acme/trail.sqlite");
        let before = fs::read(&trail).unwrap();
        let (code, out, err) = retire(w, "acme");
        assert_eq!((code, err.as_str()), (1, ""), "{out}");
        assert!(out.contains("RETIRE_HOME_OVERLAP"), "{out}");
        assert_eq!(host_json(w).unwrap().get("paused"), None);
        assert!(archived(w).is_empty() && ends(w).is_empty());
        assert_eq!(fs::read(&trail).unwrap(), before);
        assert_eq!(listed(w), json!(["acme"]));
        let replay = w.telar().args(["-i", "acme", "replay"]).output().unwrap();
        let replay = String::from_utf8_lossy(&replay.stdout).into_owned();
        assert!(replay.starts_with("REPLAY_OK acme"), "{replay}");
    }

    #[test]
    fn retire_refuses_a_data_home_shared_with_the_config_home() {
        let mut w = World::new("retire-shared");
        w.xdg[1] = w.xdg[0].clone();
        host_from(&w);
        refused_and_untouched(&w);
    }

    #[test]
    fn retire_refuses_a_state_home_that_links_into_the_config_home() {
        let w = World::new("retire-statelink");
        let inside = config_root(&w).join("acme/state");
        fs::create_dir_all(&inside).unwrap();
        symlink(&inside, &w.xdg[2]).unwrap();
        host_from(&w);
        refused_and_untouched(&w);
    }

    #[test]
    fn retire_refuses_a_checkout_reached_through_a_link_into_the_config_home() {
        let w = World::new("retire-checkout");
        host_from(&w);
        let inside = config_root(&w).join("acme/checkout");
        fs::rename(&w.dir, &inside).unwrap();
        symlink(&inside, &w.dir).unwrap();
        refused_and_untouched(&w);
        assert!(inside.join("telar.config.ts").is_file());
    }

    #[test]
    fn retire_refuses_a_data_home_spelled_through_the_config_home_with_dot_dot() {
        let mut w = World::new("retire-dotdot");
        fs::create_dir_all(config_root(&w).join("acme")).unwrap();
        w.xdg[1] = config_root(&w).join("acme/../../../data");
        host_from(&w);
        refused_and_untouched(&w);
    }

    #[test]
    fn retire_refuses_a_case_variant_spelling_of_the_config_home() {
        let mut w = World::new("retire-casevariant");
        fs::create_dir_all(&w.xdg[0]).unwrap();
        let variant = w.xdg[0].with_file_name("CFG");
        if !variant.exists() {
            return;
        }
        w.xdg[1] = variant;
        host_from(&w);
        refused_and_untouched(&w);
    }

    #[test]
    fn retire_refuses_a_config_home_on_the_trail_lookup_path_and_changes_nothing() {
        let w = World::new("retire-alias");
        let (link, external) = (
            config_root(&w).join("acme/data"),
            w.dir.parent().unwrap().join("external"),
        );
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::create_dir_all(&external).unwrap();
        symlink(&external, &link).unwrap();
        symlink(&link, &w.xdg[1]).unwrap();
        host_from(&w);
        assert!(external.join("telar/acme/trail.sqlite").is_file());
        refused_and_untouched(&w);
    }

    fn nested_relative_links(base: &Path, depth: usize) -> (PathBuf, PathBuf) {
        let (mut lexical, mut real) = (base.to_path_buf(), base.to_path_buf());
        for level in 1..=depth {
            let target = format!("b{level}");
            fs::create_dir_all(real.join(&target)).unwrap();
            symlink(&target, real.join(format!("a{level}"))).unwrap();
            lexical.push(format!("a{level}"));
            real.push(target);
        }
        (lexical, real)
    }

    fn state_home_through_nested_links(w: &mut World, tag: &str, target: &Path) {
        let base = w.dir.parent().unwrap().join(tag);
        let (lexical, real) = nested_relative_links(&base, 6);
        symlink(target, real.join("state")).unwrap();
        w.xdg[2] = lexical.join("state");
    }

    #[test]
    fn retire_refuses_a_state_home_reached_into_the_config_home_through_nested_relative_links() {
        let mut w = World::new("retire-nested-overlap");
        let inside = config_root(&w).join("acme/state");
        fs::create_dir_all(&inside).unwrap();
        state_home_through_nested_links(&mut w, "links", &inside);
        host_from(&w);
        assert!(inside.join("telar/acme").is_dir());
        refused_and_untouched(&w);
    }

    #[test]
    fn retire_completes_with_a_state_home_reached_elsewhere_through_nested_relative_links() {
        let mut w = World::new("retire-nested-apart");
        let outside = w.dir.parent().unwrap().join("state-real");
        fs::create_dir_all(&outside).unwrap();
        state_home_through_nested_links(&mut w, "links", &outside);
        host_from(&w);
        let (code, out, err) = retire(&w, "acme");
        assert_eq!(code, 0, "{out}{err}");
        assert!(out.contains("\nRETIRED acme "), "{out}");
        assert!(host_json(&w).is_none());
        assert_eq!(archived(&w).len(), 1);
        assert!(outside.join("telar/acme").is_dir());
        assert!(w.xdg[1].join("telar/acme/trail.sqlite").exists());
    }

    #[test]
    fn retire_refuses_a_config_home_that_is_a_symlink() {
        let w = World::new("retire-cfglink");
        host_from(&w);
        let (home, real) = (config_root(&w).join("acme"), w.xdg[0].join("real-acme"));
        fs::rename(&home, &real).unwrap();
        symlink(&real, &home).unwrap();
        let (code, out, err) = retire(&w, "acme");
        assert_eq!((code, err.as_str()), (1, ""), "{out}");
        assert!(
            out.contains("RETIRE_HOME_OVERLAP") && out.contains("is reached through a symlink"),
            "{out}"
        );
        assert!(
            fs::symlink_metadata(&home)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(archived(&w).is_empty() && ends(&w).is_empty());
    }

    #[test]
    fn retire_refuses_a_seat_an_unknown_instance_and_a_running_host_and_changes_nothing() {
        let w = hosted("retire-refusals");
        let seat = w
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["retire", "acme"])
            .output()
            .unwrap();
        assert_eq!(seat.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&seat.stdout).contains("SEAT_VIEW_REFUSED"));

        let (code, out, _) = retire(&w, "nobody");
        assert_eq!(code, 1);
        assert!(out.contains("UNKNOWN_INSTANCE"), "{out}");

        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(w.xdg[2].join("telar/acme/host.lock"))
            .unwrap();
        lock.lock().unwrap();
        let (code, out, _) = retire(&w, "acme");
        assert_eq!(code, 1);
        assert!(out.contains("HOST_RUNNING"), "{out}");
        drop(lock);

        assert_eq!(host_json(&w).unwrap().get("paused"), None);
        assert!(archived(&w).is_empty() && ends(&w).is_empty());
    }
}
