#[cfg(test)]
mod supervisor {
    use super::super::Supervisor;
    use super::super::tests::test_env;
    use crate::cli::lib::Streams;
    use crate::cli::lib::args::Format;
    use crate::cli::lib::config_update::cmd_update;
    use crate::cli::lib::crash_seam_test::crash_seam::{GateAt, GroupGoneGate, set_gate};
    use crate::cli::lib::home::{CliEnv, InstallationHome, PauseState};
    use crate::cli::lib::host::{HostMode, mint_clock_power};
    use crate::cli::lib::host_runner_test::unresolved_launch_crash::{
        work_recorded, write_named_team,
    };
    use crate::cli::lib::turn_pool::NewTurns;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use telar_powers::process::ExitCode;
    use telar_scratch::scratch;

    fn tick_due(sup: &mut Supervisor, name: &str) {
        if let Some(inst) = sup.instances.get_mut(name) {
            inst.next_due_ms = 0;
        }
        sup.tick_named(name, &mint_clock_power().unwrap());
    }

    fn register_gated_team(root: &Path, env: &CliEnv) -> (InstallationHome, PathBuf) {
        register_team(root, env, "acme")
    }

    fn register_team(root: &Path, env: &CliEnv, name: &str) -> (InstallationHome, PathBuf) {
        let team = root.join(name);
        fs::create_dir_all(&team).unwrap();
        let cnt = write_named_team(&team, name);
        let mut streams = Streams {
            out: &mut Vec::new(),
            err: &mut Vec::new(),
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve(name, env).unwrap();
        home.ensure_created(&team).unwrap();
        home.set_paused(PauseState::Active).unwrap();
        (home, cnt)
    }

    #[test]
    fn pause_mid_turn_keeps_the_turn_and_lock_and_resume_launches_no_second_turn() {
        let root = scratch("multi-host-pause-mid-turn").unwrap();
        let env = test_env(&root);
        let (home, cnt) = register_gated_team(&root, &env);
        let (reached, gone) = mpsc::channel();
        let (release, held) = mpsc::channel();
        set_gate(GroupGoneGate {
            at: GateAt::GroupGone,
            reached,
            release: held,
        });
        let mut sup = Supervisor::new();
        sup.sync_registered(&env, &mint_clock_power().unwrap())
            .unwrap();
        tick_due(&mut sup, "acme");
        gone.recv().unwrap();

        home.set_paused(PauseState::Paused).unwrap();
        tick_due(&mut sup, "acme");
        assert!(sup.instances.contains_key("acme"));
        assert!(home.state_dir.join("host.lock").exists());

        home.set_paused(PauseState::Active).unwrap();
        tick_due(&mut sup, "acme");
        assert_eq!(fs::read_to_string(&cnt).unwrap().trim(), "1");
        assert_eq!(work_recorded(&home), 0);

        release.send(()).unwrap();
        sup.policy.0 = HostMode::Once;
        tick_due(&mut sup, "acme");
        assert_eq!(work_recorded(&home), 1);
        assert_eq!(fs::read_to_string(&cnt).unwrap().trim(), "1");
    }

    #[test]
    fn an_instance_resumed_while_turns_are_held_starts_no_turn() {
        let root = scratch("multi-host-resume-during-hold").unwrap();
        let env = test_env(&root);
        let (_home_a, _cnt_a) = register_team(&root, &env, "acme");
        let (home_b, cnt_b) = register_team(&root, &env, "bravo");
        home_b.set_paused(PauseState::Paused).unwrap();
        let (reached, gone) = mpsc::channel();
        let (release, held) = mpsc::channel();
        set_gate(GroupGoneGate {
            at: GateAt::GroupGone,
            reached,
            release: held,
        });
        let mut sup = Supervisor::new();
        sup.sync_registered(&env, &mint_clock_power().unwrap())
            .unwrap();
        tick_due(&mut sup, "acme");
        gone.recv().unwrap();

        sup.policy.1 = NewTurns::Hold;
        home_b.set_paused(PauseState::Active).unwrap();
        sup.sync_registered(&env, &mint_clock_power().unwrap())
            .unwrap();
        tick_due(&mut sup, "bravo");
        assert!(sup.instances.contains_key("bravo"));
        assert!(
            !cnt_b.exists(),
            "a resumed instance started a turn during the hold"
        );
        release.send(()).unwrap();
    }

    #[test]
    fn conversation_multi_host_sibling_turns_progress_and_pause_closes_only_its_own_service() {
        use crate::cli::lib::exe_watch::ExecGate;
        use crate::cli::lib::home::{HOST_LOCK, files_for_dir};
        use crate::cli::lib::host::turns::conversation_host_test::kit::{
            ping, serve, socket, stalled,
        };
        use telar_scratch::socket_dir;
        let root = scratch("conv-multi").unwrap();
        let env = test_env(&root);
        let (home_a, _) = register_team(&root, &env, "acme");
        let (home_b, _) = register_team(&root, &env, "bravo");
        let mut sup = Supervisor::new();
        sup.policy = (HostMode::Once, NewTurns::Hold);
        sup.sync_registered(&env, &mint_clock_power().unwrap())
            .unwrap();
        tick_due(&mut sup, "acme");
        tick_due(&mut sup, "bravo");
        assert_eq!(work_recorded(&home_a) + work_recorded(&home_b), 0);
        let (a, b) = (
            socket_dir("conv-ma").unwrap(),
            socket_dir("conv-mb").unwrap(),
        );
        for (name, state) in [("acme", &a), ("bravo", &b)] {
            let inst = sup.instances.get_mut(name).unwrap();
            serve(inst.session.as_mut().unwrap(), state);
        }
        let stuck = stalled(&a);
        sup.policy.1 = NewTurns::Start;
        tick_due(&mut sup, "acme");
        tick_due(&mut sup, "bravo");
        assert_eq!((work_recorded(&home_a), work_recorded(&home_b)), (1, 1));
        assert!(!sup.park());
        home_a.set_paused(PauseState::Paused).unwrap();
        tick_due(&mut sup, "acme");
        assert!(!sup.instances.contains_key("acme"));
        assert!(!socket(&a).exists());
        let lock = files_for_dir(&home_a.state_dir).unwrap();
        assert!(!lock.is_locked(HOST_LOCK).unwrap());
        assert_eq!(ping(&b, "sibling"), "ok sibling\n");
        sup.close_conversation();
        assert!(!socket(&b).exists());
        drop(stuck);
    }
}
