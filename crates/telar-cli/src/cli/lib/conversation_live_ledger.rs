#[cfg(test)]
pub(super) mod live_ledger {
    use super::super::conversation_history_batch::PinnedPool;
    use super::super::conversation_history_compact::{
        CompactHistoryItem, CompactItemId, PendingItem,
    };
    use super::super::conversation_history_index::HistoryIndex;
    use super::super::conversation_history_stage::{PullItemBuilder, ReduceDelta, ReducedChunk};
    use core::cell::{Cell, RefCell};
    use serde_json::Value;
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::Arc;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub(in super::super) enum OwnerTag {
        RawReply,
        PullAssembly,
        PullChanges,
        StagePools,
        StreamItems,
        StreamPending,
        StreamIndex,
        PageWriter,
        Outbound,
        LoopAlloc,
    }

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub(in super::super) struct LivePeaks {
        pub(in super::super) combined: usize,
        pub(in super::super) pull: usize,
        pub(in super::super) commit: usize,
        pub(in super::super) index: usize,
        pub(in super::super) stream: usize,
        pub(in super::super) queue: usize,
        pub(in super::super) writer: usize,
    }

    #[derive(Default)]
    struct LedgerState {
        active: bool,
        owners: BTreeMap<OwnerTag, BTreeMap<usize, usize>>,
        raw_fixed: BTreeMap<OwnerTag, usize>,
        peaks: LivePeaks,
    }

    impl LedgerState {
        fn reset(&mut self) {
            self.owners.clear();
            self.raw_fixed.clear();
            self.peaks = LivePeaks::default();
        }

        fn merge_owner_into(seen: &mut BTreeMap<usize, usize>, map: &BTreeMap<usize, usize>) {
            for (&addr, &len) in map {
                let entry = seen.entry(addr).or_insert(0);
                *entry = (*entry).max(len);
            }
        }

        fn sum_tags(&self, tags: &[OwnerTag]) -> usize {
            let mut seen: BTreeMap<usize, usize> = BTreeMap::new();
            let mut fixed = 0_usize;
            for tag in tags {
                self.owners
                    .get(tag)
                    .into_iter()
                    .for_each(|m| Self::merge_owner_into(&mut seen, m));
                fixed = fixed.saturating_add(self.raw_fixed.get(tag).copied().unwrap_or(0));
            }
            let unique_heap: usize = seen.values().copied().sum();
            unique_heap.saturating_add(fixed)
        }

        fn record_peaks(&mut self) {
            let all = [
                OwnerTag::RawReply,
                OwnerTag::PullAssembly,
                OwnerTag::PullChanges,
                OwnerTag::StagePools,
                OwnerTag::StreamItems,
                OwnerTag::StreamPending,
                OwnerTag::StreamIndex,
                OwnerTag::PageWriter,
                OwnerTag::Outbound,
                OwnerTag::LoopAlloc,
            ];
            let combined = self.sum_tags(&all);
            self.peaks.combined = self.peaks.combined.max(combined);
            let pull = self.sum_tags(&[
                OwnerTag::RawReply,
                OwnerTag::PullAssembly,
                OwnerTag::PullChanges,
                OwnerTag::StagePools,
                OwnerTag::LoopAlloc,
            ]);
            self.peaks.pull = self.peaks.pull.max(pull);
            let index = self.sum_tags(&[OwnerTag::StreamIndex]);
            self.peaks.index = self.peaks.index.max(index);
            let stream = self.sum_tags(&[
                OwnerTag::StreamIndex,
                OwnerTag::StreamItems,
                OwnerTag::StreamPending,
                OwnerTag::LoopAlloc,
            ]);
            self.peaks.stream = self.peaks.stream.max(stream);
            let queue = self.sum_tags(&[OwnerTag::StreamPending]);
            self.peaks.queue = self.peaks.queue.max(queue);
            let writer = self.sum_tags(&[OwnerTag::PageWriter]);
            self.peaks.writer = self.peaks.writer.max(writer);
        }

