use super::conversation_history_batch::PinnedPool;
use super::conversation_history_compact::CompactHistoryItem;
use super::conversation_history_index::HistoryIndex;
use super::conversation_history_stage::apply_pull_chunk;
use core::cell::RefCell;
use core::{mem, ptr};
use serde_json::json;
use std::alloc::System;
use std::collections::BTreeMap;
use std::sync::{Arc, Once};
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
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Peak {
    pub(super) bounded: usize,
    pub(super) containers: usize,
    pub(super) bodies: usize,
    pub(super) shared: usize,
    pub(super) index_max: usize,
}

#[derive(Clone, Copy)]
enum Kind {
    Unclassified,
    Container,
    Body,
    Shared,
}

struct Allocation {
    size: usize,
    kind: Kind,
}

#[derive(Default)]
struct Trace {
    live: BTreeMap<usize, Allocation>,
    current: Peak,
    peak: Peak,
}

impl Trace {
    fn record(&mut self, addr: usize, n: usize) {
        let prior = self.live.insert(
            addr,
            Allocation {
                size: n,
                kind: Kind::Unclassified,
            },
        );
        assert!(prior.is_none());
        self.current.bounded = self.current.bounded.checked_add(n).unwrap();
        if self.current.bounded > self.peak.bounded {
            self.peak = self.current;
        }
    }

    fn release(&mut self, addr: usize) -> bool {
        let Some(Allocation { size, kind }) = self.live.remove(&addr) else {
            return false;
        };
        let now = &mut self.current;
        match kind {
            Kind::Unclassified => {}
            Kind::Body => now.bodies = now.bodies.checked_sub(size).unwrap(),
            Kind::Container => now.containers = now.containers.checked_sub(size).unwrap(),
            Kind::Shared => now.shared = now.shared.checked_sub(size).unwrap(),
        }
        if matches!(kind, Kind::Unclassified | Kind::Body) {
            now.bounded = now.bounded.checked_sub(size).unwrap();
        }
        true
    }

    fn identify<T: ?Sized>(&mut self, object: &T, kind: Kind) {
        let addr = ptr::from_ref(object).cast::<u8>().addr();
        let Some((&start, alloc)) = self.live.range_mut(..=addr).next_back() else {
            return;
        };
        let size = alloc.size;
        if addr.saturating_sub(start) >= size || !matches!(alloc.kind, Kind::Unclassified) {
            return;
        }
        alloc.kind = kind;
        let now = &mut self.current;
        match kind {
            Kind::Unclassified => return,
            Kind::Body => {
                now.bodies = now.bodies.checked_add(size).unwrap();
                return;
            }
            Kind::Container => now.containers = now.containers.checked_add(size).unwrap(),
            Kind::Shared => now.shared = now.shared.checked_add(size).unwrap(),
        }
        now.bounded = now.bounded.checked_sub(size).unwrap();
        now.index_max = now.index_max.max(now.containers.saturating_add(now.shared));
        self.peak.index_max = now.index_max;
    }
}

#[derive(Default)]
struct State {
    info: Report,
    trace: Option<Trace>,
}
thread_local! {static STACK:RefCell<Vec<State>>=const{RefCell::new(Vec::new())};}

pub(super) fn identify_index(index: &HistoryIndex) {
    identify(|t| {
        for s in index.interner.iter() {
            t.identify(s, Kind::Container);
            t.identify(s.as_ref(), Kind::Shared);
        }
        for s in &index.seen {
            t.identify(s, Kind::Container);
            t.identify(s.as_bytes(), Kind::Shared);
        }
        for (k, v) in &index.aliases {
            t.identify(v, Kind::Container);
            t.identify(k.as_bytes(), Kind::Shared);
            t.identify(v.as_bytes(), Kind::Shared);
        }
        for (k, v) in &index.items {
            t.identify(v, Kind::Container);
            t.identify(k.anchor_arc().as_ref(), Kind::Shared);
            t.identify(v.owner.as_ref(), Kind::Shared);
            t.identify(v.hash.as_bytes(), Kind::Shared);
        }
    });
}

pub(super) fn identify_items(items: &[Arc<CompactHistoryItem>]) {
    identify(|t| {
        for item in items {
            t.identify(item.text.as_bytes(), Kind::Body);
        }
    });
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
            }
            report
        })
    })
}
#[test]
fn live_peak_ledger_alloc_forced_move_preserves_borrowed_fragment() {
    let pinned = PinnedPool::default();
    let mut slots = vec![None, None];
    let mut reserved = 0_usize;
    let mut required = 0;
    let info = measure_storage(|| {
        let mut feed = |idx: usize, n: usize| {
            let complete = idx == 0 || n == 90_000;
            let mut chunk = json!({"index":idx,"id":format!("user:u:move:{idx}"),"role":"user","order":idx,"revision":1,"complete":complete});
            if slots[idx].is_none() && !complete {
                chunk["textBytes"] = json!(520_000);
            }
            chunk["text"] = serde_json::Value::String("x".repeat(n));
            apply_pull_chunk(
                &mut slots,
                chunk,
                (&[], &pinned),
                (&mut reserved, 1_040_000),
            )
            .unwrap();
            let text = &mut slots[idx].as_mut().unwrap().text;
            if n == 220_000 {
                text.shrink_to_fit();
            }
            (text.as_ptr().addr(), text.capacity())
        };
        let (_, first) = feed(0, 520_000);
        feed(1, 220_000);
        let (old, capacity) = feed(1, 210_000);
        assert!(capacity < 520_000);
        let (new, replacement) = feed(1, 90_000);
        assert_ne!(old, new);
        required = first
            .saturating_add(capacity)
            .saturating_add(90_000)
            .saturating_add(replacement);
    });
    assert!(required > 1_400_000);
    assert!(
        info.peak.bounded >= required,
        "{info:?} misses moving capacity {required}"
    );
    assert_eq!(reserved, 1_040_000);
    assert!(
        slots
            .iter()
            .flatten()
            .all(|i| i.complete && i.text == "x".repeat(520_000))
    );
}
