use super::conversation_history_batch::{DeferredSuffix, PinnedPool, StageInputs};
use super::conversation_history_compact::{CompactHistoryItem, CompactItemDelta, CompactItemRef};
use super::conversation_history_index::{HistoryIndex, ItemDelta, LineSpill};
use super::conversation_history_reduce::ChunkReducerPass;
use super::conversation_history_stage::{
    AccumDelta, PullItemBuilder, ReduceDelta, ReducedChunk, json_value_utf8_bytes,
};
use super::conversation_history_state::{Stream, StreamPhase};
use super::conversation_page_writer::{EnvelopeBuilder, FrameSink, PageBuilder, SnapshotEnvelope};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;
use telar_powers::files::FileStamp;

pub(super) struct ArcByteTracker {
    seen: BTreeSet<usize>,
    total: usize,
}

impl ArcByteTracker {
    pub(super) const fn new() -> Self {
        Self {
            seen: BTreeSet::new(),
            total: 0,
        }
    }

    pub(super) fn add_str(&mut self, s: &str) {
        let addr = s.as_ptr().addr();
        if self.seen.insert(addr) {
            self.total = self.total.saturating_add(s.len());
        }
    }

    pub(super) const fn add_raw(&mut self, bytes: usize) {
        self.total = self.total.saturating_add(bytes);
    }

    pub(super) fn add_item(&mut self, item: &CompactHistoryItem) {
        self.add_str(item.id.anchor_arc());
        self.add_str(&item.text);
        self.add_raw(32);
    }

    pub(super) fn add_index(&mut self, index: &HistoryIndex) {
        for s in index.interner.iter() {
            self.add_str(s);
        }
        for s in &index.seen {
            self.add_raw(s.len());
        }
        for (k, v) in &index.aliases {
            self.add_raw(k.len().saturating_add(v.len()));
        }
        for (k, m) in &index.items {
            self.add_str(k.anchor_arc());
            self.add_str(&m.owner);
            self.add_raw(m.hash.len().saturating_add(16));
        }
    }

    pub(super) fn add_reduced_chunk(&mut self, red: &ReducedChunk) {
        for s in &red.str_pool {
            self.add_str(s);
        }
        for s in red.pinned.strings() {
            self.add_str(s);
        }
        self.add_raw(delta_retained_bytes(
            &red.seen_delta,
            &red.alias_delta,
            &red.item_delta_compact,
            &red.item_delta,
        ));
        for item in &red.changes {
            self.add_item(item);
        }
    }

    pub(super) const fn total(&self) -> usize {
        self.total
    }
}

pub(super) fn str_slice_bytes(list: &[String]) -> usize {
    list.iter().map(String::len).sum()
}

pub(super) fn arc_pool_bytes(list: &[Arc<str>]) -> usize {
    let mut t = ArcByteTracker::new();
    for s in list {
        t.add_str(s);
    }
    t.total()
}

fn value_slice_bytes(list: &[Value]) -> usize {
    list.iter().map(json_value_utf8_bytes).sum()
}

pub(super) const fn compact_refs_bytes(refs: &[CompactItemRef]) -> usize {
    refs.len().saturating_mul(size_of::<CompactItemRef>())
}

pub(super) fn delta_retained_bytes(
    seen: &[String],
    aliases: &[(String, String)],
    compact: &[CompactItemDelta],
    legacy: &ItemDelta,
) -> usize {
    let seen_b = str_slice_bytes(seen);
    let alias_b: usize = aliases
        .iter()
        .map(|(k, v)| k.len().saturating_add(v.len()))
        .sum();
    let compact_b: usize = compact
        .iter()
        .map(|d| d.hash.len().saturating_add(16))
        .sum();
    let legacy_b: usize = legacy
        .iter()
        .map(|(k, m)| {
            k.len()
                .saturating_add(m.hash.len())
                .saturating_add(m.owner.len())
        })
        .sum();
    seen_b
        .saturating_add(alias_b)
        .saturating_add(compact_b)
        .saturating_add(legacy_b)
}

