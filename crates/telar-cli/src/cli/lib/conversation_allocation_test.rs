use super::conversation_history_index::HistoryIndex;
use core::cell::RefCell;
use core::{mem, ptr};
use std::alloc::System;
use std::collections::BTreeMap;
use std::sync::Once;
use tracking_allocator::{AllocationGroupId, AllocationRegistry, AllocationTracker, Allocator};

#[global_allocator]
static ALLOC: Allocator<System> = Allocator::system();
static START: Once = Once::new();
struct Tracker;

#[derive(Default, Debug)]
pub(super) struct Report {
    pub(super) bytes_max: u64,
    pub(super) bytes_total: u64,
    pub(super) bytes_current: i64,
    pub(super) peak: Peak,
    pub(super) peak_phase: &'static str,
    pub(super) final_snapshot: Snapshot,
    pub(super) final_live_count: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub(super) working: usize,
    pub(super) unique_payload: usize,
    pub(super) shared_index: usize,
    pub(super) capacity: usize,
    pub(super) scratch: usize,
    pub(super) overhead: usize,
}

impl Snapshot {
    pub(super) const fn total(self) -> usize {
        self.working.saturating_add(self.shared_index)
    }

    pub(super) const fn working_sum(self) -> usize {
        self.unique_payload
            .saturating_add(self.capacity)
            .saturating_add(self.scratch)
            .saturating_add(self.overhead)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Peak {
    pub(super) total: Snapshot,
    pub(super) working: Snapshot,
    pub(super) index: Snapshot,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Overhead,
    Index,
    Payload,
    Scratch,
}

struct Allocation {
    size: usize,
    used: usize,
    kind: Kind,
}

#[derive(Default)]
struct Trace {
    live: BTreeMap<usize, Allocation>,
    current: Snapshot,
    peak: Peak,
    phase: &'static str,
    peak_phase: &'static str,
    seq: u64,
    total_seq: u64,
    working_seq: u64,
    index_seq: u64,
    prev_working: Snapshot,
    prev_working_seq: u64,
}

impl Trace {
    fn record(&mut self, addr: usize, n: usize) {
        let prior = self.live.insert(
            addr,
            Allocation {
                size: n,
                used: n,
                kind: Kind::Overhead,
            },
        );
        assert!(prior.is_none());
        self.seq = self.seq.saturating_add(1);
        self.current.overhead = self.current.overhead.checked_add(n).unwrap();
        self.current.working = self.current.working.checked_add(n).unwrap();
        self.update_peaks_on_alloc();
    }

    fn update_peaks_on_alloc(&mut self) {
        if self.current.shared_index > self.peak.index.shared_index {
            self.peak.index = self.current;
            self.index_seq = self.seq;
        }
        if self.current.total() > self.peak.total.total() {
            self.peak.total = self.current;
            self.peak_phase = self.phase;
            self.total_seq = self.seq;
        }
        if self.current.working > self.peak.working.working {
            self.prev_working = self.peak.working;
            self.prev_working_seq = self.working_seq;
            self.peak.working = self.current;
            self.working_seq = self.seq;
        }
    }

    fn update_peaks_on_classify(&mut self) {
        if self.total_seq == self.seq {
            self.peak.total = self.current;
        } else if self.current.total() > self.peak.total.total() {
            self.peak.total = self.current;
            self.peak_phase = self.phase;
            self.total_seq = self.seq;
        }
        if self.working_seq == self.seq {
            if self.current.working >= self.prev_working.working {
                self.peak.working = self.current;
            } else {
                self.peak.working = self.prev_working;
                self.working_seq = self.prev_working_seq;
            }
        } else if self.current.working > self.peak.working.working {
            self.prev_working = self.peak.working;
            self.prev_working_seq = self.working_seq;
            self.peak.working = self.current;
            self.working_seq = self.seq;
        }
        if self.current.shared_index > self.peak.index.shared_index || self.index_seq == self.seq {
            self.peak.index = self.current;
            self.index_seq = self.seq;
        }
    }

    fn release(&mut self, addr: usize) -> bool {
        let Some(Allocation { size, used, kind }) = self.live.remove(&addr) else {
            return false;
        };
        self.seq = self.seq.saturating_add(1);
        let slack = size.saturating_sub(used);
        let now = &mut self.current;
        match kind {
            Kind::Overhead => {
                now.overhead = now.overhead.checked_sub(size).unwrap();
                now.working = now.working.checked_sub(size).unwrap();
            }
            Kind::Payload => {
                now.unique_payload = now.unique_payload.checked_sub(used).unwrap();
                now.capacity = now.capacity.checked_sub(slack).unwrap();
                now.working = now.working.checked_sub(size).unwrap();
            }
            Kind::Scratch => {
                now.scratch = now.scratch.checked_sub(used).unwrap();
                now.capacity = now.capacity.checked_sub(slack).unwrap();
                now.working = now.working.checked_sub(size).unwrap();
            }
            Kind::Index => {
                now.shared_index = now.shared_index.checked_sub(size).unwrap();
            }
        }
        true
    }

    fn classify_addr(&mut self, addr: usize, kind: Kind, used_hint: Option<usize>) {
        let Some((&start, alloc)) = self.live.range_mut(..=addr).next_back() else {
            return;
        };
        let size = alloc.size;
        if addr.saturating_sub(start) >= size || alloc.kind != Kind::Overhead {
            return;
        }
        let used = used_hint.map_or(size, |u| u.min(size));
        let slack = size.saturating_sub(used);
        alloc.kind = kind;
        alloc.used = used;
        let now = &mut self.current;
        now.overhead = now.overhead.checked_sub(size).unwrap();
        match kind {
            Kind::Overhead => {
                now.overhead = now.overhead.checked_add(size).unwrap();
                return;
            }
            Kind::Payload => {
                now.unique_payload = now.unique_payload.checked_add(used).unwrap();
                now.capacity = now.capacity.checked_add(slack).unwrap();
            }
            Kind::Scratch => {
                now.scratch = now.scratch.checked_add(used).unwrap();
                now.capacity = now.capacity.checked_add(slack).unwrap();
            }
            Kind::Index => {
                now.working = now.working.checked_sub(size).unwrap();
                now.shared_index = now.shared_index.checked_add(size).unwrap();
            }
        }
        self.update_peaks_on_classify();
    }

    fn identify<T: ?Sized>(&mut self, object: &T, kind: Kind, used: Option<usize>) {
        let addr = ptr::from_ref(object).cast::<u8>().addr();
        self.classify_addr(addr, kind, used);
    }

    fn push_stack_scratch(&mut self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        self.seq = self.seq.saturating_add(1);
        self.current.scratch = self.current.scratch.checked_add(bytes).unwrap();
        self.current.working = self.current.working.checked_add(bytes).unwrap();
        self.update_peaks_on_alloc();
    }

    fn pop_stack_scratch(&mut self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        self.seq = self.seq.saturating_add(1);
        self.current.scratch = self.current.scratch.checked_sub(bytes).unwrap();
        self.current.working = self.current.working.checked_sub(bytes).unwrap();
    }
}

#[derive(Default)]
struct State {
    info: Report,
    trace: Option<Trace>,
}

thread_local! {
    static STACK: RefCell<Vec<State>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn identify_payload_slice(slice: &[u8]) {
    if !slice.is_empty() {
        identify(|t| t.identify(slice, Kind::Payload, Some(slice.len())));
    }
}

pub(super) fn identify_scratch_slice(slice: &[u8]) {
    if !slice.is_empty() {
        identify(|t| t.identify(slice, Kind::Scratch, Some(slice.len())));
    }
}

pub(super) fn identify_index_ptr(addr: usize) {
    if addr != 0 {
        identify(|t| t.classify_addr(addr, Kind::Index, None));
    }
}

pub(super) fn identify_index(index: &HistoryIndex) {
    identify(|t| {
        index.visit_alloc_addrs(&mut |addr| t.classify_addr(addr, Kind::Index, None));
    });
}

pub(super) fn current_snapshot() -> Snapshot {
    let mut out = Snapshot::default();
    identify(|t| out = t.current);
    out
}

pub(super) struct StackScratchGuard {
    bytes: usize,
}

impl Drop for StackScratchGuard {
    fn drop(&mut self) {
        if self.bytes > 0 {
            identify(|t| t.pop_stack_scratch(self.bytes));
        }
    }
}

pub(super) fn charge_stack_scratch(bytes: usize) -> StackScratchGuard {
    let mut charged = 0_usize;
    identify(|t| {
        t.push_stack_scratch(bytes);
        charged = bytes;
    });
    StackScratchGuard { bytes: charged }
}

pub(super) fn set_phase(phase: &'static str) {
    identify(|t| t.phase = phase);
}

fn identify(f: impl FnOnce(&mut Trace)) {
    STACK.with(|states| {
        if let Some(t) = states
            .borrow_mut()
            .last_mut()
            .and_then(|s| s.trace.as_mut())
        {
            opt_out(|| f(t));
        }
    });
}

fn each_state(mut action: impl FnMut(&mut State)) {
    STACK
        .try_with(|states| {
            for state in &mut *states.borrow_mut() {
                action(state);
            }
        })
        .unwrap_or_default();
}

impl AllocationTracker for Tracker {
    fn allocated(&self, addr: usize, object_size: usize, _: usize, _: AllocationGroupId) {
        each_state(|s| {
            if let Some(t) = &mut s.trace {
                t.record(addr, object_size);
            }
            let info = &mut s.info;
            info.bytes_total = info
                .bytes_total
                .saturating_add(u64::try_from(object_size).unwrap_or(u64::MAX));
            info.bytes_current = info
                .bytes_current
                .saturating_add(i64::try_from(object_size).unwrap_or(i64::MAX));
            info.bytes_max = info
                .bytes_max
                .max(u64::try_from(info.bytes_current).unwrap_or_default());
        });
    }

    fn deallocated(
        &self,
        addr: usize,
        object_size: usize,
        _: usize,
        _: AllocationGroupId,
        _: AllocationGroupId,
    ) {
        each_state(|s| {
            if let Some(t) = &mut s.trace
                && !t.release(addr)
            {
                return;
            }
            s.info.bytes_current = s
                .info
                .bytes_current
                .saturating_sub(i64::try_from(object_size).unwrap_or(i64::MAX));
        });
    }
}

pub(super) fn opt_out<T>(f: impl FnOnce() -> T) -> T {
    AllocationRegistry::untracked(f)
}

pub(super) fn measure(f: impl FnOnce()) -> Report {
    measure_inner(None, f)
}

pub(super) fn measure_storage(f: impl FnOnce()) -> Report {
    measure_inner(Some(Trace::default()), f)
}

struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        opt_out(|| {
            STACK.with(|s| s.borrow_mut().pop());
        });
    }
}

fn measure_inner(trace: Option<Trace>, f: impl FnOnce()) -> Report {
    START.call_once(|| {
        AllocationRegistry::set_global_tracker(Tracker).unwrap();
        AllocationRegistry::enable_tracking();
    });
    opt_out(|| {
        STACK.with(|s| {
            s.borrow_mut().push(State {
                trace,
                ..State::default()
            });
        });
    });
    let _guard = Guard;
    f();
    opt_out(|| {
        STACK.with(|stack| {
            let mut s = stack.borrow_mut();
            let state = s.last_mut().unwrap();
            let mut report = mem::take(&mut state.info);
            if let Some(t) = state.trace.take() {
                report.peak = t.peak;
                report.peak_phase = t.peak_phase;
                report.final_snapshot = t.current;
                report.final_live_count = t.live.len();
            }
            report
        })
    })
}