        fn replace_owner(&mut self, tag: OwnerTag, map: BTreeMap<usize, usize>, fixed: usize) {
            if !self.active {
                return;
            }
            if map.is_empty() && fixed == 0 {
                self.owners.remove(&tag);
                self.raw_fixed.remove(&tag);
            } else {
                self.owners.insert(tag, map);
                self.raw_fixed.insert(tag, fixed);
            }
            self.record_peaks();
        }
    }

    thread_local! {
        static LEDGER: RefCell<LedgerState> = RefCell::new(LedgerState::default());
        static INJECT_TRANSIENT_COPY: Cell<bool> = const { Cell::new(false) };
    }

    pub(in super::super) struct LedgerGuard;

    impl Drop for LedgerGuard {
        fn drop(&mut self) {
            INJECT_TRANSIENT_COPY.with(|c| c.set(false));
            LEDGER.with(|l| {
                let mut st = l.borrow_mut();
                st.active = false;
                st.reset();
            });
        }
    }

    pub(in super::super) fn start() -> LedgerGuard {
        LEDGER.with(|l| {
            let mut st = l.borrow_mut();
            st.reset();
            st.active = true;
        });
        LedgerGuard
    }

    pub(in super::super) fn reset_peaks() {
        LEDGER.with(|l| {
            let mut st = l.borrow_mut();
            st.peaks = LivePeaks::default();
            if st.active {
                st.record_peaks();
            }
        });
    }

    pub(in super::super) fn snapshot() -> LivePeaks {
        LEDGER.with(|l| l.borrow().peaks)
    }

    pub(in super::super) fn current_owner_bytes(tag: OwnerTag) -> usize {
        LEDGER.with(|l| l.borrow().sum_tags(&[tag]))
    }

    #[derive(Clone, Copy)]
    pub(in super::super) enum CopyMode {
        Clean,
        InjectTransient,
    }

    pub(in super::super) fn set_inject_transient_copy(mode: CopyMode) {
        INJECT_TRANSIENT_COPY.with(|c| c.set(matches!(mode, CopyMode::InjectTransient)));
    }

    pub(in super::super) fn unannounced_pull_clone_enabled() -> bool {
        INJECT_TRANSIENT_COPY.with(Cell::get)
    }

    pub(in super::super) fn is_active() -> bool {
        LEDGER.with(|l| l.borrow().active)
    }

    pub(in super::super) fn measure_loop_alloc<T>(f: impl FnOnce() -> T) -> T {
        if !is_active() {
            return f();
        }
        let mut out = None;
        let info = super::super::conversation_allocation_test::measure(|| out = Some(f()));
        let peak_bytes = usize::try_from(info.bytes_max).unwrap_or(usize::MAX);
        if peak_bytes > 0 {
            LEDGER.with(|l| {
                l.borrow_mut()
                    .replace_owner(OwnerTag::LoopAlloc, BTreeMap::new(), peak_bytes);
            });
            mark_commit_peak();
            clear_owner(OwnerTag::LoopAlloc);
        }
        out.unwrap()
    }

    pub(in super::super) fn set_page_writer_bytes(bytes: usize) {
        set_total(OwnerTag::PageWriter, bytes);
    }

    pub(in super::super) fn set_total(tag: OwnerTag, bytes: usize) {
        if !is_active() {
            return;
        }
        LEDGER.with(|l| {
            l.borrow_mut().replace_owner(tag, BTreeMap::new(), bytes);
        });
    }

    fn record_str(map: &mut BTreeMap<usize, usize>, s: &str) {
        if !s.is_empty() {
            let addr = s.as_ptr().addr();
            let entry = map.entry(addr).or_insert(0);
            if s.len() > *entry {
                *entry = s.len();
            }
        }
    }

    fn record_item(map: &mut BTreeMap<usize, usize>, fixed: &mut usize, item: &CompactHistoryItem) {
        record_str(map, item.id.anchor_arc());
        record_str(map, &item.text);
        *fixed = fixed.saturating_add(32);
    }

