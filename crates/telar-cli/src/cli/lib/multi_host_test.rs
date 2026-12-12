#[cfg(test)]
mod supervisor {
    use super::super::Supervisor;
    use super::super::tests::test_env;
    use crate::cli::lib::Streams;
    use crate::cli::lib::args::Format;
    use crate::cli::lib::config_update::cmd_update;
    use crate::cli::lib::home::{CliEnv, InstallationHome, PauseState};
    use crate::cli::lib::host::{HostMode, HostSession, mint_clock_power};
    use crate::cli::lib::host_runner_test::crash_seam::{GroupGoneGate, set_gate};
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
            reached,
            release: held,
        });
        let mut sup = Supervisor::new(HostMode::Loop);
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
        let inst = sup.instances.get_mut("acme").unwrap();
        inst.session = inst.session.take().map(HostSession::join_turns);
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
            reached,
            release: held,
        });
        let mut sup = Supervisor::new(HostMode::Loop);
        sup.sync_registered(&env, &mint_clock_power().unwrap())
            .unwrap();
        tick_due(&mut sup, "acme");
        gone.recv().unwrap();

        sup.hold_turns(NewTurns::Hold);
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
}
