use super::{FilesError, FilesPower};
use crate::fd_exclusive;
#[cfg(test)]
use crate::fd_exclusive_test::window_open;
use crate::process::Monotonic;
use core::mem;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{Mode, OFlags, open};
use rustix::io::{Errno, FdFlags, fcntl_setfd, ioctl_fionbio};
use rustix::net::{
    AddressFamily, RecvFlags, SocketAddrUnix, SocketFlags, SocketType, connect, recv, socket_with,
};
use rustix::process::geteuid;
use std::collections::VecDeque;
use std::fs::{self, DirBuilder, File, Metadata, Permissions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const SUN_PATH_MAX: usize = 104;
const GROUP_OR_OTHER: u32 = 0o077;
const CHUNK: usize = 4096;

type Deadline = Option<(Arc<dyn Monotonic>, Duration)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineError {
    Oversized,
    InvalidUtf8,
}

const LINE_CHUNK_CAP: usize = 8_192;
pub type LineChunks = Vec<Vec<u8>>;

#[derive(Debug, PartialEq, Eq)]
pub enum LinePiece {
    Empty,
    NeedCredit,
    Partial(Vec<u8>),
    Final(Vec<u8>),
    InvalidUtf8,
}

#[derive(Clone, Copy)]
enum FrontPiece {
    Empty,
    NeedCredit,
    InvalidUtf8,
    Final(usize),
    Partial(usize),
    PullBoundary,
}

#[derive(Debug, Default)]
pub struct Lines {
    chunks: VecDeque<Vec<u8>>,
    buffered: usize,
    since_ms: Option<i64>,
}

fn valid_chunked_utf8(chunks: &[Vec<u8>]) -> bool {
    let mut carry = [0_u8; 4];
    let mut carry_len = 0_usize;
    for chunk in chunks {
        let mut slice = chunk.as_slice();
        while carry_len > 0 && !slice.is_empty() {
            let Some((&first, rest)) = slice.split_first() else {
                break;
            };
            if let Some(slot) = carry.get_mut(carry_len) {
                *slot = first;
            }
            carry_len = carry_len.saturating_add(1);
            slice = rest;
            match str::from_utf8(carry.get(..carry_len).unwrap_or_default()) {
                Ok(_) => carry_len = 0,
                Err(e) if e.error_len().is_none() && carry_len < 4 => {}
                Err(_) => return false,
            }
        }
        if slice.is_empty() {
            continue;
        }
        match str::from_utf8(slice) {
            Ok(_) => {}
            Err(e) if e.error_len().is_none() => {
                let tail = slice.get(e.valid_up_to()..).unwrap_or_default();
                if tail.len() >= 4 {
                    return false;
                }
                if let Some(dst) = carry.get_mut(..tail.len()) {
                    dst.copy_from_slice(tail);
                }
                carry_len = tail.len();
            }
            Err(_) => return false,
        }
    }
    carry_len == 0
}

impl Lines {
    pub fn feed(&mut self, mut bytes: &[u8], now_ms: i64) {
        if bytes.is_empty() {
            return;
        }
        if self.buffered == 0 {
            self.since_ms = Some(now_ms);
        }
        self.buffered = self.buffered.saturating_add(bytes.len());
        while !bytes.is_empty() {
            if let Some(back) = self.chunks.back_mut()
                && back.len() < LINE_CHUNK_CAP
            {
                let take = LINE_CHUNK_CAP.saturating_sub(back.len()).min(bytes.len());
                let (head, rest) = bytes.split_at(take);
                back.extend_from_slice(head);
                bytes = rest;
                continue;
            }
            let take = LINE_CHUNK_CAP.min(bytes.len());
            let (head, rest) = bytes.split_at(take);
            let mut page = Vec::with_capacity(LINE_CHUNK_CAP);
            page.extend_from_slice(head);
            self.chunks.push_back(page);
            bytes = rest;
        }
    }

    fn find_lf(&self) -> Option<(usize, usize, usize)> {
        let mut total = 0_usize;
        for (ci, chunk) in self.chunks.iter().enumerate() {
            if let Some(pos) = chunk.iter().position(|b| *b == b'\n') {
                return Some((ci, pos, total.saturating_add(pos)));
            }
            total = total.saturating_add(chunk.len());
        }
        None
    }

    fn take_prefix_bytes(&mut self, take: usize, consume: usize, now_ms: i64) -> Vec<u8> {
        let Some(mut front) = self.chunks.pop_front() else {
            return Vec::new();
        };
        if consume < front.len() {
            let tail = front.split_off(consume);
            self.chunks.push_front(tail);
        }
        front.truncate(take);
        if self.chunks.is_empty() {
            self.chunks = VecDeque::new();
        }
        self.buffered = self.buffered.saturating_sub(consume);
        self.since_ms = (self.buffered > 0).then_some(now_ms);
        front
    }

    fn pull_boundary_bytes(&mut self) -> bool {
        if self.chunks.len() < 2 {
            return false;
        }
        let Some(mut first) = self.chunks.pop_front() else {
            return false;
        };
        let Some(mut second) = self.chunks.pop_front() else {
            self.chunks.push_front(first);
            return false;
        };
        let need = 4_usize.saturating_sub(first.len()).min(second.len());
        if need == 0 {
            self.chunks.push_front(second);
            self.chunks.push_front(first);
            return false;
        }
        let tail = second.split_off(need);
        first.extend_from_slice(&second);
        if !tail.is_empty() {
            self.chunks.push_front(tail);
        }
        self.chunks.push_front(first);
        true
    }

    fn classify_short_front(&self, front: &[u8], cap: usize) -> FrontPiece {
        if front.len() < 4 && self.chunks.len() > 1 {
            return FrontPiece::PullBoundary;
        }
        if front.len() <= cap {
            return FrontPiece::Empty;
        }
        let probe = front.get(..front.len().min(4)).unwrap_or_default();
        match str::from_utf8(probe) {
            Ok(_) => FrontPiece::NeedCredit,
            Err(e) if e.valid_up_to() > 0 => FrontPiece::NeedCredit,
            Err(e) if e.error_len().is_some() => FrontPiece::InvalidUtf8,
            Err(_) => FrontPiece::Empty,
        }
    }

    fn classify_front(&self, max_bytes: usize) -> FrontPiece {
        let Some(front) = self.chunks.front() else {
            return FrontPiece::Empty;
        };
        let cap = max_bytes.min(front.len());
        if let Some(lf) = front
            .get(..cap)
            .and_then(|s| s.iter().position(|b| *b == b'\n'))
        {
            let slice = front.get(..lf).unwrap_or_default();
            return if str::from_utf8(slice).is_err() {
                FrontPiece::InvalidUtf8
            } else {
                FrontPiece::Final(lf)
            };
        }
        if front.get(cap) == Some(&b'\n') {
            let slice = front.get(..cap).unwrap_or_default();
            return if str::from_utf8(slice).is_err() {
                FrontPiece::InvalidUtf8
            } else {
                FrontPiece::Final(cap)
            };
        }
        let slice = front.get(..cap).unwrap_or_default();
        match str::from_utf8(slice) {
            Ok(_) => FrontPiece::Partial(cap),
            Err(e) if e.valid_up_to() > 0 => FrontPiece::Partial(e.valid_up_to()),
            Err(e) if e.error_len().is_some() => FrontPiece::InvalidUtf8,
            Err(_) => self.classify_short_front(front, cap),
        }
    }

    pub fn take_utf8_piece(&mut self, max_bytes: usize, now_ms: i64) -> LinePiece {
        if max_bytes == 0 || self.chunks.is_empty() {
            return LinePiece::Empty;
        }
        loop {
            match self.classify_front(max_bytes) {
                FrontPiece::InvalidUtf8 => return LinePiece::InvalidUtf8,
                FrontPiece::NeedCredit => return LinePiece::NeedCredit,
                FrontPiece::Final(lf) => {
                    return LinePiece::Final(self.take_prefix_bytes(
                        lf,
                        lf.saturating_add(1),
                        now_ms,
                    ));
                }
                FrontPiece::Partial(n) => {
                    return LinePiece::Partial(self.take_prefix_bytes(n, n, now_ms));
                }
                FrontPiece::PullBoundary if self.pull_boundary_bytes() => {}
                FrontPiece::Empty | FrontPiece::PullBoundary => return LinePiece::Empty,
            }
        }
    }

    pub fn next_line_chunks(
        &mut self,
        max: usize,
        now_ms: i64,
    ) -> Option<Result<LineChunks, LineError>> {
        let Some((ci, local_pos, at)) = self.find_lf() else {
            return (self.buffered > max).then_some(Err(LineError::Oversized));
        };
        if at > max {
            return Some(Err(LineError::Oversized));
        }
        let after = local_pos.saturating_add(1);
        let whole = ci.saturating_add(1) == self.chunks.len()
            && self.chunks.back().is_some_and(|c| after >= c.len());
        let out = if whole {
            self.take_whole_line(local_pos)
        } else {
            self.drain_line_chunks(ci, local_pos)
        };
        self.buffered = self.buffered.saturating_sub(at.saturating_add(1));
        self.since_ms = (self.buffered > 0).then_some(now_ms);
        if !valid_chunked_utf8(&out) {
            return Some(Err(LineError::InvalidUtf8));
        }
        Some(Ok(out))
    }

    fn take_whole_line(&mut self, local_pos: usize) -> LineChunks {
        let mut dq = mem::take(&mut self.chunks);
        if let Some(last) = dq.back_mut() {
            last.truncate(local_pos);
        }
        if dq.back().is_some_and(Vec::is_empty) {
            drop(dq.pop_back());
        }
        Vec::from(dq)
    }

    fn drain_line_chunks(&mut self, ci: usize, local_pos: usize) -> LineChunks {
        let mut out = Vec::with_capacity(ci.saturating_add(1));
        for _ in 0..ci {
            if let Some(chunk) = self.chunks.pop_front()
                && !chunk.is_empty()
            {
                out.push(chunk);
            }
        }
        if let Some(mut chunk) = self.chunks.pop_front() {
            let after = local_pos.saturating_add(1);
            if after < chunk.len() {
                let tail = chunk.split_off(after);
                self.chunks.push_front(tail);
            }
            chunk.truncate(local_pos);
            if !chunk.is_empty() {
                out.push(chunk);
            }
        }
        if self.chunks.is_empty() {
            self.chunks = VecDeque::new();
        }
        out
    }

    pub fn next_line(&mut self, max: usize, now_ms: i64) -> Option<Result<String, LineError>> {
        let chunks = match self.next_line_chunks(max, now_ms)? {
            Ok(c) => c,
            Err(e) => return Some(Err(e)),
        };
        let mut iter = chunks.into_iter();
        if iter.len() <= 1 {
            let bytes = iter.next().unwrap_or_default();
            return Some(String::from_utf8(bytes).ok().ok_or(LineError::InvalidUtf8));
        }
        let total: usize = iter.as_slice().iter().map(Vec::len).sum();
        let mut flat = Vec::with_capacity(total);
        for chunk in iter {
            flat.extend_from_slice(&chunk);
        }
        Some(String::from_utf8(flat).ok().ok_or(LineError::InvalidUtf8))
    }

    #[must_use]
    pub const fn buffered(&self) -> usize {
        self.buffered
    }

    #[must_use]
    pub fn has_line(&self) -> bool {
        self.chunks.iter().any(|c| c.contains(&b'\n'))
    }

    #[must_use]
    pub fn stale(&self, now_ms: i64, limit_ms: i64) -> bool {
        self.since_ms
            .is_some_and(|t| now_ms.saturating_sub(t) > limit_ms)
    }
}

#[derive(Debug)]
pub struct UnixEndpoint {
    listener: UnixListener,
    path: PathBuf,
    identity: (u64, u64),
    #[cfg(target_vendor = "apple")]
    _directory: File,
}

#[derive(Debug)]
pub struct UnixPeer {
    stream: UnixStream,
    lines: Lines,
    deadline: Deadline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerRead {
    Data(usize),
    Pending,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerProbe {
    Empty,
    Data,
    Interrupted,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerWrite {
    Written(usize),
    Pending,
    Closed,
}

pub(super) fn io_err(err: &io::Error) -> FilesError {
    FilesError::Io {
        message: err.to_string(),
    }
}

pub(super) fn refused(path: &Path, why: &str) -> FilesError {
    FilesError::InvalidRoot {
        message: format!("{} {why}", path.display()),
    }
}

pub(super) fn owned_private(meta: &Metadata) -> bool {
    meta.uid() == geteuid().as_raw() && meta.mode() & GROUP_OR_OTHER == 0
}

pub(super) fn private_dir(path: &Path) -> Result<(), FilesError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(FilesError::NotFound {
                path: path.display().to_string(),
            });
        }
        Err(e) => return Err(io_err(&e)),
    };
    if meta.is_dir() && owned_private(&meta) {
        return Ok(());
    }
    Err(refused(path, "is not a private directory of this user"))
}

pub(super) fn child(root: &Path, name: &str) -> Result<PathBuf, FilesError> {
    let plain = !name.is_empty() && !name.contains('/') && name != "." && name != "..";
    if plain {
        return Ok(root.join(name));
    }
    Err(FilesError::PathEscape {
        path: name.to_owned(),
    })
}

#[cfg(target_vendor = "apple")]
const ATOMIC: SocketFlags = SocketFlags::empty();
#[cfg(not(target_vendor = "apple"))]
const ATOMIC: SocketFlags = SocketFlags::NONBLOCK.union(SocketFlags::CLOEXEC);

fn connect_now(path: &Path) -> io::Result<UnixStream> {
    let fd = fd_exclusive(|| {
        let fd = socket_with(AddressFamily::UNIX, SocketType::STREAM, ATOMIC, None)?;
        #[cfg(test)]
        window_open(&fd);
        fcntl_setfd(&fd, FdFlags::CLOEXEC).map(|()| fd)
    })?;
    ioctl_fionbio(&fd, true)?;
    connect(&fd, &SocketAddrUnix::new(path)?)?;
    Ok(UnixStream::from(fd))
}

#[cfg(target_vendor = "apple")]
fn endpoint_directory(
    path: &Path,
    lock: impl FnOnce(&File) -> Result<(), fs::TryLockError>,
) -> Result<File, FilesError> {
    let parent = path
        .parent()
        .ok_or_else(|| refused(path, "has no parent"))?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let dir = File::from(open(parent, flags, Mode::empty()).map_err(|e| io_err(&e.into()))?);
    lock(&dir).map_err(|e| match e {
        fs::TryLockError::WouldBlock => refused(path, "is held by a live endpoint"),
        fs::TryLockError::Error(err) => io_err(&err),
    })?;
    Ok(dir)
}

fn reclaim(path: &Path) -> Result<(), FilesError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_err(&e)),
    };
    if !meta.file_type().is_socket() || meta.uid() != geteuid().as_raw() {
        return Err(refused(path, "is a foreign entry"));
    }
    match connect_now(path) {
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
            #[cfg(target_vendor = "apple")]
            let _reclaim = endpoint_directory(path, File::try_lock)?;
            fs::remove_file(path).map_err(|e| io_err(&e))
        }
        Ok(_) => Err(refused(path, "is held by a live endpoint")),
        Err(e) if e.kind() == ErrorKind::WouldBlock => {
            Err(refused(path, "is held by a live endpoint"))
        }
        Err(e) => Err(io_err(&e)),
    }
}