    pub(in super::super) fn set_raw_reply_chunks(chunks: &[Value]) {
        if !is_active() {
            return;
        }
        let mut map = BTreeMap::new();
        for raw in chunks {
            if let Some(s) = raw.get("text").and_then(Value::as_str) {
                record_str(&mut map, s);
            }
        }
        LEDGER.with(|l| l.borrow_mut().replace_owner(OwnerTag::RawReply, map, 0));
    }

    pub(in super::super) fn clear_owner(tag: OwnerTag) {
        if !is_active() {
            return;
        }
        LEDGER.with(|l| l.borrow_mut().replace_owner(tag, BTreeMap::new(), 0));
    }

    pub(in super::super) fn clear_stream_owners() {
        set_stream_items(&[], &[]);
        clear_owner(OwnerTag::StreamPending);
        clear_owner(OwnerTag::StreamIndex);
        clear_owner(OwnerTag::PullChanges);
        clear_owner(OwnerTag::PullAssembly);
        clear_owner(OwnerTag::StagePools);
        clear_owner(OwnerTag::PageWriter);
    }

    pub(in super::super) fn finish_commit_items(
        items: &[Arc<CompactHistoryItem>],
        item_ids: &[CompactItemId],
    ) {
        super::super::conversation_allocation_test::identify_items(items);
        set_stream_items(items, item_ids);
        clear_owner(OwnerTag::PullChanges);
    }

    pub(in super::super) fn set_pull_assembly(
        str_pool: &[Arc<str>],
        items: &[Option<PullItemBuilder>],
    ) {
        if !is_active() {
            return;
        }
        let mut map = BTreeMap::new();
        let mut fixed = 0_usize;
        for s in str_pool {
            record_str(&mut map, s);
        }
        for b in items.iter().flatten() {
            record_str(&mut map, b.id.anchor_arc());
            map.insert(b.text.as_ptr().addr(), b.text_bytes);
            fixed = fixed.saturating_add(32);
        }
        LEDGER.with(|l| {
            l.borrow_mut()
                .replace_owner(OwnerTag::PullAssembly, map, fixed);
        });
    }

    pub(in super::super) fn set_pull_changes(changes: &[CompactHistoryItem]) {
        if !is_active() {
            return;
        }
        let mut map = BTreeMap::new();
        let mut fixed = 0_usize;
        for item in changes {
            record_item(&mut map, &mut fixed, item);
        }
        LEDGER.with(|l| {
            l.borrow_mut()
                .replace_owner(OwnerTag::PullChanges, map, fixed);
        });
    }

    pub(in super::super) fn set_stage_pools_live(
        str_pool: &[Arc<str>],
        pinned: &PinnedPool,
        delta: Option<&ReduceDelta>,
    ) {
        if !is_active() {
            return;
        }
        let mut map = BTreeMap::new();
        let mut fixed = 0_usize;
        for s in str_pool {
            record_str(&mut map, s);
        }
        for s in pinned.strings() {
            record_str(&mut map, s);
        }
        if let Some(d) = delta {
            for s in &d.seen_delta {
                fixed = fixed.saturating_add(s.len());
            }
            for (k, v) in &d.alias_delta {
                fixed = fixed.saturating_add(k.len().saturating_add(v.len()));
            }
            for item in &d.item_delta_compact {
                fixed = fixed.saturating_add(item.hash.len().saturating_add(16));
            }
        }
        LEDGER.with(|l| {
            l.borrow_mut()
                .replace_owner(OwnerTag::StagePools, map, fixed);
        });
    }

    pub(in super::super) fn set_stage_pools(red: &ReducedChunk) {
        if !is_active() {
            return;
        }
        let mut map = BTreeMap::new();
        let mut fixed = 0_usize;
        for s in &red.str_pool {
            record_str(&mut map, s);
        }
        for s in red.pinned.strings() {
            record_str(&mut map, s);
        }
        for s in &red.seen_delta {
            fixed = fixed.saturating_add(s.len());
        }
        for (k, v) in &red.alias_delta {
            fixed = fixed.saturating_add(k.len().saturating_add(v.len()));
        }
        for d in &red.item_delta_compact {
            fixed = fixed.saturating_add(d.hash.len().saturating_add(16));
        }
        LEDGER.with(|l| {
            l.borrow_mut()
                .replace_owner(OwnerTag::StagePools, map, fixed);
        });
    }

