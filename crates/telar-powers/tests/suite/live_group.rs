#[cfg(test)]
mod tests {
    use core::time::Duration;
    use std::thread;
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::process::{
        GrantedStdioProcess, GroupExit, LinePoll, ProcessError, ProcessPower, is_pgid_gone,
    };

    const ZOMBIE_KEEPER_PY: &str = "import os, signal, sys\nc = os.fork()\nif c == 0:\n    signal.pause()\n    os._exit(0)\nos.setpgid(c, int(sys.argv[1]))\nprint('joined', flush=True)\nsys.stdin.read()\nos.waitpid(c, 0)\n";
    const LATE_JOINER_PY: &str = "import os, sys\nos.setpgid(0, int(sys.argv[1]))\nprint('in', flush=True)\nfor line in sys.stdin:\n    print(line.strip(), flush=True)\n";

    fn spawn(executable: &str, args: &[String]) -> GrantedStdioProcess {
        let kind = PowerKind::Process {
            allowed_execs: vec![AllowedCommand::new(executable, args.to_vec()).unwrap()],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        power.spawn_stdio(executable, args).unwrap()
    }

    fn spawn_py(script: &str, pgid: u32) -> GrantedStdioProcess {
        let args = vec![String::from("-c"), script.to_owned(), pgid.to_string()];
        spawn("python3", &args)
    }

    fn poll_until_done(
        mut adapter: GrantedStdioProcess,
    ) -> (Result<LinePoll, ProcessError>, GrantedStdioProcess) {
        loop {
            match adapter.poll_line_until_teardown(Duration::from_millis(25)) {
                Ok(LinePoll::Pending) => {}
                polled => return (polled, adapter),
            }
        }
    }

    #[test]
    fn acp_stalled_adapter_teardown_signals_only_live_handle() {
        let stalled = vec![String::from("-c"), String::from("exec cat >/dev/null")];
        let adapter = spawn("/bin/sh", &stalled);
        let pgid = adapter.pgid().unwrap();
        let live = adapter.group_handle();
        let mut keeper = spawn_py(ZOMBIE_KEEPER_PY, pgid);
        assert_eq!(keeper.read_line().unwrap().as_deref(), Some("joined"));
        let worker = thread::spawn(move || poll_until_done(adapter));

        assert_eq!(live.exit(), None);
        assert!(live.kill());
        let (polled, adapter) = worker.join().unwrap();
        assert!(
            matches!(polled, Err(ProcessError::Crashed { .. })),
            "{polled:?}"
        );
        assert_eq!(adapter.pgid(), None);
        assert_eq!(live.exit(), Some(GroupExit::Unproven));
        assert!(!is_pgid_gone(pgid), "the zombie keeps group {pgid} alive");

        let mut joiner = spawn_py(LATE_JOINER_PY, pgid);
        assert_eq!(joiner.read_line().unwrap().as_deref(), Some("in"));
        assert!(live.kill());
        assert_eq!(live.exit(), Some(GroupExit::Unproven));
        drop(adapter);
        joiner.write_line("ping").unwrap();
        assert_eq!(joiner.read_line().unwrap().as_deref(), Some("ping"));

        assert_eq!(joiner.close_stdin_and_wait().unwrap().exit_code(), 0);
        assert_eq!(keeper.close_stdin_and_wait().unwrap().exit_code(), 0);
        assert!(is_pgid_gone(pgid));
    }
}