pub(super) fn pull_items_retained_bytes(
    str_pool: &[Arc<str>],
    items: &[Option<PullItemBuilder>],
) -> usize {
    let mut t = ArcByteTracker::new();
    for s in str_pool {
        t.add_str(s);
    }
    for b in items.iter().flatten() {
        t.add_str(b.id.anchor_arc());
        t.add_raw(b.text_bytes.saturating_add(32));
    }
    t.total()
}

fn spill_and_reduce_bytes(
    spill: Option<&LineSpill>,
    deferred: Option<&DeferredSuffix>,
    reduce: Option<&ChunkReducerPass>,
) -> usize {
    spill
        .map_or(0, LineSpill::retained_bytes)
        .saturating_add(deferred.map_or(0, DeferredSuffix::retained_bytes))
        .saturating_add(reduce.map_or(0, ChunkReducerPass::retained_bytes))
}

fn phase_retained_bytes(phase: &StreamPhase) -> usize {
    match phase {
        StreamPhase::Opening(o) => spill_and_reduce_bytes(
            o.spill.as_ref(),
            o.deferred.as_deref(),
            o.pending_reduce.as_ref(),
        )
        .saturating_add(
            o.page_builder
                .as_ref()
                .map_or(0, PageBuilder::retained_bytes),
        ),
        StreamPhase::Resuming(r) => {
            let sp = spill_and_reduce_bytes(
                r.spill.as_ref(),
                r.deferred.as_deref(),
                r.pending_reduce.as_ref(),
            );
            let act = r
                .active_encode
                .as_ref()
                .map_or(0, |(_, w)| w.payload_bytes());
            let env = r
                .env_builder
                .as_ref()
                .map_or(0, EnvelopeBuilder::retained_bytes)
                .saturating_add(r.env.as_ref().map_or(0, SnapshotEnvelope::retained_bytes));
            sp.saturating_add(r.delta_total_bytes)
                .saturating_add(r.frame_sink.as_ref().map_or(0, FrameSink::retained_bytes))
                .saturating_add(act)
                .saturating_add(env)
        }
        StreamPhase::Rebuilding(rb) => spill_and_reduce_bytes(
            rb.spill.as_ref(),
            rb.deferred.as_deref(),
            rb.pending_reduce.as_ref(),
        ),
        StreamPhase::Live | StreamPhase::Detached => 0,
    }
}

pub(super) fn need_items_retained_bytes(
    inputs: &StageInputs,
    str_pool: &[Arc<str>],
    item_refs: &[CompactItemRef],
) -> usize {
    str_slice_bytes(&inputs.seen)
        .saturating_add(value_slice_bytes(&inputs.alias_handles))
        .saturating_add(value_slice_bytes(&inputs.local_links))
        .saturating_add(arc_pool_bytes(str_pool))
        .saturating_add(compact_refs_bytes(item_refs))
}

pub(super) fn reducing_retained_bytes(
    inputs: &StageInputs,
    str_pool: &[Arc<str>],
    item_refs: &[CompactItemRef],
    delta: &AccumDelta,
) -> usize {
    need_items_retained_bytes(inputs, str_pool, item_refs).saturating_add(delta_retained_bytes(
        &delta.seen_delta,
        &delta.alias_delta,
        &delta.item_delta_compact,
        &delta.item_delta,
    ))
}

pub(super) fn pulling_retained_bytes(
    delta: &ReduceDelta,
    str_pool: &[Arc<str>],
    items: &[Option<PullItemBuilder>],
) -> usize {
    delta_retained_bytes(
        &delta.seen_delta,
        &delta.alias_delta,
        &delta.item_delta_compact,
        &delta.item_delta,
    )
    .saturating_add(pull_items_retained_bytes(str_pool, items))
}

