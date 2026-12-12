#[cfg(test)]
mod pool {
    use crate::cli::lib::home::InstallationHome;
    use crate::cli::lib::host::{HostSession, ensure_trail_initialized, load_host_state};
    use crate::cli::lib::host_runner_test::unresolved_launch_crash::{
        gated_team, hold_after_group_gone, session_pass, test_cli_env, work_recorded,
    };
    use serde_json::json;
    use std::fs;
    use std::path::Path;
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::scratch;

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
    fn a_config_saved_after_the_defer_check_is_not_loaded_while_a_turn_runs() {
        let root = scratch("host-reload-window").unwrap();
        let env = test_cli_env(&root);
        let (team, home, _cnt) = gated_team(&root, &env);
        let (gone, release) = hold_after_group_gone();
        let mut session = open_session(&team, &home);
        session_pass(&mut session, 1_797_069_600_000);
        gone.recv().unwrap();
        let seen = root.join("seen");
        fs::create_dir_all(&seen).unwrap();
        for entry in fs::read_dir(&team).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                fs::copy(&path, seen.join(path.file_name().unwrap())).unwrap();
            }
        }
        session.loaded.config.checkout_dir = seen;
        let cfg = fs::read_to_string(team.join("telar.config.ts")).unwrap();
        let (head, _) = cfg.split_once("worker: {").unwrap();
        let manual = format!("{head}worker: {{ manual: true }} }} }} }} as never);\n");
        fs::write(team.join("telar.config.ts"), manual).unwrap();

        pass(&mut session, 1_797_069_605_000);
        release.send(()).unwrap();
        let mut session = session.join_turns();
        pass(&mut session, 1_797_069_610_000);
        assert_eq!(work_recorded(&home), 1);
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
        session.fail_pass(&clock, &mut err).unwrap();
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
}
