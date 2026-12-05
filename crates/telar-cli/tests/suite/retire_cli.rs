#[cfg(test)]
mod tests {
    use crate::host_runners::tests::{TWO_CASES, World, init, write_agent};
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    fn hosted(tag: &str) -> World {
        let w = World::new(tag);
        write_agent(&w);
        init(&w, TWO_CASES, " as never");
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        w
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
        let out = w.telar().args(["check", "--all"]).output().unwrap();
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
        assert_eq!(out, "PAUSED acme\nCLOSED s-000002\n");
        assert!(err.contains("seat s-000001"), "{err}");
        assert!(
            err.contains("RETIRE_SEATS_OPEN") && err.contains("seats s-000001 of acme"),
            "{err}"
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
    fn retire_refuses_a_config_home_that_holds_the_trail_and_changes_nothing() {
        let w = World::new("retire-overlap");
        symlink(&w.xdg[0], &w.xdg[1]).unwrap();
        write_agent(&w);
        init(&w, TWO_CASES, " as never");
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        let (code, out, err) = retire(&w, "acme");
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        assert!(
            err.contains("RETIRE_HOME_OVERLAP") && err.contains("cfg/telar/acme"),
            "{err}"
        );
        assert_eq!(host_json(&w).unwrap().get("paused"), None);
        assert!(archived(&w).is_empty() && ends(&w).is_empty());
        assert_eq!(listed(&w), json!(["acme"]));
        let replay = w.telar().args(["-i", "acme", "replay"]).output().unwrap();
        let replay = String::from_utf8_lossy(&replay.stdout).into_owned();
        assert!(replay.starts_with("REPLAY_OK acme"), "{replay}");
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
        write_agent(&w);
        init(&w, TWO_CASES, " as never");
        fs::write(&w.mode, "working").unwrap();
        w.host_once();
        assert!(external.join("telar/acme/trail.sqlite").is_file());
        let (code, out, err) = retire(&w, "acme");
        assert_eq!((code, out.as_str()), (1, ""), "{err}");
        assert!(err.contains("RETIRE_HOME_OVERLAP"), "{err}");
        assert_eq!(host_json(&w).unwrap().get("paused"), None);
        assert!(archived(&w).is_empty() && ends(&w).is_empty());
        let replay = w.telar().args(["-i", "acme", "replay"]).output().unwrap();
        let replay = String::from_utf8_lossy(&replay.stdout).into_owned();
        assert!(replay.starts_with("REPLAY_OK acme"), "{replay}");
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
        assert!(String::from_utf8_lossy(&seat.stderr).contains("SEAT_VIEW_REFUSED"));

        let (code, _, err) = retire(&w, "nobody");
        assert_eq!(code, 1);
        assert!(err.contains("UNKNOWN_INSTANCE"), "{err}");

        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(w.xdg[2].join("telar/acme/host.lock"))
            .unwrap();
        lock.lock().unwrap();
        let (code, _, err) = retire(&w, "acme");
        assert_eq!(code, 1);
        assert!(err.contains("HOST_RUNNING"), "{err}");
        drop(lock);

        assert_eq!(host_json(&w).unwrap().get("paused"), None);
        assert!(archived(&w).is_empty() && ends(&w).is_empty());
    }
}