impl Stream {
    pub(super) fn reducer_retained_bytes(&self) -> usize {
        let phase_r = match &self.phase {
            StreamPhase::Opening(o) => o
                .pending_reduce
                .as_ref()
                .map_or(0, ChunkReducerPass::retained_bytes),
            StreamPhase::Resuming(r) => r
                .pending_reduce
                .as_ref()
                .map_or(0, ChunkReducerPass::retained_bytes),
            StreamPhase::Rebuilding(rb) => rb
                .pending_reduce
                .as_ref()
                .map_or(0, ChunkReducerPass::retained_bytes),
            StreamPhase::Live | StreamPhase::Detached => 0,
        };
        phase_r.saturating_add(
            self.tail_reduce
                .as_ref()
                .map_or(0, ChunkReducerPass::retained_bytes),
        )
    }

    pub(super) fn pending_retained_bytes(&self) -> usize {
        let mut tracker = ArcByteTracker::new();
        for (_, item) in &self.pending {
            tracker.add_item(item);
            tracker.add_raw(16);
        }
        tracker.total()
    }

    pub(super) fn retained_bytes(&self) -> usize {
        let mut tracker = ArcByteTracker::new();
        tracker.add_index(&self.index);
        for item in &self.items {
            tracker.add_item(item);
        }
        for id in &self.item_ids {
            tracker.add_str(id.anchor_arc());
            tracker.add_raw(16);
        }
        for (id, _) in &self.log {
            tracker.add_str(id.anchor_arc());
            tracker.add_raw(16);
        }
        for (_, item) in &self.pending {
            tracker.add_item(item);
            tracker.add_raw(16);
        }
        let spill_b = spill_and_reduce_bytes(
            self.tail_spill.as_ref(),
            self.tail_deferred.as_deref(),
            self.tail_reduce.as_ref(),
        );
        let page_b = self
            .page_builder
            .as_ref()
            .map_or(0, PageBuilder::retained_bytes);
        tracker
            .total()
            .saturating_add(spill_b)
            .saturating_add(page_b)
            .saturating_add(phase_retained_bytes(&self.phase))
    }
}

#[test]
fn live_peak_ledger_transfers_pull_text_to_the_final_item() {
    use super::conversation_history_stage::{apply_pull_chunk, finalize_pulled_items};
    use serde_json::json;
    let raw = json!({
        "index": 0, "role": "user", "id": "user:u:one:0",
        "order": 0, "revision": 0, "complete": true,
        "text": "x".repeat(220_000)
    });
    let wire = raw["text"].as_str().unwrap().as_ptr();
    let mut slots = vec![None];
    let pinned = PinnedPool::default();
    let mut pulled = 0_usize;
    apply_pull_chunk(&mut slots, raw, (&[], &pinned), (&mut pulled, 1_048_576)).unwrap();
    let assembled = slots[0].as_ref().unwrap().text.as_ptr();
    let sealed = finalize_pulled_items(slots).unwrap();
    assert_eq!(sealed[0].text.len(), 220_000);
    assert_eq!(
        (wire == assembled, assembled == sealed[0].text.as_ptr()),
        (true, true)
    );
}

fn multi_row_chunk_for_test(
    rows: &[String],
    stamp: FileStamp,
) -> super::conversation_history_index::ChunkLines {
    use sha2::{Digest, Sha256};
    let mut bytes = Vec::new();
    let mut line_ends = Vec::with_capacity(rows.len());
    let mut line_hashers = Vec::with_capacity(rows.len());
    let mut hasher = Sha256::new();
    for row in rows {
        bytes.extend_from_slice(row.as_bytes());
        hasher.update(row.as_bytes());
        line_ends.push(bytes.len());
        line_hashers.push(hasher.clone());
    }
    let cut = bytes.len();
    super::conversation_history_index::ChunkLines {
        bytes: super::conversation_wire_frame::ChunkBuf::from_vec(bytes),
        cut,
        lines: u64::try_from(rows.len()).unwrap(),
        stamp,
        base_offset: 0,
        new_end: u64::try_from(cut).unwrap(),
        new_hasher: hasher,
        line_ends,
        line_hashers,
        has_more_before_limit: false,
        trailing_incomplete: None,
        deferred: None,
    }
}