    pub(in super::super) fn set_stream_index(index: &HistoryIndex) {
        super::super::conversation_allocation_test::identify_index(index);
        if !is_active() {
            return;
        }
        let mut map = BTreeMap::new();
        let mut fixed = 0_usize;
        for s in index.interner.iter() {
            record_str(&mut map, s);
        }
        for s in &index.seen {
            fixed = fixed.saturating_add(s.len());
        }
        for (k, v) in &index.aliases {
            fixed = fixed.saturating_add(k.len().saturating_add(v.len()));
        }
        for (k, m) in &index.items {
            record_str(&mut map, k.anchor_arc());
            record_str(&mut map, &m.owner);
            fixed = fixed.saturating_add(m.hash.len().saturating_add(16));
        }
        LEDGER.with(|l| {
            l.borrow_mut()
                .replace_owner(OwnerTag::StreamIndex, map, fixed);
        });
    }

    pub(in super::super) fn set_stream_items(
        items: &[Arc<CompactHistoryItem>],
        item_ids: &[CompactItemId],
    ) {
        if !is_active() {
            return;
        }
        let mut map = BTreeMap::new();
        let mut fixed = 0_usize;
        for item in items {
            record_item(&mut map, &mut fixed, item);
        }
        for id in item_ids {
            record_str(&mut map, id.anchor_arc());
            fixed = fixed.saturating_add(16);
        }
        LEDGER.with(|l| {
            l.borrow_mut()
                .replace_owner(OwnerTag::StreamItems, map, fixed);
        });
    }

    pub(in super::super) fn set_stream_pending(pending: &VecDeque<PendingItem>) {
        if !is_active() {
            return;
        }
        let mut map = BTreeMap::new();
        let mut fixed = 0_usize;
        for (_, item) in pending {
            record_item(&mut map, &mut fixed, item);
            fixed = fixed.saturating_add(16);
        }
        LEDGER.with(|l| {
            l.borrow_mut()
                .replace_owner(OwnerTag::StreamPending, map, fixed);
        });
    }

