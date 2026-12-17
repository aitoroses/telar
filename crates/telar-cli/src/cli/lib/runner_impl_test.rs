use super::{ChildRun, HostProcess, ran_summary, resolve_process_timeout};
use core::time::Duration;
use std::collections::BTreeMap;
use std::path::PathBuf;
use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
use telar_powers::process::{CallDeadline, ProcessError};
use telar_std::host::{GrantedRequest, ProcessExecutor, ProcessFailure, ProcessRequest};

fn run(command: &str, started_ms: i64, ended_ms: i64) -> ChildRun {
    ChildRun {
        command: command.to_owned(),
        started_ms,
        ended_ms,
        at_deadline: false,
    }
}

fn granted(executable: &str, args: Vec<String>) -> GrantedRequest {
    let kind = PowerKind::Process {
        allowed_execs: vec![AllowedCommand::new(executable, args.clone()).unwrap()],
    };
    GrantedRequest {
        grantee: String::from("test"),
        grant: GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap(),
        cwd: PathBuf::from("/"),
        request: ProcessRequest {
            executable: executable.to_owned(),
            args,
            stdin: None,
            env: BTreeMap::new(),
            cwd: None,
            timeout_ms: None,
        },
    }
}

#[test]
fn ran_summary_names_each_child_and_the_one_running_at_the_deadline() {
    let runs = [
        run("bb thread show", 0, 300),
        run("bb thread turns", 300, 10_050),
    ];
    assert_eq!(
        ran_summary(&runs, 10_000),
        "ran: bb thread show 0.3s, bb thread turns 9.7s (running at deadline)"
    );
    assert_eq!(ran_summary(&[], 10_000), "ran: nothing");
}

#[test]
fn host_process_records_one_run_per_child_ok_or_failed() {
    let host = HostProcess::default();
    let long = "x".repeat(50);
    let ok = host.execute(granted(
        "true",
        vec![String::from("a"), long, String::from("dropped")],
    ));
    assert!(ok.is_ok());
    let missing = host.execute(granted("telar-no-such-child", Vec::new()));
    assert!(missing.is_err());
    let runs = host.take_runs();
    let commands: Vec<&str> = runs.iter().map(|r| r.command.as_str()).collect();
    assert_eq!(
        commands,
        [
            format!("true a {}", "x".repeat(40)).as_str(),
            "telar-no-such-child"
        ]
    );
    assert!(runs.iter().all(|r| r.ended_ms >= r.started_ms));
    assert_eq!(host.take_runs(), Vec::<ChildRun>::new());
}

#[test]
fn resolve_process_timeout_defaults_clamps_and_rejects_zero() {
    let (sixty, fifteen) = (Duration::from_secs(60), Duration::from_secs(15));
    let fail = |m: &str| Err(ProcessFailure::Failed(String::from(m)));
    assert_eq!(resolve_process_timeout(None, sixty), Ok(sixty));
    assert_eq!(
        resolve_process_timeout(Some(0), sixty),
        fail("process request timeoutMs must be at least 1")
    );
    assert_eq!(
        resolve_process_timeout(None, Duration::ZERO),
        fail("process timed out: call deadline expired")
    );
    assert_eq!(
        resolve_process_timeout(Some(500), Duration::ZERO),
        fail("process timed out: call deadline expired")
    );
    assert_eq!(
        resolve_process_timeout(Some(1), sixty),
        Ok(Duration::from_millis(1))
    );
    assert_eq!(
        resolve_process_timeout(Some(25_000), sixty),
        Ok(Duration::from_secs(25))
    );
    assert_eq!(resolve_process_timeout(Some(60_000), fifteen), Ok(fifteen));
    assert_eq!(resolve_process_timeout(Some(u64::MAX), sixty), Ok(sixty));
}

#[test]
fn host_process_rejects_zero_timeout_and_expired_deadline_without_spawning() {
    let host = HostProcess::default();
    let fail = |m: &str| Err(ProcessFailure::Failed(String::from(m)));
    let mut req = granted("true", Vec::new());
    req.request.timeout_ms = Some(0);
    assert_eq!(
        host.execute(req),
        fail("process request timeoutMs must be at least 1")
    );
    assert_eq!(host.take_runs(), Vec::<ChildRun>::new());
    let guard = host.enter_deadline(CallDeadline::start(Duration::ZERO));
    assert_eq!(
        host.execute(granted("true", Vec::new())),
        fail("process timed out: call deadline expired")
    );
    assert_eq!(host.take_runs(), Vec::<ChildRun>::new());
    drop(guard);
    assert!(host.active_deadline().is_none() && host.execute(granted("true", Vec::new())).is_ok());
}

#[test]
fn host_process_skips_recording_pre_spawn_deadline_refusal() {
    let host = HostProcess::default();
    let req = granted("sleep-probe", vec![String::from("5")]).request;
    let _guard = host.enter_deadline(CallDeadline::start(Duration::ZERO));
    host.record_outcome(
        &req,
        100,
        105,
        &Err(ProcessError::DeadlineExpiredBeforeSpawn { timeout_ms: 1_000 }),
    );
    assert_eq!(ran_summary(&host.take_runs(), 1_000), "ran: nothing");
    let err = ProcessError::TimedOut {
        timeout_ms: 1_000,
        stderr: String::new(),
    };
    host.record_outcome(&req, 100, 1_050, &Err(err));
    assert_eq!(
        ran_summary(&host.take_runs(), 1_000),
        "ran: sleep-probe 5 0.9s (running at deadline)"
    );
}