fn assert_repeated_order_header_and_fragment_enforcement() {
    use super::conversation_history_stage::{
        DoneHeaderCheck, PullItemBuilder, ReduceLimits, apply_pull_chunk, parse_done_header,
    };
    use serde_json::json;
    let missing = json!({
        "phase": "reduce", "done": true, "line": 1, "nextOrder": 1,
        "seenDelta": [], "aliasDelta": {}, "itemDelta": {},
        "changes": [], "changeCount": 1
    });
    assert!(matches!(
        parse_done_header(&missing, (0, 0, 1), ReduceLimits::bounded(256, 120_000)),
        DoneHeaderCheck::Invalid
    ));
    let mut slots: Vec<Option<PullItemBuilder>> = vec![None, None];
    let mut pulled = 0_usize;
    let pinned = PinnedPool::default();
    let c0 = json!({"index":0,"id":"user:u-0:0","order":0,"revision":0,"role":"user","text":"a".repeat(70_000),"complete":true});
    let c1 = json!({"index":1,"id":"user:u-1:0","order":1,"revision":1,"role":"user","text":"b".repeat(70_000),"complete":true});
    assert!(apply_pull_chunk(&mut slots, c0, (&[], &pinned), (&mut pulled, 120_000)).is_some());
    assert!(apply_pull_chunk(&mut slots, c1, (&[], &pinned), (&mut pulled, 120_000)).is_none());
}

fn assert_repeated_order_pre_pull_reject(
    hist: &mut super::conversation_history::NativeHistory,
    cwd: &str,
    rows: &[String],
    stamp: FileStamp,
) {
    use super::conversation_batch_split_test::tests::test_profile;
    use super::conversation_budget::TurnBudget;
    use super::conversation_history_index::{HistoryIndex, HistoryMetrics};
    use super::conversation_history_reduce::{ChunkReducerPass, ReduceStep};
    use super::conversation_history_stage::{ReduceLimits, StageTracker};
    let world = hist.world_for_test_mut().unwrap();
    let profile = test_profile();
    let idx = HistoryIndex::default();
    let mut pass = ChunkReducerPass::new(
        multi_row_chunk_for_test(rows, stamp),
        &idx,
        (9, String::from("s-inc")),
        StageTracker::new(),
    )
    .with_limits(ReduceLimits {
        item_max_incoming_bytes: None,
        ..ReduceLimits::bounded(256, 120_000)
    });
    let mut metrics = HistoryMetrics::default();
    let mut exceeded = false;
    for _ in 0..512 {
        let mut tb = TurnBudget::fresh();
        match pass.step(
            world,
            (&profile, "s-batch", cwd),
            &idx,
            (&mut tb, &mut metrics),
        ) {
            ReduceStep::Pending => {}
            ReduceStep::CapacityExceeded => {
                exceeded = true;
                break;
            }
            ReduceStep::Done(_) | ReduceStep::Failed => {
                panic!("200000 aggregate incoming bytes over 120000 limit must exceed before pull")
            }
        }
    }
    assert!(exceeded);
    assert_eq!(metrics.pull_calls, 0);
}

fn heavy_tail_row_for_test(cwd: &str) -> String {
    use serde_json::{Value, json};
    let mut blocks: Vec<Value> = (0..16_usize)
        .map(|i| json!({ "type": "text", "text": format!("t-{i}") }))
        .collect();
    for i in 0..4_usize {
        blocks.push(json!({ "type": "text", "text": format!("B{i}-{}", "B".repeat(248_000)) }));
    }
    format!(
        "{}\n",
        json!({
            "type": "assistant",
            "uuid": "u-bulk",
            "sessionId": "s-batch",
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "message": {
                "id": "m-bulk",
                "role": "assistant",
                "model": "claude-opus-4-5",
                "content": blocks,
            },
        })
    )
}