impl UnixEndpoint {
    pub fn bind(files: &FilesPower, dir: &str, name: &str) -> Result<Self, FilesError> {
        let parent = child(files.root(), dir)?;
        match DirBuilder::new().mode(0o700).create(&parent) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(io_err(&e)),
            Ok(()) | Err(_) => private_dir(&parent)?,
        }
        let (path, staged) = (child(&parent, name)?, child(&parent, &format!(".{name}"))?);
        if staged.as_os_str().len() >= SUN_PATH_MAX {
            return Err(refused(&path, "is longer than a socket path may be"));
        }
        reclaim(&path)?;
        reclaim(&staged)?;
        #[cfg(target_vendor = "apple")]
        let directory = endpoint_directory(&path, File::try_lock_shared)?;
        let listener = fd_exclusive(|| UnixListener::bind(&staged)).map_err(|e| io_err(&e))?;
        fs::set_permissions(&staged, Permissions::from_mode(0o600))
            .and_then(|()| listener.set_nonblocking(true))
            .and_then(|()| fs::rename(&staged, &path))
            .map_err(|e| io_err(&e))?;
        let ours = fs::symlink_metadata(&path).map_err(|e| io_err(&e))?;
        Ok(Self {
            listener,
            #[cfg(target_vendor = "apple")]
            _directory: directory,
            identity: (ours.dev(), ours.ino()),
            path,
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn accept(&self) -> Result<Option<UnixPeer>, FilesError> {
        match fd_exclusive(|| self.listener.accept()) {
            Ok((stream, _)) => {
                stream.set_nonblocking(true).map_err(|e| io_err(&e))?;
                Ok(Some(UnixPeer::new(stream, None)))
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(io_err(&e)),
        }
    }

    pub fn wait(&self, peers: &[(&UnixPeer, bool)], timeout: Duration) -> Result<(), FilesError> {
        let flags = |out: bool| {
            let write = if out {
                PollFlags::OUT
            } else {
                PollFlags::empty()
            };
            PollFlags::IN | write
        };
        let mut fds = vec![PollFd::new(&self.listener, PollFlags::IN)];
        fds.extend(peers.iter().map(|(p, o)| PollFd::new(&p.stream, flags(*o))));
        let at = Timespec::try_from(timeout).map_err(|e| FilesError::Io {
            message: e.to_string(),
        })?;
        match poll(&mut fds, Some(&at)) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(e) => Err(io_err(&e.into())),
        }
    }
}

impl Drop for UnixEndpoint {
    fn drop(&mut self) {
        let meta = fs::symlink_metadata(&self.path);
        if meta.is_ok_and(|m| (m.dev(), m.ino()) == self.identity) {
            drop(fs::remove_file(&self.path));
        }
    }
}

impl UnixPeer {
    #[cfg(feature = "fixture")]
    pub fn set_fixture_send_capacity(&self, bytes: usize) -> io::Result<()> {
        use rustix::net::sockopt::set_socket_send_buffer_size;
        set_socket_send_buffer_size(&self.stream, bytes).map_err(Into::into)
    }

    #[cfg(feature = "fixture")]
    pub fn reserve_fixture_send(stream: &UnixStream, bytes: usize) -> io::Result<()> {
        use rustix::net::sockopt::{set_socket_send_buffer_size, socket_send_buffer_size};
        if socket_send_buffer_size(stream)? < bytes {
            set_socket_send_buffer_size(stream, bytes)?;
        }
        Ok(())
    }

    fn new(stream: UnixStream, deadline: Deadline) -> Self {
        Self {
            stream,
            lines: Lines::default(),
            deadline,
        }
    }

    pub fn connect(
        files: &FilesPower,
        (dir, name): (&str, &str),
        (time, timeout): (Arc<dyn Monotonic>, Duration),
    ) -> Result<Self, FilesError> {
        let at = time
            .elapsed()
            .checked_add(timeout)
            .ok_or_else(|| FilesError::Io {
                message: String::from("the deadline is past what the clock can hold"),
            })?;
        let path = child(&child(files.root(), dir)?, name)?;
        let stream = connect_now(&path).map_err(|e| io_err(&e))?;
        stream.set_nonblocking(false).map_err(|e| io_err(&e))?;
        Ok(Self::new(stream, Some((time, at))))
    }

    pub fn read_some(&mut self, buf: &mut [u8]) -> Result<PeerRead, FilesError> {
        match self.stream.read(buf) {
            Ok(0) => Ok(PeerRead::Closed),
            Ok(n) => Ok(PeerRead::Data(n)),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                Ok(PeerRead::Pending)
            }
            Err(e) if e.kind() == ErrorKind::ConnectionReset => Ok(PeerRead::Closed),
            Err(e) => Err(io_err(&e)),
        }
    }

    pub fn probe_input(&self) -> Result<PeerProbe, FilesError> {
        let mut byte = [0_u8; 1];
        match recv(
            &self.stream,
            &mut byte,
            RecvFlags::PEEK | RecvFlags::DONTWAIT,
        ) {
            Ok((0, _)) => Ok(PeerProbe::Closed),
            Ok(_) => Ok(PeerProbe::Data),
            Err(e) if e == Errno::AGAIN || e == Errno::WOULDBLOCK => Ok(PeerProbe::Empty),
            Err(Errno::INTR) => Ok(PeerProbe::Interrupted),
            Err(e) if e == Errno::CONNRESET || e == Errno::PIPE => Ok(PeerProbe::Closed),
            Err(e) => Err(io_err(&e.into())),
        }
    }

    pub fn has_hangup(&self) -> Result<bool, FilesError> {
        let zero = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let mut fds = [PollFd::new(&self.stream, PollFlags::IN)];
        let hangup = PollFlags::HUP | PollFlags::ERR;
        for _ in 0..4 {
            match poll(&mut fds, Some(&zero)) {
                Ok(_) => return Ok(fds.first().is_some_and(|f| f.revents().intersects(hangup))),
                Err(Errno::INTR) => {}
                Err(e) => return Err(io_err(&e.into())),
            }
        }
        Err(FilesError::Io {
            message: String::from("poll interrupted"),
        })
    }

    pub fn write_some(&mut self, buf: &[u8]) -> Result<PeerWrite, FilesError> {
        if buf.is_empty() {
            return Ok(PeerWrite::Written(0));
        }
        match self.stream.write(buf) {
            Ok(0) => Ok(PeerWrite::Closed),
            Ok(n) => Ok(PeerWrite::Written(n)),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                Ok(PeerWrite::Pending)
            }
            Err(e) => Err(io_err(&e)),
        }
    }

