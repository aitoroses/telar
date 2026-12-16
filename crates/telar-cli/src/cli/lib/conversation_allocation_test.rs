use super::conversation_history_compact::CompactHistoryItem;
use super::conversation_history_index::HistoryIndex;
use core::cell::RefCell;
use core::{mem, ptr};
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
}

#[derive(Clone, Copy)]
enum Kind {
    Unclassified,
    Container,
    Body,
    Shared,
}

enum Event {
    New(usize, Kind),
    Free(usize),
}

#[derive(Default)]
struct Trace {
    live: BTreeMap<usize, usize>,
    events: Vec<Event>,
}

impl Trace {
    fn record(&mut self, addr: usize, n: usize) {
        self.live.insert(addr, self.events.len());
        self.events.push(Event::New(n, Kind::Unclassified));
    }

    fn release(&mut self, addr: usize) -> bool {
        let Some(idx) = self.live.remove(&addr) else {
            return false;
        };
        self.events.push(Event::Free(idx));
        true
    }

    fn identify<T: ?Sized>(&mut self, object: &T, kind: Kind) {
        let addr = ptr::from_ref(object).cast::<u8>().addr();
        let Some((&start, &idx)) = self.live.range(..=addr).next_back() else {
            return;
        };
        let Some(Event::New(size, category)) = self.events.get_mut(idx) else {
            return;
        };
        if addr.saturating_sub(start) < *size && matches!(category, Kind::Unclassified) {
            *category = kind;
        }
    }

    fn change(&self, event: &Event) -> (usize, Kind, bool) {
        match *event {
            Event::New(n, kind) => (n, kind, true),
            Event::Free(idx) => {
                let Some(Event::New(n, kind)) = self.events.get(idx) else {
                    panic!("release without allocation")
                };
                (*n, *kind, false)
            }
        }
    }
    fn peak(&self) -> Peak {
        let mut current = Peak::default();
        let mut peak = Peak::default();
        for event in &self.events {
            let (n, kind, add) = self.change(event);
            let op = if add {
                usize::checked_add
            } else {
                usize::checked_sub
            };
            let adjust = |value| op(value, n).unwrap();
            match kind {
                Kind::Container => current.containers = adjust(current.containers),
                Kind::Body => current.bodies = adjust(current.bodies),
                Kind::Shared => current.shared = adjust(current.shared),
                Kind::Unclassified => {}
            }
            if !matches!(kind, Kind::Container) {
                current.bounded = adjust(current.bounded);
            }
            if current.bounded > peak.bounded {
                peak = current;
            }
        }
        peak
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
        if let Some(first) = items.first() {
            t.identify(first, Kind::Container);
        }
        for item in items {
            t.identify(item.as_ref(), Kind::Container);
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
            f(t);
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
                report.peak = t.peak();
            }
            report
        })
    })
}
