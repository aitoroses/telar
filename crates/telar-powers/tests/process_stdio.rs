#[cfg(test)]
mod tests {
    use core::time::Duration;
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::process::{ProcessError, ProcessPower};
    use telar_scratch::scratch;

    fn process_power(allowed: Vec<AllowedCommand>) -> ProcessPower {
        let kind = PowerKind::Process {
            allowed_execs: allowed,
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        ProcessPower::from_grant(grant).unwrap()
    }

    fn sh_args(script: &str) -> Vec<String> {
        vec![String::from("-c"), script.to_owned()]
    }

    #[test]
    fn process_power_allows_granted_command_and_exchanges_stdio_lines() {
        let args = sh_args(
            "echo '{\"type\":\"declare\"}'; while IFS= read -r line; do printf 'echo:%s\\n' \"$line\"; done",
        );
        let cmd = AllowedCommand::new("/bin/sh", args.clone()).unwrap();
        let power = process_power(vec![cmd]);
        let mut child = power.spawn_stdio("/bin/sh", &args).unwrap();
        assert_eq!(
            child.read_line().unwrap().as_deref(),
            Some("{\"type\":\"declare\"}")
        );
        child.write_line("{\"id\":\"s-1\"}").unwrap();
        assert_eq!(
            child.read_line().unwrap().as_deref(),
            Some("echo:{\"id\":\"s-1\"}")
        );
        assert_eq!(child.close_stdin_and_wait().unwrap(), 0);
    }

    #[test]
    fn process_power_refuses_ungranted_executable_or_args_without_spawning() {
        let dir = scratch("proc-refuse").unwrap();
        let canary = dir.join("should-not-exist");
        let granted_args = sh_args("echo ok");
        let cmd = AllowedCommand::new("/bin/sh", granted_args).unwrap();
        let power = process_power(vec![cmd]);

        let ungranted_args = sh_args(&format!("touch '{}'", canary.display()));
        let err = power.spawn_stdio("/bin/sh", &ungranted_args).unwrap_err();
        assert!(matches!(err, ProcessError::CommandNotGranted { .. }));
        assert!(!canary.exists());

        let err2 = power.spawn_stdio("/usr/bin/env", &[]).unwrap_err();
        assert!(matches!(err2, ProcessError::CommandNotGranted { .. }));
    }

    #[test]
    fn process_power_enforces_timeout_and_captures_stderr() {
        let args = sh_args("echo 'hanging plugin' >&2; sleep 30");
        let cmd = AllowedCommand::new("/bin/sh", args.clone()).unwrap();
        let power = process_power(vec![cmd]);
        let mut child = power.spawn_stdio("/bin/sh", &args).unwrap();
        let err = child
            .read_line_timeout(Duration::from_millis(150))
            .unwrap_err();
        let ProcessError::TimedOut { stderr, .. } = err else {
            panic!("expected TimedOut, got {err:?}");
        };
        assert!(stderr.contains("hanging plugin"), "stderr was {stderr:?}");
    }

    #[test]
    fn process_power_reports_crash_with_exit_code_and_stderr_and_rejects_multiline() {
        let crash_args = sh_args("echo 'fatal boom' >&2; exit 42");
        let ok_args = sh_args("cat");
        let power = process_power(vec![
            AllowedCommand::new("/bin/sh", crash_args.clone()).unwrap(),
            AllowedCommand::new("/bin/sh", ok_args.clone()).unwrap(),
        ]);

        let mut crashed = power.spawn_stdio("/bin/sh", &crash_args).unwrap();
        let err = crashed.read_line().unwrap_err();
        let ProcessError::Crashed { exit_code, stderr } = err else {
            panic!("expected Crashed, got {err:?}");
        };
        assert_eq!(exit_code, Some(42));
        assert!(stderr.contains("fatal boom"), "stderr was {stderr:?}");

        let mut ok_proc = power.spawn_stdio("/bin/sh", &ok_args).unwrap();
        assert!(matches!(
            ok_proc.write_line("line1\nline2").unwrap_err(),
            ProcessError::InvalidLine { .. }
        ));
        assert_eq!(ok_proc.close_stdin_and_wait().unwrap(), 0);
    }
}
