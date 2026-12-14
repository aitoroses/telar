#![expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a test module the crate calls into"
)]
use crate::files::{FilesPower, UnixPeer};
use crate::process::{CommandOutput, CommandRequest, ProcessError, ProcessPower, Stopwatch};
use core::cell::RefCell;
use core::time::Duration;
use std::os::fd::{AsFd, AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use telar_core::world::{AllowedCommand, Grant, GrantIssuer, PowerKind};

#[derive(Debug, PartialEq, Eq)]
enum Spawn {
    Contended,
    Finished,
}

type Window = (Sender<RawFd>, Receiver<()>);

thread_local! {
    static SPAWNER: RefCell<Option<Sender<Spawn>>> = const { RefCell::new(None) };
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

pub(super) fn contended() {
    SPAWNER.with_borrow(|spawner| {
        if let Some(events) = spawner {
            events.send(Spawn::Contended).unwrap_or_default();
        }
    });
}

pub(super) fn window_open(fd: &impl AsFd) {
    WINDOW.with_borrow(|window| {
        if let Some((opened, resume)) = window {
            opened.send(fd.as_fd().as_raw_fd()).unwrap();
            resume.recv().unwrap();
        }
    });
}

fn granted(kind: PowerKind) -> Grant {
    GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()
}

fn lister() -> (ProcessPower, CommandRequest) {
    let script = "for f in /dev/fd/*; do [ -S \"$f\" ] && echo \"$f\"; done; true";
    let args = vec![String::from("-c"), script.to_owned()];
    let kind = PowerKind::Process {
        allowed_execs: vec![AllowedCommand::new("/bin/sh", args.clone()).unwrap()],
    };
    let power = ProcessPower::from_grant(granted(kind)).unwrap();
    (power, CommandRequest::new("/bin/sh", args))
}

fn spawning(power: ProcessPower, req: CommandRequest) -> SpawnRun {
    let (events, heard) = mpsc::channel();
    let worker = thread::spawn(move || {
        SPAWNER.set(Some(events.clone()));
        let out = power.run_command(&req);
        events.send(Spawn::Finished).unwrap();
        out
    });
    (heard, worker)
}

type SpawnRun = (
    Receiver<Spawn>,
    thread::JoinHandle<Result<CommandOutput, ProcessError>>,
);

#[test]
fn a_spawn_waits_on_the_exclusion_while_a_socket_sits_between_creation_and_close_on_exec() {
    let dir = telar_scratch::socket_dir("powers-fd-window").unwrap();
    let root = dir.display().to_string();
    let files = FilesPower::from_grant(granted(PowerKind::Files { root })).unwrap();
    let (power, req) = lister();
    let quiet = power.run_command(&req).unwrap().stdout().to_owned();
    let (opened, open) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    let window = thread::spawn(move || {
        WINDOW.set(Some((opened, resumed)));
        let time = Arc::new(Stopwatch::start());
        UnixPeer::connect(&files, ("absent", "host.sock"), (time, Duration::ZERO)).map(drop)
    });
    let fd = open.recv().unwrap();
    let (heard, worker) = spawning(power, req);
    let first = heard.recv();
    resume.send(()).unwrap();
    let absent = window.join().unwrap();
    let listed = worker.join().unwrap().unwrap();
    assert_eq!(
        first,
        Ok(Spawn::Contended),
        "the spawn did not wait while socket {fd} lacked close-on-exec"
    );
    assert_eq!(heard.recv(), Ok(Spawn::Finished));
    assert!(absent.is_err());
    assert_eq!(listed.stdout(), quiet, "the child inherited socket {fd}");
}
