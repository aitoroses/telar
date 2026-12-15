use super::conversation_history_compact::{CompactHistoryItem, CompactItemDelta, CompactItemRef};
use super::conversation_history_index::{HistoryIndex, ItemDelta, LineSpill};
use super::conversation_history_reduce::ChunkReducerPass;
use super::conversation_history_stage::{AccumDelta, PullItemBuilder, ReduceDelta, ReducedChunk};
use super::conversation_history_state::{Stream, StreamPhase};
use super::conversation_page_writer::{EnvelopeBuilder, PageBuilder, SnapshotEnvelope};
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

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

    pub(super) fn add_arc(&mut self, s: &Arc<str>) {
        let addr = Arc::as_ptr(s).cast::<()>().addr();
        if self.seen.insert(addr) {
            self.total = self.total.saturating_add(s.len());
        }
    }

    pub(super) const fn add_raw(&mut self, bytes: usize) {
        self.total = self.total.saturating_add(bytes);
    }

    pub(super) fn add_item(&mut self, item: &CompactHistoryItem) {
        self.add_arc(item.id.anchor_arc());
        self.add_arc(&item.text);
        self.add_raw(32);
    }

    pub(super) fn add_index(&mut self, index: &HistoryIndex) {
        for s in index.interner.iter() {
            self.add_arc(s);
        }
        for s in &index.seen {
            self.add_raw(s.len());
        }
        for (k, v) in &index.aliases {
            self.add_raw(k.len().saturating_add(v.len()));
        }
        for (k, m) in &index.items {
            self.add_arc(k.anchor_arc());
            self.add_arc(&m.owner);
            self.add_raw(m.hash.len().saturating_add(16));
        }
    }

    pub(super) fn add_reduced_chunk(&mut self, red: &ReducedChunk) {
        for s in &red.str_pool {
            self.add_arc(s);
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
        t.add_arc(s);
    }
    t.total()
}

pub(super) fn kv_slice_bytes(list: &[(String, Value)]) -> usize {
    list.iter()
        .map(|(k, v)| k.len().saturating_add(v.as_str().map_or(0, str::len)))
        .sum()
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
        t.add_arc(s);
    }
    for b in items.iter().flatten() {
        t.add_arc(b.id.anchor_arc());
        t.add_raw(b.text.len().saturating_add(32));
    }
    t.total()
}

fn spill_and_reduce_bytes(spill: Option<&LineSpill>, reduce: Option<&ChunkReducerPass>) -> usize {
    spill
        .map_or(0, LineSpill::retained_bytes)
        .saturating_add(reduce.map_or(0, ChunkReducerPass::retained_bytes))
}

fn phase_retained_bytes(phase: &StreamPhase) -> usize {
    match phase {
        StreamPhase::Opening(o) => {
            spill_and_reduce_bytes(o.spill.as_ref(), o.pending_reduce.as_ref()).saturating_add(
                o.page_builder
                    .as_ref()
                    .map_or(0, PageBuilder::retained_bytes),
            )
        }
        StreamPhase::Resuming(r) => {
            let sp = spill_and_reduce_bytes(r.spill.as_ref(), r.pending_reduce.as_ref());
            let act = r
                .active_encode
                .as_ref()
                .map_or(0, |(_, w)| w.retained_bytes());
            let env = r
                .env_builder
                .as_ref()
                .map_or(0, EnvelopeBuilder::retained_bytes)
                .saturating_add(r.env.as_ref().map_or(0, SnapshotEnvelope::retained_bytes));
            sp.saturating_add(r.delta_total_bytes)
                .saturating_add(act)
                .saturating_add(env)
        }
        StreamPhase::Rebuilding(rb) => {
            spill_and_reduce_bytes(rb.spill.as_ref(), rb.pending_reduce.as_ref())
        }
        StreamPhase::Live | StreamPhase::Detached => 0,
    }
}

pub(super) fn need_items_retained_bytes(
    seen: &[String],
    aliases: &[(String, Value)],
    str_pool: &[Arc<str>],
    item_refs: &[CompactItemRef],
) -> usize {
    str_slice_bytes(seen)
        .saturating_add(kv_slice_bytes(aliases))
        .saturating_add(arc_pool_bytes(str_pool))
        .saturating_add(compact_refs_bytes(item_refs))
}

pub(super) fn reducing_retained_bytes(
    seen: &[String],
    aliases: &[(String, Value)],
    str_pool: &[Arc<str>],
    item_refs: &[CompactItemRef],
    delta: &AccumDelta,
) -> usize {
    need_items_retained_bytes(seen, aliases, str_pool, item_refs).saturating_add(
        delta_retained_bytes(
            &delta.seen_delta,
            &delta.alias_delta,
            &delta.item_delta_compact,
            &delta.item_delta,
        ),
    )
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

    pub(super) const fn reset_items_text_bytes(&mut self) {
        self.items_text_bytes = 0;
    }

    pub(super) fn record_tail_peaks(&self) {
        super::conversation_budget::observe::record_rust_queue_peak(self.pending_retained_bytes());
        super::conversation_budget::observe::record_rust_stream_peak(
            self.fast_stream_retained_bytes(),
        );
    }

    pub(super) fn track_folded_item_bytes(&mut self, item: &CompactHistoryItem) {
        if let Ok(order) = usize::try_from(item.order) {
            let prev = self
                .items
                .get(order)
                .map_or(0, |old| old.text.len().saturating_add(32));
            let next = item.text.len().saturating_add(32);
            self.items_text_bytes = self
                .items_text_bytes
                .saturating_sub(prev)
                .saturating_add(next);
        }
    }

    pub(super) fn fast_stream_retained_bytes(&self) -> usize {
        self.index
            .meta_bytes
            .saturating_add(self.items_text_bytes)
            .saturating_add(self.pending.len().saturating_mul(16))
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
        for (id, _) in &self.log {
            tracker.add_arc(id.anchor_arc());
            tracker.add_raw(16);
        }
        for (_, item) in &self.pending {
            tracker.add_item(item);
            tracker.add_raw(16);
        }
        let spill_b = self
            .tail_spill
            .as_ref()
            .map_or(0, LineSpill::retained_bytes)
            .saturating_add(
                self.tail_reduce
                    .as_ref()
                    .map_or(0, ChunkReducerPass::retained_bytes),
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