    fn remaining(&self) -> Result<Option<Duration>, FilesError> {
        let Some((time, at)) = &self.deadline else {
            return Ok(None);
        };
        let left = at.saturating_sub(time.elapsed());
        if left.is_zero() {
            return Err(refused(Path::new("peer"), "timed out"));
        }
        Ok(Some(left))
    }

    fn wait_readable(&self, left: Duration) -> Result<bool, FilesError> {
        let timeout = Timespec::try_from(left).map_err(|e| FilesError::Io {
            message: e.to_string(),
        })?;
        let mut fds = [PollFd::new(&self.stream, PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) => Err(refused(Path::new("peer"), "timed out")),
            Ok(_) => self
                .stream
                .set_nonblocking(true)
                .map(|()| true)
                .map_err(|e| io_err(&e)),
            Err(Errno::INTR) => Ok(false),
            Err(e) => Err(io_err(&e.into())),
        }
    }

    pub fn send_line(&mut self, line: &str) -> Result<(), FilesError> {
        if let Some(left) = self.remaining()? {
            self.stream
                .set_nonblocking(false)
                .and_then(|()| self.stream.set_write_timeout(Some(left)))
                .map_err(|e| io_err(&e))?;
        }
        let framed = format!("{line}\n");
        self.stream
            .write_all(framed.as_bytes())
            .map_err(|e| io_err(&e))
    }

