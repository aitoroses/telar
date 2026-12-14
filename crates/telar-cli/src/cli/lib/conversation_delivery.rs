use super::conversation_auth::{PREFACE_BYTES, Purpose};
use super::conversation_lifecycle::{Scoped, Stage};
use super::conversation_wire::MAX_LINE;
use serde_json::json;
use std::collections::VecDeque;
use telar_powers::files::{Lines, PeerProbe, PeerRead, UnixPeer};

pub(super) const MAX_PEERS: usize = 16;
pub(super) const MAX_HANDSHAKES: usize = 4;
pub(super) const HANDSHAKE_MS: i64 = 5_000;
pub(super) const LINE_MS: i64 = 10_000;
pub(super) const FOCUS_MS: i64 = 10_000;
pub(super) const OUT_BYTES: usize = 4_194_304;
pub(super) const READ_BUDGET: usize = 65_536;
pub(super) const FRAMES_PER_TURN: usize = 32;
pub(super) const ACCEPTS_PER_TURN: usize = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FlushOutcome {
    pub(super) sent: usize,
    pub(super) held: bool,
}

pub(super) struct Peer {
    pub(super) io: UnixPeer,
    pub(super) lines: Lines,
    pub(super) in_marks: VecDeque<u64>,
    pub(super) partial_mark: Option<u64>,
    pub(super) seen: u64,
    pub(super) out: Vec<u8>,
    pub(super) written: u64,
    pub(super) queued: u64,
    pub(super) boundary: Option<u64>,
    pub(super) opened: i64,
    pub(super) dead: bool,
    pub(super) stage: Stage,
}

impl Peer {
    pub(super) fn new(io: UnixPeer, opened: i64) -> Self {
        Self {
            io,
            lines: Lines::default(),
            in_marks: VecDeque::new(),
            partial_mark: None,
            seen: 0,
            out: Vec::new(),
            written: 0,
            queued: 0,
            boundary: None,
            opened,
            dead: false,
            stage: Stage::Hello,
        }
    }

    pub(super) fn queue(&mut self, line: &str) -> bool {
        if self.out.len().saturating_add(line.len()) >= OUT_BYTES {
            self.dead = true;
            return false;
        }
        self.out.extend_from_slice(line.as_bytes());
        self.out.push(b'\n');
        let len = u64::try_from(line.len()).unwrap_or(u64::MAX);
        self.queued = self.queued.saturating_add(len).saturating_add(1);
        true
    }

    pub(super) fn queue_boundary(&mut self, line: &str) -> Option<u64> {
        self.queue(line).then(|| {
            self.boundary = Some(self.queued);
            self.queued
        })
    }

    pub(super) const fn clear_boundary(&mut self) {
        self.boundary = None;
    }

    pub(super) fn clear_out(&mut self) {
        self.out.clear();
        self.boundary = None;
    }

    pub(super) fn refuse(&mut self, code: &str) {
        self.clear_boundary();
        let _ = self.queue(&json!({ "refused": code }).to_string());
        self.stage = Stage::Closing;
    }

    pub(super) fn finish_operator(&mut self, result: &str) {
        if let Stage::Operator(o) = &mut self.stage {
            o.waiting = None;
        }
        self.clear_boundary();
        let _ = self.queue(&json!({ "result": result }).to_string());
        self.stage = Stage::Closing;
    }

    pub(super) fn binding(&self) -> Option<Scoped<'_>> {
        match &self.stage {
            Stage::Proving(p) => Some((p.purpose, &p.binding, &p.key, p.stamp)),
            Stage::Client(c) => Some((Purpose::Surface, &c.binding, &c.key, c.stamp)),
            Stage::Operator(o) => Some((Purpose::Operator, &o.binding, &o.key, o.stamp)),
            Stage::Hello | Stage::Closing => None,
        }
    }

    pub(super) const fn max_line(&self) -> usize {
        match self.stage {
            Stage::Hello | Stage::Proving(_) => PREFACE_BYTES,
            Stage::Client(_) | Stage::Operator(_) | Stage::Closing => MAX_LINE,
        }
    }

    fn stamp(&mut self, data: &[u8]) {
        for &b in data {
            let mark = *self.partial_mark.get_or_insert(self.written);
            if b == b'\n' {
                self.in_marks.push_back(mark);
                self.partial_mark = None;
            }
        }
    }

    pub(super) fn read(&mut self, now: i64) -> usize {
        let mut total = 0_usize;
        let mut chunk = [0_u8; 8192];
        while total < READ_BUDGET && !self.dead {
            let want = chunk.len().min(READ_BUDGET.saturating_sub(total));
            let Some(buf) = chunk.get_mut(..want) else {
                break;
            };
            match self.io.read_some(buf) {
                Ok(PeerRead::Data(n)) => {
                    let data = chunk.get(..n).unwrap_or_default();
                    self.stamp(data);
                    self.lines.feed(data, now);
                    total = total.saturating_add(n);
                }
                Ok(PeerRead::Pending) => break,
                Ok(PeerRead::Closed) | Err(_) => self.dead = true,
            }
        }
        total
    }

    fn write_slice(&mut self, limit: usize) -> usize {
        let slice = self.out.get(..limit).unwrap_or_default();
        match self.io.write_some(slice) {
            Ok(0) => 0,
            Ok(n) => {
                let take = n.min(self.out.len());
                self.out.drain(..take);
                self.written = self
                    .written
                    .saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
                take
            }
            Err(_) => {
                self.dead = true;
                0
            }
        }
    }

    fn crosses_boundary(&self) -> Option<u64> {
        let end = self.boundary?;
        if self.written >= end {
            return None;
        }
        let avail = u64::try_from(self.out.len()).unwrap_or(u64::MAX);
        (self.written.saturating_add(avail) >= end).then_some(end)
    }

    fn flush_boundary(&mut self, end: u64) -> (usize, bool, bool) {
        match self.io.probe_input() {
            Ok(PeerProbe::Empty) => {
                let n = self.write_slice(self.out.len());
                if self.written >= end {
                    self.boundary = None;
                }
                (n, false, n == 0)
            }
            Ok(PeerProbe::Data) => {
                let pre = end.saturating_sub(1).saturating_sub(self.written);
                let limit = usize::try_from(pre).unwrap_or(self.out.len());
                let n = if limit > 0 {
                    self.write_slice(limit.min(self.out.len()))
                } else {
                    0
                };
                (n, true, true)
            }
            Ok(PeerProbe::Interrupted) => (0, true, true),
            Ok(PeerProbe::Closed) | Err(_) => {
                self.dead = true;
                (0, false, true)
            }
        }
    }

    fn flush_one_step(&mut self) -> (usize, bool, bool) {
        if let Some(end) = self.crosses_boundary() {
            return self.flush_boundary(end);
        }
        if self.boundary.is_some_and(|end| self.written >= end) {
            self.boundary = None;
        }
        let n = self.write_slice(self.out.len());
        (n, false, n == 0)
    }

    pub(super) fn flush(&mut self) -> FlushOutcome {
        let mut sent = 0_usize;
        let mut held = false;
        while !self.out.is_empty() && !self.dead {
            let (n, is_held, stop) = self.flush_one_step();
            sent = sent.saturating_add(n);
            held |= is_held;
            if stop {
                break;
            }
        }
        FlushOutcome { sent, held }
    }
}
