pub(super) const TURN_READ_CAP: usize = 262_144;
pub(super) const TURN_HASH_CAP: usize = 262_144;
pub(super) const TURN_ENCODE_CAP: usize = 262_144;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BudgetReservation {
    reserved: usize,
}

impl BudgetReservation {
    pub(super) const fn amount(self) -> usize {
        self.reserved
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnBudget {
    read: usize,
    hash: usize,
    encode: usize,
}

impl Default for TurnBudget {
    fn default() -> Self {
        Self::fresh()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettleMode {
    Exact,
    Conservative,
}

impl TurnBudget {
    #[must_use]
    pub const fn fresh() -> Self {
        Self {
            read: TURN_READ_CAP,
            hash: TURN_HASH_CAP,
            encode: TURN_ENCODE_CAP,
        }
    }

    pub const fn reset(&mut self) {
        self.read = TURN_READ_CAP;
        self.hash = TURN_HASH_CAP;
        self.encode = TURN_ENCODE_CAP;
    }

    #[must_use]
    pub const fn read_rem(self) -> usize {
        self.read
    }

    #[must_use]
    pub const fn hash_rem(self) -> usize {
        self.hash
    }

    #[must_use]
    pub const fn encode_rem(self) -> usize {
        self.encode
    }

    #[must_use]
    pub const fn can_read_and_hash(self) -> bool {
        self.read > 0 && self.hash > 0
    }

    #[must_use]
    pub const fn max_read_hash(self, want: usize) -> usize {
        let cap = if self.read < self.hash {
            self.read
        } else {
            self.hash
        };
        if want < cap { want } else { cap }
    }

    #[must_use]
    pub const fn max_encode(self, want: usize) -> usize {
        if want < self.encode {
            want
        } else {
            self.encode
        }
    }

    pub const fn charge_read(&mut self, bytes: usize) {
        self.read = self.read.saturating_sub(bytes);
    }

    pub const fn charge_hash(&mut self, bytes: usize) {
        self.hash = self.hash.saturating_sub(bytes);
    }

    pub const fn charge_encode(&mut self, bytes: usize) {
        self.encode = self.encode.saturating_sub(bytes);
    }

    pub(super) const fn reserve_encode(&mut self, want: usize) -> Option<BudgetReservation> {
        if self.encode < want {
            return None;
        }
        self.encode = self.encode.saturating_sub(want);
        Some(BudgetReservation { reserved: want })
    }

    pub(super) const fn settle_encode(
        &mut self,
        res: BudgetReservation,
        actual: usize,
        mode: SettleMode,
    ) {
        if matches!(mode, SettleMode::Exact) {
            let refund = res.reserved.saturating_sub(actual);
            let next = self.encode.saturating_add(refund);
            self.encode = if next > TURN_ENCODE_CAP {
                TURN_ENCODE_CAP
            } else {
                next
            };
        }
    }

    pub(super) const fn reserve_hash(&mut self, want: usize) -> Option<BudgetReservation> {
        if self.hash < want {
            return None;
        }
        self.hash = self.hash.saturating_sub(want);
        Some(BudgetReservation { reserved: want })
    }

    const fn settle_hash_core(
        &mut self,
        res: BudgetReservation,
        actual: usize,
        mode: SettleMode,
    ) -> usize {
        match mode {
            SettleMode::Exact => {
                let refund = res.reserved.saturating_sub(actual);
                let next = self.hash.saturating_add(refund);
                self.hash = if next > TURN_HASH_CAP {
                    TURN_HASH_CAP
                } else {
                    next
                };
                res.reserved.saturating_sub(refund)
            }
            SettleMode::Conservative => res.reserved,
        }
    }

    #[cfg(not(test))]
    pub(super) const fn settle_hash(
        &mut self,
        res: BudgetReservation,
        actual: usize,
        mode: SettleMode,
    ) {
        let _ = self.settle_hash_core(res, actual, mode);
    }

    #[cfg(test)]
    pub(super) fn settle_hash(&mut self, res: BudgetReservation, actual: usize, mode: SettleMode) {
        let debited = self.settle_hash_core(res, actual, mode);
        observe::record_js_digest(debited);
    }

    #[cfg(test)]
    #[must_use]
    pub const fn with_caps(read: usize, hash: usize, encode: usize) -> Self {
        Self { read, hash, encode }
    }
}

#[cfg(test)]
pub(super) mod observe {
    use core::cell::{Cell, RefCell};
    use core::marker::PhantomData;
    use std::collections::BTreeMap;

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub(in super::super) struct ObservedTurnBytes {
        pub(in super::super) read: usize,
        pub(in super::super) hash: usize,
        pub(in super::super) encode: usize,
        pub(in super::super) write_scratch: usize,
        pub(in super::super) bridge_req: usize,
        pub(in super::super) bridge_resp: usize,
        pub(in super::super) js_digest: usize,
        pub(in super::super) js_source_digest: usize,
        pub(in super::super) upserts_queued: usize,
        pub(in super::super) upsert_bytes_queued: usize,
    }

    impl ObservedTurnBytes {
        pub(in super::super) const fn total_hash(self) -> usize {
            self.hash.saturating_add(self.js_digest)
        }

        pub(in super::super) const fn total_encode(self) -> usize {
            self.encode
                .saturating_add(self.bridge_req)
                .saturating_add(self.bridge_resp)
        }
    }

    type PostReadHook = Box<dyn FnMut()>;

    thread_local! {
        static ACTIVE_SEAT: RefCell<Option<String>> = const { RefCell::new(None) };
        static BY_SEAT: RefCell<BTreeMap<String, ObservedTurnBytes>> = const { RefCell::new(BTreeMap::new()) };
        static POST_READ_HOOK: RefCell<Option<PostReadHook>> = const { RefCell::new(None) };
        static STAGE_RETAINED: RefCell<(usize, usize)> = const { RefCell::new((0, 0)) };
        static TRACK_PEAKS: Cell<bool> = const { Cell::new(false) };
        static RUST_HISTORY_PEAKS: RefCell<(usize, usize, usize)> = const { RefCell::new((0, 0, 0)) };
        static RUST_ALLOC_PEAKS: RefCell<(usize, usize, usize)> = const { RefCell::new((0, 0, 0)) };
    }

    pub(in super::super) struct SeatGuard {
        prev: Option<String>,
    }

    impl SeatGuard {
        pub(in super::super) fn enter(seat: Option<&str>) -> Self {
            let prev = ACTIVE_SEAT.with(|cell| cell.replace(seat.map(ToOwned::to_owned)));
            Self { prev }
        }
    }

    impl Drop for SeatGuard {
        fn drop(&mut self) {
            ACTIVE_SEAT.with(|cell| {
                let _prev = cell.replace(self.prev.take());
            });
        }
    }

    pub(in super::super) fn reset() {
        BY_SEAT.with(|cell| cell.borrow_mut().clear());
    }

    pub(in super::super) fn snapshot() -> BTreeMap<String, ObservedTurnBytes> {
        BY_SEAT.with(|cell| cell.borrow().clone())
    }

    pub(in super::super) fn seat_bytes(seat: &str) -> ObservedTurnBytes {
        BY_SEAT.with(|cell| cell.borrow().get(seat).copied().unwrap_or_default())
    }

    fn record(update: impl FnOnce(&mut ObservedTurnBytes)) {
        let key = ACTIVE_SEAT.with(|cell| {
            cell.borrow()
                .clone()
                .unwrap_or_else(|| String::from("_unscoped"))
        });
        BY_SEAT.with(|cell| {
            let mut map = cell.borrow_mut();
            update(map.entry(key).or_default());
        });
    }

    pub(in super::super) fn record_read(bytes: usize) {
        if bytes > 0 {
            record(|o| o.read = o.read.saturating_add(bytes));
        }
    }

    pub(in super::super) fn record_hash(bytes: usize) {
        if bytes > 0 {
            record(|o| o.hash = o.hash.saturating_add(bytes));
        }
    }

    pub(in super::super) fn record_encode(bytes: usize) {
        if bytes > 0 {
            record(|o| o.encode = o.encode.saturating_add(bytes));
        }
    }

    pub(in super::super) fn record_write_scratch(bytes: usize) {
        record(|o| o.write_scratch = o.write_scratch.saturating_add(bytes));
    }

    pub(in super::super) fn record_bridge_req(req: usize) {
        if req > 0 {
            record(|o| o.bridge_req = o.bridge_req.saturating_add(req));
        }
    }

    pub(in super::super) fn record_bridge_resp(resp: usize) {
        if resp > 0 {
            record(|o| o.bridge_resp = o.bridge_resp.saturating_add(resp));
        }
    }

    pub(in super::super) fn record_js_digest(bytes: usize) {
        if bytes > 0 {
            record(|o| o.js_digest = o.js_digest.saturating_add(bytes));
        }
    }

    pub(in super::super) fn record_js_source_digest(bytes: usize) {
        if bytes > 0 {
            record(|o| o.js_source_digest = o.js_source_digest.saturating_add(bytes));
        }
    }

    pub(in super::super) fn record_stage_retained(bytes: usize) {
        STAGE_RETAINED.with(|cell| {
            let mut st = cell.borrow_mut();
            st.0 = bytes;
            st.1 = st.1.max(bytes);
        });
    }

    pub(in super::super) fn reset_stage_retained() {
        STAGE_RETAINED.with(|cell| {
            *cell.borrow_mut() = (0, 0);
        });
    }

    pub(in super::super) fn stage_retained_snapshot() -> (usize, usize) {
        STAGE_RETAINED.with(|cell| *cell.borrow())
    }

    pub(in super::super) fn track_rust_peaks() -> impl Drop {
        struct Tracking(PhantomData<*const ()>);

        impl Drop for Tracking {
            fn drop(&mut self) {
                TRACK_PEAKS.set(false);
            }
        }

        assert!(!TRACK_PEAKS.replace(true));
        Tracking(PhantomData)
    }

    pub(in super::super) fn tracking_rust_peaks() -> bool {
        TRACK_PEAKS.get()
    }

    pub(in super::super) fn reset_rust_history_peaks() {
        RUST_HISTORY_PEAKS.with(|cell| {
            *cell.borrow_mut() = (0, 0, 0);
        });
    }

    pub(in super::super) fn record_rust_commit_peak(bytes: usize) {
        RUST_HISTORY_PEAKS.with(|cell| {
            let mut st = cell.borrow_mut();
            st.0 = st.0.max(bytes);
        });
        RUST_ALLOC_PEAKS.with(|cell| {
            let mut st = cell.borrow_mut();
            st.1 = st.1.max(bytes);
        });
    }

    pub(in super::super) fn record_rust_pull_peak(bytes: usize) {
        RUST_ALLOC_PEAKS.with(|cell| {
            let mut st = cell.borrow_mut();
            st.0 = st.0.max(bytes);
        });
    }

    pub(in super::super) fn record_rust_queue_peak(bytes: usize) {
        RUST_ALLOC_PEAKS.with(|cell| {
            let mut st = cell.borrow_mut();
            st.2 = st.2.max(bytes);
        });
    }

    pub(in super::super) fn reset_rust_alloc_peaks() {
        RUST_ALLOC_PEAKS.with(|cell| {
            *cell.borrow_mut() = (0, 0, 0);
        });
    }

    pub(in super::super) fn rust_alloc_peaks() -> (usize, usize, usize) {
        RUST_ALLOC_PEAKS.with(|cell| *cell.borrow())
    }

    pub(in super::super) fn record_rust_index_peak(bytes: usize) {
        RUST_HISTORY_PEAKS.with(|cell| {
            let mut st = cell.borrow_mut();
            st.1 = st.1.max(bytes);
        });
    }

    pub(in super::super) fn record_rust_stream_peak(bytes: usize) {
        RUST_HISTORY_PEAKS.with(|cell| {
            let mut st = cell.borrow_mut();
            st.2 = st.2.max(bytes);
        });
    }

    pub(in super::super) fn rust_history_peaks() -> (usize, usize, usize) {
        RUST_HISTORY_PEAKS.with(|cell| *cell.borrow())
    }

    pub(in super::super) fn record_live_upsert_queued(bytes: usize) {
        record(|o| {
            o.upserts_queued = o.upserts_queued.saturating_add(1);
            o.upsert_bytes_queued = o.upsert_bytes_queued.saturating_add(bytes);
        });
    }

    pub(in super::super) fn set_post_read_hook(hook: Option<PostReadHook>) {
        POST_READ_HOOK.with(|cell| {
            let _prev = cell.replace(hook);
        });
    }

    pub(in super::super) fn fire_post_read_hook() -> bool {
        let hook = POST_READ_HOOK.with(|cell| cell.borrow_mut().take());
        hook.is_some_and(|mut f| {
            f();
            true
        })
    }
}