    pub(in super::super) fn mark_commit_peak() {
        if !is_active() {
            return;
        }
        LEDGER.with(|l| {
            let mut st = l.borrow_mut();
            let c = st.sum_tags(&[
                OwnerTag::StreamIndex,
                OwnerTag::StreamItems,
                OwnerTag::StreamPending,
                OwnerTag::PullChanges,
                OwnerTag::StagePools,
                OwnerTag::LoopAlloc,
            ]);
            st.peaks.commit = st.peaks.commit.max(c);
        });
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{TurnBudget, observe};
    use super::super::conversation_endpoint::{Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_test::tests::install_acp_routes;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::live_ledger;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::Path;
    use std::sync::Arc;
    use telar_scratch::scratch;

    const CHAT: &str = "acme/surface/chat/1";
    const SESS: &str = "s-peak";

    pub(in super::super) fn near_limit_500_row(cwd: &str, uuid: &str, tag: &str) -> String {
        sized_row(cwd, uuid, tag, [2020, 2020])
    }

    fn sized_row(cwd: &str, uuid: &str, tag: &str, [first, rest]: [usize; 2]) -> String {
        let blocks: Vec<Value> = (0..500_usize)
            .map(|i| json!({ "type": "text", "text": format!("{tag}-{i:03}-{}", "x".repeat(if i==0 {first} else {rest})) }))
            .collect();
        let row = format!(
            "{}\n",
            json!({
                "type": "assistant",
                "uuid": uuid,
                "sessionId": SESS,
                "cwd": cwd,
                "timestamp": "2026-12-14T10:00:00.000Z",
                "message": {
                    "role": "assistant",
                    "model": "claude-opus-4-5",
                    "content": blocks,
                },
            })
        );
        assert!(
            row.len() > 1_000_000 && row.len() <= 1_048_576,
            "row len {}",
            row.len()
        );
        row
    }

    fn append_str(path: &Path, data: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(data.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    fn collect_snapshot(hist: &mut NativeHistory, b: &Binding, owner: StreamOwner) -> Vec<Value> {
        let mut cur = None;
        let mut items = Vec::new();
        for _ in 0..4_096 {
            let mut tb = TurnBudget::fresh();
            let step = match &cur {
                None => hist.page(b, owner, ("r-open", None), &mut tb),
                Some(c) => hist.next(b, owner, c, &mut tb),
            };
            let Paged::Ready(p) = step else {
                continue;
            };
            items.extend(p.decoded_items());
            if p.complete {
                return items;
            }
            cur = Some(p.cursor);
        }
        panic!("snapshot did not finish");
    }

    fn collect_upserts(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        want: usize,
    ) -> (Vec<Value>, usize) {
        let mut items = Vec::new();
        let mut peak_rust_reducer = 0_usize;
        for _ in 0..4_096 {
            let mut tb = TurnBudget::fresh();
            let batch = hist.changes(b, owner, &mut tb).expect("tail failed");
            peak_rust_reducer = peak_rust_reducer.max(hist.reducer_retained_bytes_for_test());
            items.extend(batch.into_iter().map(|(_, item)| item));
            if items.len() >= want {
                return (items, peak_rust_reducer);
            }
        }
        panic!("upserts did not finish");
    }

    fn run_500_block_revision(
        mode: live_ledger::CopyMode,
    ) -> (live_ledger::LivePeaks, usize, usize, usize) {
        let label = match mode {
            live_ledger::CopyMode::Clean => "live-peak-clean",
            live_ledger::CopyMode::InjectTransient => "live-peak-mutant",
        };
        let root = scratch(label).unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("t");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let path = tdir.join("s1.jsonl");
        let uuid = "字".repeat(1_000);
        fs::write(&path, near_limit_500_row(&cwd, &uuid, "a")).unwrap();
        set_test_route(
            &routes,
            "s-peak",
            "g1",
            SESS,
            (&cwd, &cwd, &path.display().to_string()),
        );
        let b = Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: String::from("s-peak"),
            generation: String::from("g1"),
        };
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let _ledger = live_ledger::start();
        let _peaks = observe::track_rust_peaks();
        assert_eq!(collect_snapshot(&mut hist, &b, StreamOwner(1)).len(), 500);
        observe::reset_stage_retained();
        live_ledger::reset_peaks();
        live_ledger::set_inject_transient_copy(mode);
        append_str(&path, &near_limit_500_row(&cwd, &uuid, "b"));
        hist.inject_dirty_for_test(&b);
        let (rev_items, peak_rust_red) = collect_upserts(&mut hist, &b, StreamOwner(1), 500);
        assert_eq!(rev_items.len(), 500);
        let payload_bytes: usize = rev_items
            .iter()
            .map(|it| it["text"].as_str().unwrap().len())
            .sum();
        let (_, peak_js_red) = observe::stage_retained_snapshot();
        (
            live_ledger::snapshot(),
            peak_js_red,
            peak_rust_red,
            payload_bytes,
        )
    }

    #[test]
    fn live_peak_ledger_500_block_revision_simultaneous_peak_and_transient_copy_control() {
        let (clean, peak_js, peak_rust, payload) =
            run_500_block_revision(live_ledger::CopyMode::Clean);
        assert!(payload > 1_000_000, "real payload {payload} <= 1000000");
        assert!(peak_js <= 1_048_576, "js reducer peak {peak_js} > 1048576");
        assert!(
            peak_rust <= 1_048_576,
            "rust reducer peak {peak_rust} > 1048576"
        );
        assert!(
            clean.index <= 100_000,
            "index peak {} > 100000",
            clean.index
        );
        assert!(
            clean.combined <= 1_400_000,
            "combined simultaneous peak {} > 1400000 ({clean:?})",
            clean.combined
        );
        assert!(
            clean.pull <= 1_400_000,
            "pull peak {} > 1400000",
            clean.pull
        );
        assert!(
            clean.commit <= 1_400_000,
            "commit peak {} > 1400000",
            clean.commit
        );
        assert!(
            clean.stream <= 1_400_000,
            "stream peak {} > 1400000",
            clean.stream
        );
        assert!(
            clean.queue <= 1_400_000,
            "queue peak {} > 1400000",
            clean.queue
        );

        let (mutated, _, _, _) = run_500_block_revision(live_ledger::CopyMode::InjectTransient);
        assert!(
            mutated.combined > 1_400_000
                && mutated.combined > clean.combined.saturating_add(900_000),
            "injected transient deep copy did not fail ceiling: clean={clean:?}, mutated={mutated:?}"
        );
    }

    fn collect_snapshot_from(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
        from: Option<&Value>,
    ) -> (Vec<Value>, Value, usize) {
        let mut cur = None;
        let mut items = Vec::new();
        let mut peak_rust_reducer = 0_usize;
        for _ in 0..8_192 {
            let mut tb = TurnBudget::fresh();
            let step = match &cur {
                None => hist.page(b, owner, (req, from), &mut tb),
                Some(c) => hist.next(b, owner, c, &mut tb),
            };
            peak_rust_reducer = peak_rust_reducer.max(hist.reducer_retained_bytes_for_test());
            let Paged::Ready(p) = step else {
                continue;
            };
            items.extend(p.decoded_items());
            if p.complete {
                return (items, p.cursor, peak_rust_reducer);
            }
            cur = Some(p.cursor);
        }
        panic!("snapshot {req} did not finish");
    }

    fn assert_live_peak_bounds(
        label: &str,
        peaks: live_ledger::LivePeaks,
        peak_js: usize,
        peak_rust: usize,
        payload: usize,
    ) {
        assert!(payload > 1_000_000, "{label} payload {payload} <= 1000000");
        assert!(peak_js <= 1_048_576, "{label} js {peak_js} > 1048576");
        assert!(peak_rust <= 1_048_576, "{label} rust {peak_rust} > 1048576");
        assert!(
            peaks.index <= 100_000,
            "{label} index {} > 100000",
            peaks.index
        );
        assert!(
            peaks.combined <= 1_400_000,
            "{label} combined {} > 1400000 ({peaks:?})",
            peaks.combined
        );
        assert!(
            peaks.pull <= 1_400_000,
            "{label} pull {} > 1400000",
            peaks.pull
        );
        assert!(
            peaks.commit <= 1_400_000,
            "{label} commit {} > 1400000",
            peaks.commit
        );
        assert!(
            peaks.stream <= 1_400_000,
            "{label} stream {} > 1400000",
            peaks.stream
        );
        assert!(
            peaks.queue <= 1_400_000,
            "{label} queue {} > 1400000",
            peaks.queue
        );
    }

    fn text_payload_bytes(items: &[Value], prefix: &str) -> usize {
        for item in items {
            let text = item["text"].as_str().unwrap();
            let head: String = text.chars().take(16).collect();
            assert!(
                text.starts_with(prefix),
                "expected prefix {prefix}, got {head}"
            );
        }
        items
            .iter()
            .map(|it| it["text"].as_str().unwrap().len())
            .sum()
    }

    fn measure_snapshot_phase(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        (label, req, prefix): (&str, &str, &str),
        from: Option<&Value>,
    ) -> Value {
        observe::reset_stage_retained();
        live_ledger::reset_peaks();
        let (items, cursor, peak_rust) = collect_snapshot_from(hist, b, owner, req, from);
        assert_eq!(items.len(), 500);
        let payload = text_payload_bytes(&items, prefix);
        let (_, peak_js) = observe::stage_retained_snapshot();
        assert_live_peak_bounds(label, live_ledger::snapshot(), peak_js, peak_rust, payload);
        cursor
    }

    fn setup_peak_binding(
        routes: &Routes,
        seat: &str,
        cwd: &str,
        path: &Path,
        initial: &str,
    ) -> Binding {
        fs::write(path, initial).unwrap();
        set_test_route(
            routes,
            seat,
            "g1",
            SESS,
            (cwd, cwd, &path.display().to_string()),
        );
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: String::from(seat),
            generation: String::from("g1"),
        }
    }

    #[test]
    fn live_peak_ledger_500_block_open_and_fallback_reconnect_simultaneous_peak() {
        let root = scratch("live-peak-open-fallback").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("t");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let path = tdir.join("s1.jsonl");
        let uuid = "字".repeat(1_000);
        let two_rows = format!(
            "{}{}",
            near_limit_500_row(&cwd, &uuid, "a"),
            near_limit_500_row(&cwd, &uuid, "b")
        );
        let b = setup_peak_binding(&routes, "s-peak", &cwd, &path, &two_rows);
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let _ledger = live_ledger::start();
        let _peaks = observe::track_rust_peaks();

        let open_cur = measure_snapshot_phase(
            &mut hist,
            &b,
            StreamOwner(1),
            ("open", "r-open", "b-"),
            None,
        );
        hist.release(&b, StreamOwner(1));

        let stale = json!({ "epoch": "stale-epoch", "offset": 0 });
        let fallback_cur = measure_snapshot_phase(
            &mut hist,
            &b,
            StreamOwner(2),
            ("reconnect-fallback", "r-reconnect-fallback", "b-"),
            Some(&stale),
        );
        assert_ne!(open_cur["epoch"], fallback_cur["epoch"]);
    }

    #[test]
    fn live_peak_ledger_500_block_skewed_item_releases_output_fragments() {
        let root = scratch("live-skew").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let cwd = root.display().to_string();
        let row = sized_row(&cwd, &"字".repeat(1_000), "a", [450_000, 1_122]);
        let b = setup_peak_binding(&routes, "s-peak", &cwd, &root.join("skew.jsonl"), &row);
        let mut hist = NativeHistory::new_with_manual_watch(routes);
        let _ledger = live_ledger::start();
        let _peaks = observe::track_rust_peaks();
        observe::reset_stage_retained();
        live_ledger::reset_peaks();
        let (items, _, peak) = collect_snapshot_from(&mut hist, &b, StreamOwner(1), "skew", None);
        assert_eq!(items.len(), 500);
        for (i, item) in items.iter().enumerate() {
            let n = if i == 0 { 450_000 } else { 1_122 };
            assert_eq!(item["text"], format!("a-{i:03}-{}", "x".repeat(n)));
        }
        let payload = text_payload_bytes(&items, "a-");
        assert_live_peak_bounds(
            "skew",
            live_ledger::snapshot(),
            observe::stage_retained_snapshot().1,
            peak,
            payload,
        );
    }

    #[test]
    fn live_peak_ledger_500_block_revision_reconnect_simultaneous_peak() {
        let root = scratch("live-peak-rev-reconnect").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("t");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let path = tdir.join("s1.jsonl");
        let uuid = "字".repeat(1_000);
        let two_rows = format!(
            "{}{}",
            near_limit_500_row(&cwd, &uuid, "a"),
            near_limit_500_row(&cwd, &uuid, "b")
        );
        let b = setup_peak_binding(&routes, "s-peak", &cwd, &path, &two_rows);
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let _ledger = live_ledger::start();
        let _peaks = observe::track_rust_peaks();

        let open_cur = measure_snapshot_phase(
            &mut hist,
            &b,
            StreamOwner(1),
            ("open", "r-open", "b-"),
            None,
        );
        hist.release(&b, StreamOwner(1));

        append_str(&path, &near_limit_500_row(&cwd, &uuid, "c"));
        drop(measure_snapshot_phase(
            &mut hist,
            &b,
            StreamOwner(2),
            ("reconnect-rev", "r-reconnect-rev", "c-"),
            Some(&open_cur),
        ));
    }

    fn step_until_second_batch_pull(hist: &mut NativeHistory, b: &Binding, owner: StreamOwner) {
        let mut saw_first_commit = false;
        for _ in 0..2_048 {
            let mut tb = TurnBudget::fresh();
            assert!(matches!(
                hist.page(b, owner, ("r-open", None), &mut tb),
                Paged::Pending
            ));
            let cur_items = live_ledger::current_owner_bytes(live_ledger::OwnerTag::StreamItems);
            let cur_pull = live_ledger::current_owner_bytes(live_ledger::OwnerTag::PullAssembly);
            if !saw_first_commit && cur_items > 1_000_000 {
                saw_first_commit = true;
            } else if saw_first_commit && cur_items < 100_000 && cur_pull > 100_000 {
                return;
            }
        }
        panic!("never reached second-batch open pull after retirement");
    }

    fn run_mid_pull_append_control(routes: &Routes, cwd: &str, path: &Path, initial: &str) {
        let row2 = format!(
            "{}\n",
            json!({
                "type": "user",
                "uuid": "u-tail",
                "sessionId": SESS,
                "cwd": cwd,
                "timestamp": "2026-12-14T10:01:00.000Z",
                "message": { "role": "user", "content": "tail-after-pull" },
            })
        );
        fs::write(path, initial).unwrap();
        set_test_route(
            routes,
            "s-ok",
            "g1",
            SESS,
            (cwd, cwd, &path.display().to_string()),
        );
        let b = Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: String::from("s-ok"),
            generation: String::from("g1"),
        };
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(routes));
        step_until_second_batch_pull(&mut hist, &b, StreamOwner(1));
        append_str(path, &row2);
        let (items, _, _) = collect_snapshot_from(&mut hist, &b, StreamOwner(1), "r-open", None);
        assert_eq!(items.len(), 500);
        let _ = text_payload_bytes(&items, "b-");
        hist.inject_dirty_for_test(&b);
        let (tail, _) = collect_upserts(&mut hist, &b, StreamOwner(1), 1);
        assert_eq!(tail[0]["text"], "tail-after-pull");
    }