fn drain_live_until_committed(
    hist: &mut super::conversation_history::NativeHistory,
    b: &super::conversation_auth::Binding,
    owner: super::conversation_lifecycle::StreamOwner,
    target_end: u64,
) -> Vec<Value> {
    use super::conversation_budget::TurnBudget;
    use super::conversation_endpoint::SnapshotSource;
    let mut out = Vec::new();
    for _ in 0..1_024 {
        let mut tb = TurnBudget::fresh();
        let batch = hist.changes(b, owner, &mut tb).expect("live tail failed");
        let got = !batch.is_empty();
        out.extend(batch.into_iter().map(|(_, item)| item));
        if !got && hist.stream_state_for_test(b).unwrap().committed_end >= target_end {
            break;
        }
    }
    out
}

fn take_first_live_batch(
    hist: &mut super::conversation_history::NativeHistory,
    b: &super::conversation_auth::Binding,
    owner: super::conversation_lifecycle::StreamOwner,
) -> Vec<Value> {
    use super::conversation_budget::TurnBudget;
    use super::conversation_endpoint::SnapshotSource;
    for _ in 0..512 {
        let mut tb = TurnBudget::fresh();
        let got = hist.changes(b, owner, &mut tb).unwrap();
        if !got.is_empty() {
            return got.into_iter().map(|(_, item)| item).collect();
        }
    }
    Vec::new()
}

fn repeated_order_rows_for_test(cwd: &str) -> (Vec<String>, String) {
    use super::conversation_batch_split_test::tests::blocks_row;
    let repeats: Vec<String> = (0..5_usize)
        .map(|r| {
            blocks_row(
                cwd,
                "u-rep",
                Some("m-rep"),
                1,
                &format!("v{r}-{}", "R".repeat(49_900)),
            )
        })
        .collect();
    let rep_text: String = repeats.iter().cloned().collect();
    (repeats, rep_text)
}

#[cfg(test)]
mod tests {
    use super::super::attach_transcript::Transcript;
    use super::super::conversation_auth::Binding;
    use super::super::conversation_batch_split_test::tests::{
        append_str, binding, blocks_row, collect_snapshot, direct_project, fold_by_order, route,
    };
    use super::super::conversation_history::NativeHistory;
    use super::super::conversation_history_test::tests::install_acp_routes;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::conversation_live_ledger::live_ledger;
    use super::{
        assert_repeated_order_header_and_fragment_enforcement,
        assert_repeated_order_pre_pull_reject, drain_live_until_committed, heavy_tail_row_for_test,
        repeated_order_rows_for_test, take_first_live_batch,
    };
    use serde_json::Value;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;
    use telar_scratch::{Scratch, scratch};

    struct AggIncomingFixture {
        _root: Scratch,
        hist: NativeHistory,
        binding: Binding,
        cwd: String,
        path: PathBuf,
        seed: String,
        open_items: Vec<Value>,
    }

    fn open_agg_incoming_fixture() -> AggIncomingFixture {
        let root = scratch("batch-split-agg-incoming").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("transcripts");
        fs::create_dir_all(&tdir).unwrap();
        let (cwd, path) = (tdir.display().to_string(), tdir.join("agg.jsonl"));
        let seed = blocks_row(&cwd, "u-seed", Some("m-seed"), 1, "seed");
        fs::write(&path, &seed).unwrap();
        let b = binding("seat-agg", "g1");
        route(&routes, ("seat-agg", "g1"), (&cwd, &path));
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let (open_items, _) = collect_snapshot(&mut hist, &b, StreamOwner(1), "r-open").unwrap();
        AggIncomingFixture {
            _root: root,
            hist,
            binding: b,
            cwd,
            path,
            seed,
            open_items,
        }
    }

