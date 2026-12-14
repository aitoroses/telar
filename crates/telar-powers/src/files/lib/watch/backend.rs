use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, Ordering};
use rustix::event::{EventfdFlags, PollFd, PollFlags, eventfd, poll};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::{Errno, write};
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;

const INOTIFY_READ_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RawInotifyEvent {
    pub(super) wd: i32,
    pub(super) flags: ReadFlags,
    pub(super) cookie: u32,
    pub(super) name: Option<OsString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PollOutcome {
    Ready,
    StopRequested,
}

pub(super) trait InotifyBackend {
    fn add_watch(&mut self, path: &Path, flags: WatchFlags) -> Result<i32, Errno>;
    fn remove_watch(&mut self, wd: i32) -> Result<(), Errno>;
    fn try_read_event(&mut self) -> Result<Option<RawInotifyEvent>, Errno>;
    fn has_buffered(&self) -> bool;
    fn stop_requested(&self) -> bool;
    fn poll_wait(&mut self) -> Result<PollOutcome, Errno>;
}

pub(super) struct StopSignal {
    flag: Arc<AtomicBool>,
    fd: Arc<OwnedFd>,
}

impl StopSignal {
    pub(super) fn notify(&self) {
        self.flag.store(true, Ordering::Release);
        let one = 1_u64.to_ne_bytes();
        if write(&self.fd, &one).is_err() {}
    }
}

pub(super) struct RealInotify {
    inotify_fd: OwnedFd,
    stop_flag: Arc<AtomicBool>,
    stop_fd: Arc<OwnedFd>,
    buffered: VecDeque<RawInotifyEvent>,
}

impl RealInotify {
    pub(super) fn new() -> Result<(Self, StopSignal), Errno> {
        let inotify_fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_fd = Arc::new(eventfd(0, EventfdFlags::NONBLOCK | EventfdFlags::CLOEXEC)?);
        let signal = StopSignal {
            flag: Arc::clone(&stop_flag),
            fd: Arc::clone(&stop_fd),
        };
        let backend = Self {
            inotify_fd,
            stop_flag,
            stop_fd,
            buffered: VecDeque::new(),
        };
        Ok((backend, signal))
    }

    fn refill_once(&mut self) -> Result<(), Errno> {
        let mut raw = [MaybeUninit::uninit(); INOTIFY_READ_BYTES];
        let mut reader = inotify::Reader::new(&self.inotify_fd, &mut raw);
        let first = match reader.next() {
            Ok(ev) => ev,
            Err(Errno::AGAIN | Errno::INTR) => return Ok(()),
            Err(err) => return Err(err),
        };
        self.buffered.push_back(convert_event(&first));
        while !reader.is_buffer_empty() {
            let ev = reader.next()?;
            self.buffered.push_back(convert_event(&ev));
        }
        Ok(())
    }

    fn poll_result(&self, fds: &[PollFd<'_>; 2]) -> PollOutcome {
        if self.stop_requested()
            || fds
                .get(1)
                .is_some_and(|fd| fd.revents().contains(PollFlags::IN))
        {
            PollOutcome::StopRequested
        } else {
            PollOutcome::Ready
        }
    }
}

fn convert_event(ev: &inotify::Event<'_>) -> RawInotifyEvent {
    let name = ev
        .file_name()
        .map(|cstr| OsStr::from_bytes(cstr.to_bytes()).to_os_string());
    RawInotifyEvent {
        wd: ev.wd(),
        flags: ev.events(),
        cookie: ev.cookie(),
        name,
    }
}

impl InotifyBackend for RealInotify {
    fn add_watch(&mut self, path: &Path, flags: WatchFlags) -> Result<i32, Errno> {
        inotify::add_watch(&self.inotify_fd, path, flags)
    }

    fn remove_watch(&mut self, wd: i32) -> Result<(), Errno> {
        inotify::remove_watch(&self.inotify_fd, wd)
    }

    fn try_read_event(&mut self) -> Result<Option<RawInotifyEvent>, Errno> {
        if let Some(ev) = self.buffered.pop_front() {
            return Ok(Some(ev));
        }
        self.refill_once()?;
        Ok(self.buffered.pop_front())
    }

    fn has_buffered(&self) -> bool {
        !self.buffered.is_empty()
    }

    fn stop_requested(&self) -> bool {
        self.stop_flag.load(Ordering::Acquire)
    }

    fn poll_wait(&mut self) -> Result<PollOutcome, Errno> {
        if self.stop_requested() {
            return Ok(PollOutcome::StopRequested);
        }
        if !self.buffered.is_empty() {
            return Ok(PollOutcome::Ready);
        }
        loop {
            let stop_fd = self.stop_fd.as_fd();
            let mut fds = [
                PollFd::new(&self.inotify_fd, PollFlags::IN),
                PollFd::new(&stop_fd, PollFlags::IN),
            ];
            match poll(&mut fds, None) {
                Ok(_) => return Ok(self.poll_result(&fds)),
                Err(Errno::INTR) if self.stop_requested() => {
                    return Ok(PollOutcome::StopRequested);
                }
                Err(Errno::INTR) => {}
                Err(err) => return Err(err),
            }
        }
    }
}
