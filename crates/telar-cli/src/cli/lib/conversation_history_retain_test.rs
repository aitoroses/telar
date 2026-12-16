use super::conversation_history_batch::PinnedPool;
use super::conversation_history_compact::CompactHistoryItem;
use super::conversation_history_index::HistoryIndex;
use super::conversation_history_state::{Stream, StreamPhase};
use super::conversation_page_writer::{EnvelopeBuilder, FrameSink, PageBuilder, SnapshotEnvelope};
use super::conversation_range_delta::PendingRevision;
use super::conversation_range_reduce::RangeReducerPass;
use super::conversation_stream_reader::DeferredRangeSuffix;
use serde_json::Value;
use std::collections::BTreeSet;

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
        self.add_raw(index.allocated_bytes());
    }

    pub(super) const fn total(&self) -> usize {
        self.total
    }
}

fn spill_and_reduce_bytes(
    deferred: Option<&DeferredRangeSuffix>,
    reduce: Option<&RangeReducerPass>,
) -> usize {
    deferred
        .map_or(0, DeferredRangeSuffix::retained_bytes)
        .saturating_add(reduce.map_or(0, RangeReducerPass::retained_bytes))
}

fn phase_retained_bytes(phase: &StreamPhase) -> usize {
    match phase {
        StreamPhase::Opening(o) => {
            spill_and_reduce_bytes(o.deferred.as_deref(), o.pending_reduce.as_ref()).saturating_add(
                o.page_builder
                    .as_ref()
                    .map_or(0, PageBuilder::retained_bytes),
            )
        }
        StreamPhase::Resuming(r) => {
            let sp = spill_and_reduce_bytes(r.deferred.as_deref(), r.pending_reduce.as_ref());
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
        StreamPhase::Rebuilding(rb) => {
            spill_and_reduce_bytes(rb.deferred.as_deref(), rb.pending_reduce.as_ref())
        }
        StreamPhase::Live | StreamPhase::Detached => 0,
    }
}

impl Stream {
    pub(super) fn reducer_retained_bytes(&self) -> usize {
        let phase_r = match &self.phase {
            StreamPhase::Opening(o) => o
                .pending_reduce
                .as_ref()
                .map_or(0, RangeReducerPass::retained_bytes),
            StreamPhase::Resuming(r) => r
                .pending_reduce
                .as_ref()
                .map_or(0, RangeReducerPass::retained_bytes),
            StreamPhase::Rebuilding(rb) => rb
                .pending_reduce
                .as_ref()
                .map_or(0, RangeReducerPass::retained_bytes),
            StreamPhase::Live | StreamPhase::Detached => 0,
        };
        phase_r.saturating_add(
            self.tail_reduce
                .as_ref()
                .map_or(0, RangeReducerPass::retained_bytes),
        )
    }

    pub(super) fn pending_retained_bytes(&self) -> usize {
        self.pending
            .len()
            .saturating_mul(size_of::<PendingRevision>())
    }

    pub(super) fn retained_bytes(&self) -> usize {
        let mut tracker = ArcByteTracker::new();
        tracker.add_index(&self.index);
        tracker.add_raw(self.log.len().saturating_mul(size_of::<u32>()));
        tracker.add_raw(self.pending_retained_bytes());
        tracker.add_raw(self.source_cache.allocated_bytes());
        let spill_b =
            spill_and_reduce_bytes(self.tail_deferred.as_deref(), self.tail_reduce.as_ref());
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

#[cfg(test)]
mod reject_helper {
    use super::super::attach_transcript::Transcript;
    use super::super::conversation_batch_split_test::tests::test_profile;
    use super::super::conversation_budget::TurnBudget;
    use super::super::conversation_history::NativeHistory;
    use super::super::conversation_history_index::{HistoryIndex, HistoryMetrics};
    use super::super::conversation_history_stage::{ReduceLimits, StageTracker};
    use super::super::conversation_range_reduce::{RangeReduceStep, RangeReducerPass};
    use super::super::conversation_source_view::SourceCache;
    use super::super::conversation_stream_reader::{DeferredRangeSuffix, StreamFileCursor};
    use std::{fs, path::Path};
    use telar_powers::files::FileStamp;

    fn repeated_suffix(stamp: FileStamp, rows: &[String]) -> DeferredRangeSuffix {
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        let mut end = 0_usize;
        let mut line_ends = Vec::new();
        let mut line_hashers = Vec::new();
        for row in rows {
            end = end.checked_add(row.len()).unwrap();
            digest.update(row.as_bytes());
            line_ends.push(end);
            line_hashers.push(digest.clone());
        }
        assert_eq!(u64::try_from(end).unwrap(), stamp.size());
        DeferredRangeSuffix {
            stamp,
            base_offset: 0,
            end_offset: stamp.size(),
            line_ends,
            line_hashers,
            has_more_before_limit: false,
            trailing_incomplete: None,
        }
    }
    pub(super) fn assert_repeated_order_pre_pull_reject(
        hist: &mut NativeHistory,
        cwd: &str,
        rows: &[String],
    ) {
        let path = Path::new(cwd).join("rep-reject.jsonl");
        fs::write(&path, rows.concat()).unwrap();
        let at = Transcript::locate(cwd, &path.display().to_string()).unwrap();
        let stamp = at.stamp().unwrap();
        let world = hist.world_for_test_mut().unwrap();
        let profile = test_profile();
        let idx = HistoryIndex::default();
        let suffix = repeated_suffix(stamp, rows);
        let cursor = StreamFileCursor::from_deferred(stamp.id(), Box::new(suffix));
        let mut pass = RangeReducerPass::new(
            cursor,
            &idx,
            (9, String::from("s-inc")),
            StageTracker::new(),
        )
        .with_limits(ReduceLimits {
            item_max_incoming_bytes: None,
            ..ReduceLimits::bounded(256, 120_000)
        });
        let mut cache = SourceCache::new(4);
        let mut metrics = HistoryMetrics::default();
        let mut exceeded = false;
        for _ in 0..512 {
            let mut tb = TurnBudget::fresh();
            match pass.step(
                world,
                (&profile, "s-batch", cwd),
                (&at, &mut cache, &idx),
                (&mut tb, &mut metrics),
            ) {
                RangeReduceStep::Pending => {}
                RangeReduceStep::CapacityExceeded => {
                    exceeded = true;
                    break;
                }
                RangeReduceStep::Done(_)
                | RangeReduceStep::StampChanged(_)
                | RangeReduceStep::Incomplete { .. }
                | RangeReduceStep::Failed => {
                    panic!(
                        "200000 aggregate incoming bytes over 120000 limit must exceed before pull"
                    )
                }
            }
        }
        assert!(exceeded);
        assert_eq!(metrics.pull_calls, 0);
    }
}
#[cfg(test)]
use reject_helper::assert_repeated_order_pre_pull_reject;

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
        out.extend(batch.into_iter().map(|(_, item)| item.to_value_for_test()));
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
            return got
                .into_iter()
                .map(|(_, item)| item.to_value_for_test())
                .collect();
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
    use super::super::conversation_auth::Binding;
    use super::super::conversation_batch_split_test::tests::{
        append_str, binding, blocks_row, collect_snapshot, direct_project, fold_by_order, route,
    };
    use super::super::conversation_history::NativeHistory;
    use super::super::conversation_history_test::tests::install_acp_routes;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::conversation_live_ledger::live_ledger;
    use super::{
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
        assert_repeated_order_pre_pull_reject(&mut fx.hist, &fx.cwd, &repeats[..4]);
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
