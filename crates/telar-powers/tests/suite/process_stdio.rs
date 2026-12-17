#[cfg(test)]
mod tests {
    use core::time::Duration;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::ExitCode;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Instant;
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::files::{FilesPower, UnixPeer};
    use telar_powers::process::{
        CallDeadline, CommandRequest, LinePoll, ProcessError, ProcessPower, StdioRequest,
        Stopwatch, is_pgid_gone,
    };
    use telar_scratch::{scratch, socket_dir};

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
        let shutdown = child.close_stdin_and_wait().unwrap();
        assert_eq!(shutdown.exit_code(), 0);
        assert_eq!(shutdown.trailing_stdout(), Vec::<String>::new());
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
        let args = sh_args("echo 'hanging plugin' >&2; echo ready; read -r line");
        let cmd = AllowedCommand::new("/bin/sh", args.clone()).unwrap();
        let power = process_power(vec![cmd]);
        let mut child = power.spawn_stdio("/bin/sh", &args).unwrap();
        assert_eq!(child.read_line().unwrap().as_deref(), Some("ready"));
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
        assert_eq!(ok_proc.close_stdin_and_wait().unwrap().exit_code(), 0);
    }

    #[test]
    fn f2_requires_trailing_lf_and_returns_trailing_stdout_on_shutdown() {
        let no_lf = sh_args("printf '{\"type\":\"declare\"}'");
        let trailing = sh_args("cat >/dev/null; echo 'trailing-frame'");
        let bad_trailing = sh_args("cat >/dev/null; printf 'unterminated'");
        let power = process_power(vec![
            AllowedCommand::new("/bin/sh", no_lf.clone()).unwrap(),
            AllowedCommand::new("/bin/sh", trailing.clone()).unwrap(),
            AllowedCommand::new("/bin/sh", bad_trailing.clone()).unwrap(),
        ]);

        let mut p1 = power.spawn_stdio("/bin/sh", &no_lf).unwrap();
        let err = p1.read_line().unwrap_err();
        assert!(
            matches!(err, ProcessError::Io { ref message, .. } if message.contains("LF")),
            "got: {err:?}"
        );

        let p2 = power.spawn_stdio("/bin/sh", &trailing).unwrap();
        let shutdown = p2.close_stdin_and_wait().unwrap();
        assert_eq!(shutdown.exit_code(), 0);
        assert_eq!(shutdown.trailing_stdout(), ["trailing-frame"]);

        let p3 = power.spawn_stdio("/bin/sh", &bad_trailing).unwrap();
        let err3 = p3.close_stdin_and_wait().unwrap_err();
        assert!(
            matches!(err3, ProcessError::Io { ref message, .. } if message.contains("LF")),
            "got: {err3:?}"
        );
    }

    #[test]
    fn f4_eof_and_shutdown_respect_deadline_even_when_child_sleeps() {
        let close_stdout = sh_args("exec 1>&-; sleep 30");
        let close_both = sh_args("exec 1>&- 2>&-; sleep 30");
        let power = process_power(vec![
            AllowedCommand::new("/bin/sh", close_stdout.clone()).unwrap(),
            AllowedCommand::new("/bin/sh", close_both.clone()).unwrap(),
        ]);

        let start = Instant::now();
        let mut p1 = power.spawn_stdio("/bin/sh", &close_stdout).unwrap();
        let err1 = p1
            .read_line_timeout(Duration::from_millis(150))
            .unwrap_err();
        assert!(matches!(err1, ProcessError::TimedOut { .. }), "{err1:?}");
        assert!(start.elapsed() < Duration::from_secs(2));

        let start2 = Instant::now();
        let mut p2 = power.spawn_stdio("/bin/sh", &close_both).unwrap();
        let err2 = p2
            .read_line_timeout(Duration::from_millis(150))
            .unwrap_err();
        assert!(matches!(err2, ProcessError::TimedOut { .. }), "{err2:?}");
        assert!(start2.elapsed() < Duration::from_secs(2));

        let start3 = Instant::now();
        let p3 = power.spawn_stdio("/bin/sh", &close_both).unwrap();
        let err3 = p3
            .close_stdin_and_wait_timeout(Duration::from_millis(150))
            .unwrap_err();
        assert!(matches!(err3, ProcessError::TimedOut { .. }), "{err3:?}");
        assert!(start3.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn f4_write_line_before_bounds_slow_stdin_reader_and_expired_deadline() {
        let sleeper = sh_args("sleep 30");
        let power = process_power(vec![
            AllowedCommand::new("/bin/sh", sleeper.clone()).unwrap(),
        ]);
        let big = "a".repeat(262_144);

        let start = Instant::now();
        let mut proc_slow = power.spawn_stdio("/bin/sh", &sleeper).unwrap();
        let err = proc_slow
            .write_line_timeout(&big, Duration::from_millis(150))
            .unwrap_err();
        assert!(matches!(err, ProcessError::TimedOut { .. }), "{err:?}");
        assert!(start.elapsed() < Duration::from_secs(2));

        let mut proc_expired = power.spawn_stdio("/bin/sh", &sleeper).unwrap();
        let err_exp = proc_expired
            .write_line_before("small", CallDeadline::start(Duration::ZERO))
            .unwrap_err();
        assert!(
            matches!(err_exp, ProcessError::TimedOut { .. }),
            "{err_exp:?}"
        );
    }

    #[test]
    fn short_command_keeps_exit_code_and_both_outputs() {
        let args = sh_args("printf exact; printf detail >&2; exit 23");
        let power = process_power(vec![AllowedCommand::new("/bin/sh", args.clone()).unwrap()]);
        let request = CommandRequest::new("/bin/sh", args);
        let got = power.run_command(&request).unwrap();
        assert_eq!(got.exit_code(), 23);
        assert_eq!(got.stdout(), "exact");
        assert_eq!(got.stderr(), "detail");
    }

    #[test]
    fn run_command_with_deadline_refuses_expired_launch_and_caps_wait() {
        let dir = scratch("powers-cmd-deadline").unwrap();
        let marker = dir.join("spawned");
        let touch_args = sh_args(&format!("touch '{}' && sleep 10", marker.display()));
        let sleep_args = sh_args("sleep 10");
        let power = process_power(vec![
            AllowedCommand::new("/bin/sh", touch_args.clone()).unwrap(),
            AllowedCommand::new("/bin/sh", sleep_args.clone()).unwrap(),
        ]);

        let err_expired = power
            .run_command(
                &CommandRequest::new("/bin/sh", touch_args)
                    .with_timeout(Duration::from_secs(5))
                    .with_deadline(CallDeadline::start(Duration::ZERO)),
            )
            .unwrap_err();
        assert!(
            matches!(
                err_expired,
                ProcessError::DeadlineExpiredBeforeSpawn { timeout_ms: 0 }
            ),
            "{err_expired:?}"
        );
        assert!(!marker.exists(), "expired outer deadline must not spawn");

        for (timeout, deadline) in [
            (Duration::from_secs(5), Duration::from_millis(150)),
            (Duration::from_millis(150), Duration::from_secs(5)),
        ] {
            let start = Instant::now();
            let err = power
                .run_command(
                    &CommandRequest::new("/bin/sh", sleep_args.clone())
                        .with_timeout(timeout)
                        .with_deadline(CallDeadline::start(deadline)),
                )
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    ProcessError::TimedOut {
                        timeout_ms: 150,
                        ..
                    }
                ),
                "{err:?}"
            );
            assert!(start.elapsed() < Duration::from_secs(1));
        }
    }

    #[test]
    fn spawn_stdio_with_applies_cwd_and_env() {
        let dir = scratch("powers-stdio-cwd-env").unwrap();
        let script = "printf '%s|%s\\n' \"$PWD\" \"$TELAR_SEAT\"";
        let args = vec![String::from("-c"), String::from(script)];
        let power = process_power(vec![AllowedCommand::new("/bin/sh", args.clone()).unwrap()]);
        let req = StdioRequest {
            executable: String::from("/bin/sh"),
            args,
            cwd: Some(dir.to_path_buf()),
            env: vec![(String::from("TELAR_SEAT"), String::from("inst/s-1"))],
        };
        let mut child = power.spawn_stdio_with(&req).unwrap();
        let line = child.read_line().unwrap().expect("stdout line");
        let canonical = fs::canonicalize(&dir).unwrap();
        assert_eq!(line, format!("{}|inst/s-1", canonical.display()));
        let shutdown = child.close_stdin_and_wait().unwrap();
        assert_eq!(shutdown.exit_code(), 0);
    }

    #[test]
    fn conversation_credentials_never_reach_a_child_even_when_a_request_sets_them() {
        let dir = scratch("powers-private-env").unwrap();
        let out = dir.join("inherited.txt");
        let show = "printf '%s|%s\\n' \"${TELAR_CONVERSATION_CREDENTIALS-unset}\" \"$KEEP\"";
        let to_file = format!("{show} > '{}'", out.display());
        let (piped, filed) = (sh_args(show), sh_args(&to_file));
        let power = process_power(vec![
            AllowedCommand::new("/bin/sh", piped.clone()).unwrap(),
            AllowedCommand::new("/bin/sh", filed.clone()).unwrap(),
        ]);
        let env = vec![
            (
                String::from("TELAR_CONVERSATION_CREDENTIALS"),
                String::from("fixture-dir"),
            ),
            (String::from("KEEP"), String::from("kept")),
        ];
        let stdio = StdioRequest {
            executable: String::from("/bin/sh"),
            args: piped.clone(),
            cwd: None,
            env: env.clone(),
        };
        let mut child = power.spawn_stdio_with(&stdio).unwrap();
        assert_eq!(child.read_line().unwrap().unwrap(), "unset|kept");
        drop(child.close_stdin_and_wait().unwrap());
        let one_shot = CommandRequest::new("/bin/sh", piped).with_env(env.clone());
        assert_eq!(
            power.run_command(&one_shot).unwrap().stdout(),
            "unset|kept\n"
        );
        let inherited = CommandRequest::new("/bin/sh", filed).with_env(env);
        assert_eq!(
            power.pipe_to_inherited(&inherited).unwrap(),
            ExitCode::SUCCESS
        );
        assert_eq!(fs::read_to_string(&out).unwrap(), "unset|kept\n");
    }

    #[test]
    fn a_child_spawned_while_sockets_are_being_created_never_inherits_one() {
        let dir = socket_dir("powers-inherit").unwrap();
        let kind = PowerKind::Files {
            root: dir.display().to_string(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        let list = sh_args("for f in /dev/fd/*; do [ -S \"$f\" ] && echo \"$f\"; done; true");
        let power = process_power(vec![AllowedCommand::new("/bin/sh", list.clone()).unwrap()]);
        let req = CommandRequest::new("/bin/sh", list);
        let quiet = power.run_command(&req).unwrap().stdout().to_owned();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let churn = thread::spawn(move || {
            let mut made = 0_u32;
            while !stopped.load(Ordering::SeqCst) {
                let time = Arc::new(Stopwatch::start());
                drop(UnixPeer::connect(
                    &files,
                    ("absent", "host.sock"),
                    (time, Duration::ZERO),
                ));
                made += 1;
            }
            made
        });
        for _ in 0..200 {
            assert_eq!(power.run_command(&req).unwrap().stdout(), quiet);
        }
        stop.store(true, Ordering::SeqCst);
        assert!(churn.join().unwrap() > 0);
    }

    #[test]
    fn poll_line_returns_pending_without_killing_child_then_reads_line() {
        let args = sh_args("while IFS= read -r line; do printf 'got:%s\\n' \"$line\"; done");
        let power = process_power(vec![AllowedCommand::new("/bin/sh", args.clone()).unwrap()]);
        let mut child = power.spawn_stdio("/bin/sh", &args).unwrap();
        assert_eq!(
            child
                .poll_line_until_teardown(Duration::from_millis(10))
                .unwrap(),
            LinePoll::Pending
        );
        child.write_line_until_teardown("hello").unwrap();
        assert_eq!(
            child
                .poll_line_until_teardown(Duration::from_secs(2))
                .unwrap(),
            LinePoll::Line(String::from("got:hello"))
        );
        let shutdown = child.close_stdin_and_wait().unwrap();
        assert_eq!(shutdown.exit_code(), 0);
    }

    #[test]
    fn live_handle_shutdown_kills_owned_live_group_to_esrch() {
        let args = sh_args("sleep 60 </dev/null >/dev/null 2>&1 & echo ready; exit 0");
        let power = process_power(vec![AllowedCommand::new("/bin/sh", args.clone()).unwrap()]);
        let mut child = power.spawn_stdio("/bin/sh", &args).unwrap();
        assert_eq!(child.read_line().unwrap().as_deref(), Some("ready"));
        let pgid = child.pgid().expect("live pgid");
        assert!(!is_pgid_gone(pgid), "owned group {pgid} should be alive");
        let shutdown = child.close_stdin_and_wait().unwrap();
        assert_eq!(shutdown.exit_code(), 0);
        assert!(shutdown.group_gone(), "live shutdown must confirm ESRCH");
        assert!(is_pgid_gone(pgid), "owned group {pgid} must reach ESRCH");

        let running = sh_args("sleep 60 </dev/null >/dev/null 2>&1 & echo live; sleep 60");
        let power2 = process_power(vec![
            AllowedCommand::new("/bin/sh", running.clone()).unwrap(),
        ]);
        let mut live = power2.spawn_stdio("/bin/sh", &running).unwrap();
        assert_eq!(live.read_line().unwrap().as_deref(), Some("live"));
        let pgid2 = live.pgid().expect("live pgid 2");
        assert!(!is_pgid_gone(pgid2));
        assert!(live.terminate_group());
        assert!(is_pgid_gone(pgid2));
    }

    #[test]
    fn live_handle_shutdown_kills_same_group_child_with_cleared_env() {
        let args = sh_args(
            "SLEEP=$(command -v sleep); env -i \"$SLEEP\" 60 </dev/null >/dev/null 2>&1 & echo ready; exit 0",
        );
        let power = process_power(vec![AllowedCommand::new("/bin/sh", args.clone()).unwrap()]);
        let mut child = power.spawn_stdio("/bin/sh", &args).unwrap();
        assert_eq!(child.read_line().unwrap().as_deref(), Some("ready"));
        let pgid = child.pgid().expect("live pgid");
        assert!(
            !is_pgid_gone(pgid),
            "cleared-env child should keep group alive"
        );
        let shutdown = child.close_stdin_and_wait().unwrap();
        assert_eq!(shutdown.exit_code(), 0);
        assert!(shutdown.group_gone(), "live shutdown must confirm ESRCH");
        assert!(
            is_pgid_gone(pgid),
            "cleared-env child group {pgid} must reach ESRCH"
        );
    }

    #[test]
    fn attach_runs_the_native_command_only_after_its_pid_is_published() {
        let dir = scratch("proc-attach-gate").unwrap();
        let marker = dir.join("ran");
        let args = sh_args(&format!("echo ran > '{}'", marker.display()));
        let power = process_power(vec![AllowedCommand::new("/bin/sh", args.clone()).unwrap()]);
        let req = CommandRequest::new("/bin/sh", args);
        let mut early = false;
        let mut refuse = |_pid: u32| {
            early = (0..1_000_000).any(|_| {
                thread::yield_now();
                marker.exists()
            });
            Err(String::from("not published"))
        };
        assert!(power.attach_to_inherited(&req, &mut refuse).is_err());
        assert!(!early && !marker.exists());
        let mut publish = |_pid: u32| Ok(());
        let code = power.attach_to_inherited(&req, &mut publish).unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(marker.exists());
    }

    fn native(path: &Path, body: &str) -> (ProcessPower, CommandRequest) {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        let exe = path.display().to_string();
        let power = process_power(vec![AllowedCommand::new(&exe, vec![]).unwrap()]);
        (power, CommandRequest::new(&exe, vec![]))
    }

    #[test]
    fn attach_reports_a_missing_program_after_the_pid_is_published() {
        let dir = scratch("proc-attach-missing").unwrap();
        let path = dir.join("resume");
        let (power, req) = native(&path, "#!/bin/sh\nexit 0\n");
        let result = power.attach_to_inherited(&req, &mut |_pid| {
            fs::remove_file(&path).map_err(|err| err.to_string())
        });
        assert!(matches!(
            result,
            Err(ProcessError::NotFound { .. } | ProcessError::PermissionDenied { .. })
        ));
    }

    #[test]
    fn attach_tells_a_failed_exec_from_a_started_command_exiting_127() {
        let dir = scratch("proc-attach-exec").unwrap();
        let mut publish = |_pid: u32| Ok(());
        let (power, req) = native(&dir.join("a"), "#!/nonexistent/interpreter\n");
        let missing = power.attach_to_inherited(&req, &mut publish);
        assert!(
            matches!(missing, Err(ProcessError::NotFound { .. })),
            "{missing:?}"
        );
        let (power, req) = native(&dir.join("b"), "#!/bin/sh\nexit 127\n");
        let started = power.attach_to_inherited(&req, &mut publish);
        assert_eq!(started, Ok(ExitCode::from(127)));
    }
}