    pub fn recv_line(&mut self, max: usize) -> Result<String, FilesError> {
        loop {
            let remaining = self.remaining()?;
            match self.lines.next_line(max, 0) {
                Some(Ok(line)) => return Ok(line),
                Some(Err(LineError::Oversized)) => {
                    return Err(refused(Path::new("peer"), "sent an oversized line"));
                }
                Some(Err(LineError::InvalidUtf8)) => {
                    return Err(refused(Path::new("peer"), "sent a line that is not UTF-8"));
                }
                None => {}
            }
            if let Some(left) = remaining
                && !self.wait_readable(left)?
            {
                continue;
            }
            let mut chunk = [0_u8; CHUNK];
            match self.read_some(&mut chunk)? {
                PeerRead::Data(n) => self.lines.feed(chunk.get(..n).unwrap_or_default(), 0),
                PeerRead::Pending if remaining.is_some() => {}
                PeerRead::Pending => return Err(refused(Path::new("peer"), "timed out")),
                PeerRead::Closed => return Err(refused(Path::new("peer"), "closed")),
            }
        }
    }
}

pub(super) fn open_private(files: &FilesPower, name: &str) -> Result<(File, PathBuf), FilesError> {
    private_dir(files.root())?;
    let path = child(files.root(), name)?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = open(&path, flags, Mode::empty())
        .map(File::from)
        .map_err(|e| match e {
            Errno::NOENT => FilesError::NotFound {
                path: name.to_owned(),
            },
            Errno::LOOP | Errno::NOTDIR => refused(&path, "is not a private file of this user"),
            other => io_err(&other.into()),
        })?;
    let meta = file.metadata().map_err(|e| io_err(&e))?;
    if !meta.is_file() || meta.nlink() != 1 || !owned_private(&meta) {
        return Err(refused(&path, "is not a private file of this user"));
    }
    Ok((file, path))
}

