#![expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a test module the crate calls into"
)]
use crate::files::{FilesPower, UnixEndpoint, UnixPeer};
use crate::process::{CommandOutput, CommandRequest, ProcessError, ProcessPower, Stopwatch};
use core::cell::RefCell;
use core::time::Duration;
use rustix::io::{FdFlags, fcntl_getfd};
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
            let flags = fcntl_getfd(fd).unwrap();
            assert_eq!(
                flags.contains(FdFlags::CLOEXEC),
                cfg!(not(target_vendor = "apple"))
            );
            opened.send(fd.as_fd().as_raw_fd()).unwrap();
            resume.recv().unwrap();
        }
    });
}

fn granted(kind: PowerKind) -> Grant {
    GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()
}

fn probe(fd: RawFd) -> (ProcessPower, CommandRequest) {
    let script = "if ( : <&\"$1\" ) 2>/dev/null; then echo inherited; fi";
    let mut args = Vec::from(["-c", script, "probe"].map(str::to_owned));
    args.push(fd.to_string());
    let kind = PowerKind::Process {
        allowed_execs: vec![AllowedCommand::new("/bin/bash", args.clone()).unwrap()],
    };
    let power = ProcessPower::from_grant(granted(kind)).unwrap();
    (power, CommandRequest::new("/bin/bash", args))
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
fn the_descriptor_probe_sees_an_open_descriptor() {
    let (power, req) = probe(1);
    let out = power.run_command(&req).unwrap();
    assert_eq!((out.exit_code(), out.stdout()), (0, "inherited\n"));
}

#[test]
fn a_spawn_waits_on_the_exclusion_while_a_socket_sits_between_creation_and_close_on_exec() {
    let dir = telar_scratch::socket_dir("powers-fd-window").unwrap();
    let root = dir.display().to_string();
    let files = FilesPower::from_grant(granted(PowerKind::Files { root })).unwrap();
    let _listener = UnixEndpoint::bind(&files, "conversation", "host.sock").unwrap();
    let (opened, open) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    let window = thread::spawn(move || {
        WINDOW.set(Some((opened, resumed)));
        let time = Arc::new(Stopwatch::start());
        let target = ("conversation", "host.sock");
        UnixPeer::connect(&files, target, (time, Duration::ZERO)).unwrap()
    });
    let fd = open.recv().unwrap();
    let (power, req) = probe(fd);
    let (heard, worker) = spawning(power, req);
    let first = heard.recv();
    resume.send(()).unwrap();
    let probed = worker.join().unwrap().unwrap();
    let _peer = window.join().unwrap();
    assert_eq!(
        first,
        Ok(Spawn::Contended),
        "the spawn did not wait while socket {fd} lacked close-on-exec"
    );
    assert_eq!(heard.recv(), Ok(Spawn::Finished));
    assert_eq!(probed.exit_code(), 0);
    assert!(
        probed.stdout().is_empty(),
        "the child inherited socket {fd}"
    );
}
