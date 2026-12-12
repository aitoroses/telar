use super::ProcessError;
use super::pgid::{
    GroupProbe, ProcessGroupHandle, environ_has_token, parse_proc_stat_pgid,
    reap_owned_process_group_with,
};
use core::time::Duration;
use rustix::io::Errno;
use rustix::process::{Pid, Signal};

#[test]
fn reap_never_signals_unrelated_or_unverifiable_group() {
    let pid = Pid::from_raw(42_424).unwrap();
    let mut signals = Vec::new();
    reap_owned_process_group_with(
        pid,
        (Duration::from_secs(1), Duration::from_secs(1)),
        |_| GroupProbe::Unrelated,
        |_, sig| signals.push(sig),
    )
    .unwrap();
    assert_eq!(signals, Vec::<Signal>::new());

    let err = reap_owned_process_group_with(
        pid,
        (Duration::from_secs(1), Duration::from_secs(1)),
        |_| GroupProbe::Unverifiable(Errno::PERM),
        |_, sig| signals.push(sig),
    )
    .unwrap_err();
    assert_eq!(signals, Vec::<Signal>::new());
    assert!(matches!(
        err,
        ProcessError::ProcessGroupNotExited { pgid: 42_424, .. }
    ));
}

#[test]
fn reap_signals_owned_group_and_errors_when_still_owned_after_sigkill() {
    let pid = Pid::from_raw(42_425).unwrap();
    let mut signals = Vec::new();
    let err = reap_owned_process_group_with(
        pid,
        (Duration::ZERO, Duration::ZERO),
        |_| GroupProbe::OwnedAlive,
        |_, sig| signals.push(sig),
    )
    .unwrap_err();
    assert_eq!(signals, vec![Signal::KILL]);
    assert!(matches!(
        err,
        ProcessError::ProcessGroupNotExited { pgid: 42_425, .. }
    ));
}

#[test]
fn reap_succeeds_when_owned_group_exits_after_sigterm() {
    let pid = Pid::from_raw(42_426).unwrap();
    let mut checks = 0_u32;
    let mut signals = Vec::new();
    reap_owned_process_group_with(
        pid,
        (Duration::from_secs(1), Duration::ZERO),
        |_| {
            checks = checks.saturating_add(1);
            if checks == 1 {
                GroupProbe::OwnedAlive
            } else {
                GroupProbe::Gone
            }
        },
        |_, sig| signals.push(sig),
    )
    .unwrap();
    assert_eq!(signals, vec![Signal::TERM]);
}

#[test]
fn parses_proc_stat_environ_and_handle_validation() {
    assert_eq!(
        parse_proc_stat_pgid("123 (my (app) name) S 100 456 456 0"),
        Some(("S", 456))
    );
    assert!(environ_has_token(
        b"A=1\0TELAR_PROCESS_GROUP_TOKEN=tok-1\0B=2",
        b"TELAR_PROCESS_GROUP_TOKEN=tok-1"
    ));
    assert!(!environ_has_token(
        b"A=1\0TELAR_PROCESS_GROUP_TOKEN=tok-12\0",
        b"TELAR_PROCESS_GROUP_TOKEN=tok-1"
    ));
    assert!(ProcessGroupHandle::new(0, String::from("tok")).is_none());
    assert!(ProcessGroupHandle::new(10, String::new()).is_none());
    assert!(ProcessGroupHandle::new(10, String::from("bad tok")).is_none());
    assert!(ProcessGroupHandle::new(10, String::from("tok-1")).is_some());
}