    #[test]
    fn history_batch_reference_split_live_peak_ledger_repeated_order_aggregate_incoming_bytes() {
        let _ledger = live_ledger::start();
        let mut fx = open_agg_incoming_fixture();
        let bulk = heavy_tail_row_for_test(&fx.cwd);
        append_str(&fx.path, &bulk);
        fx.hist.inject_dirty_for_test(&fx.binding);
        let mut streamed = take_first_live_batch(&mut fx.hist, &fx.binding, StreamOwner(1));
        assert_eq!(streamed.len(), 16);
        let commits_before = fx
            .hist
            .stream_state_for_test(&fx.binding)
            .unwrap()
            .batch_commits;
        let (repeats, rep_text) = repeated_order_rows_for_test(&fx.cwd);
        append_str(&fx.path, &rep_text);
        fx.hist.inject_dirty_for_test(&fx.binding);
        let full = format!("{}{bulk}{rep_text}", fx.seed);
        let target_end = u64::try_from(full.len()).unwrap();
        streamed.extend(drain_live_until_committed(
            &mut fx.hist,
            &fx.binding,
            StreamOwner(1),
            target_end,
        ));
        let commits_after = fx
            .hist
            .stream_state_for_test(&fx.binding)
            .unwrap()
            .batch_commits;
        assert!(commits_after >= commits_before.saturating_add(2));
        let peaks = live_ledger::snapshot();
        assert!(
            peaks.combined <= 1_400_000,
            "peak {} ({peaks:?})",
            peaks.combined
        );
        assert_eq!(
            fold_by_order(&fx.open_items, &streamed),
            direct_project(&mut fx.hist, &fx.cwd, &full)
        );
        let stamp = Transcript::locate(&fx.cwd, &fx.path.display().to_string())
            .unwrap()
            .stamp()
            .unwrap();
        assert_repeated_order_header_and_fragment_enforcement();
        assert_repeated_order_pre_pull_reject(&mut fx.hist, &fx.cwd, &repeats[..4], stamp);
    }
}

#[test]
fn live_peak_ledger_inline_understatement_copies_nothing() {
    use super::conversation_history_compact::parse_inline_changes_bounded;
    use serde_json::json;
    let input = [
        json!({"id":"user:u:first:0","role":"user","order":0,"revision":0,"text":"a".repeat(90_000)}),
        json!({"id":"user:u:second:0","role":"user","order":1,"revision":1,"text":"b".repeat(120_000)}),
    ];
    let info = super::conversation_allocation_test::measure(|| {
        assert!(parse_inline_changes_bounded(&input, 209_999).is_err());
    });
    assert_eq!(info.bytes_total, 0);
}

#[test]
fn live_peak_ledger_no_growth_during_fragmented_pull() {
    use super::conversation_history_stage::apply_pull_chunk;
    use serde_json::json;
    let mut slots = vec![None, None];
    let mut reserved = 0_usize;
    let pinned = PinnedPool::default();
    for index in 0..2 {
        let mut addr = None;
        for (i, n) in [220_000, 220_000, 80_000].into_iter().enumerate() {
            let mut chunk = json!({"index":index,"id":format!("user:u:row:{index}"),"role":"user","order":index,"revision":1,"text":"x".repeat(n),"complete":i==2});
            if i == 0 {
                chunk["textBytes"] = json!(520_000);
            }
            apply_pull_chunk(
                &mut slots,
                chunk,
                (&[], &pinned),
                (&mut reserved, 1_040_000),
            )
            .unwrap();
            let text = &slots[index].as_ref().unwrap().text;
            assert!(
                text.capacity() >= 520_000,
                "text fragment lacks full slot reservation"
            );
            assert_eq!(addr.get_or_insert(text.as_ptr()), &text.as_ptr());
        }
    }
    assert_eq!(reserved, 1_040_000);
}
