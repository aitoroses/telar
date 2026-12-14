use super::conversation_auth::{PREFACE_BYTES, Purpose};
use super::conversation_lifecycle::{Scoped, Stage, StreamOwner};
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FrameOwner {
    Control,
    Stream(StreamOwner),
    Focus(StreamOwner, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeliveryGate {
    Plain,
    Boundary,
}

struct OutFrame {
    bytes: Vec<u8>,
    sent: usize,
    owner: FrameOwner,
    gate: DeliveryGate,
}

impl OutFrame {
    const fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.sent)
    }

    fn is_focus(&self, owner: StreamOwner, request: &str) -> bool {
        matches!(&self.owner, FrameOwner::Focus(o, r) if *o == owner && r == request)
    }
}

pub(super) struct Peer {
    pub(super) io: UnixPeer,
    pub(super) lines: Lines,
    pub(super) in_marks: VecDeque<u64>,
    pub(super) partial_mark: Option<u64>,
    pub(super) seen: u64,
    out: VecDeque<OutFrame>,
    out_bytes: usize,
    pub(super) written: u64,
    pub(super) queued: u64,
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
            out: VecDeque::new(),
            out_bytes: 0,
            written: 0,
            queued: 0,
            opened,
            dead: false,
            stage: Stage::Hello,
        }
    }

    pub(super) const fn out_len(&self) -> usize {
        self.out_bytes
    }

    pub(super) fn out_empty(&self) -> bool {
        self.out.is_empty()
    }

    pub(super) fn has_only_control_out(&self) -> bool {
        self.out.iter().all(|f| f.owner == FrameOwner::Control)
    }

    pub(super) fn queue_control(&mut self, line: &str) -> bool {
        self.push_frame(line, FrameOwner::Control, DeliveryGate::Plain)
    }

    pub(super) fn queue_owned(&mut self, line: &str, owner: FrameOwner) -> bool {
        self.push_frame(line, owner, DeliveryGate::Plain)
    }

    pub(super) fn queue_boundary_owned(&mut self, line: &str, owner: FrameOwner) -> Option<u64> {
        self.push_frame(line, owner, DeliveryGate::Boundary)
            .then_some(self.queued)
    }

    fn push_frame(&mut self, line: &str, owner: FrameOwner, gate: DeliveryGate) -> bool {
        let len = line.len().saturating_add(1);
        if self.out_bytes.saturating_add(line.len()) >= OUT_BYTES {
            self.dead = true;
            return false;
        }
        let mut bytes = Vec::with_capacity(len);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
        self.out.push_back(OutFrame {
            bytes,
            sent: 0,
            owner,
            gate,
        });
        self.out_bytes = self.out_bytes.saturating_add(len);
        self.queued = self
            .queued
            .saturating_add(u64::try_from(len).unwrap_or(u64::MAX));
        true
    }

    pub(super) fn discard_focus(&mut self, owner: StreamOwner, request: &str) {
        let mut kept = VecDeque::with_capacity(self.out.len());
        let mut dropped = 0_usize;
        while let Some(mut f) = self.out.pop_front() {
            if f.is_focus(owner, request) && f.sent == 0 {
                dropped = dropped.saturating_add(f.bytes.len());
                continue;
            }
            if f.is_focus(owner, request) {
                f.gate = DeliveryGate::Plain;
            }
            kept.push_back(f);
        }
        self.out = kept;
        self.out_bytes = self.out_bytes.saturating_sub(dropped);
        self.queued = self
            .queued
            .saturating_sub(u64::try_from(dropped).unwrap_or(u64::MAX));
    }

    pub(super) fn discard_non_control_or_cut(&mut self) {
        if self
            .out
            .front()
            .is_some_and(|f| f.sent > 0 && f.owner != FrameOwner::Control)
        {
            self.clear_out();
            self.dead = true;
            return;
        }
        let mut kept = VecDeque::with_capacity(self.out.len());
        let mut dropped = 0_usize;
        while let Some(f) = self.out.pop_front() {
            if f.owner == FrameOwner::Control {
                kept.push_back(f);
            } else {
                dropped = dropped.saturating_add(f.remaining());
            }
        }
        self.out = kept;
        self.out_bytes = self.out_bytes.saturating_sub(dropped);
        self.queued = self
            .queued
            .saturating_sub(u64::try_from(dropped).unwrap_or(u64::MAX));
    }

    pub(super) fn clear_out(&mut self) {
        let dropped = self.out_bytes;
        self.out.clear();
        self.out_bytes = 0;
        self.queued = self
            .queued
            .saturating_sub(u64::try_from(dropped).unwrap_or(u64::MAX));
    }

    pub(super) fn refuse(&mut self, code: &str) {
        self.discard_non_control_or_cut();
        if !self.dead {
            let _ = self.queue_control(&json!({ "refused": code }).to_string());
        }
        self.stage = Stage::Closing;
    }

    pub(super) fn finish_operator(&mut self, result: &str) {
        if let Stage::Operator(o) = &mut self.stage {
            o.waiting = None;
        }
        self.discard_non_control_or_cut();
        if !self.dead {
            let _ = self.queue_control(&json!({ "result": result }).to_string());
        }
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

    fn write_front(&mut self, max_len: usize) -> usize {
        let Some(front) = self.out.front_mut() else {
            return 0;
        };
        let end = front.sent.saturating_add(max_len).min(front.bytes.len());
        let slice = front.bytes.get(front.sent..end).unwrap_or_default();
        if slice.is_empty() {
            return 0;
        }
        match self.io.write_some(slice) {
            Ok(0) => 0,
            Ok(n) => {
                let take = n.min(slice.len());
                front.sent = front.sent.saturating_add(take);
                self.out_bytes = self.out_bytes.saturating_sub(take);
                self.written = self
                    .written
                    .saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
                if front.sent >= front.bytes.len() {
                    self.out.pop_front();
                }
                take
            }
            Err(_) => {
                self.dead = true;
                0
            }
        }
    }

    fn flush_gated_front(&mut self) -> (usize, bool, bool) {
        let Some(rem) = self.out.front().map(OutFrame::remaining) else {
            return (0, false, true);
        };
        match self.io.probe_input() {
            Ok(PeerProbe::Empty) => {
                let n = self.write_front(rem);
                (n, false, n == 0)
            }
            Ok(PeerProbe::Data) => {
                let pre = rem.saturating_sub(1);
                let n = if pre > 0 { self.write_front(pre) } else { 0 };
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
        let Some(front) = self.out.front() else {
            return (0, false, true);
        };
        if front.gate == DeliveryGate::Boundary {
            return self.flush_gated_front();
        }
        let rem = front.remaining();
        let n = self.write_front(rem);
        (n, false, n == 0)
    }

    pub(super) fn unstarted_focus_front(&self) -> Option<(StreamOwner, String)> {
        let front = self.out.front()?;
        if front.sent != 0 {
            return None;
        }
        match &front.owner {
            FrameOwner::Focus(owner, req) => Some((*owner, req.clone())),
            FrameOwner::Control | FrameOwner::Stream(_) => None,
        }
    }

    pub(super) fn flush_until_unstarted_focus(&mut self) -> FlushOutcome {
        let mut sent = 0_usize;
        let mut held = false;
        while !self.out.is_empty() && !self.dead && self.unstarted_focus_front().is_none() {
            let (n, is_held, stop) = self.flush_one_step();
            sent = sent.saturating_add(n);
            held |= is_held;
            if stop {
                break;
            }
        }
        FlushOutcome { sent, held }
    }

    pub(super) fn flush_front_frame(&mut self) -> FlushOutcome {
        let (sent, held, _) = self.flush_one_step();
        FlushOutcome { sent, held }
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