pub(super) fn read_bounded(file: &File, path: &Path, max: u64) -> Result<Vec<u8>, FilesError> {
    let mut raw = Vec::new();
    io::copy(&mut file.take(max.saturating_add(1)), &mut raw).map_err(|e| io_err(&e))?;
    if u64::try_from(raw.len()).map_or(true, |n| n > max) {
        return Err(refused(path, "is larger than a key may be"));
    }
    Ok(raw)
}

pub fn read_private(files: &FilesPower, name: &str, max: u64) -> Result<Vec<u8>, FilesError> {
    let (file, path) = open_private(files, name)?;
    read_bounded(&file, &path, max)
}

pub fn fresh_nonce() -> Result<[u8; 32], FilesError> {
    let mut nonce = [0_u8; 32];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut nonce))
        .map_err(|e| io_err(&e))?;
    Ok(nonce)
}

#[cfg(test)]
mod tests {
    use super::{PeerProbe, PeerRead, UnixPeer};
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    #[test]
    fn unix_peer_probe_peeks_without_consuming_and_detects_hangup_with_queued_bytes() {
        let (a, mut b) = UnixStream::pair().unwrap();
        a.set_nonblocking(true).unwrap();
        let mut peer = UnixPeer::new(a, None);
        assert_eq!(peer.probe_input().unwrap(), PeerProbe::Empty);
        assert!(!peer.has_hangup().unwrap());

        b.write_all(b"x").unwrap();
        assert_eq!(peer.probe_input().unwrap(), PeerProbe::Data);
        assert!(!peer.has_hangup().unwrap());

        let mut buf = [0_u8; 4];
        assert_eq!(peer.read_some(&mut buf).unwrap(), PeerRead::Data(1));
        assert_eq!(buf[0], b'x');
        assert_eq!(peer.probe_input().unwrap(), PeerProbe::Empty);

        b.write_all(b"queued").unwrap();
        drop(b);
        assert_eq!(peer.probe_input().unwrap(), PeerProbe::Data);
        assert!(peer.has_hangup().unwrap());

        let mut drain = [0_u8; 8];
        assert_eq!(peer.read_some(&mut drain).unwrap(), PeerRead::Data(6));
        assert_eq!(peer.probe_input().unwrap(), PeerProbe::Closed);
    }
}