    fn run_mid_pull_corrupt_control(routes: &Routes, cwd: &str, path: &Path, initial: &str) {
        fs::write(path, initial).unwrap();
        set_test_route(
            routes,
            "s-bad",
            "g1",
            SESS,
            (cwd, cwd, &path.display().to_string()),
        );
        let b = Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: String::from("s-bad"),
            generation: String::from("g1"),
        };
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(routes));
        live_ledger::reset_peaks();
        step_until_second_batch_pull(&mut hist, &b, StreamOwner(2));
        let mut corrupted = fs::read(path).unwrap();
        let pos = corrupted.windows(4).position(|w| w == b"a-00").unwrap();
        corrupted[pos] = b'z';
        fs::write(path, &corrupted).unwrap();
        let mut failed = false;
        for _ in 0..2_048 {
            let mut tb = TurnBudget::fresh();
            match hist.page(&b, StreamOwner(2), ("r-open", None), &mut tb) {
                Paged::Pending => {}
                Paged::Unavailable => {
                    failed = true;
                    break;
                }
                Paged::Ready(_) => panic!("corrupted mid-pull open must not publish"),
            }
        }
        assert!(failed, "corrupted mid-pull open did not fail");
    }

    #[test]
    fn live_peak_ledger_open_pull_stamp_change_reverifies_full_prefix() {
        let root = scratch("live-peak-open-stamp").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("t");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let uuid = "字".repeat(1_000);
        let initial = format!(
            "{}{}",
            near_limit_500_row(&cwd, &uuid, "a"),
            near_limit_500_row(&cwd, &uuid, "b")
        );
        let _ledger = live_ledger::start();
        run_mid_pull_append_control(&routes, &cwd, &tdir.join("ok.jsonl"), &initial);
        run_mid_pull_corrupt_control(&routes, &cwd, &tdir.join("bad.jsonl"), &initial);
    }
}
